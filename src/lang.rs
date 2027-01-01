//! Парсер мови TRIA v0.1: універсальна граматика Польових Законів
//! (`field <Name> { attractor { ... } invariants { ... } potentials { ... } }`).

use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    Fetch,
    Sync,
    AppBoard,
}

#[derive(Clone, Debug)]
pub struct TriaProgram {
    pub name: String,
    pub mode: Mode,
    pub attractor: BTreeMap<String, String>,
    pub invariants: BTreeMap<String, String>,
    pub potentials: BTreeMap<String, u64>,
}

impl TriaProgram {
    pub fn inv_u64(&self, key: &str, default: u64) -> u64 {
        self.invariants
            .get(key)
            .and_then(|v| v.parse().ok())
            .unwrap_or(default)
    }

    pub fn inv_bool(&self, key: &str, default: bool) -> bool {
        self.invariants
            .get(key)
            .map(|v| v == "true")
            .unwrap_or(default)
    }

    pub fn pot(&self, key: &str, default: u64) -> u64 {
        *self.potentials.get(key).unwrap_or(&default)
    }
}

pub fn parse_tria(source: &str) -> Result<TriaProgram, String> {
    let mut name = String::new();
    let mut section = String::new();
    let mut attractor = BTreeMap::new();
    let mut invariants = BTreeMap::new();
    let mut potentials = BTreeMap::new();

    for (idx, raw) in source.lines().enumerate() {
        let line = raw.split("//").next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with("field ") && line.ends_with('{') {
            name = line["field ".len()..line.len() - 1].trim().to_string();
            continue;
        }
        if line == "}" {
            section.clear();
            continue;
        }
        if line.ends_with('{') {
            section = line[..line.len() - 1].trim().to_string();
            continue;
        }

        let mut parts = line.splitn(2, char::is_whitespace);
        let key = parts.next().unwrap_or("").trim();
        let val = parts.next().unwrap_or("").trim().trim_matches('"');

        match section.as_str() {
            "attractor" => {
                attractor.insert(key.to_string(), val.to_string());
            }
            "invariants" => {
                invariants.insert(key.to_string(), val.to_string());
            }
            "potentials" => {
                let n: u64 = val
                    .parse()
                    .map_err(|_| format!("Рядок {}: потенціал '{}' має бути числом", idx + 1, key))?;
                potentials.insert(key.to_string(), n);
            }
            _ => {
                return Err(format!("Рядок {}: інструкція поза секцією '{}'", idx + 1, line));
            }
        }
    }

    if name.is_empty() {
        return Err("Відсутній заголовок `field <Name> { ... }`".into());
    }

    let mode = match attractor.get("mode").map(|s| s.as_str()) {
        Some("fetch") => Mode::Fetch,
        Some("sync") => Mode::Sync,
        Some("app_board") => Mode::AppBoard,
        Some(other) => return Err(format!("Невідомий mode '{}'", other)),
        None => return Err("У секції `attractor` потрібно вказати `mode fetch|sync|app_board`".into()),
    };

    Ok(TriaProgram {
        name,
        mode,
        attractor,
        invariants,
        potentials,
    })
}
