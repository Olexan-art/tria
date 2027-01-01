pub mod crypto3d;
pub mod engine;
pub mod fabric;
pub mod ir;
pub mod lang;
pub mod parser;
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
    fn test_field_select_rejects_unsigned_without_if() {
        let src = std::fs::read_to_string("examples/resilient_route.tria").unwrap();
        let g = parse_graph(&src).unwrap();
        let rep = execute_graph(&g, None).unwrap();
        assert_eq!(rep.prints.len(), 1);
        // Непідписаний Rogue (1ms) відхилений, обрано Сусідський Wi-Fi Шлюз (energy=570 < 830)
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
}
