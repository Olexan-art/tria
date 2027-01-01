//! Канали зв'язку. Новий канал = ще одна реалізація `Channel`: «передай байти / прийми байти».
use std::fs;
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant, SystemTime};

pub trait Channel {
    /// Повертає орієнтовний час передачі в секундах.
    fn send(&mut self, data: &[u8]) -> Result<f64, String>;
    fn recv(&mut self) -> Vec<Vec<u8>>;
    /// Чи варто періодично повторювати стан (для живих каналів).
    fn live(&self) -> bool {
        false
    }
}

// ---------- UDP ----------
pub struct Udp {
    sock: UdpSocket,
    peers: Vec<SocketAddr>,
}
impl Udp {
    pub fn new(bind: &str, peers: &[String]) -> Result<Self, String> {
        let sock = UdpSocket::bind(bind).map_err(|e| format!("udp {}: {}", bind, e))?;
        sock.set_nonblocking(true).map_err(|e| e.to_string())?;
        let peers = peers
            .iter()
            .map(|p| p.parse().map_err(|_| format!("некоректна адреса '{}'", p)))
            .collect::<Result<_, _>>()?;
        Ok(Self { sock, peers })
    }
}
impl Channel for Udp {
    fn send(&mut self, d: &[u8]) -> Result<f64, String> {
        if d.len() > 1200 {
            return Err(format!("пакет {} байтів, для udp максимум 1200", d.len()));
        }
        for p in &self.peers {
            // Сусід може бути тимчасово недоступний: стан повториться під час listen
            let _ = self.sock.send_to(d, p);
        }
        Ok(0.0)
    }
    fn recv(&mut self) -> Vec<Vec<u8>> {
        let (mut out, mut buf) = (Vec::new(), [0u8; 2048]);
        for _ in 0..256 {
            match self.sock.recv_from(&mut buf) {
                Ok((n, _)) => out.push(buf[..n].to_vec()),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(_) => continue, // Windows повідомляє тут про закритий порт сусіда
            }
        }
        out
    }
    fn live(&self) -> bool {
        true
    }
}

// ---------- Спільне кадрування для повільних каналів ----------
const PRE: [u8; 4] = [0xAA, 0xAA, 0x2D, 0xD4];

pub fn frame_bits(d: &[u8]) -> Result<Vec<bool>, String> {
    if d.len() > 255 {
        return Err(format!("пакет {} байтів, для повільного каналу максимум 255", d.len()));
    }
    let mut b = PRE.to_vec();
    b.push(d.len() as u8);
    b.extend_from_slice(d);
    Ok(b.iter().flat_map(|x| (0..8).rev().map(move |i| x >> i & 1 == 1)).collect())
}

/// Шукає кадри будь-де в потоці бітів. Помилкові збіги відсіє підпис.
pub fn find_frames(bits: &[bool]) -> Vec<Vec<u8>> {
    let byte = |at: usize| bits.get(at..at + 8).map(|s| s.iter().fold(0u8, |a, &b| a << 1 | b as u8));
    let (mut out, mut win) = (Vec::new(), 0u16);
    for (i, &b) in bits.iter().enumerate() {
        win = win << 1 | b as u16;
        if i >= 15 && win == 0x2DD4 {
            if let Some(n) = byte(i + 1) {
                if let Some(d) = (0..n as usize).map(|k| byte(i + 9 + k * 8)).collect::<Option<Vec<u8>>>() {
                    out.push(d);
                }
            }
        }
    }
    out
}

/// Читає файл лише тоді, коли він змінився.
struct Watch {
    path: String,
    seen: Option<(SystemTime, u64)>,
    checked: Option<Instant>,
}
impl Watch {
    fn new(path: &str) -> Self {
        Self { path: path.into(), seen: None, checked: None }
    }
    fn poll(&mut self) -> Option<Vec<u8>> {
        if self.checked.is_some_and(|t| t.elapsed() < Duration::from_millis(200)) {
            return None;
        }
        self.checked = Some(Instant::now());
        let m = fs::metadata(&self.path).ok()?;
        let s = (m.modified().ok()?, m.len());
        if self.seen == Some(s) || m.len() > 200_000_000 {
            return None;
        }
        let d = fs::read(&self.path).ok()?;
        self.seen = Some(s);
        Some(d)
    }
}

// ---------- Світло: 10 спалахів/с ----------
pub const LIGHT_BPS: f64 = 10.0;
pub struct Light {
    out: String,
    input: Watch,
    buf: String,
}
impl Light {
    pub fn new(out: &str, input: &str) -> Self {
        Self { out: out.into(), input: Watch::new(input), buf: String::new() }
    }
}
impl Channel for Light {
    fn send(&mut self, d: &[u8]) -> Result<f64, String> {
        let bits = frame_bits(d)?;
        self.buf.extend(bits.iter().map(|&b| if b { '1' } else { '0' }));
        self.buf.push_str("00000000\n");
        fs::write(&self.out, &self.buf).map_err(|e| format!("light {}: {}", self.out, e))?;
        Ok(bits.len() as f64 / LIGHT_BPS)
    }
    fn recv(&mut self) -> Vec<Vec<u8>> {
        let Some(d) = self.input.poll() else { return vec![] };
        let bits: Vec<bool> = d.iter().filter(|b| matches!(b, b'0' | b'1')).map(|&b| b == b'1').collect();
        find_frames(&bits)
    }
}

