//! Подвійний крипто-захист TRIA v0.2:
//! 1. Багатовимірна 3D-прив'язка (Dimensional Lock):
//!    • Dim X = space_id + sender_id
//!    • Dim Y = node_id_hash + payload_hash
//!    • Dim Z = slot_id (точний мілісекундний слот) + written_ms
//! 2. Класична криптографія зверху:
//!    • Унікальний ефемерний ключ на кожен пакет: K = HMAC(master, X || Y || Z || nonce)
//!    • Encrypt-then-MAC (SHA-256 CTR + HMAC-SHA256 по всьому 3D-заголовку як AAD)
//!    • Реальне затирання ефемерних ключів у RAM (`write_volatile` + `compiler_fence`).

use std::ptr;
use std::sync::atomic::{compiler_fence, Ordering};

use crate::sha256::sha256;

pub fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut k_block = [0u8; 64];
    if key.len() > 64 {
        let kh = sha256(key);
        k_block[..32].copy_from_slice(&kh);
    } else {
        k_block[..key.len()].copy_from_slice(key);
    }

    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= k_block[i];
        opad[i] ^= k_block[i];
    }

    let mut inner = Vec::with_capacity(64 + data.len());
    inner.extend_from_slice(&ipad);
    inner.extend_from_slice(data);
    let inner_hash = sha256(&inner);

    let mut outer = Vec::with_capacity(64 + 32);
    outer.extend_from_slice(&opad);
    outer.extend_from_slice(&inner_hash);
    sha256(&outer)
}

pub type PacketReplayId = ([u8; 8], u64, u64, u64);
pub type OpenedPacket = (PacketReplayId, u64, Vec<u8>);

/// Порівняння байтів за сталий час (захист від timing side-channel при перевірці MAC/підписів).
#[inline]
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn wipe_bytes(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        unsafe { ptr::write_volatile(b, 0u8) };
    }
    compiler_fence(Ordering::SeqCst);
}

fn xor_keystream(key: &[u8; 32], nonce: u64, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut counter: u32 = 0;
    let mut off = 0;
    while off < data.len() {
        let mut block = [0u8; 44];
        block[..32].copy_from_slice(key);
        block[32..40].copy_from_slice(&nonce.to_be_bytes());
        block[40..44].copy_from_slice(&counter.to_be_bytes());
        let ks = sha256(&block);
        let take = (data.len() - off).min(32);
        for i in 0..take {
            out.push(data[off + i] ^ ks[i]);
        }
        off += take;
        counter = counter.wrapping_add(1);
    }
    out
}

#[derive(Clone, Debug)]
pub struct Crypto3DContext {
    pub master_secret: [u8; 32],
    pub space_id: [u8; 32],
    pub sender_id: [u8; 8],
    pub slot_ms: u64,
    pub max_drift_slots: u64,
}

impl Crypto3DContext {
    pub fn new(passphrase: &str, space: &str, sender: &str, slot_ms: u64, max_drift_slots: u64) -> Self {
        let s = sha256(sender.as_bytes());
        let mut sender_id = [0u8; 8];
        sender_id.copy_from_slice(&s[..8]);
        Self {
            master_secret: sha256(passphrase.as_bytes()),
            space_id: sha256(space.as_bytes()),
            sender_id,
            slot_ms: slot_ms.max(100),
            max_drift_slots,
        }
    }

    pub fn slot_for(&self, now_ms: u64) -> u64 {
        now_ms / self.slot_ms
    }

    fn derive_3d_key(
        &self,
        sender_id: &[u8; 8],
        node_hash: &[u8; 16],
        slot_id: u64,
        written_ms: u64,
        nonce: u64,
    ) -> [u8; 32] {
        let mut dim = Vec::with_capacity(32 + 8 + 16 + 24);
        dim.extend_from_slice(&self.space_id);      // Dim X: Space
        dim.extend_from_slice(sender_id);           // Dim X: Sender
        dim.extend_from_slice(node_hash);           // Dim Y: Graph Node Identity
        dim.extend_from_slice(&slot_id.to_be_bytes());    // Dim Z: Time Slot
        dim.extend_from_slice(&written_ms.to_be_bytes()); // Dim Z: Exact Millisecond
        dim.extend_from_slice(&nonce.to_be_bytes());      // Per-packet uniqueness
        hmac_sha256(&self.master_secret, &dim)
    }

