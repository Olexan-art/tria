//! Файли, ввід і аргументи для програм TRIA.
use std::path::{Path, PathBuf};
use tria_core::{bytes, plugin::Host, value::Value};

pub struct System {
    /// Файли й мережа: false у режимі --safe.
    pub files: bool,
    pub args: Vec<String>,
    pub web: crate::http::Client,
}

impl Host for System {
    fn call(&mut self, name: &str, a: &[Value]) -> Result<Value, String> {
        if !self.files && !["args", "read_line", "random_bytes", "sleep"].contains(&name) {
            return Err(format!("{}(): у режимі --safe файли й мережа недоступні", name));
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
            ("read_bytes", [Value::Str(p)]) => bytes::of(std::fs::read(p).map_err(|e| bad(p, e))?),
            ("write_bytes", [Value::Str(p), Value::Bytes(b)]) => {
                std::fs::write(p, b.as_slice()).map_err(|e| bad(p, e))?;
                Value::Nil
            }
            ("list_files", [Value::Str(p)]) => {
                let mut all = vec![];
                walk(Path::new(p), "", &mut all).map_err(|e| bad(p, e))?;
                all.sort();
                Value::list(all.into_iter().map(Value::Str).collect())
            }
            ("sleep", [v]) => match v.num()? {
                s if (0.0..=3600.0).contains(&s) => {
                    std::thread::sleep(std::time::Duration::from_secs_f64(s));
                    Value::Nil
                }
                _ => return Err("sleep(): від 0 до 3600 секунд".into()),
            },
            ("random_bytes", [Value::Int(n)]) if (0..=1 << 20).contains(n) => bytes::of(crate::guard::random(*n as usize)?),
            ("fetch", [u @ Value::Str(_)]) => match self.call("fetch_all", &[Value::list(vec![u.clone()]), Value::Int(1)])? {
                Value::List(l) => l[0].clone(),
                v => v,
            },
            ("fetch_all", [Value::List(l), Value::Int(n)]) if (1..=64).contains(n) => {
                let urls = l.iter().map(|v| if let Value::Str(s) = v { Ok(s.clone()) } else { Err("fetch_all(): адреса має бути текстом") });
                self.web.all(&urls.collect::<Result<Vec<_>, _>>()?, *n as usize)
            }
            ("file_exists", [Value::Str(p)]) => Value::Bool(Path::new(p).exists()),
            _ => return Err(format!("{}(): не ті аргументи", name)),
        })
    }
}

/// Усі файли папки та її підпапок; шляхи з `/`. За посиланнями не ходить.
fn walk(dir: &Path, at: &str, out: &mut Vec<String>) -> std::io::Result<()> {
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        let name = format!("{}{}", at, e.file_name().to_string_lossy());
        let kind = e.file_type()?;
        if kind.is_dir() {
            walk(&e.path(), &(name + "/"), out)?;
        } else if kind.is_file() {
            out.push(name);
        }
    }
    Ok(())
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