// ---------- Звук: два тони, 100 біт/с ----------
const RATE: usize = 16_000;
const BAUD: usize = 100;
const F0: f64 = 1000.0;
const F1: f64 = 2000.0;

pub fn modulate(bits: &[bool]) -> Vec<i16> {
    let mut ph = 0.0f64;
    let mut out = vec![0i16; RATE / 10];
    for &b in bits {
        let step = std::f64::consts::TAU * if b { F1 } else { F0 } / RATE as f64;
        for _ in 0..RATE / BAUD {
            out.push((ph.sin() * 16_000.0) as i16);
            ph += step;
        }
    }
    out.extend(vec![0i16; RATE / 10]);
    out
}

pub fn demodulate(s: &[f64], rate: f64) -> Vec<Vec<u8>> {
    let sym = rate / BAUD as f64;
    let power = |w: &[f64], f: f64| {
        let k = std::f64::consts::TAU * f / rate;
        let c = 2.0 * k.cos();
        let (mut a, mut b) = (0.0, 0.0);
        for &x in w {
            let t = x + c * a - b;
            b = a;
            a = t;
        }
        a * a + b * b - c * a * b
    };
    let mut out: Vec<Vec<u8>> = Vec::new();
    for phase in 0..8 {
        let (mut bits, mut k) = (Vec::new(), 0);
        loop {
            let st = (phase as f64 / 8.0 + k as f64) * sym;
            let Some(w) = s.get(st as usize..(st + sym) as usize) else { break };
            bits.push(power(w, F1) > power(w, F0));
            k += 1;
        }
        for f in find_frames(&bits) {
            if !out.contains(&f) {
                out.push(f);
            }
        }
    }
    out
}

pub fn wav_bytes(s: &[i16]) -> Vec<u8> {
    let n = s.len() as u32 * 2;
    let mut b = b"RIFF".to_vec();
    b.extend((36 + n).to_le_bytes());
    b.extend(b"WAVEfmt ");
    b.extend(16u32.to_le_bytes());
    b.extend([1, 0, 1, 0]);
    b.extend((RATE as u32).to_le_bytes());
    b.extend((RATE as u32 * 2).to_le_bytes());
    b.extend([2, 0, 16, 0]);
    b.extend(b"data");
    b.extend(n.to_le_bytes());
    b.extend(s.iter().flat_map(|x| x.to_le_bytes()));
    b
}

/// WAV PCM 16 біт, будь-яка частота й кількість каналів (береться перший).
pub fn read_wav(b: &[u8]) -> Option<(Vec<f64>, f64)> {
    if b.get(0..4)? != b"RIFF" || b.get(8..12)? != b"WAVE" {
        return None;
    }
    let (mut at, mut fmt) = (12, None);
    loop {
        let id = b.get(at..at + 4)?;
        let n = u32::from_le_bytes(b.get(at + 4..at + 8)?.try_into().ok()?) as usize;
        let end = (at + 8).saturating_add(n).min(b.len());
        let d = b.get(at + 8..end)?;
        if id == b"fmt " && d.len() >= 16 {
            let u = |i: usize| u16::from_le_bytes([d[i], d[i + 1]]);
            let rate = u32::from_le_bytes(d[4..8].try_into().ok()?);
            if u(14) != 16 || u(2) == 0 || !(8_000..=192_000).contains(&rate) {
                return None;
            }
            fmt = Some((u(2) as usize, rate as f64));
        } else if id == b"data" {
            let (ch, rate) = fmt?;
            let s = d.chunks_exact(2 * ch).map(|c| i16::from_le_bytes([c[0], c[1]]) as f64).collect();
            return Some((s, rate));
        }
        at = end + (n & 1);
    }
}

pub struct Sound {
    out: String,
    input: Watch,
    buf: Vec<i16>,
}
impl Sound {
    pub fn new(out: &str, input: &str) -> Self {
        Self { out: out.into(), input: Watch::new(input), buf: vec![] }
    }
}
impl Channel for Sound {
    fn send(&mut self, d: &[u8]) -> Result<f64, String> {
        let bits = frame_bits(d)?;
        self.buf.extend(modulate(&bits));
        fs::write(&self.out, wav_bytes(&self.buf)).map_err(|e| format!("sound {}: {}", self.out, e))?;
        Ok(bits.len() as f64 / BAUD as f64)
    }
    fn recv(&mut self) -> Vec<Vec<u8>> {
        self.input.poll().and_then(|d| read_wav(&d)).map(|(s, r)| demodulate(&s, r)).unwrap_or_default()
    }
}
