//! Байти й побітові дії: з них будують формати файлів, протоколи та контрольні суми.
use crate::crypto;
use crate::sha256::sha256;
use crate::value::Value;
use std::sync::Arc;

type R<T> = Result<T, String>;

/// Побітові дії над двома цілими. Числа беруться як 64 біти; `rotl32` працює з нижніми 32.
pub const BIT_OPS: &[&str] = &["band", "bor", "bxor", "shl", "shr", "rotl32"];
pub const FNS: &[&str] = &[
    "bytes", "utf8", "utf8_lossy", "hex", "unhex", "find", "read_int", "int_bytes", "read_f64", "f64_bytes", "sha256", "hmac256",
    "x25519", "x25519_public", "seal", "open",
];

pub fn bit_op(n: &str, a: i64, b: i64) -> Option<i64> {
    let k = || u32::try_from(b).ok().filter(|k| *k < 64);
    Some(match n {
        "band" => a & b,
        "bor" => a | b,
        "bxor" => a ^ b,
        "shl" => a << k()?,
        // Згори заходять нулі
        "shr" => (a as u64 >> k()?) as i64,
        "rotl32" => (a as u32).rotate_left(k()?) as i64,
        _ => return None,
    })
}

pub fn of(v: Vec<u8>) -> Value {
    Value::Bytes(Arc::new(v))
}
/// Число від 0 до 255.
pub fn byte(v: &Value) -> R<u8> {
    match v {
        Value::Int(n) => u8::try_from(*n).map_err(|_| format!("байт має бути від 0 до 255, а не {}", n)),
        v => Err(format!("байт має бути числом, а не {}", v.type_name())),
    }
}
fn fixed<const N: usize>(b: &[u8], what: &str) -> R<[u8; N]> {
    b.try_into().map_err(|_| format!("{}: потрібно {} байтів, а не {}", what, N, b.len()))
}
fn window(b: &[u8], at: i64, n: i64) -> R<&[u8]> {
    let part = usize::try_from(at).ok().zip(usize::try_from(n).ok()).and_then(|(a, n)| b.get(a..a.checked_add(n)?));
    part.ok_or_else(|| format!("немає {} байтів від {} (довжина {})", n, at, b.len()))
}
fn find(b: &[u8], p: &[u8], from: i64) -> i64 {
    let Some(rest) = usize::try_from(from).ok().and_then(|f| b.get(f..)) else { return -1 };
    let Some((first, tail)) = p.split_first() else { return from };
    let mut at = 0;
    while let Some(k) = rest[at..].iter().position(|x| x == first) {
        at += k + 1;
        if rest[at..].starts_with(tail) {
            return from + at as i64 - 1;
        }
    }
    -1
}

/// None: такої функції тут немає.
pub fn call(n: &str, a: &[Value]) -> Option<R<Value>> {
    if !FNS.contains(&n) && !BIT_OPS.contains(&n) {
        return None;
    }
    Some(run(n, a))
}
fn run(n: &str, a: &[Value]) -> R<Value> {
    use Value::*;
    Ok(match (n, a) {
        (_, [Int(x), Int(y)]) if BIT_OPS.contains(&n) => {
            Int(bit_op(n, *x, *y).ok_or_else(|| format!("{}(): зсув має бути від 0 до 63", n))?)
        }
        ("bytes", [v @ Bytes(_)]) => v.clone(),
        ("bytes", [Str(s)]) => of(s.as_bytes().to_vec()),
        ("bytes", [List(l)]) => of(l.iter().map(byte).collect::<R<_>>()?),
        ("bytes", [Int(n)]) => match usize::try_from(*n) {
            Ok(n) if n <= 1 << 30 => of(vec![0; n]),
            _ => return Err("bytes(): довжина від 0 до 2^30".into()),
        },
        ("utf8", [Bytes(b)]) => std::str::from_utf8(b).map_or(Nil, |s| Str(s.into())),
        ("utf8_lossy", [Bytes(b)]) => Str(String::from_utf8_lossy(b).into_owned()),
        ("hex", [Bytes(b)]) => Str(b.iter().map(|x| format!("{:02x}", x)).collect()),
        ("unhex", [Str(s)]) => {
            let d: Option<Vec<u8>> = s.chars().map(|c| c.to_digit(16).map(|d| d as u8)).collect();
            let d = d.filter(|d| d.len() % 2 == 0).ok_or("unhex(): потрібна парна кількість шістнадцяткових цифр")?;
            of(d.chunks(2).map(|p| p[0] << 4 | p[1]).collect())
        }
        ("find", [b, p]) => run("find", &[b.clone(), p.clone(), Int(0)])?,
        ("find", [Bytes(b), Bytes(p), Int(from)]) => Int(find(b, p, *from)),
        ("find", [Bytes(b), Str(p), Int(from)]) => Int(find(b, p.as_bytes(), *from)),
        ("find", [Str(s), Str(p), Int(from)]) => {
            // Для тексту рахуємо символи, а не байти
            let start = usize::try_from(*from).ok().and_then(|f| s.char_indices().map(|x| x.0).chain([s.len()]).nth(f));
            let hit = start.and_then(|at| s[at..].find(p.as_str()).map(|k| &s[at..at + k]));
            Int(hit.map_or(-1, |skipped| from + skipped.chars().count() as i64))
        }
        // Цілі без знака, молодший байт перший
        ("read_int", [Bytes(b), Int(at), Int(n)]) if (1..=8).contains(n) => {
            let v = window(b, *at, *n)?.iter().rev().fold(0u64, |v, x| v << 8 | *x as u64);
            Int(v as i64)
        }
        ("int_bytes", [Int(v), Int(n)]) if (1..=8).contains(n) => of(v.to_le_bytes()[..*n as usize].to_vec()),
        ("read_f64", [Bytes(b), Int(at)]) => Float(f64::from_le_bytes(fixed(window(b, *at, 8)?, n)?)),
        ("f64_bytes", [v]) => of(v.num()?.to_le_bytes().to_vec()),
        ("sha256", [Bytes(b)]) => of(sha256(b).to_vec()),
        ("hmac256", [Bytes(k), Bytes(b)]) => of(crypto::hmac256(k, b).to_vec()),
        ("x25519_public", [Bytes(s)]) => {
            let mut base = [0; 32];
            base[0] = 9;
            of(crypto::x25519(&fixed(s, "секретний ключ")?, &base).to_vec())
        }
        ("x25519", [Bytes(s), Bytes(p)]) => {
            let k = crypto::x25519(&fixed(s, "секретний ключ")?, &fixed(p, "відкритий ключ")?);
            if k.iter().fold(0, |x, b| x | b) == 0 {
                return Err("x25519(): небезпечний відкритий ключ".into());
            }
            of(k.to_vec())
        }
        ("seal", [Bytes(k), Bytes(nonce), Bytes(ad), Bytes(b)]) if b.len() < crypto::MAX_SEAL => {
            of(crypto::seal(&fixed(k, "ключ")?, &fixed(nonce, "nonce")?, ad, b))
        }
        ("open", [Bytes(k), Bytes(nonce), Bytes(ad), Bytes(b)]) => {
            crypto::open(&fixed(k, "ключ")?, &fixed(nonce, "nonce")?, ad, b).map_or(Nil, of)
        }
        _ => return Err(format!("{}(): не ті аргументи", n)),
    })
}
