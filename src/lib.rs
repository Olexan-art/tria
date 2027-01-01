pub mod crypto3d;
pub mod engine;
pub mod fabric;
pub mod fast_math;
pub mod ir;
pub mod lang;
pub mod parser;
pub mod quant;
pub mod runtime;
pub mod sha256;

#[cfg(test)]
mod tests {
    use super::crypto3d::Crypto3DContext;
    use super::engine::execute_graph;
    use super::fabric::PeerFabric;
    use super::parser::parse_graph;

    #[test]
    fn test_nonlinear_declaration_order_independence() {
        let src = std::fs::read_to_string("examples/nonlinear_hello.tria").unwrap();
        let g = parse_graph(&src).unwrap();
        let rep = execute_graph(&g, None).unwrap();
        assert_eq!(rep.prints.len(), 1);
        assert!(rep.prints[0].contains("Київ-Центр"));
        assert!(rep.prints[0].contains("Генератор OK"));
        // Out оголошений першим у файлі, але виконався останнім!
        assert_eq!(rep.activation_order.last().unwrap(), "Out");
    }

    #[test]
    fn test_field_select_verifies_real_crypto_sig_and_rejects_bool_signed() {
        use super::engine::sign_route_label;

        // Булеве signed=true тепер заборонено на рівні парсера
        let legacy = r#"space "x" { node R : route("A", signed=true, latency=1, battery=1) }"#;
        assert!(parse_graph(legacy).is_err());

        let key = "test-trust-key-v3";
        std::env::set_var("TRIA_TRUST_KEY", key);
        let sig_neighbor = sign_route_label(key.as_bytes(), "ukraine.routing", "Сусідський Wi-Fi Шлюз");
        let sig_cache = sign_route_label(key.as_bytes(), "ukraine.routing", "Локальний Кеш (45 хв)");

        let src = format!(
            r#"
space "ukraine.routing" {{
  node Out       : print()
  node Pick      : select(w_latency=10, w_battery=6)
  node Rogue     : route("Фейковий вузол 1мс", sig="deadbeef000000000000000000000000", latency=1, battery=1)
  node Neighbor  : route("Сусідський Wi-Fi Шлюз", sig="{}", latency=45, battery=20)
  node LocalCopy : route("Локальний Кеш (45 хв)", sig="{}", latency=80, battery=5)
  Rogue -> Pick
  Neighbor -> Pick
  LocalCopy -> Pick
  Pick -> Out
}}
"#,
            sig_neighbor, sig_cache
        );
        let g = parse_graph(&src).unwrap();
        let rep = execute_graph(&g, None).unwrap();
        assert_eq!(rep.prints.len(), 1);
        assert!(rep.prints[0].contains("Сусідський Wi-Fi Шлюз"));
        assert!(!rep.prints[0].contains("Фейковий"));
    }

    #[test]
    fn test_3d_crypto_rejects_slot_tamper_and_bit_flip() {
        let ctx = Crypto3DContext::new("master-secret", "ukraine.mesh", "dev-1", 2_000, 1);
        let t0 = 1_767_282_000_000;
        let pkt = ctx.seal_packet("NetOut", t0, 42, b"Secret 3D payload");

        // 1. Валідний пакет відкривається у межах слота
        let (w_ms, plain) = ctx.open_packet(&pkt, t0 + 500).unwrap();
        assert_eq!(w_ms, t0);
        assert_eq!(plain, b"Secret 3D payload");

        // 2. Прострочений час (+10 сек) відкидається Dim Z
        assert!(ctx.open_packet(&pkt, t0 + 10_000).is_err());

        // 3. Підміна 1 біта в шифротексті відкидається HMAC-AAD
        let mut flipped = pkt.clone();
        flipped[90] ^= 0x01;
        assert!(ctx.open_packet(&flipped, t0 + 500).is_err());

        // 4. Чужий простір (Dim X) відкидається
        let other_space = Crypto3DContext::new("master-secret", "other.space", "dev-1", 2_000, 1);
        assert!(other_space.open_packet(&pkt, t0 + 500).is_err());
    }

    #[test]
    fn test_live_udp_peer_mesh_sync() {
        let src = std::fs::read_to_string("examples/peer_mesh_alert.tria").unwrap();
        let g = parse_graph(&src).unwrap();

        let c_b = Crypto3DContext::new("test-pass", &g.space_name, "node-B", 2_000, 1);
        let mut fab_b = PeerFabric::bind("127.0.0.1:0", vec![], c_b).unwrap();

        let c_a = Crypto3DContext::new("test-pass", &g.space_name, "node-A", 2_000, 1);
        let mut fab_a = PeerFabric::bind("127.0.0.1:0", vec![fab_b.local_addr], c_a).unwrap();

        let rep_a = execute_graph(&g, Some(&mut fab_a)).unwrap();
        assert_eq!(rep_a.peer_emits, 1);

        let rep_b = execute_graph(&g, Some(&mut fab_b)).unwrap();
        assert_eq!(rep_b.peer_recvs, 1);
        assert_eq!(rep_b.prints.len(), 1);
        assert!(rep_b.prints[0].contains("Хрещатику 24"));
    }

