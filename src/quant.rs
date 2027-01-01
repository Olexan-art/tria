//! Квантування даних (Q8 / Q4) та Потенціалів (QPotentials) для TRIA v0.4.
//! • `QuantBlock8`: стиснення `f32` -> `u8` (4x менше трафіку) із захистом від `NaN`/`Inf` та `min == max`.
//! • `QuantBlock4`: пакування 2 значень `u4` в 1 байт (8x менше трафіку — критично для LoRa/FM/QR),
//!   точне збереження непарної довжини.
//! • `QRouteProfile` / `QPotentials`: 3-байтовий квантований профіль маршруту (`[u8; 3]`) і
//!   100% детермінована цілочисельна оцінка енергії без переповнення (`max = 3 * 255 * 255 = 195_075`).

pub const MAX_QUANT_LEN: usize = 65_536;

/// Санітизація вхідного `f32`: `NaN` відхиляємо явно, `±Inf` теж відхиляємо, щоб не ламати шкалу.
fn validate_finite(values: &[f32]) -> Result<(), &'static str> {
    if values.len() > MAX_QUANT_LEN {
        return Err("QUANT_QUOTA: перевищено максимальну довжину вектора");
    }
    for &v in values {
        if !v.is_finite() {
            return Err("QUANT_NAN_INF: вектор містить NaN або нескінченність");
        }
    }
    Ok(())
}

/// 8-бітне афінне квантування (`f32` -> `u8`, 4x стиснення).
#[derive(Clone, Debug, PartialEq)]
pub struct QuantBlock8 {
    pub min_val: f32,
    pub max_val: f32,
    pub data: Vec<u8>,
}

impl QuantBlock8 {
    pub fn encode(values: &[f32]) -> Result<Self, &'static str> {
        validate_finite(values)?;
        if values.is_empty() {
            return Ok(Self {
                min_val: 0.0,
                max_val: 0.0,
                data: Vec::new(),
            });
        }

        let mut min_val = f32::INFINITY;
        let mut max_val = f32::NEG_INFINITY;
        for &v in values {
            if v < min_val {
                min_val = v;
            }
            if v > max_val {
                max_val = v;
            }
        }

        let span = (max_val as f64) - (min_val as f64);
        let mut data = Vec::with_capacity(values.len());
        if span == 0.0 {
            data.resize(values.len(), 0);
        } else {
            let inv = 255.0 / span;
            for &v in values {
                let q = (((v as f64) - (min_val as f64)) * inv)
                    .round()
                    .clamp(0.0, 255.0) as u8;
                data.push(q);
            }
        }

        Ok(Self {
            min_val,
            max_val,
            data,
        })
    }

    pub fn decode(&self) -> Vec<f32> {
        if self.data.is_empty() {
            return Vec::new();
        }
        let span = (self.max_val as f64) - (self.min_val as f64);
        if span == 0.0 {
            return vec![self.min_val; self.data.len()];
        }
        let scale = span / 255.0;
        self.data
            .iter()
            .map(|&q| ((self.min_val as f64) + (q as f64) * scale) as f32)
            .collect()
    }

    /// Компактний бінарний формат `TQ8` (16 байт заголовок + `N` байт).
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(16 + self.data.len());
        out.extend_from_slice(b"TQ8\x01");
        out.extend_from_slice(&self.min_val.to_be_bytes());
        out.extend_from_slice(&self.max_val.to_be_bytes());
        out.extend_from_slice(&(self.data.len() as u32).to_be_bytes());
        out.extend_from_slice(&self.data);
        out
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, &'static str> {
        if bytes.len() < 16 || &bytes[0..4] != b"TQ8\x01" {
            return Err("TQ8_INVALID: некоректний заголовок");
        }
        let min_val = f32::from_be_bytes(bytes[4..8].try_into().unwrap());
        let max_val = f32::from_be_bytes(bytes[8..12].try_into().unwrap());
        if !min_val.is_finite() || !max_val.is_finite() || max_val < min_val {
            return Err("TQ8_BAD_RANGE: некоректні межі шкали");
        }
        let len = u32::from_be_bytes(bytes[12..16].try_into().unwrap()) as usize;
        if len > MAX_QUANT_LEN {
            return Err("TQ8_QUOTA: перевищено ліміт довжини");
        }
        if bytes.len() != 16 + len {
            return Err("TQ8_LEN_MISMATCH: довжина буфера не відповідає заголовку");
        }
        Ok(Self {
            min_val,
            max_val,
            data: bytes[16..].to_vec(),
        })
    }
}

