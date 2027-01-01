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
