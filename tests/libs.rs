//! Бібліотеки з папки libs і мережеві функції команди `tria`.
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;

fn tria(args: &[&str]) -> (bool, String) {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/libs/test");
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_tria")).args(args).current_dir(dir).output().unwrap();
    (o.status.success(), String::from_utf8_lossy(&[o.stdout, o.stderr].concat()).trim().to_string())
}

#[test]
fn libraries() {
    for f in ["noise.tria", "merkle.tria", "recpack.tria", "crawl.tria"] {
        let (ok, o) = tria(&["run", f]);
        assert!(ok && o.starts_with("ok"), "{f}: {o}");
    }
}

/// Маленький сайт: по одному потоку на з'єднання, кілька запитів на одному з'єднанні.
fn site() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            std::thread::spawn(move || {
                let mut s = BufReader::new(s);
                loop {
                    let mut ask = String::new();
                    if s.read_line(&mut ask).unwrap_or(0) == 0 {
                        return;
                    }
                    let mut h = String::new();
                    while s.read_line(&mut h).unwrap_or(0) > 2 {
                        h.clear();
                    }
                    let page = |b: &str| format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\r\n{b}", b.len());
                    let a = match ask.split(' ').nth(1).unwrap() {
                        "/robots.txt" => page("User-agent: *\nDisallow: /private"),
                        "/" => page("<title>Дім</title><body><a href='/a'>a</a><a href='/private/x'>p</a><a href='/old'>o</a><a href='/drop'>d</a>"),
                        "/a" => page("<title>А</title><body><h1>a</h1><a href='/'>h</a><a href='/gone'>g</a>"),
                        "/old" => "HTTP/1.1 301 Moved\r\nLocation: /a\r\nContent-Length: 0\r\n\r\n".into(),
                        "/chunks" => "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2;x=1\r\nde\r\n0\r\n\r\n".into(),
                        "/lie" => "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nFFFFFFFFFFFFFFFF\r\nabc".into(),
                        "/drop" => return,
                        _ => "HTTP/1.1 404 Not Found\r\nContent-Length: 2\r\n\r\nno".into(),
                    };
                    if s.get_mut().write_all(a.as_bytes()).is_err() {
                        return;
                    }
                }
            });
        }
    });
    port
}

#[test]
fn http_and_crawler() {
    let root = format!("http://127.0.0.1:{}", site());
    let dir = std::env::temp_dir().join(format!("tria-http-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let run = |flags: &[&str], src: &str| {
        let f = dir.join("p.tria");
        std::fs::write(&f, src).unwrap();
        tria(&[&["run"], flags, &[f.to_str().unwrap(), &root]].concat())
    };
    let (ok, o) = run(&[], "let u = args()[0]\nfor p in [\"/chunks\", \"/old\", \"/none\", \"/drop\", \"/lie\"] {\nlet r = fetch(u + p)\nprint(p, r.status, utf8(r.body), r.error != \"\")\n}\nlet l = fetch_all([u + \"/a\", u + \"/chunks\", u + \"/none\"], 2)\nprint(l |> map(r => r.status))\nprint(fetch(\"http://x y/\\r\\nA: b\").status)");
    assert!(ok, "{o}");
    assert_eq!(o.lines().collect::<Vec<_>>(), ["/chunks 200 abcde false", "/old 301  false", "/none 404 no false", "/drop 0  true", "/lie 0  true", "[200, 200, 404]", "0"], "{o}");

    let lib = concat!(env!("CARGO_MANIFEST_DIR"), "/libs/crawl.tria").replace('\\', "/");
    let (ok, o) = run(&[], &format!("import \"{lib}\" as crawl\nlet u = args()[0]\nlet r = crawl.site(u, {{pace: 0}})\nlet b = crawl.problems(r.pages)\nprint(len(r.pages), r.shut, r.left)\nfor k in b {{ print(k, b[k] |> map(x => replace(x, u, \"\"))) }}"));
    assert!(ok, "{o}");
    for want in ["5 1 0", "broken [/drop, /gone]", "redirects [/old]", "no_h1 [/]", "no_title []"] {
        assert!(o.lines().any(|l| l == want), "{want}: {o}");
    }
    for src in ["print(fetch(args()[0]))", "print(fetch_all([args()[0]], 1))", "print(read_bytes(\"p\"))", "write_bytes(\"p\", bytes(1))", "print(list_files(\".\"))"] {
        let (ok, o) = run(&["--safe"], src);
        assert!(!ok && o.contains("--safe"), "{src}: {o}");
    }
    let _ = std::fs::remove_dir_all(dir);
}