/// 4-бітне квантування (`f32` -> 2 значення `u4` в 1 байті, 8x стиснення).
#[derive(Clone, Debug, PartialEq)]
pub struct QuantBlock4 {
    pub min_val: f32,
    pub max_val: f32,
    pub len: usize,
    pub packed: Vec<u8>,
}

impl QuantBlock4 {
    pub fn encode(values: &[f32]) -> Result<Self, &'static str> {
        validate_finite(values)?;
        if values.is_empty() {
            return Ok(Self {
                min_val: 0.0,
                max_val: 0.0,
                len: 0,
                packed: Vec::new(),
            });
        }

        let mut min_val = f32::INFINITY;
        let mut max_val = f32::NEG_INFINITY;
        for &v in values {
            if v < min_val {
                min_val = v;
            }
            if v > max_val {
                max_val = v;
            }
        }

        let span = (max_val as f64) - (min_val as f64);
        let packed_len = values.len().div_ceil(2);
        let mut packed = vec![0u8; packed_len];

        if span > 0.0 {
            let inv = 15.0 / span;
            for (i, &v) in values.iter().enumerate() {
                let q = (((v as f64) - (min_val as f64)) * inv)
                    .round()
                    .clamp(0.0, 15.0) as u8;
                if i % 2 == 0 {
                    packed[i / 2] |= q << 4;
                } else {
                    packed[i / 2] |= q & 0x0F;
                }
            }
        }

        Ok(Self {
            min_val,
            max_val,
            len: values.len(),
            packed,
        })
    }

    pub fn decode(&self) -> Vec<f32> {
        if self.len == 0 {
            return Vec::new();
        }
        let span = (self.max_val as f64) - (self.min_val as f64);
        if span == 0.0 {
            return vec![self.min_val; self.len];
        }
        let scale = span / 15.0;
        let mut out = Vec::with_capacity(self.len);
        for i in 0..self.len {
            let byte = self.packed[i / 2];
            let q = if i % 2 == 0 { byte >> 4 } else { byte & 0x0F };
            out.push(((self.min_val as f64) + (q as f64) * scale) as f32);
        }
        out
    }

    /// Компактний бінарний формат `TQ4` (16 байт заголовок + `ceil(N/2)` байт).
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(16 + self.packed.len());
        out.extend_from_slice(b"TQ4\x01");
        out.extend_from_slice(&self.min_val.to_be_bytes());
        out.extend_from_slice(&self.max_val.to_be_bytes());
        out.extend_from_slice(&(self.len as u32).to_be_bytes());
        out.extend_from_slice(&self.packed);
        out
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, &'static str> {
        if bytes.len() < 16 || &bytes[0..4] != b"TQ4\x01" {
            return Err("TQ4_INVALID: некоректний заголовок");
        }
        let min_val = f32::from_be_bytes(bytes[4..8].try_into().unwrap());
        let max_val = f32::from_be_bytes(bytes[8..12].try_into().unwrap());
        if !min_val.is_finite() || !max_val.is_finite() || max_val < min_val {
            return Err("TQ4_BAD_RANGE: некоректні межі шкали");
        }
        let len = u32::from_be_bytes(bytes[12..16].try_into().unwrap()) as usize;
        if len > MAX_QUANT_LEN {
            return Err("TQ4_QUOTA: перевищено ліміт довжини");
        }
        let expected_packed = len.div_ceil(2);
        if bytes.len() != 16 + expected_packed {
            return Err("TQ4_LEN_MISMATCH: довжина буфера не відповідає заголовку");
        }
        Ok(Self {
            min_val,
            max_val,
            len,
            packed: bytes[16..].to_vec(),
        })
    }
}

