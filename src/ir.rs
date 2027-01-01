//! Нелінійне проміжне представлення (IR) мови TRIA v0.2.
//! Програма — це граф вузлів (`Node`) і потоків (`Edge`), а не послідовність рядків.

use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    Int(i64),
    Bool(bool),
    Str(String),
    Bytes(Vec<u8>),
}

impl Value {
    pub fn as_str_lossy(&self) -> String {
        match self {
            Value::Int(n) => n.to_string(),
            Value::Bool(b) => b.to_string(),
            Value::Str(s) => s.clone(),
            Value::Bytes(b) => String::from_utf8_lossy(b).to_string(),
        }
    }

    pub fn as_bytes(&self) -> Vec<u8> {
        match self {
            Value::Int(n) => n.to_string().into_bytes(),
            Value::Bool(b) => b.to_string().into_bytes(),
            Value::Str(s) => s.as_bytes().to_vec(),
            Value::Bytes(b) => b.clone(),
        }
    }
}

/// Вбудовані примітиви вузлів мінімальної нелінійної мови TRIA v0.2.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NodeOp {
    /// Джерело константного значення (активується на старті).
    Const(Value),
    /// Додавання числових входів.
    Add,
    /// Об'єднання текстових входів через роздільник.
    Concat(String),
    /// SHA-256 хеш вхідних даних (hex).
    Hash,
    /// Часовий / довірчий шлюз (Інваріант: пропускає дані лише якщо не порожні і в межах вікна).
    Gate { require_non_empty: bool, max_age_ms: u64 },
    /// Польовий вибір без `if/else`: обирає вхід із мінімальною енергією (weight * cost).
    SelectMin { weight_latency: u64, weight_battery: u64 },
    /// Квантований польовий вибір (`u8` сітка потенціалів, 3-байтовий профіль, 0 overflow).
    QSelectMin { weight_latency: u8, weight_battery: u8 },
    /// Квантування числових/CSV даних у компактний 8-бітний пакет `TQ8` (4x стиснення).
    Quant8,
    /// Квантування числових/CSV даних у компактний 4-бітний пакет `TQ4` (8x стиснення).
    Quant4,
    /// Кандидат-маршрут із фізичними метриками та криптографічним підписом `sig` (перевіряється рушієм!).
    Route {
        label: String,
        sig: Option<String>,
        latency_ms: u64,
        battery_cost: u64,
    },
    /// Автоматична крипто-передача іншим пристроям через вбудований Peer Fabric (UDP).
    PeerEmit,
    /// Автоматичний крипто-прийом від інших пристроїв через Peer Fabric (UDP).
    PeerRecv,
    /// Вивід результату у консоль / журнал.
    Print,
}

#[derive(Clone, Debug)]
pub struct NodeDef {
    pub name: String,
    pub op: NodeOp,
}

#[derive(Clone, Debug)]
pub struct Edge {
    pub from: String,
    pub to: String,
}

#[derive(Clone, Debug)]
pub struct CryptoConfig {
    pub slot_ms: u64,
    pub max_drift_slots: u64,
    pub require_3d_lock: bool,
}

impl Default for CryptoConfig {
    fn default() -> Self {
        Self {
            slot_ms: 2_000,
            max_drift_slots: 1,
            require_3d_lock: true,
        }
    }
}

/// Повна нелінійна програма TRIA v0.2.
#[derive(Clone, Debug)]
pub struct TriaGraph {
    pub space_name: String,
    pub crypto: CryptoConfig,
    pub nodes: BTreeMap<String, NodeDef>,
    pub edges: Vec<Edge>,
    pub max_steps: usize,
}
