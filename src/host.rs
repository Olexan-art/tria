//! Файли, ввід і аргументи для програм TRIA.
use std::path::{Path, PathBuf};
use tria_core::{plugin::Host, value::Value};

pub struct System {
    /// false у режимі --safe.
    pub files: bool,
    pub args: Vec<String>,
}

impl Host for System {
    fn call(&mut self, name: &str, a: &[Value]) -> Result<Value, String> {
        if !self.files && name.contains("file") {
            return Err(format!("{}(): у режимі --safe файли недоступні", name));
        }
        let bad = |p: &str, e: std::io::Error| format!("{}: {}", p, e);
        Ok(match (name, a) {
            ("args", []) => Value::list(self.args.iter().cloned().map(Value::Str).collect()),
            ("read_line", []) => {
                let mut s = String::new();
                match std::io::stdin().read_line(&mut s).map_err(|e| e.to_string())? {
                    0 => Value::Nil,
                    _ => Value::Str(s.trim_end_matches(['\r', '\n']).into()),
                }
            }
            ("read_file", [Value::Str(p)]) => Value::Str(std::fs::read_to_string(p).map_err(|e| bad(p, e))?),
            ("write_file", [Value::Str(p), Value::Str(s)]) => {
                std::fs::write(p, s).map_err(|e| bad(p, e))?;
                Value::Nil
            }
            ("file_exists", [Value::Str(p)]) => Value::Bool(Path::new(p).exists()),
            _ => return Err(format!("{}(): не ті аргументи", name)),
        })
    }
}

/// Читає модулі. Шлях рахується від файла, де стоїть import.
pub struct Files {
    root: PathBuf,
    safe: bool,
}
impl Files {
    pub fn new(main: Option<&str>, safe: bool) -> Self {
        let dir = main.and_then(|m| Path::new(m).canonicalize().ok()).and_then(|m| m.parent().map(|p| p.to_path_buf()));
        Files { root: dir.or_else(|| std::env::current_dir().and_then(|d| d.canonicalize()).ok()).unwrap_or_default(), safe }
    }
    pub fn load(&self, from: Option<&str>, path: &str) -> Result<(String, String), String> {
        let dir = from.and_then(|f| Path::new(f).parent()).unwrap_or(&self.root);
        let full = dir.join(path).canonicalize().map_err(|e| format!("import {}: {}", path, e))?;
        if self.safe && !full.starts_with(&self.root) {
            return Err(format!("import {}: у режимі --safe модулі мають лежати в папці програми", path));
        }
        let src = std::fs::read_to_string(&full).map_err(|e| format!("import {}: {}", path, e))?;
        Ok((full.to_string_lossy().into_owned(), src))
    }
}