/// Квантування одного фізичного показника `u64` у `u8` (`0..=255`) із насиченням (без переповнень).
#[inline]
pub fn quantize_metric_u8(value: u64, ceiling: u64) -> u8 {
    if ceiling == 0 {
        return 255;
    }
    if value >= ceiling {
        return 255;
    }
    // Використовуємо u128 для проміжного множення — гарантовано нуль переповнення при будь-яких u64!
    let scaled = ((value as u128) * 255 + (ceiling as u128 / 2)) / (ceiling as u128);
    scaled.min(255) as u8
}

/// 3-байтовий квантований профіль маршруту (`[q_latency, q_battery, q_staleness]`).
/// У 8 разів компактніший за `[u64; 3]` (24 байти -> 3 байти) для маяків LoRa/FM/QR.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QRouteProfile {
    pub q_latency: u8,
    pub q_battery: u8,
    pub q_staleness: u8,
}

impl QRouteProfile {
    pub fn from_raw(latency_ms: u64, battery_cost: u64, staleness_min: u64) -> Self {
        Self {
            q_latency: quantize_metric_u8(latency_ms, 1_000),   // 0..1000 мс -> 0..255
            q_battery: quantize_metric_u8(battery_cost, 100),   // 0..100 од. -> 0..255
            q_staleness: quantize_metric_u8(staleness_min, 120), // 0..120 хв -> 0..255
        }
    }

    pub fn to_wire(self) -> [u8; 3] {
        [self.q_latency, self.q_battery, self.q_staleness]
    }

    pub fn from_wire(b: [u8; 3]) -> Self {
        Self {
            q_latency: b[0],
            q_battery: b[1],
            q_staleness: b[2],
        }
    }
}

/// Квантовані ваги Потенціалів (`u8` кожна) — 100% детермінована цілочисельна енергія `u32` без переповнень.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QPotentials {
    pub w_latency: u8,
    pub w_battery: u8,
    pub w_staleness: u8,
}

impl QPotentials {
    pub fn new(w_latency: u64, w_battery: u64, w_staleness: u64) -> Self {
        Self {
            w_latency: w_latency.min(255) as u8,
            w_battery: w_battery.min(255) as u8,
            w_staleness: w_staleness.min(255) as u8,
        }
    }

    /// Детермінована енергія маршруту (`0..=195_075`, гарантовано без overflow і без float).
    #[inline]
    pub fn energy(&self, profile: QRouteProfile) -> u32 {
        (self.w_latency as u32) * (profile.q_latency as u32)
            + (self.w_battery as u32) * (profile.q_battery as u32)
            + (self.w_staleness as u32) * (profile.q_staleness as u32)
    }
}

