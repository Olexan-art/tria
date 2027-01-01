//! Короткий пакет синхронізації: 16 байтів службових даних + значення.
//! name(2) clock(4) sender(2) value(..) tag(8 = урізаний HMAC-SHA256).
//! Пакет ПІДПИСАНИЙ, але НЕ зашифрований: вміст видно всім, підробити без ключа не можна.
use crate::quant::{QuantBlock4, QuantBlock8};
use crate::sha256::sha256;
use crate::value::Value;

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

fn put(mut n: u64, o: &mut Vec<u8>) {
    while n > 127 {
        o.push(n as u8 | 128);
        n >>= 7;
    }
    o.push(n as u8);
}
fn take<'a>(r: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    if r.len() < n {
        return None;
    }
    let (a, b) = r.split_at(n);
    *r = b;
    Some(a)
}
fn get(r: &mut &[u8]) -> Option<u64> {
    let mut n = 0u64;
    for s in 0..10 {
        let b = take(r, 1)?[0];
        n |= ((b & 127) as u64) << (s * 7);
        if b < 128 {
            return Some(n);
        }
    }
    None
}

pub fn enc(v: &Value, o: &mut Vec<u8>, depth: usize) -> Result<(), String> {
    if depth > 16 {
        return Err("завелика вкладеність для передачі".into());
    }
    match v {
        Value::Nil => o.push(0),
        Value::Bool(b) => o.push(1 + *b as u8),
        Value::Int(n) => {
            o.push(3);
            put(((n << 1) ^ (n >> 63)) as u64, o);
        }
        Value::Float(f) => {
            o.push(4);
            o.extend_from_slice(&f.to_be_bytes());
        }
        Value::Str(s) => {
            o.push(5);
            put(s.len() as u64, o);
            o.extend_from_slice(s.as_bytes());
        }
        Value::Quant(b) => {
            o.push(6);
            put(b.len() as u64, o);
            o.extend_from_slice(b);
        }
        Value::List(l) => {
            o.push(7);
            put(l.len() as u64, o);
            for x in l {
                enc(x, o, depth + 1)?;
            }
        }
        Value::Maybe(l) => {
            o.push(8);
            put(l.len() as u64, o);
            for (x, p) in l {
                enc(x, o, depth + 1)?;
                o.extend_from_slice(&(*p as f32).to_be_bytes());
            }
        }
    }
    Ok(())
}

pub fn dec(r: &mut &[u8], depth: usize) -> Option<Value> {
    if depth > 16 {
        return None;
    }
    Some(match take(r, 1)?[0] {
        0 => Value::Nil,
        1 => Value::Bool(false),
        2 => Value::Bool(true),
        3 => {
            let n = get(r)?;
            Value::Int((n >> 1) as i64 ^ -((n & 1) as i64))
        }
        4 => Value::Float(f64::from_be_bytes(take(r, 8)?.try_into().ok()?)),
        5 => {
            let n = get(r)? as usize;
            Value::Str(String::from_utf8(take(r, n)?.to_vec()).ok()?)
        }
        6 => {
            let n = get(r)? as usize;
            let b = take(r, n)?.to_vec();
            if QuantBlock8::from_bytes(&b).is_err() && QuantBlock4::from_bytes(&b).is_err() {
                return None;
            }
            Value::Quant(b)
        }
        7 => {
            let mut l = Vec::new();
            for _ in 0..get(r)? {
                l.push(dec(r, depth + 1)?);
            }
            Value::List(l)
        }
        8 => {
            let mut l = Vec::new();
            for _ in 0..get(r)? {
                let v = dec(r, depth + 1)?;
                l.push((v, f32::from_be_bytes(take(r, 4)?.try_into().ok()?) as f64));
            }
            Value::maybe(l).ok()?
        }
        _ => return None,
    })
}
