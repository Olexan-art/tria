use std::io::{BufRead, Write};
use tria_core::{interp::Interp, parser::parse, value::Value};

fn main() {
    // Окремий потік із великим стеком для глибокої рекурсії
    let code = std::thread::Builder::new().stack_size(512 << 20).spawn(real).unwrap().join().unwrap_or(1);
    std::process::exit(code);
}

#[cfg(feature = "sync")]
fn new_interp() -> Interp {
    let key = std::env::var("TRIA_KEY").ok().filter(|k| !k.is_empty()).map(|k| k.into_bytes());
    let mut i = Interp::new();
    i.plugin = Some(Box::new(tria_sync::Sync::new(key)));
    i
}
#[cfg(not(feature = "sync"))]
fn new_interp() -> Interp {
    Interp::new()
}

fn real() -> i32 {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let load = |f: &str| std::fs::read_to_string(f).map_err(|e| format!("{}: {}", f, e)).and_then(|s| parse(&s));
    let r = match a.iter().map(|s| s.as_str()).collect::<Vec<_>>()[..] {
        ["version"] => {
            println!("TRIA {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        ["check", f] => load(f).map(|_| println!("OK")),
        ["run", f] => load(f).and_then(|p| new_interp().run(&p).map(|_| ())),
        [] | ["repl"] => {
            repl();
            Ok(())
        }
        _ => Err("tria run файл.tria | tria check файл.tria | tria repl | tria version".into()),
    };
    match r {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{}", e);
            1
        }
    }
}

fn repl() {
    println!("TRIA {} (порожній рядок завершує блок, Ctrl+C: вихід)", env!("CARGO_PKG_VERSION"));
    let (mut it, mut buf) = (new_interp(), String::new());
    print!("> ");
    let _ = std::io::stdout().flush();
    for l in std::io::stdin().lock().lines().map_while(Result::ok) {
        buf.push_str(&l);
        buf.push('\n');
        let open = buf.matches('{').count() > buf.matches('}').count();
        if !open || l.trim().is_empty() {
            match parse(&buf).and_then(|p| it.run(&p)) {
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
