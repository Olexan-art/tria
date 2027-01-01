//! tria CLI v0.2 — Мінімальна нелінійна мова з вбудованим 3D-крипто зв'язком між пристроями.
//! Команди:
//!   tria check     <file.tria>  — перевірка графу нелінійної програми
//!   tria run       <file.tria>  — локальне нелінійне виконання графу
//!   tria peer-demo <file.tria>  — живий тест 2 пристроїв по реальних UDP-сокетах у 3D-крипто

use std::env;
use std::fs;
use std::process;

use tria::crypto3d::Crypto3DContext;
use tria::engine::execute_graph;
use tria::fabric::PeerFabric;
use tria::parser::parse_graph;

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 {
        eprintln!("Використання:");
        eprintln!("  tria check     <file.tria>");
        eprintln!("  tria run       <file.tria>");
        eprintln!("  tria peer-demo <file.tria>");
        process::exit(1);
    }

    let cmd = args[1].as_str();
    let file = &args[2];
    let src = fs::read_to_string(file).unwrap_or_else(|e| {
        eprintln!("Помилка читання '{}': {}", file, e);
        process::exit(1);
    });
    let graph = parse_graph(&src).unwrap_or_else(|e| {
        eprintln!("Помилка TRIA: {}", e);
        process::exit(1);
    });

    match cmd {
        "check" => {
            println!(
                "✅ TRIA v0.2 OK | space=\"{}\" | nodes={} | edges={} | 3D-slot={}ms",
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
                "▶ PEER-DEMO (Реальні UDP-сокети + 3D-крипто TR3D)\n  Device A: {} ──► Device B: {}",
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
