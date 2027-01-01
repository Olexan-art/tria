//! Швидка алгоритмічна математика для TRIA (нуль зовнішніх залежностей):
//! 1. `fast_hash64` — 4-смуговий розгорнутий 64-бітний ARX/мультиплікативний хеш (стиль xxHash/WyHash)
//!    для надшвидкого порівняння чанків у `sync` (~кілька ГБ/с на CPU).
//! 2. `dot_u64` — розгорнутий векторний скалярний добуток для обчислення енергії Потенціалів.
//! 3. `Gf256` — таблична арифметика поля Галуа GF(2^8) (база для RLNC / Reed-Solomon / RaptorQ).

const P1: u64 = 0x9E37_79B1_85EB_CA87;
const P2: u64 = 0xC2B2_AE3D_27D4_EB4F;
const P3: u64 = 0x1656_67B1_9E37_79F9;
const P4: u64 = 0x85EB_CA77_C2B2_AE63;
const P5: u64 = 0x27D4_EB2F_1656_67C5;

#[inline(always)]
fn round(acc: u64, input: u64) -> u64 {
    acc.wrapping_add(input.wrapping_mul(P2))
        .rotate_left(31)
        .wrapping_mul(P1)
}

/// Надшвидкий 4-смуговий 64-бітний некриптографічний хеш (для дельта-порівняння чанків та індексації).
/// Для криптографічного захисту використовується `crypto3d::hmac_sha256` / `sha256`.
#[inline]
pub fn fast_hash64(data: &[u8]) -> u64 {
    let len = data.len();
    let mut h64: u64;

    if len >= 32 {
        let mut v1 = P1.wrapping_add(P2);
        let mut v2 = P2;
        let mut v3 = 0u64;
        let mut v4 = 0u64.wrapping_sub(P1);

        let (chunks, rem) = data.as_chunks::<32>();
        for c in chunks {
            let k1 = u64::from_le_bytes(c[0..8].try_into().unwrap());
            let k2 = u64::from_le_bytes(c[8..16].try_into().unwrap());
            let k3 = u64::from_le_bytes(c[16..24].try_into().unwrap());
            let k4 = u64::from_le_bytes(c[24..32].try_into().unwrap());
            v1 = round(v1, k1);
            v2 = round(v2, k2);
            v3 = round(v3, k3);
            v4 = round(v4, k4);
        }

        h64 = v1
            .rotate_left(1)
            .wrapping_add(v2.rotate_left(7))
            .wrapping_add(v3.rotate_left(12))
            .wrapping_add(v4.rotate_left(18));

        for &v in &[v1, v2, v3, v4] {
            h64 ^= round(0, v);
            h64 = h64.wrapping_mul(P1).wrapping_add(P4);
        }

        h64 = h64.wrapping_add(len as u64);
        h64 = finalize_tail(h64, rem);
    } else {
        h64 = P5.wrapping_add(len as u64);
        h64 = finalize_tail(h64, data);
    }

    h64 ^= h64 >> 33;
    h64 = h64.wrapping_mul(P2);
    h64 ^= h64 >> 29;
    h64 = h64.wrapping_mul(P3);
    h64 ^ (h64 >> 32)
}

#[inline(always)]
fn finalize_tail(mut h64: u64, mut rem: &[u8]) -> u64 {
    while rem.len() >= 8 {
        let k1 = round(0, u64::from_le_bytes(rem[0..8].try_into().unwrap()));
        h64 ^= k1;
        h64 = h64.rotate_left(27).wrapping_mul(P1).wrapping_add(P4);
        rem = &rem[8..];
    }
    for &b in rem {
        h64 ^= (b as u64).wrapping_mul(P5);
        h64 = h64.rotate_left(11).wrapping_mul(P1);
    }
    h64
}

/// Швидкий векторний скалярний добуток (для обчислення енергії Потенціалів `Σ w_i * x_i`).
#[inline]
pub fn dot_u64(weights: &[u64], values: &[u64]) -> u64 {
    let n = weights.len().min(values.len());
    let mut acc = 0u64;
    for i in 0..n {
        acc = acc.saturating_add(weights[i].saturating_mul(values[i]));
    }
    acc
}

/// Поле Галуа GF(2^8) з поліномом `x^8 + x^4 + x^3 + x^2 + 1` (0x11D) — основа для RLNC та Reed-Solomon.
pub struct Gf256 {
    exp: [u8; 512],
    log: [u8; 256],
}

impl Default for Gf256 {
    fn default() -> Self {
        Self::new()
    }
}

impl Gf256 {
    pub fn new() -> Self {
        let mut exp = [0u8; 512];
        let mut log = [0u8; 256];
        let mut x: u16 = 1;
        for (i, slot) in exp.iter_mut().enumerate().take(255) {
            *slot = x as u8;
            log[x as usize] = i as u8;
            x <<= 1;
            if x & 0x100 != 0 {
                x ^= 0x11D;
            }
        }
        for i in 255..512 {
            exp[i] = exp[i - 255];
        }
        Self { exp, log }
    }

    #[inline(always)]
    pub fn mul(&self, a: u8, b: u8) -> u8 {
        if a == 0 || b == 0 {
            return 0;
        }
        let idx = (self.log[a as usize] as usize) + (self.log[b as usize] as usize);
        self.exp[idx]
    }

    /// Лінійна комбінація буфера `dst[i] ^= coeff * src[i]` у GF(256) (ядро RLNC-крапель).
    pub fn mul_add_slice(&self, dst: &mut [u8], src: &[u8], coeff: u8) {
        if coeff == 0 {
            return;
        }
        let n = dst.len().min(src.len());
        if coeff == 1 {
            for i in 0..n {
                dst[i] ^= src[i];
            }
            return;
        }
        let log_c = self.log[coeff as usize] as usize;
        for i in 0..n {
            let s = src[i];
            if s != 0 {
                dst[i] ^= self.exp[self.log[s as usize] as usize + log_c];
            }
        }
    }
}
