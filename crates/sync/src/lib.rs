//! Плагін синхронізації TRIA: спільний стан без сервера через будь-який канал.
pub mod channel;
pub use tria_core::sha256;
pub mod wire;

use channel::{Channel, Light, Sound, Udp};
use std::collections::HashMap;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tria_core::{codec::enc, plugin::Plugin, value::Value};
use wire::{id16, open, seal, Packet};

type R<T> = Result<T, String>;

struct Shared {
    value: Value,
    clock: u32,
    sender: u16,
    via: String,
    channels: Vec<String>,
}

pub struct Sync {
    key: Option<Vec<u8>>,
    device: u16,
    channels: HashMap<String, Box<dyn Channel>>,
    vars: HashMap<String, Shared>,
    beat: Option<Instant>,
}

fn unix() -> Duration {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default()
}
fn bytes_of(v: &Value) -> Vec<u8> {
    let mut b = Vec::new();
    let _ = enc(v, &mut b, 0);
    b
}

impl Sync {
    pub fn new(key: Option<Vec<u8>>) -> Self {
        let t = unix().as_nanos() as u64 ^ ((std::process::id() as u64) << 32);
        Sync { key, device: id16(&t.to_string()), channels: HashMap::new(), vars: HashMap::new(), beat: None }
    }

    /// Канал, що відмовив, не заважає іншим; помилка лише тоді, коли не спрацював жоден.
    fn transmit(&mut self, p: &Packet, chans: &[String], skip: Option<&str>) -> R<()> {
        let data = seal(p, self.key.as_ref().ok_or("немає TRIA_KEY")?)?;
        let (mut ok, mut errs) = (0, Vec::new());
        for c in chans.iter().filter(|c| Some(c.as_str()) != skip) {
            match self.channels.get_mut(c).unwrap().send(&data) {
                Ok(t) => {
                    ok += 1;
                    if t > 0.0 {
                        eprintln!("[{}] {} байтів, передача триватиме {:.1} с", c, data.len(), t);
                    }
                }
                Err(e) => errs.push(format!("{}: {}", c, e)),
            }
        }
        if ok == 0 && !errs.is_empty() {
            return Err(format!("жоден канал не спрацював ({})", errs.join("; ")));
        }
        errs.iter().for_each(|e| eprintln!("[увага] {}", e));
        Ok(())
    }

    /// Живі канали щосекунди чують поточний стан, тож втрачені пакети не страшні.
    fn repeat_states(&mut self) {
        let mut todo = Vec::new();
        for (n, m) in self.vars.iter().filter(|(_, m)| m.clock > 0) {
            let live: Vec<String> = m.channels.iter().filter(|c| self.channels[*c].live()).cloned().collect();
            todo.push((Packet { name: id16(n), clock: m.clock, sender: m.sender, value: m.value.clone() }, live));
        }
        for (p, live) in todo {
            if let Err(e) = self.transmit(&p, &live, None) {
                eprintln!("[увага] {}", e);
            }
        }
    }

    /// CRDT-злиття (last-writer-wins): порядок, втрати й повтори не впливають на підсумок.
    fn merge(&mut self, p: Packet, via: &str) -> Option<(String, Value)> {
        let (n, m) = self.vars.iter().find(|(n, _)| id16(n) == p.name)?;
        if !m.channels.iter().any(|c| c == via) {
            return None;
        }
        if (p.clock, p.sender, bytes_of(&p.value)) <= (m.clock, m.sender, bytes_of(&m.value)) {
            return None;
        }
        let (n, chans) = (n.clone(), m.channels.clone());
        // Ретрансляція: почуте в одному каналі йде в решту
        if let Err(e) = self.transmit(&p, &chans, Some(via)) {
            eprintln!("[увага] {}", e);
        }
        let m = self.vars.get_mut(&n)?;
        (m.clock, m.sender, m.via, m.value) = (p.clock, p.sender, via.to_string(), p.value.clone());
        Some((n, p.value))
    }
}

impl Plugin for Sync {
    fn device(&mut self, name: &str) {
        self.device = id16(name);
    }

    fn channel(&mut self, name: &str, kind: &str, a: Vec<String>) -> R<()> {
        let c: Box<dyn Channel> = match (kind, a.len()) {
            ("udp", 1..) => Box::new(Udp::new(&a[0], &a[1..])?),
            ("sound", 2) => Box::new(Sound::new(&a[0], &a[1])),
            ("light", 2) => Box::new(Light::new(&a[0], &a[1])),
            ("udp", _) => return Err("udp(\"моя адреса\", \"адреса сусіда\", ...)".into()),
            ("sound" | "light", _) => return Err(format!("{}(\"файл передачі\", \"файл прийому\")", kind)),
            _ => return Err(format!("невідомий вид каналу '{}' (є: udp, sound, light)", kind)),
        };
        self.channels.insert(name.into(), c);
        Ok(())
    }

    fn declare(&mut self, n: &str, v: &Value, ch: &[String]) -> R<()> {
        if self.key.is_none() {
            return Err("для sync задайте спільний ключ у змінній середовища TRIA_KEY".into());
        }
        if let Some(c) = ch.iter().find(|c| !self.channels.contains_key(*c)) {
            return Err(format!("канал '{}' не оголошено", c));
        }
        if let Some(o) = self.vars.keys().find(|o| id16(o) == id16(n)) {
            return Err(format!("коди імен '{}' і '{}' збігаються, перейменуйте одне", o, n));
        }
        let s = Shared { value: v.clone(), clock: 0, sender: 0, via: "local".into(), channels: ch.to_vec() };
        self.vars.insert(n.into(), s);
        Ok(())
    }

    fn write(&mut self, n: &str, v: &Value) -> R<()> {
        let m = &self.vars[n];
        // Гібридний годинник: росте після кожного запису й переживає перезапуск
        let clock = m.clock.saturating_add(1).max(unix().as_secs().min(u32::MAX as u64) as u32);
        let p = Packet { name: id16(n), clock, sender: self.device, value: v.clone() };
        let chans = m.channels.clone();
        self.transmit(&p, &chans, None)?;
        let m = self.vars.get_mut(n).unwrap();
        (m.clock, m.sender, m.via, m.value) = (clock, p.sender, "local".into(), p.value);
        Ok(())
    }

    fn poll(&mut self) -> R<Vec<(String, Value)>> {
        let Some(key) = self.key.clone() else { return Ok(vec![]) };
        if self.beat.is_none_or(|b| b.elapsed() > Duration::from_secs(1)) {
            self.beat = Some(Instant::now());
            self.repeat_states();
        }
        let mut out = Vec::new();
        let names: Vec<String> = self.channels.keys().cloned().collect();
        for c in names {
            for raw in self.channels.get_mut(&c).unwrap().recv() {
                out.extend(open(&raw, &key).and_then(|p| self.merge(p, &c)));
            }
        }
        Ok(out)
    }

    fn dim(&self, n: &str, d: &str) -> Option<Value> {
        let m = self.vars.get(n)?;
        match d {
            "time" => Some(Value::Int(m.clock as i64)),
            "from" => Some(Value::Str(format!("#{:04x}", m.sender))),
            "via" => Some(Value::Str(m.via.clone())),
            _ => None,
        }
    }
}
