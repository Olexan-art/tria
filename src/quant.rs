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
