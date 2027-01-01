//! tria CLI v0.2.1 — Підтримує:
//! • Нелінійні графи `space "..." { ... }` (`check`, `run`, `peer-demo`) — без тихого успіху при заблокованих вузлах.
//! • Польові ворклоади `field ... { ... }` (`check`, `run` для `fetch`, `sync`, `app_board` у бенчмарках).

use std::env;
use std::fs;
use std::path::Path;
use std::process;

use tria::crypto3d::Crypto3DContext;
use tria::engine::{execute_graph, sign_route_label};
use tria::fabric::PeerFabric;
use tria::lang::{parse_tria, Mode};
use tria::parser::parse_graph;
use tria::runtime::{run_app_board, run_fetch, run_sync};

fn is_field_program(src: &str) -> bool {
    src.lines()
        .map(|l| l.split("//").next().unwrap_or("").trim())
        .find(|l| !l.is_empty())
        .map(|l| l.starts_with("field "))
        .unwrap_or(false)
}

fn run_field_cli(cmd: &str, src: &str, args: &[String]) {
    let prog = parse_tria(src).unwrap_or_else(|e| {
        eprintln!("Помилка синтаксису TRIA (field): {}", e);
        process::exit(1);
    });
    if cmd == "check" {
        println!("OK field={} mode={:?}", prog.name, prog.mode);
        return;
    }
    if cmd != "run" {
        eprintln!("Для `field`-програми підтримуються `check` та `run`");
        process::exit(1);
    }
    match prog.mode {
        Mode::Fetch => {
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
                    Err(e) => eprintln!("FETCH_ERR: {}", e),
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

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 {
        eprintln!("Використання:");
        eprintln!("  tria check     <file.tria>");
        eprintln!("  tria run       <file.tria> [args...]");
        eprintln!("  tria peer-demo <file.tria>");
        eprintln!("  tria daemon    <file.tria> <bind_ip:port> [peer_ip:port]");
        eprintln!("  tria sign      <space> <label>   (ключ із TRIA_TRUST_KEY)");
        process::exit(1);
    }

    let cmd = args[1].as_str();

    if cmd == "sign" {
        if args.len() < 4 {
            eprintln!("Використання: TRIA_TRUST_KEY=... tria sign <space> <label>");
            process::exit(1);
        }
        let key = env::var("TRIA_TRUST_KEY").unwrap_or_else(|_| {
            eprintln!("Помилка: задайте змінну середовища TRIA_TRUST_KEY");
            process::exit(1);
        });
        let sig = sign_route_label(key.as_bytes(), &args[2], &args[3]);
        println!("sig=\"{}\"", sig);
        return;
    }

    let file = &args[2];
    let src = fs::read_to_string(file).unwrap_or_else(|e| {
        eprintln!("Помилка читання '{}': {}", file, e);
        process::exit(1);
    });

    if is_field_program(&src) {
        run_field_cli(cmd, &src, &args);
        return;
    }

    let graph = parse_graph(&src).unwrap_or_else(|e| {
        eprintln!("Помилка TRIA: {}", e);
        process::exit(1);
    });

    match cmd {
        "check" => {
            println!(
                "✅ TRIA v0.3 OK (DAG verified) | space=\"{}\" | nodes={} | edges={} | 3D-slot={}ms",
                graph.space_name,
                graph.nodes.len(),
                graph.edges.len(),
                graph.crypto.slot_ms
            );
        }
        "run" => {
            let report = execute_graph(&graph, None).unwrap_or_else(|e| {
                eprintln!("Помилка виконання: {}", e);
                process::exit(1);
            });
            println!(
                "▶ TRIA RUN space=\"{}\" (кроків={}, порядок активації: {})",
                graph.space_name,
                report.steps_executed,
                report.activation_order.join(" → ")
            );
            for line in &report.prints {
                println!("  {}", line);
            }
            if !report.unexecuted_nodes.is_empty() {
                eprintln!(
                    "⚠️  PARTIAL_EXECUTION: невиконані вузли (заблоковано Gate/Select/Peer): {:?}",
                    report.unexecuted_nodes
                );
                process::exit(2);
            }
        }
        "daemon" => {
            let bind_addr = args.get(3).map(|s| s.as_str()).unwrap_or("0.0.0.0:19400");
            let peers: Vec<std::net::SocketAddr> = args
                .get(4)
                .map(|s| {
                    s.split(',')
                        .filter_map(|p| p.trim().parse().ok())
                        .collect()
                })
                .unwrap_or_default();
            let secret = env::var("TRIA_TRUST_KEY").unwrap_or_else(|_| {
                eprintln!("Помилка: задайте змінну середовища TRIA_TRUST_KEY для запуску демона");
                process::exit(1);
            });
            let ctx = Crypto3DContext::new(
                &secret,
                &graph.space_name,
                bind_addr,
                graph.crypto.slot_ms,
                graph.crypto.max_drift_slots,
            );
            let mut fab = PeerFabric::bind(bind_addr, peers, ctx).unwrap_or_else(|e| {
                eprintln!("Помилка старту UDP-демона: {}", e);
                process::exit(1);
            });
            println!(
                "▶ TRIA DAEMON v0.3.1 активний на {} | space=\"{}\" | сусіди={:?}",
                fab.local_addr, graph.space_name, fab.peers
            );
            // Одноразовий початковий запуск графу (якщо є сусіди для peer_emit)
            if !fab.peers.is_empty() {
                if let Ok(rep) = execute_graph(&graph, Some(&mut fab)) {
                    println!("  [INIT] кроків={}, відправлено пакетів={}", rep.steps_executed, rep.peer_emits);
                }
            }
            // Подієвий прийом без нескінченного спаму peer_emit
            loop {
                match fab.recv_from_peer() {
                    Ok(Some((from, w_ms, plain))) => {
                        println!(
                            "  [RECV {} @ {}ms] {}",
                            from,
                            w_ms,
                            String::from_utf8_lossy(&plain)
                        );
                    }
                    Ok(None) => {}
                    Err(e) => eprintln!("  [REJECT] {}", e),
                }
            }
        }
        "peer-demo" => {
            let c_b = Crypto3DContext::new(
                "ukraine-mesh-master-2027",
                &graph.space_name,
                "device-B",
                graph.crypto.slot_ms,
                graph.crypto.max_drift_slots,
            );
            let mut fab_b = PeerFabric::bind("127.0.0.1:0", vec![], c_b).unwrap();

            let c_a = Crypto3DContext::new(
                "ukraine-mesh-master-2027",
                &graph.space_name,
                "device-A",
                graph.crypto.slot_ms,
                graph.crypto.max_drift_slots,
            );
            let mut fab_a = PeerFabric::bind("127.0.0.1:0", vec![fab_b.local_addr], c_a).unwrap();

            println!(
                "▶ PEER-DEMO (Реальні UDP-сокети + 3D-крипто TR3D + Анти-дублікат)\n  Device A: {} ──► Device B: {}",
                fab_a.local_addr, fab_b.local_addr
            );

            let rep_a = execute_graph(&graph, Some(&mut fab_a)).unwrap();
            println!(
                "  [Device A] кроків={}, відправлено 3D-пакетів={}, порядок: {}",
                rep_a.steps_executed,
                rep_a.peer_emits,
                rep_a.activation_order.join(" → ")
            );

            let rep_b = execute_graph(&graph, Some(&mut fab_b)).unwrap();
            println!(
                "  [Device B] кроків={}, прийнято 3D-пакетів={}, порядок: {}",
                rep_b.steps_executed,
                rep_b.peer_recvs,
                rep_b.activation_order.join(" → ")
            );
            for line in &rep_b.prints {
                println!("  ✅ [Device B ВИВІД] {}", line);
            }
        }
        _ => {
            eprintln!("Невідома команда '{}'", cmd);
            process::exit(1);
        }
    }
}
