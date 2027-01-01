mod guard;
mod host;
mod http;

use std::io::{BufRead, Write};
use tria_core::{interp::Interp, modules::Linker, parser::parse, value::Value};

#[global_allocator]
static METER: guard::Meter = guard::Meter;

const USAGE: &str = "tria run файл.tria [аргументи] | tria check файл.tria | tria repl | tria version
  --safe      чужий код: без мережі та файлів, до 1024 МБ і 60 с
  --mem МБ    межа пам'яті
  --time С    межа часу в секундах";

fn main() {
    // Окремий потік із великим стеком для глибокої рекурсії
    let code = std::thread::Builder::new().stack_size(512 << 20).spawn(real).unwrap().join().unwrap_or(1);
    std::process::exit(code);
}

#[cfg(feature = "sync")]
fn new_interp(safe: bool) -> Interp {
    let mut i = Interp::new();
    if safe {
        // Плагін sync є єдиним шляхом мови до мережі та файлів
        return i;
    }
    let key = std::env::var("TRIA_KEY").ok().filter(|k| !k.is_empty()).map(|k| k.into_bytes());
    if key.as_ref().is_some_and(|k| k.len() < 16) {
        eprintln!("[увага] TRIA_KEY коротший за 16 байтів: його можна підібрати за одним перехопленим пакетом");
    }
    i.plugin = Some(Box::new(tria_sync::Sync::new(key)));
    i
}
#[cfg(not(feature = "sync"))]
fn new_interp(_safe: bool) -> Interp {
    Interp::new()
}

fn real() -> i32 {
    let (a, safe) = match options(std::env::args().skip(1)) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("{}\n{}", e, USAGE);
            return 1;
        }
    };
    let load = |f: &str| {
        let prog = std::fs::read_to_string(f).map_err(|e| format!("{}: {}", f, e)).and_then(|s| parse(&s))?;
        let files = host::Files::new(Some(f), safe);
        Linker::default().link(&prog, None, &mut |from, p| files.load(from, p))
    };
    let start = |args: &[&str]| {
        let mut i = new_interp(safe);
        i.host = Some(Box::new(host::System { files: !safe, args: args.iter().map(|s| s.to_string()).collect(), web: Default::default() }));
        i
    };
    let r = match a.iter().map(|s| s.as_str()).collect::<Vec<_>>()[..] {
        ["version"] => {
            println!("TRIA {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        ["check", f] => load(f).map(|_| println!("OK")),
        ["run", f, ref rest @ ..] => load(f).and_then(|p| start(rest).run(&p).map(|_| ())),
        [] | ["repl"] => {
            repl(start(&[]), host::Files::new(None, safe));
            Ok(())
        }
        _ => Err(USAGE.into()),
    };
    match r {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{}", e);
            1
        }
    }
}

/// Відділяє прапорці від команди й одразу вмикає межі. Усе після файла належить програмі.
fn options(args: impl Iterator<Item = String>) -> Result<(Vec<String>, bool), String> {
    let (mut rest, mut safe, mut mem, mut time) = (vec![], false, None, None);
    let mut args = args;
    while let Some(a) = args.next() {
        if rest.len() >= 2 && rest[0] == "run" {
            rest.push(a);
            continue;
        }
        let slot = match a.as_str() {
            "--safe" => {
                safe = true;
                continue;
            }
            "--mem" => &mut mem,
            "--time" => &mut time,
            x if x.starts_with("--") => return Err(format!("невідомий прапорець {}", x)),
            _ => {
                rest.push(a);
                continue;
            }
        };
        let n = args.next().and_then(|v| v.parse::<u32>().ok()).filter(|n| *n > 0);
        *slot = Some(n.ok_or(format!("{}: потрібне ціле число, більше за 0", a))?);
    }
    if let Some(mb) = mem.or(safe.then_some(1024)) {
        guard::limit_memory(mb as usize);
    }
    if let Some(s) = time.or(safe.then_some(60)) {
        guard::limit_time(s as u64);
    }
    Ok((rest, safe))
}

fn repl(mut it: Interp, files: host::Files) {
    println!("TRIA {} (порожній рядок завершує блок, Ctrl+C: вихід)", env!("CARGO_PKG_VERSION"));
    let (mut links, mut buf) = (Linker::default(), String::new());
    print!("> ");
    let _ = std::io::stdout().flush();
    for l in std::io::stdin().lock().lines().map_while(Result::ok) {
        buf.push_str(&l);
        buf.push('\n');
        let open = buf.matches('{').count() > buf.matches('}').count();
        if !open || l.trim().is_empty() {
            let prog = parse(&buf).and_then(|p| links.link(&p, None, &mut |from, p| files.load(from, p)));
            match prog.and_then(|p| it.run(&p)) {
                Ok(Some(v)) if v != Value::Nil => println!("{}", v),
                Ok(_) => {}
                Err(e) => eprintln!("{}", e),
            }
            buf.clear();
        }
        print!("{}", if buf.is_empty() { "> " } else { ". " });
        let _ = std::io::stdout().flush();
    }
}
