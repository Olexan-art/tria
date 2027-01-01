//! Лексер і парсер TRIA.
use crate::value::Value;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Id(String),
    Lit(Value),
    Sym(&'static str),
    Eof,
}

#[derive(Clone, Debug)]
pub enum Expr {
    Lit(Value),
    Var(String),
    /// `alert@time`: вимір синхронізованого стану.
    Dim(String, String),
    List(Vec<Expr>),
    Maybe(Vec<(Expr, Expr)>),
    /// `{ім'я: значення, "ключ": значення}`
    Map(Vec<(Expr, Expr)>),
    Un(&'static str, Box<Expr>),
    Bin(&'static str, Box<Expr>, Box<Expr>),
    Call(String, Vec<Expr>),
    Index(Box<Expr>, Box<Expr>),
    /// Вираз-вибір: `if c { a } else { b }`.
    If(Box<Expr>, Box<Expr>, Box<Expr>),
    /// `burst { умова: значення, ... }`: спрацьовують УСІ правдиві гілки, а не перша.
    Burst(Vec<(Expr, Expr)>),
    /// `простір.клітинка[...]` або `ім'я[...]` (клітинка поточного простору чи список).
    Cell(Option<String>, String, Vec<Ix>),
    /// Сусіди: near (по одній осі) або around (з діагоналями).
    Near { diag: bool, name: String, ixs: Vec<Ix>, axes: Vec<String> },
    /// `map(джерело, x => вираз)`: операція, джерело, змінна стрілки, тіло.
    Each(&'static str, Box<Expr>, Name, Box<Expr>),
    /// `try { a } else помилка { b }`
    Try(Box<Expr>, Option<Name>, Box<Expr>),
}

/// Аргументи виклику та необов'язкова стрілка (змінна, тіло).
type Args = (Vec<Expr>, Option<(String, Expr)>);

/// Функції, останнім аргументом яких є стрілка `x => вираз`.
const ARROWS: &[&str] = &["map", "filter", "sort", "mark", "permute"];

/// Один індекс: `5`, `0..9` або зсув по осі `час: час-1`.
#[derive(Clone, Debug)]
pub struct Ix {
    pub axis: Option<String>,
    pub from: Expr,
    pub to: Option<Expr>,
}

pub type Block = Arc<Vec<Stmt>>;
/// Ім'я локальної змінної: копіюється без виділення пам'яті.
pub type Name = Arc<str>;

#[derive(Clone, Debug)]
pub struct Stmt {
    pub line: usize,
    /// Файл модуля; None для головної програми.
    pub file: Option<Name>,
    pub kind: Kind,
}

#[derive(Clone, Debug)]
pub enum Kind {
    Let(Name, Expr),
    Assign(String, Expr),
    AssignDim(String, String, Expr),
    Flow(String, Expr),
    Sync(String, Expr, Vec<String>),
    Channel(String, String, Vec<Expr>),
    Device(Expr),
    Fn(String, Vec<Name>, Block),
    On(String, Block),
    If(Expr, Block, Option<Block>),
    While(Expr, Block),
    Try(Block, Option<Name>, Block),
    For(Name, Expr, Block),
    Return(Option<Expr>),
    Break,
    /// `import "файл" as ім'я`
    Import(String, String),
    /// Назва, осі (ім'я, скільки їх), правила клітинок.
    Space(String, Vec<(String, Option<usize>)>, Vec<(String, Expr)>),
    Put(String, String, Vec<Ix>, Expr),
    /// `змінна[a].b = значення`: змінна, шлях, значення.
    SetAt(String, Vec<Expr>, Expr),
    Expr(Expr),
}

const KEYWORDS: &[&str] = &[
    "let", "flow", "sync", "via", "channel", "device", "fn", "on", "if", "else", "while", "for", "in", "return",
    "break", "true", "false", "nil", "and", "or", "not",
    "space", "burst", "import", "try",
];
const SYMS: &[&str] = &[
    "==", "!=", "<=", ">=", "=>", "|>", "?{", "+", "-", "*", "/", "%", "<", ">", "=", "(", ")", "{", "}", "[", "]", ",", ":", "@", "..", ".",
];

fn lex(src: &str) -> Result<Vec<(Tok, usize)>, String> {
    let c: Vec<char> = src.chars().collect();
    let (mut i, mut line, mut out) = (0, 1, Vec::new());
    while i < c.len() {
        let ch = c[i];
        if ch == '\n' {
            line += 1;
            i += 1;
        } else if ch.is_whitespace() || ch == '\u{feff}' {
            i += 1;
        } else if ch == '#' || (ch == '/' && c.get(i + 1) == Some(&'/')) {
            while i < c.len() && c[i] != '\n' {
                i += 1;
            }
        } else if ch == '"' {
            let start = line;
            let mut s = String::new();
            i += 1;
            loop {
                match c.get(i) {
                    None => return Err(format!("Рядок {}: незакриті лапки", start)),
                    Some('"') => break,
                    Some('\\') => {
                        i += 1;
                        s.push(match c.get(i) {
                            Some('n') => '\n',
                            Some('t') => '\t',
                            Some('r') => '\r',
                            Some('"') => '"',
                            Some('\\') => '\\',
                            _ => return Err(format!("Рядок {}: невідома послідовність після \\", line)),
                        });
                    }
                    Some(&x) => {
                        if x == '\n' {
                            line += 1;
                        }
                        s.push(x)
                    }
                }
                i += 1;
            }
            i += 1;
            out.push((Tok::Lit(Value::Str(s)), line));
        } else if ch == '0' && c.get(i + 1) == Some(&'x') {
            let st = i;
            i += 2;
            while i < c.len() && c[i].is_ascii_hexdigit() {
                i += 1;
            }
            let t: String = c[st + 2..i].iter().collect();
            let n = i64::from_str_radix(&t, 16).map_err(|_| format!("Рядок {}: погане шістнадцяткове число 0x{}", line, t))?;
            out.push((Tok::Lit(Value::Int(n)), line));
        } else if ch.is_ascii_digit() {
            let st = i;
            while i < c.len() && c[i].is_ascii_digit() {
                i += 1;
            }
            let mut float = false;
            if c.get(i) == Some(&'.') && c.get(i + 1).is_some_and(|x| x.is_ascii_digit()) {
                float = true;
                i += 1;
                while i < c.len() && c[i].is_ascii_digit() {
                    i += 1;
                }
            }
            let t: String = c[st..i].iter().collect();
            let bad = |_| format!("Рядок {}: завелике число {}", line, t);
            let v = if float {
                Value::Float(t.parse().map_err(|_| bad(()))?)
            } else {
                Value::Int(t.parse().map_err(|_| bad(()))?)
            };
            out.push((Tok::Lit(v), line));
        } else if ch.is_alphabetic() || ch == '_' {
            let st = i;
            while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_' || c[i] == '\'') {
                i += 1;
            }
            out.push((Tok::Id(c[st..i].iter().collect()), line));
        } else {
            let sym = SYMS
                .iter()
                .find(|s| s.chars().enumerate().all(|(k, x)| c.get(i + k) == Some(&x)))
                .ok_or_else(|| format!("Рядок {}: незрозумілий символ '{}'", line, ch))?;
            i += sym.len();
            out.push((Tok::Sym(sym), line));
        }
    }
    out.push((Tok::Eof, line));
    Ok(out)
}

struct P {
    t: Vec<(Tok, usize)>,
    i: usize,
    depth: usize,
    /// Відкриті стрілки: ім'я в тексті та внутрішнє ім'я, яке не може збігтися з жодним іншим.
    arrows: Vec<(String, String)>,
    arrow_count: usize,
}

pub fn parse(src: &str) -> Result<Block, String> {
    let mut p = P { t: lex(src)?, i: 0, depth: 0, arrows: vec![], arrow_count: 0 };
    let mut out = Vec::new();
    while p.peek() != &Tok::Eof {
        out.push(p.stmt()?);
    }
    Ok(Arc::new(out))
}

impl P {
    fn peek(&self) -> &Tok {
        &self.t[self.i].0
    }
    fn line(&self) -> usize {
        self.t[self.i].1
    }
    fn same_line(&self) -> bool {
        self.i > 0 && self.t[self.i].1 == self.t[self.i - 1].1
    }
    fn next(&mut self) -> Tok {
        let t = self.t[self.i].0.clone();
        if self.i + 1 < self.t.len() {
            self.i += 1;
        }
        t
    }
    fn err<T>(&self, m: &str) -> Result<T, String> {
        let got = match self.peek() {
            Tok::Id(s) => s.clone(),
            Tok::Lit(v) => v.to_string(),
            Tok::Sym(s) => s.to_string(),
            Tok::Eof => "кінець файлу".into(),
        };
        Err(format!("Рядок {}: {}, а тут '{}'", self.line(), m, got))
    }
    fn is(&self, s: &str) -> bool {
        matches!(self.peek(), Tok::Sym(x) if *x == s)
    }
    fn kw(&self, s: &str) -> bool {
        matches!(self.peek(), Tok::Id(x) if x == s)
    }
    fn eat(&mut self, s: &str) -> bool {
        let y = self.is(s) || self.kw(s);
        if y {
            self.next();
        }
        y
    }
    fn want(&mut self, s: &str) -> Result<(), String> {
        if self.eat(s) { Ok(()) } else { self.err(&format!("очікувалось '{}'", s)) }
    }
    fn name(&mut self) -> Result<String, String> {
        match self.peek().clone() {
            Tok::Id(s) if !KEYWORDS.contains(&s.as_str()) => {
                self.next();
                Ok(s)
            }
            _ => self.err("очікувалось ім'я"),
        }
    }
    fn enter(&mut self) -> Result<(), String> {
        self.depth += 1;
        if self.depth > 100 { self.err("забагато вкладень") } else { Ok(()) }
    }

    fn block(&mut self) -> Result<Block, String> {
        self.enter()?;
        self.want("{")?;
        let mut out = Vec::new();
        while !self.is("}") {
            if self.peek() == &Tok::Eof {
                return self.err("очікувалось '}'");
            }
            out.push(self.stmt()?);
        }
        self.next();
        self.depth -= 1;
        Ok(Arc::new(out))
    }

    fn stmt(&mut self) -> Result<Stmt, String> {
        let line = self.line();
        let kind = self.kind()?;
        if self.same_line() && !self.is("}") && self.peek() != &Tok::Eof {
            return self.err("кожна інструкція має бути з нового рядка");
        }
        Ok(Stmt { line, file: None, kind })
    }

    fn kind(&mut self) -> Result<Kind, String> {
        let word = match self.peek() {
            Tok::Id(s) => s.clone(),
            _ => String::new(),
        };
        if KEYWORDS.contains(&word.as_str()) && !["true", "false", "nil", "not", "burst"].contains(&word.as_str()) {
            self.next();
        }
        Ok(match word.as_str() {
            "let" | "flow" => {
                let n = self.name()?;
                self.want("=")?;
                let e = self.expr()?;
                if word == "let" { Kind::Let(n.into(), e) } else { Kind::Flow(n, e) }
            }
            "sync" => {
                let n = self.name()?;
                self.want("=")?;
                let e = self.expr()?;
                self.want("via")?;
                let mut ch = vec![self.name()?];
                while self.eat(",") {
                    ch.push(self.name()?);
                }
                Kind::Sync(n, e, ch)
            }
            "channel" => {
                let n = self.name()?;
                self.want("=")?;
                let k = self.name()?;
                self.want("(")?;
                Kind::Channel(n, k, self.list(")")?)
            }
            "device" => Kind::Device(self.expr()?),
            "fn" => {
                let n = self.name()?;
                self.want("(")?;
                let mut ps = Vec::new();
                while !self.eat(")") {
                    ps.push(self.name()?.into());
                    if !self.is(")") {
                        self.want(",")?;
                    }
                }
                Kind::Fn(n, ps, self.block()?)
            }
            "on" => {
                let n = self.name()?;
                Kind::On(n, self.block()?)
            }
            "if" => {
                let c = self.expr()?;
                let a = self.block()?;
                let b = if self.eat("else") {
                    if self.kw("if") {
                        self.enter()?;
                        let s = self.stmt()?;
                        self.depth -= 1;
                        Some(Arc::new(vec![s]))
                    } else {
                        Some(self.block()?)
                    }
                } else {
                    None
                };
                Kind::If(c, a, b)
            }
            "try" => {
                let a = self.block()?;
                self.want("else")?;
                let n = if self.is("{") { None } else { Some(self.name()?.into()) };
                Kind::Try(a, n, self.block()?)
            }
            "while" => {
                let c = self.expr()?;
                Kind::While(c, self.block()?)
            }
            "for" => {
                let n = self.name()?;
                self.want("in")?;
                let e = self.expr()?;
                Kind::For(n.into(), e, self.block()?)
            }
            "return" => {
                let none = !self.same_line() || self.is("}") || self.peek() == &Tok::Eof;
                Kind::Return(if none { None } else { Some(self.expr()?) })
            }
            "break" => Kind::Break,
            "import" => {
                let Tok::Lit(Value::Str(path)) = self.peek().clone() else { return self.err("очікувався файл модуля в лапках") };
                self.next();
                self.want("as")?;
                Kind::Import(path, self.name()?)
            }
            "space" => {
                let n = self.name()?;
                self.want("[")?;
                let mut axes = Vec::new();
                while !self.eat("]") {
                    let a = self.name()?;
                    let mut many = None;
                    if self.eat("*") {
                        match self.next() {
                            Tok::Lit(Value::Int(k)) if (1..=10_000).contains(&k) => many = Some(k as usize),
                            _ => return self.err("кількість осей: від 1 до 10000"),
                        }
                    }
                    axes.push((a, many));
                    if !self.is("]") {
                        self.want(",")?;
                    }
                }
                self.want("{")?;
                let mut cells = Vec::new();
                while !self.eat("}") {
                    let c = self.name()?;
                    self.want("=")?;
                    cells.push((c, self.expr()?));
                    if self.same_line() && !self.is("}") {
                        return self.err("кожне правило має бути з нового рядка");
                    }
                }
                Kind::Space(n, axes, cells)
            }
            _ => {
                let e = self.expr()?;
                if self.is("=") {
                    self.next();
                    let rhs = self.expr()?;
                    match e {
                        Expr::Var(n) => Kind::Assign(n, rhs),
                        Expr::Dim(n, d) => Kind::AssignDim(n, d, rhs),
                        Expr::Cell(Some(s), c, i) => Kind::Put(s, c, i, rhs),
                        e => match target(e) {
                            Some((n, path)) => Kind::SetAt(n, path, rhs),
                            None => return self.err("присвоїти можна лише імені, x@вимір, x[індекс], x.поле або простір.клітинка[...]"),
                        },
                    }
                } else {
                    Kind::Expr(e)
                }
            }
        })
    }

    fn list(&mut self, close: &str) -> Result<Vec<Expr>, String> {
        let mut v = Vec::new();
        while !self.eat(close) {
            v.push(self.expr()?);
            if !self.is(close) {
                self.want(",")?;
            }
        }
        Ok(v)
    }

    fn expr(&mut self) -> Result<Expr, String> {
        self.enter()?;
        let mut e = self.bin(0)?;
        // Конвеєр: `a |> f(b)` це `f(a, b)`. Може починати новий рядок
        while self.eat("|>") {
            let n = self.name()?;
            let args = if self.is("(") && self.same_line() {
                self.next();
                self.call_args()?
            } else {
                (vec![], None)
            };
            e = self.call(n, Some(e), args)?;
        }
        self.depth -= 1;
        Ok(e)
    }

    /// Аргументи виклику; останнім може бути стрілка `x => вираз`.
    fn call_args(&mut self) -> Result<Args, String> {
        let mut v = Vec::new();
        while !self.eat(")") {
            if matches!(self.t.get(self.i + 1), Some((Tok::Sym("=>"), _))) {
                let n = self.name()?;
                self.next();
                self.arrow_count += 1;
                let id = format!("{}#{}", n, self.arrow_count);
                self.arrows.push((n, id.clone()));
                let body = self.expr()?;
                self.arrows.pop();
                self.want(")")?;
                return Ok((v, Some((id, body))));
            }
            v.push(self.expr()?);
            if !self.is(")") {
                self.want(",")?;
            }
        }
        Ok((v, None))
    }

    fn call(&self, n: String, first: Option<Expr>, (args, arrow): Args) -> Result<Expr, String> {
        let mut all: Vec<Expr> = first.into_iter().chain(args).collect();
        let Some((var, body)) = arrow else { return Ok(Expr::Call(n, all)) };
        let Some(op) = ARROWS.iter().find(|a| **a == n) else {
            return self.err(&format!("стрілку => приймають лише {}", ARROWS.join(", ")));
        };
        match (all.pop(), all.is_empty()) {
            (Some(src), true) => Ok(Expr::Each(op, Box::new(src), var.into(), Box::new(body))),
            _ => self.err(&format!("{}(значення, x => вираз)", n)),
        }
    }
    fn arrow_var(&self, n: &str) -> Option<&String> {
        self.arrows.iter().rev().find(|a| a.0 == n).map(|a| &a.1)
    }

    fn bin(&mut self, lvl: usize) -> Result<Expr, String> {
        const L: &[&[&str]] = &[
            &["or"],
            &["and"],
            &["==", "!=", "<=", ">=", "<", ">"],
            &["+", "-"],
            &["*", "/", "%"],
        ];
        if lvl == L.len() {
            return self.unary();
        }
        let mut a = self.bin(lvl + 1)?;
        // Оператор має стояти в тому ж рядку, що й лівий операнд
        while let Some(op) = L[lvl].iter().find(|o| self.same_line() && (self.is(o) || self.kw(o))) {
            self.next();
            a = Expr::Bin(op, Box::new(a), Box::new(self.bin(lvl + 1)?));
        }
        Ok(a)
    }

    fn unary(&mut self) -> Result<Expr, String> {
        for op in ["-", "not"] {
            if self.eat(op) {
                self.enter()?;
                let e = self.unary()?;
                self.depth -= 1;
                return Ok(Expr::Un(op, Box::new(e)));
            }
        }
        let mut e = self.atom()?;
        while (self.is("[") || self.is(".")) && self.same_line() {
            if self.eat(".") {
                e = Expr::Index(Box::new(e), Box::new(Expr::Lit(Value::Str(self.name()?))));
                continue;
            }
            if let Expr::Var(n) = e {
                e = Expr::Cell(None, n, self.ixs()?);
                continue;
            }
            self.next();
            let i = self.expr()?;
            self.want("]")?;
            e = Expr::Index(Box::new(e), Box::new(i));
        }
        Ok(e)
    }

    fn ixs(&mut self) -> Result<Vec<Ix>, String> {
        self.want("[")?;
        let mut v = Vec::new();
        while !self.eat("]") {
            let named = matches!(self.t.get(self.i + 1), Some((Tok::Sym(":"), _)));
            let axis = if named { Some(self.name()?) } else { None };
            if named {
                self.next();
            }
            let from = self.expr()?;
            let to = if self.eat("..") { Some(self.expr()?) } else { None };
            v.push(Ix { axis, from, to });
            if !self.is("]") {
                self.want(",")?;
            }
        }
        if v.is_empty() { self.err("порожні дужки []") } else { Ok(v) }
    }

    fn if_expr(&mut self) -> Result<Expr, String> {
        self.enter()?;
        let c = self.expr()?;
        self.want("{")?;
        let a = self.expr()?;
        self.want("}")?;
        if !self.eat("else") {
            return self.err("у виразі if потрібне else");
        }
        let b = if self.eat("if") {
            self.if_expr()?
        } else {
            self.want("{")?;
            let b = self.expr()?;
            self.want("}")?;
            b
        };
        self.depth -= 1;
        Ok(Expr::If(Box::new(c), Box::new(a), Box::new(b)))
    }

    fn atom(&mut self) -> Result<Expr, String> {
        if self.eat("(") {
            let e = self.expr()?;
            self.want(")")?;
            return Ok(e);
        }
        if self.eat("[") {
            return Ok(Expr::List(self.list("]")?));
        }
        if self.eat("{") {
            let mut v = Vec::new();
            while !self.eat("}") {
                let named = matches!(self.t.get(self.i + 1), Some((Tok::Sym(":"), _)));
                let k = match self.peek().clone() {
                    Tok::Id(k) if named => {
                        self.next();
                        Expr::Lit(Value::Str(k))
                    }
                    _ => self.expr()?,
                };
                self.want(":")?;
                v.push((k, self.expr()?));
                if !self.is("}") {
                    self.want(",")?;
                }
            }
            return Ok(Expr::Map(v));
        }
        let burst = self.eat("burst");
        if burst && !self.is("{") {
            return self.err("очікувалось '{' після burst");
        }
        if self.eat("?{") || (burst && self.eat("{")) {
            let mut v = Vec::new();
            while !self.eat("}") {
                let a = self.expr()?;
                self.want(":")?;
                v.push((a, self.expr()?));
                if !self.is("}") {
                    self.want(",")?;
                }
            }
            return Ok(if burst { Expr::Burst(v) } else { Expr::Maybe(v) });
        }
        if self.eat("if") {
            return self.if_expr();
        }
        if self.eat("try") {
            self.want("{")?;
            let a = self.expr()?;
            self.want("}")?;
            self.want("else")?;
            let n = if self.is("{") { None } else { Some(self.name()?) };
            let id = n.map(|n| {
                self.arrow_count += 1;
                let id = format!("{}#{}", n, self.arrow_count);
                self.arrows.push((n, id.clone()));
                id
            });
            self.want("{")?;
            let b = self.expr()?;
            self.want("}")?;
            if id.is_some() {
                self.arrows.pop();
            }
            return Ok(Expr::Try(Box::new(a), id.map(|i| i.into()), Box::new(b)));
        }
        for (k, v) in [("true", Value::Bool(true)), ("false", Value::Bool(false)), ("nil", Value::Nil)] {
            if self.eat(k) {
                return Ok(Expr::Lit(v));
            }
        }
        if let Tok::Lit(v) = self.peek().clone() {
            self.next();
            return Ok(Expr::Lit(v));
        }
        let n = match self.name() {
            Ok(n) => n,
            Err(_) => return self.err("очікувався вираз"),
        };
        if self.is("(") && self.same_line() {
            self.next();
            if n == "near" || n == "around" {
                let name = self.name()?;
                let ixs = if self.is("[") { self.ixs()? } else { vec![] };
                let mut axes = Vec::new();
                while self.eat(",") {
                    axes.push(self.name()?);
                }
                self.want(")")?;
                return Ok(Expr::Near { diag: n == "around", name, ixs, axes });
            }
            let args = self.call_args()?;
            return self.call(n, None, args);
        }
        if self.is(".") && self.same_line() {
            let mut path = vec![self.arrow_var(&n).cloned().unwrap_or(n)];
            while self.is(".") && self.same_line() {
                self.next();
                path.push(self.name()?);
            }
            let last = path.pop().unwrap_or_default();
            if self.is("(") && self.same_line() {
                self.next();
                let args = self.call_args()?;
                return self.call(format!("{}.{}", path.join("."), last), None, args);
            }
            if self.is("[") && self.same_line() {
                return Ok(Expr::Cell(Some(path.join(".")), last, self.ixs()?));
            }
            path.push(last);
            let mut path = path.into_iter();
            let root = Expr::Var(path.next().unwrap_or_default());
            return Ok(path.fold(root, |e, f| Expr::Index(Box::new(e), Box::new(Expr::Lit(Value::Str(f))))));
        }
        if self.eat("@") {
            // Після @ дозволене й ключове слово: alert@via
            let Tok::Id(d) = self.peek().clone() else { return self.err("очікувалась назва виміру") };
            self.next();
            if self.arrow_var(&n).is_some() {
                return self.err("змінна стрілки не має вимірів");
            }
            return Ok(Expr::Dim(n, d));
        }
        Ok(Expr::Var(self.arrow_var(&n).cloned().unwrap_or(n)))
    }
}

/// Один звичайний індекс, без осі та діапазону.
pub fn plain_ix(l: &[Ix]) -> Option<&Expr> {
    match l {
        [Ix { axis: None, from, to: None }] => Some(from),
        _ => None,
    }
}

/// Розкладає ліву частину присвоєння на змінну та шлях усередину неї.
fn target(e: Expr) -> Option<(String, Vec<Expr>)> {
    match e {
        Expr::Var(n) => Some((n, vec![])),
        Expr::Index(a, i) => {
            let (n, mut path) = target(*a)?;
            path.push(*i);
            Some((n, path))
        }
        Expr::Cell(None, n, l) => Some((n, vec![plain_ix(&l)?.clone()])),
        Expr::Cell(Some(s), c, l) => {
            let mut names = s.split('.').chain([c.as_str()]);
            let root = names.next()?.to_string();
            let mut path: Vec<Expr> = names.map(|f| Expr::Lit(Value::Str(f.into()))).collect();
            path.push(plain_ix(&l)?.clone());
            Some((root, path))
        }
        _ => None,
    }
}

/// Обходить вираз разом з усіма вкладеними.
pub fn each_expr(e: &Expr, f: &mut dyn FnMut(&Expr)) {
    f(e);
    let ixs = |l: &Vec<Ix>, f: &mut dyn FnMut(&Expr)| {
        for i in l {
            each_expr(&i.from, f);
            if let Some(t) = &i.to {
                each_expr(t, f);
            }
        }
    };
    match e {
        Expr::Lit(_) | Expr::Var(_) | Expr::Dim(..) => {}
        Expr::List(l) | Expr::Call(_, l) => l.iter().for_each(|e| each_expr(e, f)),
        Expr::Maybe(l) | Expr::Burst(l) | Expr::Map(l) => l.iter().for_each(|(a, b)| {
            each_expr(a, f);
            each_expr(b, f);
        }),
        Expr::Un(_, a) => each_expr(a, f),
        Expr::Bin(_, a, b) | Expr::Index(a, b) | Expr::Each(_, a, _, b) | Expr::Try(a, _, b) => {
            each_expr(a, f);
            each_expr(b, f);
        }
        Expr::If(a, b, c) => [a, b, c].into_iter().for_each(|e| each_expr(e, f)),
        Expr::Cell(_, _, l) | Expr::Near { ixs: l, .. } => ixs(l, f),
    }
}

pub fn each_in_block(b: &Block, f: &mut dyn FnMut(&Expr)) {
    for s in b.iter() {
        match &s.kind {
            Kind::Let(_, e) | Kind::Assign(_, e) | Kind::AssignDim(_, _, e) | Kind::Flow(_, e) | Kind::Sync(_, e, _)
            | Kind::Device(e) | Kind::Return(Some(e)) | Kind::Expr(e) => each_expr(e, f),
            Kind::Channel(_, _, l) => l.iter().for_each(|e| each_expr(e, f)),
            Kind::Fn(_, _, b) | Kind::On(_, b) => each_in_block(b, f),
            Kind::If(c, a, b) => {
                each_expr(c, f);
                each_in_block(a, f);
                if let Some(b) = b {
                    each_in_block(b, f);
                }
            }
            Kind::Try(a, _, b) => {
                each_in_block(a, f);
                each_in_block(b, f);
            }
            Kind::While(c, b) | Kind::For(_, c, b) => {
                each_expr(c, f);
                each_in_block(b, f);
            }
            Kind::Space(_, _, l) => l.iter().for_each(|(_, e)| each_expr(e, f)),
            Kind::Put(s, c, i, e) => {
                each_expr(&Expr::Cell(Some(s.clone()), c.clone(), i.clone()), f);
                each_expr(e, f);
            }
            Kind::SetAt(n, l, e) => {
                each_expr(&Expr::Var(n.clone()), f);
                l.iter().for_each(|e| each_expr(e, f));
                each_expr(e, f);
            }
            Kind::Return(None) | Kind::Break | Kind::Import(..) => {}
        }
    }
}