    #[test]
    fn test_cycle_rejected_at_parse_time() {
        let cyclic = r#"
space "bad.cycle" {
  node A : add()
  node B : add()
  A -> B
  B -> A
}
"#;
        let err = parse_graph(cyclic).unwrap_err();
        assert!(err.contains("CYCLE_DETECTED"));
    }

    #[test]
    fn test_gate_drop_reports_unexecuted_nodes_and_select_is_fail_closed() {
        let blocked = r#"
space "partial.test" {
  node Empty  : const("")
  node Gate   : gate(non_empty=true, max_age_ms=5000)
  node Target : print()
  Empty -> Gate -> Target
}
"#;
        let g = parse_graph(blocked).unwrap();
        let rep = execute_graph(&g, None).unwrap();
        assert!(rep.unexecuted_nodes.contains(&"Target".to_string()));

        // Сигнал без route_meta у select має бути відхилений (fail-closed)
        let untrusted = r#"
space "failclosed.test" {
  node Plain : const("Непідписаний текст")
  node Pick  : select(w_latency=10, w_battery=5)
  node Out   : print()
  Plain -> Pick -> Out
}
"#;
        let g2 = parse_graph(untrusted).unwrap();
        let rep2 = execute_graph(&g2, None).unwrap();
        assert!(rep2.prints.is_empty());
        assert!(rep2.unexecuted_nodes.contains(&"Out".to_string()));
    }

    #[test]
    fn test_udp_replay_duplicate_rejected_within_slot() {
        let c_b = Crypto3DContext::new("dup-pass", "ukraine.dup", "node-B", 2_000, 1);
        let mut fab_b = PeerFabric::bind("127.0.0.1:0", vec![], c_b).unwrap();

        let c_a = Crypto3DContext::new("dup-pass", "ukraine.dup", "node-A", 2_000, 1);
        let fab_a = PeerFabric::bind("127.0.0.1:0", vec![fab_b.local_addr], c_a.clone()).unwrap();

        let ts = super::fabric::now_ms();
        let pkt = c_a.seal_packet("NetOut", ts, 777, b"OnceOnlyAction");

        // Шлемо ТОЙ САМИЙ валідний пакет двічі у межах одного часового слота
        fab_a.socket.send_to(&pkt, fab_b.local_addr).unwrap();
        fab_a.socket.send_to(&pkt, fab_b.local_addr).unwrap();

        // Перший раз приймається успішно
        let first = fab_b.recv_from_peer().unwrap().unwrap();
        assert_eq!(first.2, b"OnceOnlyAction");

        // Другий раз той самий пакет відхиляється як REPLAY_DUPLICATE!
        let second = fab_b.recv_from_peer().unwrap_err();
        assert!(second.contains("REPLAY_DUPLICATE"));
    }

    #[test]
    fn test_fast_math_hash_and_gf256() {
        use super::fast_math::{dot_u64, fast_hash64, Gf256};

        assert_eq!(fast_hash64(b"ukraine-tria-chunk-4096"), fast_hash64(b"ukraine-tria-chunk-4096"));
        assert_ne!(fast_hash64(b"ukraine-tria-chunk-4096"), fast_hash64(b"ukraine-tria-chunk-4097"));
        assert_eq!(dot_u64(&[10, 6, 8], &[35, 20, 0]), 470);

        let gf = Gf256::new();
        let src = [0x12u8, 0x34, 0x56, 0x78];
        let mut buf = [0u8; 4];
        gf.mul_add_slice(&mut buf, &src, 0x53);
        assert_ne!(buf, [0u8; 4]);
        // У GF(256) повторне XOR-додавання того самого терму повертає 0
        gf.mul_add_slice(&mut buf, &src, 0x53);
        assert_eq!(buf, [0u8; 4]);
    }

    #[test]
    fn test_url_with_double_slash_and_empty_file_sync_and_ct_eq() {
        use super::crypto3d::ct_eq;
        use super::lang::parse_tria;
        use super::runtime::run_sync;

        // 1. // всередині лапок (URL) не має обрізатися як коментар
        let url_prog = r#"
space "url.test" {
  node U : const("https://ukraine.ua/status") // коментар після рядка
  node P : print()
  U -> P
}
"#;
        let g = parse_graph(url_prog).unwrap();
        let rep = execute_graph(&g, None).unwrap();
        assert_eq!(rep.prints, vec!["[P] https://ukraine.ua/status"]);

        // 2. Constant-time порівняння
        assert!(ct_eq(b"abcdef", b"abcdef"));
        assert!(!ct_eq(b"abcdef", b"abcdeg"));
        assert!(!ct_eq(b"abc", b"abcd"));

        // 3. Порожній 0-байтний файл має створюватися в dst_dir під час sync
        let base = std::env::temp_dir().join("tria_empty_sync_test");
        let src = base.join("src");
        let dst = base.join("dst");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("empty.txt"), b"").unwrap();

