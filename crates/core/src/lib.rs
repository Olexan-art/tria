//! Ядро мови TRIA: парсер, простори, обчислення. Мережі тут немає.
pub mod bytes;
pub mod codec;
pub mod crypto;
pub mod fast;
pub mod interp;
pub mod json;
pub mod modules;
mod num;
pub mod parser;
pub mod plugin;
pub mod quant;
pub mod quantum;
pub mod sha256;
pub mod space;
pub mod value;
mod vm;
