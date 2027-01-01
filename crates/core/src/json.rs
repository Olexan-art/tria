//! JSON: читання й запис значень мови.
use crate::value::Value;
use std::fmt::Write;

const MAX_NEST: usize = 200;

pub fn write(v: &Value, o: &mut String) -> Result<(), String> {
    match v {
        Value::Nil => o.push_str("null"),
        Value::Bool(b) => o.push_str(if *b { "true" } else { "false" }),
        Value::Int(n) => {
            let _ = write!(o, "{}", n);
        }
        // Debug лишає крапку: 2.0 не перетвориться на ціле після зворотного читання
        Value::Float(f) if f.is_finite() => {
            let _ = write!(o, "{:?}", f);
        }
        Value::Float(_) => return Err("JSON не має нескінченностей і NaN".into()),
        Value::Str(s) => text(s, o),
        Value::List(l) => {
            o.push('[');
            for (i, v) in l.iter().enumerate() {
                if i > 0 {
                    o.push(',');
                }
                write(v, o)?;
            }
            o.push(']');
        }
        Value::Map(m) => {
            o.push('{');
            for (i, (k, v)) in m.iter().enumerate() {
                if i > 0 {
                    o.push(',');
                }
                text(k, o);
                o.push(':');
                write(v, o)?;
            }
            o.push('}');
        }
        v => return Err(format!("{} не має запису в JSON", v.type_name())),
    }
    Ok(())
}

fn text(s: &str, o: &mut String) {
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if c < ' ' => {
                let _ = write!(o, "\\u{:04x}", c as u32);
            }
            c => o.push(c),
        }
    }
    o.push('"');
}

pub fn read(s: &str) -> Result<Value, String> {
    let mut r = Reader { b: s.as_bytes(), s, i: 0 };
    let v = r.value(0)?;
    r.space();
    if r.i < r.b.len() { r.err("зайвий текст після значення") } else { Ok(v) }
}

