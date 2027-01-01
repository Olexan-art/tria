//! Межа між мовою та синхронізацією. Мова не знає, як саме стан потрапляє на інші пристрої.
use crate::value::Value;

pub trait Plugin {
    fn device(&mut self, name: &str);
    fn channel(&mut self, name: &str, kind: &str, args: Vec<String>) -> Result<(), String>;
    /// `sync name = value via channels`
    fn declare(&mut self, name: &str, value: &Value, channels: &[String]) -> Result<(), String>;
    /// Програма змінила спільне значення.
    fn write(&mut self, name: &str, value: &Value) -> Result<(), String>;
    /// Зміни, що прийшли ззовні, у порядку застосування.
    fn poll(&mut self) -> Result<Vec<(String, Value)>, String>;
    /// Виміри @time, @from, @via.
    fn dim(&self, name: &str, dim: &str) -> Option<Value>;
}

/// Функції, які ядро не виконує само: вони виходять за межі мови.
pub const HOST_FNS: &[&str] = &[
    "read_file", "write_file", "file_exists", "read_line", "args", "read_bytes", "write_bytes", "list_files", "random_bytes", "fetch", "fetch_all", "sleep",
];

/// Доступ до файлів, вводу й аргументів. Ядро саме його не має: хоста підключає команда `tria`.
pub trait Host {
    fn call(&mut self, name: &str, args: &[Value]) -> Result<Value, String>;
}