/// Zero-copy view over a serialized `TQ8` or `TQ4` quantized vector buffer.
#[derive(Clone, Copy, Debug)]
pub enum QuantView<'a> {
    Q8 { min: f64, max: f64, scale: f64, data: &'a [u8] },
    Q4 { min: f64, max: f64, scale: f64, len: usize, packed: &'a [u8] },
}

impl<'a> QuantView<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self, &'static str> {
        if bytes.len() < 16 {
            return Err("QUANT_INVALID: буфер занадто короткий");
        }
        let min_f32 = f32::from_be_bytes(bytes[4..8].try_into().unwrap());
        let max_f32 = f32::from_be_bytes(bytes[8..12].try_into().unwrap());
        if !min_f32.is_finite() || !max_f32.is_finite() || max_f32 < min_f32 {
            return Err("QUANT_BAD_RANGE: некоректні межі шкали");
        }
        let len = u32::from_be_bytes(bytes[12..16].try_into().unwrap()) as usize;
        if len > MAX_QUANT_LEN {
            return Err("QUANT_QUOTA: перевищено ліміт довжини");
        }
        let min = min_f32 as f64;
        let max = max_f32 as f64;
        let span = max - min;
        match &bytes[0..4] {
            b"TQ8\x01" => {
                if bytes.len() != 16 + len {
                    return Err("TQ8_LEN_MISMATCH: довжина буфера не відповідає заголовку");
                }
                Ok(Self::Q8 { min, max, scale: span / 255.0, data: &bytes[16..] })
            }
            b"TQ4\x01" => {
                if bytes.len() != 16 + len.div_ceil(2) {
                    return Err("TQ4_LEN_MISMATCH: довжина буфера не відповідає заголовку");
                }
                Ok(Self::Q4 { min, max, scale: span / 15.0, len, packed: &bytes[16..] })
            }
            _ => Err("QUANT_INVALID: очікується заголовок TQ8 або TQ4"),
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        match *self {
            Self::Q8 { data, .. } => data.len(),
            Self::Q4 { len, .. } => len,
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[inline]
    pub fn get(&self, idx: usize) -> Option<f64> {
        match *self {
            Self::Q8 { min, scale, data, .. } => data.get(idx).map(|&q| min + (q as f64) * scale),
            Self::Q4 { min, scale, len, packed, .. } => {
                if idx >= len {
                    return None;
                }
                let byte = packed[idx / 2];
                let q = if idx.is_multiple_of(2) { byte >> 4 } else { byte & 0x0F };
                Some(min + (q as f64) * scale)
            }
        }
    }

    #[inline]
    pub fn min_val(&self) -> f64 {
        match *self {
            Self::Q8 { min, .. } | Self::Q4 { min, .. } => min,
        }
    }

    #[inline]
    pub fn max_val(&self) -> f64 {
        match *self {
            Self::Q8 { max, .. } | Self::Q4 { max, .. } => max,
        }
    }

    #[inline]
    pub fn is_q8(&self) -> bool {
        matches!(self, Self::Q8 { .. })
    }
}

pub fn qlen(bytes: &[u8]) -> Result<usize, &'static str> {
    Ok(QuantView::parse(bytes)?.len())
}

pub fn qget(bytes: &[u8], idx: usize) -> Result<f64, &'static str> {
    let v = QuantView::parse(bytes)?;
    v.get(idx).ok_or("індекс поза межами квантованого вектора")
}

pub fn qsum(bytes: &[u8]) -> Result<f64, &'static str> {
    let v = QuantView::parse(bytes)?;
    match v {
        QuantView::Q8 { min, scale, data, .. } => {
            let sum_q: u64 = data.iter().map(|&q| q as u64).sum();
            Ok(min * (data.len() as f64) + (sum_q as f64) * scale)
        }
        QuantView::Q4 { min, scale, len, packed, .. } => {
            let mut sum_q: u64 = 0;
            let pairs = len / 2;
            for &b in &packed[..pairs] {
                sum_q += (b >> 4) as u64 + (b & 0x0F) as u64;
            }
            if len % 2 == 1 {
                sum_q += (packed[pairs] >> 4) as u64;
            }
            Ok(min * (len as f64) + (sum_q as f64) * scale)
        }
    }
}

pub fn qmean(bytes: &[u8]) -> Result<f64, &'static str> {
    let v = QuantView::parse(bytes)?;
    if v.is_empty() {
        return Err("qmean(): порожній вектор");
    }
    Ok(qsum(bytes)? / (v.len() as f64))
}

pub fn qmin(bytes: &[u8]) -> Result<f64, &'static str> {
    let v = QuantView::parse(bytes)?;
    if v.is_empty() {
        return Err("qmin(): порожній вектор");
    }
    Ok(v.min_val())
}

pub fn qmax(bytes: &[u8]) -> Result<f64, &'static str> {
    let v = QuantView::parse(bytes)?;
    if v.is_empty() {
        return Err("qmax(): порожній вектор");
    }
    Ok(v.max_val())
}

