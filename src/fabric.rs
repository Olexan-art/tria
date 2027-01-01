//! Вбудований Peer Fabric (автоматичний зв'язок між пристроями по реальних UDP-сокетах
//! поверх 3D-криптографічного конверта `TR3D` + обмежений replay/dedup кеш).

use std::collections::{HashSet, VecDeque};
use std::io::ErrorKind;
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::crypto3d::{Crypto3DContext, PacketReplayId};

pub type PeerMessage = (SocketAddr, u64, Vec<u8>);

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::from_secs(0))
        .as_millis() as u64
}

pub struct PeerFabric {
    pub socket: UdpSocket,
    pub local_addr: SocketAddr,
    pub peers: Vec<SocketAddr>,
    pub crypto: Crypto3DContext,
    nonce_seq: u64,
    seen_set: HashSet<PacketReplayId>,
    seen_order: VecDeque<PacketReplayId>,
    max_seen: usize,
}

impl PeerFabric {
    pub fn bind(bind_addr: &str, peers: Vec<SocketAddr>, crypto: Crypto3DContext) -> Result<Self, String> {
        let socket = UdpSocket::bind(bind_addr).map_err(|e| format!("UDP bind '{}': {}", bind_addr, e))?;
        socket
            .set_read_timeout(Some(Duration::from_millis(250)))
            .map_err(|e| format!("set_read_timeout: {}", e))?;
        let local_addr = socket.local_addr().map_err(|e| e.to_string())?;
        Ok(Self {
            socket,
            local_addr,
            peers,
            crypto,
            nonce_seq: 1,
            seen_set: HashSet::new(),
            seen_order: VecDeque::new(),
            max_seen: 1024,
        })
    }

    /// Автоматично пакує дані у 3D-криптоконверт і розсилає всім відомим сусідам по UDP.
    pub fn emit_to_peers(&mut self, node_name: &str, payload: &[u8]) -> Result<usize, String> {
        let ts = now_ms();
        let nonce = self.nonce_seq;
        self.nonce_seq = self.nonce_seq.wrapping_add(1);
        let packet = self.crypto.seal_packet(node_name, ts, nonce, payload);

        let mut sent = 0usize;
        for peer in &self.peers {
            if self.socket.send_to(&packet, peer).is_ok() {
                sent += 1;
            }
        }
        Ok(sent)
    }

    /// Приймає 3D-криптопакет від сусіда, перевіряє 3 виміри + слот + HMAC + АНТИ-ДУБЛІКАТ.
    pub fn recv_from_peer(&mut self) -> Result<Option<PeerMessage>, &'static str> {
        let mut buf = [0u8; 8192];
        match self.socket.recv_from(&mut buf) {
            Ok((n, from)) => {
                let (replay_id, written_ms, plain) =
                    self.crypto.open_packet_with_id(&buf[..n], now_ms())?;
                if self.seen_set.contains(&replay_id) {
                    return Err("REPLAY_DUPLICATE: повторний пакет у межах часового слота");
                }
                if self.seen_order.len() >= self.max_seen {
                    if let Some(oldest) = self.seen_order.pop_front() {
                        self.seen_set.remove(&oldest);
                    }
                }
                self.seen_set.insert(replay_id);
                self.seen_order.push_back(replay_id);
                Ok(Some((from, written_ms, plain)))
            }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => Ok(None),
            Err(_) => Err("UDP_IO_ERROR: помилка читання UDP-сокета"),
        }
    }
}
