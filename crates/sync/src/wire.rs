//! Короткий пакет синхронізації: 16 байтів службових даних + значення.
//! name(2) clock(4) sender(2) value(..) tag(8 = урізаний HMAC-SHA256).
//! Пакет ПІДПИСАНИЙ, але НЕ зашифрований: вміст видно всім, підробити без ключа не можна.
use crate::sha256::sha256;
use tria_core::codec::{dec, enc};
use tria_core::value::Value;

pub fn hmac(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        k[..32].copy_from_slice(&sha256(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut inner: Vec<u8> = k.iter().map(|b| b ^ 0x36).collect();
    inner.extend_from_slice(data);
    let mut outer: Vec<u8> = k.iter().map(|b| b ^ 0x5c).collect();
    outer.extend_from_slice(&sha256(&inner));
    sha256(&outer)
}

pub fn id16(s: &str) -> u16 {
    let h = sha256(s.as_bytes());
    u16::from_be_bytes([h[0], h[1]])
}

#[derive(Clone, Debug, PartialEq)]
pub struct Packet {
    pub name: u16,
    pub clock: u32,
    pub sender: u16,
    pub value: Value,
}

fn tag(key: &[u8], body: &[u8]) -> [u8; 8] {
    let mut m = b"TRIA5".to_vec();
    m.extend_from_slice(body);
    hmac(key, &m)[..8].try_into().unwrap()
}

pub fn seal(p: &Packet, key: &[u8]) -> Result<Vec<u8>, String> {
    let mut b = Vec::new();
    b.extend_from_slice(&p.name.to_be_bytes());
    b.extend_from_slice(&p.clock.to_be_bytes());
    b.extend_from_slice(&p.sender.to_be_bytes());
    enc(&p.value, &mut b, 0)?;
    let t = tag(key, &b);
    b.extend_from_slice(&t);
    Ok(b)
}

/// None = не наш або пошкоджений пакет; такий просто ігнорується.
pub fn open(b: &[u8], key: &[u8]) -> Option<Packet> {
    if b.len() < 17 {
        return None;
    }
    let (body, t) = b.split_at(b.len() - 8);
    let good = tag(key, body);
    if good.iter().zip(t).fold(0, |a, (x, y)| a | (x ^ y)) != 0 {
        return None;
    }
    let mut r = &body[8..];
    let value = dec(&mut r, 0)?;
    if !r.is_empty() {
        return None;
    }
    Some(Packet {
        name: u16::from_be_bytes([b[0], b[1]]),
        clock: u32::from_be_bytes(b[2..6].try_into().ok()?),
        sender: u16::from_be_bytes([b[6], b[7]]),
        value,
    })
}
