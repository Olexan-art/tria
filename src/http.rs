//! HTTP для програм TRIA: лише GET, без переходів за redirect (програма бачить їх сама).
//! `http://` іде напряму. Для `https://` потрібен TLS, тому такі адреси бере системна програма `curl`.
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::process::{Command, Stdio};
use std::sync::{atomic::{AtomicUsize, Ordering::Relaxed}, Mutex};
use std::time::{Duration, Instant};
use tria_core::{bytes, value::Value};

const WAIT: Duration = Duration::from_secs(15);
const MAX_BODY: usize = 20 << 20;
const MAX_HEAD: u64 = 64 << 10;
/// Скільки адрес одного помічника бере один запуск curl: вони йдуть тим самим з'єднанням.
const BATCH: usize = 16;
const AGENT: &str = concat!("TRIA/", env!("CARGO_PKG_VERSION"));

struct Answer {
    status: i64,
    head: BTreeMap<String, String>,
    body: Vec<u8>,
}
type R<T> = Result<T, String>;
type Conn = BufReader<TcpStream>;

/// Відкриті з'єднання, що чекають на наступний запит.
#[derive(Default)]
pub struct Client {
    idle: Mutex<Vec<(String, Conn)>>,
}

impl Client {
    /// Відповіді стоять у порядку адрес. Помилка однієї адреси не зупиняє решту: у неї `status` = 0.
    pub fn all(&self, urls: &[String], at_once: usize) -> Value {
        let out: Vec<Mutex<Value>> = urls.iter().map(|_| Mutex::new(Value::Nil)).collect();
        let (tls, plain): (Vec<usize>, Vec<usize>) = (0..urls.len()).partition(|i| urls[*i].starts_with("https://"));
        let jobs: Vec<Vec<usize>> = plain.into_iter().map(|i| vec![i]).chain(tls.chunks(BATCH).map(|c| c.to_vec())).collect();
        let next = AtomicUsize::new(0);
        let put = |i: usize, ms: u128, r: R<Answer>| *out[i].lock().unwrap() = show(&urls[i], ms, r);
        let work = || {
            while let Some(job) = jobs.get(next.fetch_add(1, Relaxed)) {
                let start = Instant::now();
                if urls[job[0]].starts_with("https://") {
                    curl(job, urls, &put);
                } else {
                    let r = self.get(&urls[job[0]]);
                    put(job[0], start.elapsed().as_millis(), r);
                }
            }
        };
        std::thread::scope(|s| {
            for _ in 1..at_once.min(jobs.len()) {
                s.spawn(work);
            }
            work();
        });
        Value::list(out.into_iter().map(|m| m.into_inner().unwrap()).collect())
    }

    fn get(&self, url: &str) -> R<Answer> {
        check(url)?;
        let rest = url.strip_prefix("http://").ok_or("адреса має починатися з http:// або https://")?;
        let rest = rest.split('#').next().unwrap_or("");
        let cut = rest.find(['/', '?']).unwrap_or(rest.len());
        let (host, path) = rest.split_at(cut);
        if host.is_empty() || host.contains('@') {
            return Err("погана адреса".into());
        }
        let path = if path.starts_with('/') { path.to_string() } else { format!("/{}", path) };
        let ask = format!("GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: {}\r\nAccept: */*\r\nAccept-Encoding: identity\r\n\r\n", path, host, AGENT);
        // Сервер міг закрити з'єднання, що чекало: тоді пробуємо ще раз із новим
        let old = {
            let mut idle = self.idle.lock().unwrap();
            idle.iter().position(|c| c.0 == host).map(|at| idle.swap_remove(at).1)
        };
        match old.map(|c| self.ask(c, host, &ask)) {
            Some(Ok(a)) => Ok(a),
            _ => self.ask(connect(host)?, host, &ask),
        }
    }

    fn ask(&self, mut c: Conn, host: &str, ask: &str) -> R<Answer> {
        let bad = |e: std::io::Error| match e.kind() {
            std::io::ErrorKind::UnexpectedEof => "з'єднання обірвалося".to_string(),
            _ => e.to_string(),
        };
        c.get_mut().write_all(ask.as_bytes()).map_err(bad)?;
        let (status, head) = loop {
            let h = read_head(&mut c)?;
            if !(100..200).contains(&h.0) {
                break h;
            }
        };
        let len = head.get("content-length").and_then(|v| v.parse::<usize>().ok());
        let mut body = Vec::new();
        let mut keep = head.get("connection").is_none_or(|v| !v.eq_ignore_ascii_case("close"));
        let big = || Err(format!("відповідь більша за {} МБ", MAX_BODY >> 20));
        if matches!(status, 204 | 304) {
        } else if head.get("transfer-encoding").is_some_and(|v| v.to_lowercase().contains("chunked")) {
            loop {
                let size = line(&mut c)?;
                let n = usize::from_str_radix(size.split(';').next().unwrap_or("").trim(), 16).map_err(|_| "погана відповідь")?;
                if n.saturating_add(body.len()) > MAX_BODY {
                    return big();
                }
                if n == 0 {
                    while !line(&mut c)?.is_empty() {}
                    break;
                }
                let at = body.len();
                body.resize(at + n, 0);
                c.read_exact(&mut body[at..]).map_err(bad)?;
                line(&mut c)?;
            }
        } else if let Some(n) = len {
            if n > MAX_BODY {
                return big();
            }
            body.resize(n, 0);
            c.read_exact(&mut body).map_err(bad)?;
        } else {
            keep = false;
            c.by_ref().take(MAX_BODY as u64 + 1).read_to_end(&mut body).map_err(bad)?;
            if body.len() > MAX_BODY {
                return big();
            }
        }
        if keep {
            self.idle.lock().unwrap().push((host.into(), c));
        }
        Ok(Answer { status, head, body })
    }
}

