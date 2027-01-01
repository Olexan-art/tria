//! Компактний двійковий запис значень (для size() і передачі).
use crate::quant::{QuantBlock4, QuantBlock8};
use crate::quantum::Reg;
use crate::value::Value;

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
        Value::Bytes(b) => {
            o.push(11);
            put(b.len() as u64, o);
            o.extend_from_slice(b);
        }
        Value::List(l) => {
            o.push(7);
            put(l.len() as u64, o);
            for x in l.iter() {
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
        Value::Map(m) => {
            o.push(10);
            put(m.len() as u64, o);
            for (k, v) in m.iter() {
                put(k.len() as u64, o);
                o.extend_from_slice(k.as_bytes());
                enc(v, o, depth + 1)?;
            }
        }
        Value::Qubits(r) => {
            o.push(9);
            o.push(r.qubits() as u8);
            for (re, im) in r.amps() {
                o.extend_from_slice(&re.to_be_bytes());
                o.extend_from_slice(&im.to_be_bytes());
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
            Value::list(l)
        }
        8 => {
            let mut l = Vec::new();
            for _ in 0..get(r)? {
                let v = dec(r, depth + 1)?;
                l.push((v, f32::from_be_bytes(take(r, 4)?.try_into().ok()?) as f64));
            }
            Value::maybe(l).ok()?
        }
        9 => {
            let n = take(r, 1)?[0] as u32;
            // Довжина перевіряється до виділення пам'яті
            let b = take(r, 16usize.checked_mul(1usize.checked_shl(n)?)?)?;
            let f = |b: &[u8]| Some(f64::from_be_bytes(b.try_into().ok()?));
            let amp = b.chunks(16).map(|c| Some((f(&c[..8])?, f(&c[8..])?))).collect::<Option<Vec<_>>>()?;
            Value::Qubits(Reg::from_amps(amp)?.into())
        }
        10 => {
            let mut m = Vec::new();
            for _ in 0..get(r)? {
                let n = get(r)? as usize;
                let k = String::from_utf8(take(r, n)?.to_vec()).ok()?;
                m.push((k, dec(r, depth + 1)?));
            }
            Value::map(m)
        }
        11 => {
            let n = get(r)? as usize;
            crate::bytes::of(take(r, n)?.to_vec())
        }
        _ => return None,
    })
}
