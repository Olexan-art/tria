//! Значення мови TRIA.
use crate::quantum::Reg;
use std::fmt;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Nil,
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
    List(Vec<Value>),
    /// Квантовані числа (готовий пакет TQ8/TQ4).
    Quant(Vec<u8>),
    /// Кілька можливих станів із ймовірностями (сума = 1).
    Maybe(Vec<(Value, f64)>),
    /// Квантовий регістр: комплексні амплітуди всіх станів.
    Qubits(Arc<Reg>),
}

pub const MAX_STATES: usize = 4096;

impl Value {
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
        for (v, w) in items {
            if !w.is_finite() || w < 0.0 {
                return Err("вага стану має бути невід'ємним числом".into());
            }
            if matches!(v, Value::Maybe(_)) {
                return Err("стан не може сам бути maybe".into());
            }
            match out.iter_mut().find(|(o, _)| *o == v) {
                Some(slot) => slot.1 += w,
                None => out.push((v, w)),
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