/// Fast quantized dot product using exact integer inner-loop reduction:
/// sum((min_a + s_a*qa) * (min_b + s_b*qb))
///   = N*min_a*min_b + min_a*s_b*sum(qb) + min_b*s_a*sum(qa) + s_a*s_b*sum(qa*qb)
pub fn qdot(a: &[u8], b: &[u8]) -> Result<f64, &'static str> {
    let va = QuantView::parse(a)?;
    let vb = QuantView::parse(b)?;
    let n = va.len();
    if n != vb.len() {
        return Err("qdot(): вектори різної довжини");
    }
    if n == 0 {
        return Ok(0.0);
    }
    match (va, vb) {
        (
            QuantView::Q8 { min: ma, scale: sa, data: da, .. },
            QuantView::Q8 { min: mb, scale: sb, data: db, .. },
        ) => {
            let (mut sum_a, mut sum_b, mut sum_ab) = (0u64, 0u64, 0u64);
            for (&qa, &qb) in da.iter().zip(db.iter()) {
                let (xa, xb) = (qa as u64, qb as u64);
                sum_a += xa;
                sum_b += xb;
                sum_ab += xa * xb;
            }
            Ok((n as f64) * ma * mb
                + ma * sb * (sum_b as f64)
                + mb * sa * (sum_a as f64)
                + sa * sb * (sum_ab as f64))
        }
        (
            QuantView::Q4 { min: ma, scale: sa, packed: pa, .. },
            QuantView::Q4 { min: mb, scale: sb, packed: pb, .. },
        ) => {
            let (mut sum_a, mut sum_b, mut sum_ab) = (0u64, 0u64, 0u64);
            let pairs = n / 2;
            for (&ba, &bb) in pa[..pairs].iter().zip(pb[..pairs].iter()) {
                let (a0, a1) = ((ba >> 4) as u64, (ba & 0x0F) as u64);
                let (b0, b1) = ((bb >> 4) as u64, (bb & 0x0F) as u64);
                sum_a += a0 + a1;
                sum_b += b0 + b1;
                sum_ab += a0 * b0 + a1 * b1;
            }
            if n % 2 == 1 {
                let (a0, b0) = ((pa[pairs] >> 4) as u64, (pb[pairs] >> 4) as u64);
                sum_a += a0;
                sum_b += b0;
                sum_ab += a0 * b0;
            }
            Ok((n as f64) * ma * mb
                + ma * sb * (sum_b as f64)
                + mb * sa * (sum_a as f64)
                + sa * sb * (sum_ab as f64))
        }
        _ => {
            let mut acc = 0.0f64;
            for i in 0..n {
                acc += va.get(i).unwrap() * vb.get(i).unwrap();
            }
            Ok(acc)
        }
    }
}

/// Elementwise addition of two quantized vectors, preserving Q8 if either is Q8 else Q4.
pub fn qadd(a: &[u8], b: &[u8]) -> Result<Vec<u8>, &'static str> {
    let va = QuantView::parse(a)?;
    let vb = QuantView::parse(b)?;
    let n = va.len();
    if n != vb.len() {
        return Err("складати можна лише квантовані вектори однакової довжини");
    }
    let mut vals = Vec::with_capacity(n);
    for i in 0..n {
        let sum = va.get(i).unwrap() + vb.get(i).unwrap();
        if !sum.is_finite() {
            return Err("QUANT_NAN_INF: переповнення при складанні");
        }
        vals.push(sum as f32);
    }
    if va.is_q8() || vb.is_q8() {
        Ok(QuantBlock8::encode(&vals)?.to_bytes())
    } else {
        Ok(QuantBlock4::encode(&vals)?.to_bytes())
    }
}

/// Exact affine scalar multiplication of a quantized vector (`O(1)` when `k >= 0`).
pub fn qscale(a: &[u8], k: f64) -> Result<Vec<u8>, &'static str> {
    if !k.is_finite() {
        return Err("QUANT_NAN_INF: множник має бути скінченним числом");
    }
    let va = QuantView::parse(a)?;
    let (new_min_f64, new_max_f64) = if k >= 0.0 {
        (va.min_val() * k, va.max_val() * k)
    } else {
        (va.max_val() * k, va.min_val() * k)
    };
    let (new_min, new_max) = (new_min_f64 as f32, new_max_f64 as f32);
    if !new_min.is_finite() || !new_max.is_finite() {
        return Err("QUANT_NAN_INF: переповнення шкали при множенні");
    }
    let mut out = a.to_vec();
    out[4..8].copy_from_slice(&new_min.to_be_bytes());
    out[8..12].copy_from_slice(&new_max.to_be_bytes());
    if k < 0.0 {
        match va {
            QuantView::Q8 { .. } => {
                for b in &mut out[16..] {
                    *b = 255 - *b;
                }
            }
            QuantView::Q4 { len, .. } => {
                let pairs = len / 2;
                for b in &mut out[16..16 + pairs] {
                    let hi = 15 - (*b >> 4);
                    let lo = 15 - (*b & 0x0F);
                    *b = (hi << 4) | lo;
                }
                if len % 2 == 1 {
                    let last = &mut out[16 + pairs];
                    *last = (15 - (*last >> 4)) << 4;
                }
            }
        }
    }
    Ok(out)
}