    /// Запаковує дані в бінарний 3D-криптоконверт для передачі між пристроями (UDP / Wi-Fi / QR / PLC).
    pub fn seal_packet(&self, node_name: &str, written_ms: u64, nonce: u64, plaintext: &[u8]) -> Vec<u8> {
        let slot_id = self.slot_for(written_ms);
        let nh_full = sha256(node_name.as_bytes());
        let mut node_hash = [0u8; 16];
        node_hash.copy_from_slice(&nh_full[..16]);

        let mut key = self.derive_3d_key(&self.sender_id, &node_hash, slot_id, written_ms, nonce);

        // Заголовок AAD (88 байт): magic(4) + space(32) + sender(8) + node(16) + slot(8) + ms(8) + nonce(8) + len(4)
        let mut header = Vec::with_capacity(88);
        header.extend_from_slice(b"TR3D");
        header.extend_from_slice(&self.space_id);
        header.extend_from_slice(&self.sender_id);
        header.extend_from_slice(&node_hash);
        header.extend_from_slice(&slot_id.to_be_bytes());
        header.extend_from_slice(&written_ms.to_be_bytes());
        header.extend_from_slice(&nonce.to_be_bytes());
        header.extend_from_slice(&(plaintext.len() as u32).to_be_bytes());

        let ciphertext = xor_keystream(&key, nonce, plaintext);
        let mut mac_in = Vec::with_capacity(header.len() + ciphertext.len());
        mac_in.extend_from_slice(&header);
        mac_in.extend_from_slice(&ciphertext);
        let mac = hmac_sha256(&key, &mac_in);

        // Затираємо ефемерний ключ у RAM одразу після використання
        wipe_bytes(&mut key);

        let mut packet = Vec::with_capacity(header.len() + ciphertext.len() + 32);
        packet.extend_from_slice(&header);
        packet.extend_from_slice(&ciphertext);
        packet.extend_from_slice(&mac);
        packet
    }

    /// Перевіряє всі 3 виміри + мілісекундний слот + HMAC-AAD і розшифровує пакет.
    pub fn open_packet(&self, packet: &[u8], now_ms: u64) -> Result<(u64, Vec<u8>), &'static str> {
        let (_, written_ms, plain) = self.open_packet_with_id(packet, now_ms)?;
        Ok((written_ms, plain))
    }

    /// Те саме, але також повертає унікальний `([u8; 8], u64, u64, u64)` = `(sender_id, slot_id, written_ms, nonce)`
    /// для дедуплікації повторних UDP-пакетів у межах дозволеного вікна.
    pub fn open_packet_with_id(
        &self,
        packet: &[u8],
        now_ms: u64,
    ) -> Result<OpenedPacket, &'static str> {
        if packet.len() < 88 + 32 || &packet[0..4] != b"TR3D" {
            return Err("INVALID_PACKET: некоректний заголовок TR3D");
        }
        let header = &packet[0..88];
        let space_id = &header[4..36];
        if !ct_eq(space_id, &self.space_id) {
            return Err("DIM_X_REJECT: чужий простір (space_id)");
        }
        let mut sender_id = [0u8; 8];
        sender_id.copy_from_slice(&header[36..44]);
        let mut node_hash = [0u8; 16];
        node_hash.copy_from_slice(&header[44..60]);
        let slot_id = u64::from_be_bytes(header[60..68].try_into().unwrap());
        let written_ms = u64::from_be_bytes(header[68..76].try_into().unwrap());
        let nonce = u64::from_be_bytes(header[76..84].try_into().unwrap());
        let payload_len = u32::from_be_bytes(header[84..88].try_into().unwrap()) as usize;

        if packet.len() != 88 + payload_len + 32 {
            return Err("LEN_REJECT: довжина пакета не збігається із заголовком");
        }

        let current_slot = self.slot_for(now_ms);
        if slot_id.abs_diff(current_slot) > self.max_drift_slots {
            return Err("DIM_Z_REJECT: мілісекундний часовий слот прострочений");
        }
        if self.slot_for(written_ms) != slot_id {
            return Err("DIM_Z_REJECT: підміна written_ms відносно slot_id");
        }

        let ciphertext = &packet[88..88 + payload_len];
        let mac = &packet[88 + payload_len..88 + payload_len + 32];

        let mut key = self.derive_3d_key(&sender_id, &node_hash, slot_id, written_ms, nonce);
        let mut mac_in = Vec::with_capacity(header.len() + ciphertext.len());
        mac_in.extend_from_slice(header);
        mac_in.extend_from_slice(ciphertext);
        let expected_mac = hmac_sha256(&key, &mac_in);

        if !ct_eq(&expected_mac, mac) {
            wipe_bytes(&mut key);
            return Err("CRYPTO_MAC_REJECT: підробка байтів або чужий ключ");
        }

        let plain = xor_keystream(&key, nonce, ciphertext);
        wipe_bytes(&mut key);
        Ok(((sender_id, slot_id, written_ms, nonce), written_ms, plain))
    }
}
