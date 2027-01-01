//! Значення мови TRIA.
use crate::quantum::Reg;
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

/// Список, спільний для всіх власників: копіювання значення не копіює елементи.
#[derive(Clone, Debug)]
pub struct Items {
    v: Vec<Value>,
    depth: u32,
}
impl PartialEq for Items {
    fn eq(&self, o: &Items) -> bool {
        self.v == o.v
    }
}
impl std::ops::Deref for Items {
    type Target = [Value];
    fn deref(&self) -> &[Value] {
        &self.v
    }
}
impl Items {
    pub fn push(&mut self, v: Value) {
        self.depth = self.depth.max(v.depth() + 1);
        self.v.push(v);
    }
}

/// Найбільша вкладеність списків. Глибші значення переповнили б стек під час друку чи звільнення.
pub const MAX_DEPTH: u32 = 1000;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Nil,
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
    List(Arc<Items>),
    /// Квантовані числа (готовий пакет TQ8/TQ4).
    Quant(Vec<u8>),
    /// Кілька можливих станів із ймовірностями (сума = 1).
    Maybe(Vec<(Value, f64)>),
    /// Квантовий регістр: комплексні амплітуди всіх станів.
    Qubits(Arc<Reg>),
}

pub const MAX_STATES: usize = 4096;

impl Value {
    pub fn list(v: Vec<Value>) -> Value {
        let depth = v.iter().map(|x| x.depth()).max().unwrap_or(0) + 1;
        Value::List(Arc::new(Items { v, depth }))
    }
    pub fn depth(&self) -> u32 {
        match self {
            Value::List(l) => l.depth,
            Value::Maybe(l) => l.iter().map(|x| x.0.depth()).max().unwrap_or(0),
            _ => 0,
        }
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Nil => "nil",
            Value::Int(_) => "int",
            Value::Float(_) => "float",
            Value::Bool(_) => "bool",
            Value::Str(_) => "text",
            Value::List(_) => "list",
            Value::Quant(_) => "quant",
            Value::Maybe(_) => "maybe",
            Value::Qubits(_) => "qubits",
        }
    }

    pub fn num(&self) -> Result<f64, String> {
        match self {
            Value::Int(n) => Ok(*n as f64),
            Value::Float(f) => Ok(*f),
            v => Err(format!("очікувалось число, а не {}", v.type_name())),
        }
    }

    /// Зливає однакові стани й нормує ваги до 1.
    pub fn maybe(items: Vec<(Value, f64)>) -> Result<Value, String> {
        let mut out: Vec<(Value, f64)> = Vec::new();
        // Прості стани шукаємо за хешем, складні (списки тощо) перебором
        let mut index: HashMap<Scalar, usize> = HashMap::new();
        let hashed = items.len() > 16;
        for (v, w) in items {
            if !w.is_finite() || w < 0.0 {
                return Err("вага стану має бути невід'ємним числом".into());
            }
            if matches!(v, Value::Maybe(_)) {
                return Err("стан не може сам бути maybe".into());
            }
            let key = if hashed { Scalar::of(&v) } else { None };
            let found = match &key {
                Some(k) => index.get(k).copied(),
                None => out.iter().position(|(o, _)| *o == v),
            };
            match found {
                Some(i) => out[i].1 += w,
                None => {
                    if let Some(k) = key {
                        index.insert(k, out.len());
                    }
                    out.push((v, w));
                }
            }
            if out.len() > MAX_STATES {
                return Err(format!("забагато станів (понад {})", MAX_STATES));
            }
        }
        let sum: f64 = out.iter().map(|x| x.1).sum();
        if sum <= 0.0 || !sum.is_finite() {
            return Err("сума ваг має бути більшою за нуль".into());
        }
        out.iter_mut().for_each(|x| x.1 /= sum);
        Ok(Value::Maybe(out))
    }
}

/// Ключ для швидкого пошуку однакових станів. Рівність та сама, що й у `Value`.
#[derive(PartialEq, Eq, Hash)]
enum Scalar {
    Int(i64),
    Float(u64),
    Bool(bool),
    Str(String),
}
impl Scalar {
    fn of(v: &Value) -> Option<Scalar> {
        Some(match v {
            Value::Int(n) => Scalar::Int(*n),
            // 0.0 і -0.0 рівні; NaN не рівний нічому, тож іде звичайним шляхом
            Value::Float(f) if !f.is_nan() => Scalar::Float(if *f == 0.0 { 0 } else { f.to_bits() }),
            Value::Bool(b) => Scalar::Bool(*b),
            Value::Str(s) => Scalar::Str(s.clone()),
            _ => return None,
        })
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Value::Nil => write!(f, "nil"),
            Value::Int(n) => write!(f, "{}", n),
            Value::Float(x) => write!(f, "{}", x),
            Value::Bool(b) => write!(f, "{}", b),
            Value::Str(s) => write!(f, "{}", s),
            Value::Qubits(r) => write!(f, "{}", r),
            Value::Quant(b) => write!(f, "<quant {} байтів>", b.len()),
            Value::List(l) => {
                write!(f, "[")?;
                for (i, v) in l.iter().enumerate() {
                    write!(f, "{}{}", if i > 0 { ", " } else { "" }, v)?;
                }
                write!(f, "]")
            }
            Value::Maybe(l) => {
                write!(f, "?{{")?;
                for (i, (v, p)) in l.iter().enumerate() {
                    write!(f, "{}{}: {:.1}%", if i > 0 { ", " } else { "" }, v, p * 100.0)?;
                }
                write!(f, "}}")
            }
        }
    }
}
