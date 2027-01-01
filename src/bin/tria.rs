//! tria CLI — запуск і бенчмарк `.tria` програм (`fetch`, `sync`, `app_board`).

use std::env;
use std::fs;
use std::path::Path;
use std::process;

use tria::lang::{parse_tria, Mode};
use tria::runtime::{run_app_board, run_fetch, run_sync};

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 {
        eprintln!("Використання:");
        eprintln!("  tria check <file.tria>");
        eprintln!("  tria run   <file.tria> [args...]");
        process::exit(1);
    }

    let cmd = args[1].as_str();
    let file = &args[2];
    let src = fs::read_to_string(file).unwrap_or_else(|e| {
        eprintln!("Помилка читання '{}': {}", file, e);
        process::exit(1);
    });
    let prog = parse_tria(&src).unwrap_or_else(|e| {
        eprintln!("Помилка синтаксису TRIA: {}", e);
        process::exit(1);
    });

    if cmd == "check" {
        println!("OK field={} mode={:?}", prog.name, prog.mode);
        return;
    }

    if cmd == "run" {
        match prog.mode {
            Mode::Fetch => {
                // Очікуємо: tria run fetch.tria <ep1,ep2,...> [cache_file] [iterations]
                let eps_arg = args.get(3).map(|s| s.as_str()).unwrap_or("127.0.0.1:18081");
                let endpoints: Vec<String> = eps_arg.split(',').map(|s| s.to_string()).collect();
                let cache = args.get(4).map(|s| Path::new(s.as_str()));
                let iters: usize = args.get(5).and_then(|s| s.parse().ok()).unwrap_or(1);

                let started = std::time::Instant::now();
                let mut ok_cnt = 0usize;
                let mut last_src = String::new();
                for _ in 0..iters {
                    match run_fetch(&prog, &endpoints, cache) {
                        Ok(out) => {
                            ok_cnt += 1;
                            last_src = out.source_used;
                        }
                        Err(e) => {
                            eprintln!("FETCH_ERR: {}", e);
                        }
                    }
                }
                let total_us = started.elapsed().as_micros();
                println!(
                    "TRIA_FETCH ok={}/{} total_us={} avg_us={} last_source={}",
                    ok_cnt,
                    iters,
                    total_us,
                    total_us / (iters.max(1) as u128),
                    last_src
                );
            }
            Mode::Sync => {
                let src_dir = Path::new(args.get(3).map(|s| s.as_str()).unwrap_or("./src_sync"));
                let dst_dir = Path::new(args.get(4).map(|s| s.as_str()).unwrap_or("./dst_sync"));
                let out = run_sync(&prog, src_dir, dst_dir).unwrap_or_else(|e| {
                    eprintln!("SYNC_ERR: {}", e);
                    process::exit(1);
                });
                println!(
                    "TRIA_SYNC files={} updated={} chunks_tx={}/{} bytes_tx={} bytes_skipped={} blocked={} elapsed_us={}",
                    out.files_scanned,
                    out.files_updated,
                    out.chunks_transferred,
                    out.chunks_total,
                    out.bytes_transferred,
                    out.bytes_skipped,
                    out.blocked_by_invariants,
                    out.elapsed_us
                );
            }
            Mode::AppBoard => {
                let ops: usize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(100_000);
                let out = run_app_board(&prog, ops);
                println!(
                    "TRIA_APP ops={} active={} rejected={} elapsed_us={}",
                    out.ops_executed, out.active_items, out.rejected_by_invariants, out.elapsed_us
                );
            }
        }
    }
}