        let sync_prog = parse_tria(
            r#"
field S {
  attractor {
    mode sync
  }
  invariants {
    chunk_bytes 1024
  }
  potentials {
    weight_latency 1
  }
}
"#,
        )
        .unwrap();
        let res = run_sync(&sync_prog, &src, &dst).unwrap();
        assert_eq!(res.files_updated, 1);
        assert!(dst.join("empty.txt").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_quantization_edge_cases_and_qpotentials() {
        use super::quant::{QPotentials, QRouteProfile, QuantBlock4, QuantBlock8};

        // 1. NaN / Inf відхиляються явно
        assert!(QuantBlock8::encode(&[1.0, f32::NAN]).is_err());
        assert!(QuantBlock4::encode(&[f32::INFINITY]).is_err());

        // 2. Порожній вектор і константний вектор (min == max) без ділення на 0
        assert!(QuantBlock8::encode(&[]).unwrap().decode().is_empty());
        let c8 = QuantBlock8::encode(&[42.0, 42.0, 42.0]).unwrap();
        assert_eq!(c8.decode(), vec![42.0, 42.0, 42.0]);

        // 3. Екстремальний діапазон [-3e38, +3e38] не дає Inf/NaN
        let ext = QuantBlock8::encode(&[-3.0e38, 0.0, 3.0e38]).unwrap();
        let ext_dec = ext.decode();
        assert!(ext_dec.iter().all(|v| v.is_finite()));

        // 4. Q4 непарна довжина (7 елементів -> 4 байти, назад рівно 7 елементів!)
        let vals = [10.0, 12.0, 15.0, 18.0, 20.0, 22.0, 25.0];
        let q4 = QuantBlock4::encode(&vals).unwrap();
        assert_eq!(q4.packed.len(), 4);
        let wire = q4.to_bytes();
        let restored = QuantBlock4::from_bytes(&wire).unwrap();
        assert_eq!(restored.decode().len(), 7);

        // 5. Битий / обрізаний пакет TQ8/TQ4 відхиляється до виділення пам'яті
        let mut bad = wire.clone();
        bad[12..16].copy_from_slice(&999_999u32.to_be_bytes());
        assert!(QuantBlock4::from_bytes(&bad).is_err());

        // 6. Квантовані Потенціали: насичення при u64::MAX без overflow і 3-байтовий профіль
        let max_prof = QRouteProfile::from_raw(u64::MAX, u64::MAX, u64::MAX);
        assert_eq!(max_prof.to_wire(), [255, 255, 255]);
        let qpot = QPotentials::new(255, 255, 255);
        assert_eq!(qpot.energy(max_prof), 3 * 255 * 255);
    }

    #[test]
    fn test_tria_quant_graph_execution() {
        use super::engine::sign_route_label;

        let key = "demo-trust-key";
        std::env::set_var("TRIA_TRUST_KEY", key);
        let sig = sign_route_label(key.as_bytes(), "ukraine.quant", "Сусідський Wi-Fi Шлюз");
        let src = format!(
            r#"
space "ukraine.quant" {{
  node Telemetry : const("12.5, 18.0, 22.4, 19.8, 15.1, 11.9, 25.0")
  node PackedQ4  : quant4()
  node Digest    : hash()
  node OutHash   : print()

  node Rogue     : route("Фейковий вузол 1мс", sig="deadbeef", latency=1, battery=1)
  node Gateway   : route("Сусідський Wi-Fi Шлюз", sig="{}", latency=45, battery=20)
  node QPick     : qselect(w_latency=10, w_battery=6)
  node OutRoute  : print()

  Telemetry -> PackedQ4 -> Digest -> OutHash
  Rogue -> QPick
  Gateway -> QPick
  QPick -> OutRoute
}}
"#,
            sig
        );
        let g = parse_graph(&src).unwrap();
        let rep = execute_graph(&g, None).unwrap();
        assert!(rep.unexecuted_nodes.is_empty());
        assert_eq!(rep.prints.len(), 2);
        assert!(rep.prints.iter().any(|p| p.contains("sha256:")));
        assert!(rep.prints.iter().any(|p| p.contains("q_energy=") && p.contains("wire3B=")));
    }
}
