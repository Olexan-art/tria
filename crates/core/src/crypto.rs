//! Криптографічні дії за стандартами: HMAC-SHA-256 (RFC 2104), X25519 (RFC 7748), ChaCha20-Poly1305 (RFC 8439).
//! Жодних таблиць і розгалужень, що залежать від секретів. Код перевірено векторами RFC, але не незалежним аудитом.
use crate::sha256::sha256;

pub fn hmac256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        k[..32].copy_from_slice(&sha256(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let pass = |pad: u8, rest: &[u8]| {
        let mut all: Vec<u8> = k.iter().map(|b| b ^ pad).collect();
        all.extend_from_slice(rest);
        sha256(&all)
    };
    pass(0x5c, &pass(0x36, data))
}

// ---------- X25519: числа за модулем 2^255 - 19 у п'яти частинах по 51 біту ----------
type Fe = [u64; 5];
const M51: u64 = (1 << 51) - 1;

fn load(b: &[u8; 32]) -> Fe {
    let w = |i: usize| u64::from_le_bytes(b[i..i + 8].try_into().unwrap());
    [w(0) & M51, w(6) >> 3 & M51, w(12) >> 6 & M51, w(19) >> 1 & M51, w(24) >> 12 & M51]
}
fn carry(mut t: [u128; 5]) -> Fe {
    let mut r = [0u64; 5];
    for i in 0..4 {
        t[i + 1] += t[i] >> 51;
        r[i] = t[i] as u64 & M51;
    }
    r[4] = t[4] as u64 & M51;
    r[0] += (t[4] >> 51) as u64 * 19;
    r[1] += r[0] >> 51;
    r[0] &= M51;
    r
}
fn mul(a: &Fe, b: &Fe) -> Fe {
    let m = |x: u64, y: u64| x as u128 * y as u128;
    let n = [0, b[1] * 19, b[2] * 19, b[3] * 19, b[4] * 19];
    carry([
        m(a[0], b[0]) + m(a[1], n[4]) + m(a[2], n[3]) + m(a[3], n[2]) + m(a[4], n[1]),
        m(a[0], b[1]) + m(a[1], b[0]) + m(a[2], n[4]) + m(a[3], n[3]) + m(a[4], n[2]),
        m(a[0], b[2]) + m(a[1], b[1]) + m(a[2], b[0]) + m(a[3], n[4]) + m(a[4], n[3]),
        m(a[0], b[3]) + m(a[1], b[2]) + m(a[2], b[1]) + m(a[3], b[0]) + m(a[4], n[4]),
        m(a[0], b[4]) + m(a[1], b[3]) + m(a[2], b[2]) + m(a[3], b[1]) + m(a[4], b[0]),
    ])
}
fn add(a: &Fe, b: &Fe) -> Fe {
    std::array::from_fn(|i| a[i] + b[i])
}
/// a - b + 2p, щоб жодна частина не стала від'ємною.
fn sub(a: &Fe, b: &Fe) -> Fe {
    std::array::from_fn(|i| a[i] + if i == 0 { 0xF_FFFF_FFFF_FFDA } else { 0xF_FFFF_FFFF_FFFE } - b[i])
}
fn store(a: &Fe) -> [u8; 32] {
    let mut t = carry(a.map(|x| x as u128));
    t = carry(t.map(|x| x as u128));
    // Віднімаємо p, якщо число не менше за нього
    let mut q = (t[0] + 19) >> 51;
    for x in &t[1..] {
        q = (x + q) >> 51;
    }
    t[0] += 19 * q;
    for i in 0..4 {
        t[i + 1] += t[i] >> 51;
        t[i] &= M51;
    }
    t[4] &= M51;
    let w = [t[0] | t[1] << 51, t[1] >> 13 | t[2] << 38, t[2] >> 26 | t[3] << 25, t[3] >> 39 | t[4] << 12];
    let mut out = [0; 32];
    out.chunks_mut(8).zip(w).for_each(|(o, w)| o.copy_from_slice(&w.to_le_bytes()));
    out
}
fn swap(on: u64, a: &mut Fe, b: &mut Fe) {
    let mask = on.wrapping_neg();
    for i in 0..5 {
        let t = mask & (a[i] ^ b[i]);
        a[i] ^= t;
        b[i] ^= t;
    }
}
/// z^(p-2) = 1/z
fn invert(z: &Fe) -> Fe {
    let times = |mut x: Fe, n: u32| {
        for _ in 0..n {
            x = mul(&x, &x);
        }
        x
    };
    let z2 = times(*z, 1);
    let z9 = mul(z, &times(z2, 2));
    let z11 = mul(&z2, &z9);
    let a5 = mul(&z9, &times(z11, 1));
    let a10 = mul(&times(a5, 5), &a5);
    let a20 = mul(&times(a10, 10), &a10);
    let a40 = mul(&times(a20, 20), &a20);
    let a50 = mul(&times(a40, 10), &a10);
    let a100 = mul(&times(a50, 50), &a50);
    let a200 = mul(&times(a100, 100), &a100);
    let a250 = mul(&times(a200, 50), &a50);
    mul(&times(a250, 5), &z11)
}

pub fn x25519(secret: &[u8; 32], public: &[u8; 32]) -> [u8; 32] {
    let mut k = *secret;
    k[0] &= 248;
    k[31] = k[31] & 127 | 64;
    let x1 = load(public);
    let (mut x2, mut z2, mut x3, mut z3) = ([1, 0, 0, 0, 0], [0; 5], x1, [1, 0, 0, 0, 0]);
    let mut last = 0;
    for t in (0..255).rev() {
        let bit = (k[t / 8] >> (t % 8) & 1) as u64;
        swap(last ^ bit, &mut x2, &mut x3);
        swap(last ^ bit, &mut z2, &mut z3);
        last = bit;
        let (a, b, c, d) = (add(&x2, &z2), sub(&x2, &z2), add(&x3, &z3), sub(&x3, &z3));
        let (aa, bb, da, cb) = (mul(&a, &a), mul(&b, &b), mul(&d, &a), mul(&c, &b));
        let (e, s, m) = (sub(&aa, &bb), add(&da, &cb), sub(&da, &cb));
        x3 = mul(&s, &s);
        z3 = mul(&x1, &mul(&m, &m));
        x2 = mul(&aa, &bb);
        z2 = mul(&e, &add(&aa, &mul(&e, &[121_665, 0, 0, 0, 0])));
    }
    swap(last, &mut x2, &mut x3);
    swap(last, &mut z2, &mut z3);
    store(&mul(&x2, &invert(&z2)))
}

// ---------- ChaCha20-Poly1305 ----------
/// Скільки блоків рахується разом: компілятор кладе їх у векторні регістри.
const W: usize = 8;

fn blocks(key: &[u8; 32], nonce: &[u8; 12], from: u32) -> [[u32; W]; 16] {
    let w = |b: &[u8], i: usize| u32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap());
    let start: [[u32; W]; 16] = std::array::from_fn(|i| match i {
        0..4 => [[0x61707865, 0x3320646e, 0x79622d32, 0x6b206574][i]; W],
        4..12 => [w(key, i - 4); W],
        12 => std::array::from_fn(|k| from.wrapping_add(k as u32)),
        _ => [w(nonce, i - 13); W],
    });
    let mut s = start;
    let mut quarter = |a: usize, b: usize, c: usize, d: usize| {
        for (x, y, z, turn) in [(a, b, d, 16), (c, d, b, 12), (a, b, d, 8), (c, d, b, 7)] {
            for k in 0..W {
                s[x][k] = s[x][k].wrapping_add(s[y][k]);
                s[z][k] = (s[z][k] ^ s[x][k]).rotate_left(turn);
            }
        }
    };
    for _ in 0..10 {
        quarter(0, 4, 8, 12);
        quarter(1, 5, 9, 13);
        quarter(2, 6, 10, 14);
        quarter(3, 7, 11, 15);
        quarter(0, 5, 10, 15);
        quarter(1, 6, 11, 12);
        quarter(2, 7, 8, 13);
        quarter(3, 4, 9, 14);
    }
    for (s, start) in s.iter_mut().zip(&start) {
        for k in 0..W {
            s[k] = s[k].wrapping_add(start[k]);
        }
    }
    s
}
fn chacha(key: &[u8; 32], nonce: &[u8; 12], data: &mut [u8]) {
    for (n, part) in data.chunks_mut(64 * W).enumerate() {
        let s = blocks(key, nonce, 1 + (n * W) as u32);
        for (k, block) in part.chunks_mut(64).enumerate() {
            let pad: [u8; 64] = std::array::from_fn(|i| (s[i / 4][k] >> (i % 4 * 8)) as u8);
            block.iter_mut().zip(pad).for_each(|(b, p)| *b ^= p);
        }
    }
}
/// Число за модулем 2^130 - 5 у п'яти частинах по 26 бітів.
fn poly1305(key: &[u8; 32], parts: [&[u8]; 3]) -> [u8; 16] {
    let w = |b: &[u8], i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap()) as u64;
    const M: u64 = (1 << 26) - 1;
    let r = [w(key, 0) & 0x3ffffff, w(key, 3) >> 2 & 0x3ffff03, w(key, 6) >> 4 & 0x3ffc0ff, w(key, 9) >> 6 & 0x3f03fff, w(key, 12) >> 8 & 0x00fffff];
    let mut h = [0u64; 5];
    // Кожна частина доповнюється нулями до 16 байтів
    for block in parts.iter().flat_map(|p| p.chunks(16)) {
        let mut b = [0u8; 16];
        b[..block.len()].copy_from_slice(block);
        h[0] += w(&b, 0) & M;
        h[1] += w(&b, 3) >> 2 & M;
        h[2] += w(&b, 6) >> 4 & M;
        h[3] += w(&b, 9) >> 6 & M;
        h[4] += w(&b, 12) >> 8 | 1 << 24;
        let mut d: [u64; 5] = std::array::from_fn(|i| (0..5).map(|j| h[j] * if j <= i { r[i - j] } else { 5 * r[5 + i - j] }).sum());
        for i in 0..4 {
            d[i + 1] += d[i] >> 26;
            h[i] = d[i] & M;
        }
        h[4] = d[4] & M;
        h[0] += (d[4] >> 26) * 5;
        h[1] += h[0] >> 26;
        h[0] &= M;
    }
    for i in [1, 2, 3, 4, 0, 1] {
        let c = h[i] >> 26;
        h[i] &= M;
        h[(i + 1) % 5] += if i == 4 { c * 5 } else { c };
    }
    // h або h - p, без розгалуження
    let mut g = h;
    g[0] += 5;
    for i in 0..4 {
        g[i + 1] += g[i] >> 26;
        g[i] &= M;
    }
    let mask = (g[4] >> 26).wrapping_neg();
    g[4] &= M;
    for i in 0..5 {
        h[i] = h[i] & !mask | g[i] & mask;
    }
    let low = h[0] as u128 | (h[1] as u128) << 26 | (h[2] as u128) << 52 | (h[3] as u128) << 78 | (h[4] as u128) << 104;
    low.wrapping_add(u128::from_le_bytes(key[16..].try_into().unwrap())).to_le_bytes()
}
fn tag(key: &[u8; 32], nonce: &[u8; 12], ad: &[u8], sealed: &[u8]) -> [u8; 16] {
    let s = blocks(key, nonce, 0);
    let one: [u8; 32] = std::array::from_fn(|i| (s[i / 4][0] >> (i % 4 * 8)) as u8);
    let mut lens = [0; 16];
    lens[..8].copy_from_slice(&(ad.len() as u64).to_le_bytes());
    lens[8..].copy_from_slice(&(sealed.len() as u64).to_le_bytes());
    poly1305(&one, [ad, sealed, &lens])
}
/// Найдовше повідомлення з одним nonce: далі лічильник блоків пішов би по колу.
pub const MAX_SEAL: usize = 1 << 37;

/// Шифр і 16 байтів позначки справжності.
pub fn seal(key: &[u8; 32], nonce: &[u8; 12], ad: &[u8], plain: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(plain.len() + 16);
    out.extend_from_slice(plain);
    chacha(key, nonce, &mut out);
    let t = tag(key, nonce, ad, &out);
    out.extend_from_slice(&t);
    out
}
/// None: дані змінено або ключ не той.
pub fn open(key: &[u8; 32], nonce: &[u8; 12], ad: &[u8], sealed: &[u8]) -> Option<Vec<u8>> {
    let (data, t) = sealed.split_at(sealed.len().checked_sub(16)?);
    let diff = tag(key, nonce, ad, data).iter().zip(t).fold(0, |d, (a, b)| d | (a ^ b));
    if std::hint::black_box(diff) != 0 {
        return None;
    }
    let mut out = data.to_vec();
    chacha(key, nonce, &mut out);
    Some(out)
}