struct Reader<'a> {
    b: &'a [u8],
    s: &'a str,
    i: usize,
}
impl Reader<'_> {
    fn err<T>(&self, m: &str) -> Result<T, String> {
        Err(format!("JSON, байт {}: {}", self.i, m))
    }
    fn space(&mut self) {
        while matches!(self.b.get(self.i), Some(b' ' | b'\t' | b'\r' | b'\n')) {
            self.i += 1;
        }
    }
    fn eat(&mut self, c: u8) -> bool {
        self.space();
        let y = self.b.get(self.i) == Some(&c);
        self.i += y as usize;
        y
    }
    fn value(&mut self, nest: usize) -> Result<Value, String> {
        if nest > MAX_NEST {
            return self.err("завелика вкладеність");
        }
        self.space();
        for (w, v) in [("null", Value::Nil), ("true", Value::Bool(true)), ("false", Value::Bool(false))] {
            if self.b[self.i..].starts_with(w.as_bytes()) {
                self.i += w.len();
                return Ok(v);
            }
        }
        match self.b.get(self.i) {
            Some(b'"') => Ok(Value::Str(self.string()?)),
            Some(b'[') => {
                self.i += 1;
                let mut l = Vec::new();
                if self.eat(b']') {
                    return Ok(Value::list(l));
                }
                loop {
                    l.push(self.value(nest + 1)?);
                    if self.eat(b']') {
                        return Ok(Value::list(l));
                    }
                    if !self.eat(b',') {
                        return self.err("очікувалось ',' або ']'");
                    }
                }
            }
            Some(b'{') => {
                self.i += 1;
                let mut m = Vec::new();
                if self.eat(b'}') {
                    return Ok(Value::map(m));
                }
                loop {
                    self.space();
                    let k = self.string()?;
                    if !self.eat(b':') {
                        return self.err("очікувалось ':'");
                    }
                    m.push((k, self.value(nest + 1)?));
                    if self.eat(b'}') {
                        return Ok(Value::map(m));
                    }
                    if !self.eat(b',') {
                        return self.err("очікувалось ',' або '}'");
                    }
                }
            }
            Some(b'-' | b'0'..=b'9') => self.number(),
            _ => self.err("очікувалось значення"),
        }
    }
    fn digits(&mut self) -> usize {
        let st = self.i;
        while self.b.get(self.i).is_some_and(|c| c.is_ascii_digit()) {
            self.i += 1;
        }
        self.i - st
    }
    fn number(&mut self) -> Result<Value, String> {
        let st = self.i;
        self.i += (self.b[self.i] == b'-') as usize;
        let zero = self.b.get(self.i) == Some(&b'0');
        let n = self.digits();
        if n == 0 || (zero && n > 1) {
            return self.err("некоректне число");
        }
        let mut whole = true;
        if self.b.get(self.i) == Some(&b'.') {
            self.i += 1;
            whole = false;
            if self.digits() == 0 {
                return self.err("некоректне число");
            }
        }
        if matches!(self.b.get(self.i), Some(b'e' | b'E')) {
            self.i += 1;
            whole = false;
            self.i += matches!(self.b.get(self.i), Some(b'+' | b'-')) as usize;
            if self.digits() == 0 {
                return self.err("некоректне число");
            }
        }
        let t = &self.s[st..self.i];
        if let (true, Ok(n)) = (whole, t.parse()) {
            return Ok(Value::Int(n));
        }
        match t.parse::<f64>() {
            Ok(f) if f.is_finite() => Ok(Value::Float(f)),
            _ => self.err("завелике число"),
        }
    }
    fn hex(&mut self) -> Result<u32, String> {
        let h = self.b.get(self.i..self.i + 4).filter(|h| h.iter().all(|c| c.is_ascii_hexdigit()));
        let Some(h) = h else { return self.err("після \\u потрібні 4 шістнадцяткові цифри") };
        self.i += 4;
        Ok(h.iter().fold(0, |a, c| a * 16 + (*c as char).to_digit(16).unwrap_or(0)))
    }
    fn string(&mut self) -> Result<String, String> {
        if self.b.get(self.i) != Some(&b'"') {
            return self.err("очікувався текст у лапках");
        }
        self.i += 1;
        let mut o = String::new();
        loop {
            let st = self.i;
            while self.b.get(self.i).is_some_and(|c| !matches!(c, b'"' | b'\\' | 0..=31)) {
                self.i += 1;
            }
            o.push_str(&self.s[st..self.i]);
            match self.b.get(self.i) {
                Some(b'"') => {
                    self.i += 1;
                    return Ok(o);
                }
                Some(b'\\') => {
                    let c = self.b.get(self.i + 1).copied();
                    self.i += 2;
                    o.push(match c {
                        Some(c @ (b'"' | b'\\' | b'/')) => c as char,
                        Some(b'n') => '\n',
                        Some(b't') => '\t',
                        Some(b'r') => '\r',
                        Some(b'b') => '\u{8}',
                        Some(b'f') => '\u{c}',
                        Some(b'u') => {
                            let mut u = self.hex()?;
                            // Символи поза базовою площиною записані парою
                            if (0xD800..0xDC00).contains(&u) && self.b[self.i..].starts_with(b"\\u") {
                                self.i += 2;
                                let low = self.hex()?;
                                if !(0xDC00..0xE000).contains(&low) {
                                    return self.err("некоректна пара \\u");
                                }
                                u = 0x10000 + ((u - 0xD800) << 10) + (low - 0xDC00);
                            }
                            match char::from_u32(u) {
                                Some(c) => c,
                                None => return self.err("некоректний символ \\u"),
                            }
                        }
                        _ => {
                            self.i = self.i.min(self.b.len());
                            return self.err("невідома послідовність після \\");
                        }
                    });
                }
                _ => return self.err("незакритий текст"),
            }
        }
    }
}