/// Пробіли й керівні символи дали б змогу дописати до запиту чужі рядки.
fn check(url: &str) -> R<()> {
    if url.bytes().all(|b| b.is_ascii_graphic()) { Ok(()) } else { Err("адреса має бути з латинських літер без пробілів (решту запишіть як %XX)".into()) }
}
fn connect(host: &str) -> R<Conn> {
    let bare = host.rsplit_once(']').map_or(host, |x| x.1);
    let addr = if bare.contains(':') { host.to_string() } else { format!("{}:80", host) };
    let mut last = format!("{}: адресу не знайдено", host);
    for a in addr.to_socket_addrs().map_err(|e| format!("{}: {}", host, e))? {
        match TcpStream::connect_timeout(&a, WAIT) {
            Ok(s) => {
                let set = s.set_read_timeout(Some(WAIT)).and(s.set_write_timeout(Some(WAIT))).and(s.set_nodelay(true));
                set.map_err(|e| e.to_string())?;
                return Ok(BufReader::with_capacity(32 << 10, s));
            }
            Err(e) => last = format!("{}: {}", host, e),
        }
    }
    Err(last)
}
fn line(c: &mut impl BufRead) -> R<String> {
    let mut l = Vec::new();
    c.by_ref().take(MAX_HEAD).read_until(b'\n', &mut l).map_err(|e| e.to_string())?;
    if l.last() != Some(&b'\n') {
        return Err("з'єднання обірвалося".into());
    }
    Ok(String::from_utf8_lossy(&l).trim_end().to_string())
}
fn read_head(c: &mut impl BufRead) -> R<(i64, BTreeMap<String, String>)> {
    let first = line(c)?;
    let status = first.starts_with("HTTP/").then(|| first.split(' ').nth(1)?.parse().ok()).flatten().ok_or("погана відповідь")?;
    let (mut head, mut size) = (BTreeMap::<String, String>::new(), 0);
    loop {
        let l = line(c)?;
        size += l.len() as u64;
        if size > MAX_HEAD {
            return Err("завеликі заголовки".into());
        }
        let Some((k, v)) = l.split_once(':') else {
            if l.is_empty() {
                return Ok((status, head));
            }
            continue;
        };
        let slot = head.entry(k.trim().to_lowercase()).or_default();
        if !slot.is_empty() {
            slot.push_str(", ");
        }
        slot.push_str(v.trim());
    }
}

/// Кілька адрес одним запуском curl. Відповіді розділяє випадковий рядок, якого сервер не знає.
fn curl(job: &[usize], urls: &[String], put: &dyn Fn(usize, u128, R<Answer>)) {
    let good: Vec<usize> = job.iter().copied().filter(|i| check(&urls[*i]).map_err(|e| put(*i, 0, Err(e))).is_ok()).collect();
    if good.is_empty() {
        return;
    }
    let all = |e: &str| good.iter().for_each(|i| put(*i, 0, Err(e.into())));
    let Ok(mark) = crate::guard::random(16) else { return all("немає випадкових чисел") };
    let mark: String = mark.iter().map(|b| format!("{:02x}", b)).collect();
    let out = Command::new("curl")
        .args(["-q", "--silent", "--include", "--globoff", "--http1.1", "--proto", "=https", "--max-time", "15", "--max-filesize"])
        .arg(MAX_BODY.to_string())
        .args(["--user-agent", AGENT, "--write-out", &format!("\n{} %{{http_code}} %{{time_total}} %{{errormsg}}\n{}\n", mark, mark)])
        .arg("--")
        .args(good.iter().map(|i| &urls[*i]))
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    let Ok(out) = out else { return all("для https потрібна програма curl") };
    let (mut rest, open, close) = (&out.stdout[..], format!("\n{} ", mark), format!("\n{}\n", mark));
    let seek = |b: &[u8], p: &str| b.windows(p.len()).position(|w| w == p.as_bytes());
    for i in &good {
        let Some((a, b)) = seek(rest, &open).and_then(|a| Some((a, seek(&rest[a..], &close)? + a))) else {
            put(*i, 0, Err("curl не відповів".into()));
            continue;
        };
        let note = String::from_utf8_lossy(&rest[a + open.len()..b]).into_owned();
        let mut note = note.splitn(3, ' ');
        let (code, time, why) = (note.next().unwrap_or(""), note.next().unwrap_or(""), note.next().unwrap_or(""));
        let mut data = &rest[..a];
        let r = if code == "000" || !why.is_empty() {
            Err(if why.is_empty() { "немає відповіді".to_string() } else { why.to_string() })
        } else {
            loop {
                match read_head(&mut data) {
                    Ok((s, _)) if (100..200).contains(&s) => {}
                    Ok((status, head)) => break Ok(Answer { status, head, body: data.to_vec() }),
                    Err(e) => break Err(e),
                }
            }
        };
        put(*i, (time.parse::<f64>().unwrap_or(0.0) * 1000.0) as u128, r);
        rest = &rest[b + close.len()..];
    }
}

fn show(url: &str, ms: u128, r: R<Answer>) -> Value {
    let mut m = vec![("url".into(), Value::Str(url.into())), ("ms".into(), Value::Int(ms as i64))];
    let (status, head, body, error) = match r {
        Ok(a) => (a.status, a.head, a.body, String::new()),
        Err(e) => (0, BTreeMap::new(), vec![], e),
    };
    m.push(("status".into(), Value::Int(status)));
    m.push(("headers".into(), Value::map(head.into_iter().map(|(k, v)| (k, Value::Str(v))).collect())));
    m.push(("body".into(), bytes::of(body)));
    m.push(("error".into(), Value::Str(error)));
    Value::map(m)
}
