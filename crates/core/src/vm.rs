//! Швидкий виконавець звичайних функцій.
//! Функція, що працює лише зі своїми змінними, один раз перекладається у форму, де кожна
//! змінна має номер комірки, а не ім'я. Такі функції нічого не змінюють назовні, тому за
//! будь-якої несподіванки (помилка, невідоме ім'я) результат відкидається, і ту саму роботу
//! виконує звичайний шлях в `interp.rs`: з тими самими правилами й точним текстом помилки.
use crate::interp::{binop, index, lift2, unop, Interp};
use crate::parser::{plain_ix, Block, Expr, Kind};
use crate::value::{Value, MAX_DEPTH};
use std::collections::HashMap;
use std::sync::Arc;

/// «Не вийшло швидко».
pub struct Bail;
type R<T> = Result<T, Bail>;

/// Чисті вбудовані функції: нічого не друкують, не читають час і випадковість.
const PURE: &[&str] = &[
    "len", "sum", "avg", "min", "max", "count", "any", "all", "join", "push", "range", "zeros", "linspace", "text", "type",
    "pi", "sqrt", "sin", "cos", "abs", "floor", "round", "div", "bit", "keys", "values", "has", "get", "remove", "to_json",
    "from_json", "split", "trim", "upper", "lower", "replace", "contains", "num", "slice", "sort", "expect", "chance",
    "likely", "entropy", "fail", "qdot", "qsum", "qmean", "qmin", "qmax", "dequant", "quant8", "quant4", "size", "point",
];
/// Після стількох відмов функція завжди йде звичайним шляхом.
const MAX_BAILS: u32 = 3;

#[derive(Clone, Copy, PartialEq)]
enum Op {
    Add,
    Sub,
    Mul,
    Rem,
    Lt,
    Gt,
    Le,
    Ge,
    Eq,
    Ne,
    Other,
}

enum C {
    K(Value),
    L(usize),
    G(String),
    Un(&'static str, Box<C>),
    Bin(Op, &'static str, Box<C>, Box<C>),
    /// true = and
    Logic(bool, Box<C>, Box<C>),
    If(Box<C>, Box<C>, Box<C>),
    List(Vec<C>),
    Map(Vec<(C, C)>),
    At(Box<C>, Box<C>),
    Len(Box<C>),
    /// true = map, false = filter: джерело, комірка змінної, тіло.
    Arrow(bool, Box<C>, usize, Box<C>),
    Call(usize, Vec<C>),
    Built(String, Vec<C>),
}

enum S {
    Set(usize, C),
    Push(usize, C),
    SetAt(usize, Vec<C>, C),
    If(C, Vec<S>, Vec<S>),
    While(C, Vec<S>),
    Range(usize, C, C, Vec<S>),
    Each(usize, C, Vec<S>),
    Return(Option<C>),
    Break,
    Do(C),
}

pub struct Prog {
    args: usize,
    slots: usize,
    body: Vec<S>,
}

/// Перекладені функції. Скидається, коли програма додає нові функції.
#[derive(Default)]
pub struct Cache {
    ids: HashMap<String, usize>,
    /// None: функцію не можна перекласти (або ще перекладається).
    progs: Vec<Option<Arc<Prog>>>,
    bails: Vec<u32>,
}

enum Flow {
    Next,
    Break,
    Return(Value),
}

// ---------- Переклад ----------
struct Build<'a> {
    i: &'a mut Interp,
    /// Видимі змінні за областями та їхні комірки.
    scopes: Vec<Vec<(String, usize)>>,
    slots: usize,
}

fn compile(i: &mut Interp, name: &str) -> usize {
    if let Some(id) = i.vm.ids.get(name) {
        return *id;
    }
    let id = i.vm.progs.len();
    i.vm.ids.insert(name.into(), id);
    i.vm.progs.push(None);
    i.vm.bails.push(0);
    if let Some(f) = i.fns.get(name).cloned() {
        let ps = f.0.iter().enumerate().map(|(k, p)| (p.to_string(), k)).collect();
        let mut b = Build { i, scopes: vec![ps], slots: f.0.len() };
        if let Some(body) = b.stmts(&f.1) {
            let slots = b.slots;
            i.vm.progs[id] = Some(Arc::new(Prog { args: f.0.len(), slots, body }));
        }
    }
    id
}

impl Build<'_> {
    fn local(&self, n: &str) -> Option<usize> {
        self.scopes.iter().rev().find_map(|s| s.iter().rev().find(|x| x.0 == n)).map(|x| x.1)
    }
    fn slot(&mut self, n: &str) -> usize {
        let cur = self.scopes.last_mut().unwrap();
        if let Some(x) = cur.iter().find(|x| x.0 == n) {
            return x.1;
        }
        cur.push((n.into(), self.slots));
        self.slots += 1;
        self.slots - 1
    }
    fn block(&mut self, b: &Block) -> Option<Vec<S>> {
        self.scopes.push(vec![]);
        let r = self.stmts(b);
        self.scopes.pop();
        r
    }
    fn stmts(&mut self, b: &Block) -> Option<Vec<S>> {
        b.iter().map(|s| self.stmt(&s.kind)).collect()
    }
    fn stmt(&mut self, k: &Kind) -> Option<S> {
        Some(match k {
            Kind::Let(n, e) => {
                let e = self.expr(e)?;
                S::Set(self.slot(n), e)
            }
            Kind::Assign(n, e) => {
                let at = self.local(n)?;
                match e {
                    Expr::Call(f, a) if f == "push" && !self.i.fns.contains_key("push") => match a.as_slice() {
                        [Expr::Var(m), v] if m == n => S::Push(at, self.expr(v)?),
                        _ => S::Set(at, self.expr(e)?),
                    },
                    _ => S::Set(at, self.expr(e)?),
                }
            }
            Kind::SetAt(n, path, e) => S::SetAt(self.local(n)?, self.all(path)?, self.expr(e)?),
            Kind::If(c, a, b) => {
                let c = self.expr(c)?;
                let a = self.block(a)?;
                S::If(c, a, b.as_ref().map_or(Some(vec![]), |b| self.block(b))?)
            }
            Kind::While(c, b) => S::While(self.expr(c)?, self.block(b)?),
            Kind::For(n, e, b) => {
                let range = match e {
                    Expr::Call(f, a) if f == "range" && a.len() == 2 && !self.i.fns.contains_key("range") => {
                        Some((self.expr(&a[0])?, self.expr(&a[1])?))
                    }
                    _ => None,
                };
                let all = if range.is_none() { Some(self.expr(e)?) } else { None };
                self.scopes.push(vec![]);
                let at = self.slot(n);
                let b = self.stmts(b);
                self.scopes.pop();
                match (range, all) {
                    (Some((x, y)), _) => S::Range(at, x, y, b?),
                    (_, Some(e)) => S::Each(at, e, b?),
                    _ => return None,
                }
            }
            Kind::Return(e) => S::Return(match e {
                Some(e) => Some(self.expr(e)?),
                None => None,
            }),
            Kind::Break => S::Break,
            Kind::Expr(e) => S::Do(self.expr(e)?),
            _ => return None,
        })
    }
    fn all(&mut self, l: &[Expr]) -> Option<Vec<C>> {
        l.iter().map(|e| self.expr(e)).collect()
    }
    fn var(&self, n: &str) -> C {
        self.local(n).map_or_else(|| C::G(n.into()), C::L)
    }
    fn expr(&mut self, e: &Expr) -> Option<C> {
        let op = |o: &str| match o {
            "+" => Op::Add,
            "-" => Op::Sub,
            "*" => Op::Mul,
            "%" => Op::Rem,
            "<" => Op::Lt,
            ">" => Op::Gt,
            "<=" => Op::Le,
            ">=" => Op::Ge,
            "==" => Op::Eq,
            "!=" => Op::Ne,
            _ => Op::Other,
        };
        Some(match e {
            Expr::Lit(v) => C::K(v.clone()),
            Expr::Var(n) => self.var(n),
            Expr::Un(o, a) => C::Un(o, Box::new(self.expr(a)?)),
            Expr::Bin(o @ ("and" | "or"), a, b) => C::Logic(*o == "and", Box::new(self.expr(a)?), Box::new(self.expr(b)?)),
            Expr::Bin(o, a, b) => C::Bin(op(o), o, Box::new(self.expr(a)?), Box::new(self.expr(b)?)),
            Expr::If(c, a, b) => C::If(Box::new(self.expr(c)?), Box::new(self.expr(a)?), Box::new(self.expr(b)?)),
            Expr::List(l) => C::List(self.all(l)?),
            Expr::Map(l) => C::Map(l.iter().map(|(k, v)| Some((self.expr(k)?, self.expr(v)?))).collect::<Option<_>>()?),
            Expr::Each(op @ ("map" | "filter"), src, var, body) => {
                let src = Box::new(self.expr(src)?);
                let at = self.slot(var);
                C::Arrow(*op == "map", src, at, Box::new(self.expr(body)?))
            }
            Expr::Index(a, i) => C::At(Box::new(self.expr(a)?), Box::new(self.expr(i)?)),
            Expr::Cell(None, n, l) => C::At(Box::new(self.var(n)), Box::new(self.expr(plain_ix(l)?)?)),
            // `a.b[i]` для локальної змінної; простори й глобальні лишаються звичайному шляху
            Expr::Cell(Some(s), c, l) => {
                let mut path = s.split('.');
                let mut at = C::L(self.local(path.next()?)?);
                if self.i.sp.spaces.contains_key(s) {
                    return None;
                }
                for f in path.chain([c.as_str()]) {
                    at = C::At(Box::new(at), Box::new(C::K(Value::Str(f.into()))));
                }
                C::At(Box::new(at), Box::new(self.expr(plain_ix(l)?)?))
            }
            Expr::Call(n, a) => {
                let args = self.all(a)?;
                if let Some(f) = self.i.fns.get(n) {
                    if f.0.len() != args.len() {
                        return None;
                    }
                    let known = self.i.vm.ids.contains_key(n);
                    let id = compile(self.i, n);
                    // Функція, що саме перекладається (рекурсія), перевіриться під час виклику
                    if !known && self.i.vm.progs[id].is_none() {
                        return None;
                    }
                    C::Call(id, args)
                } else if n == "len" && args.len() == 1 {
                    C::Len(Box::new(args.into_iter().next()?))
                } else if PURE.contains(&n.as_str()) {
                    C::Built(n.clone(), args)
                } else {
                    return None;
                }
            }
            _ => return None,
        })
    }
}

// ---------- Виконання ----------
struct Run<'a> {
    i: &'a mut Interp,
    st: Vec<Value>,
    depth: usize,
}

/// None: функцію треба виконати звичайним шляхом.
pub fn call(i: &mut Interp, name: &str, args: &[Value]) -> Option<Value> {
    let id = compile(i, name);
    let p = i.vm.progs[id].clone()?;
    if i.vm.bails[id] >= MAX_BAILS || p.args != args.len() {
        return None;
    }
    let depth = i.depth;
    let mut r = Run { i, st: args.to_vec(), depth };
    match r.enter(&p, 0) {
        Ok(v) => Some(v),
        Err(Bail) => {
            i.vm.bails[id] += 1;
            None
        }
    }
}

fn int(op: Op, a: i64, b: i64) -> Option<Value> {
    Some(match op {
        Op::Add => Value::Int(a.checked_add(b)?),
        Op::Sub => Value::Int(a.checked_sub(b)?),
        Op::Mul => Value::Int(a.checked_mul(b)?),
        Op::Rem => Value::Int(a.checked_rem(b)?),
        Op::Lt => Value::Bool(a < b),
        Op::Gt => Value::Bool(a > b),
        Op::Le => Value::Bool(a <= b),
        Op::Ge => Value::Bool(a >= b),
        Op::Eq => Value::Bool(a == b),
        Op::Ne => Value::Bool(a != b),
        Op::Other => return None,
    })
}
/// Дійсні числа; `/` та решта йдуть загальним шляхом.
fn float(op: Op, a: f64, b: f64) -> Option<Value> {
    Some(match op {
        Op::Add => Value::Float(a + b),
        Op::Sub => Value::Float(a - b),
        Op::Mul => Value::Float(a * b),
        Op::Lt => Value::Bool(a < b),
        Op::Gt => Value::Bool(a > b),
        Op::Le => Value::Bool(a <= b),
        Op::Ge => Value::Bool(a >= b),
        _ => return None,
    })
}
fn shallow(v: Value) -> R<Value> {
    if v.depth() > MAX_DEPTH { Err(Bail) } else { Ok(v) }
}

impl Run<'_> {
    fn enter(&mut self, p: &Prog, base: usize) -> R<Value> {
        if self.depth >= 2000 || self.i.tick().is_err() {
            return Err(Bail);
        }
        self.depth += 1;
        self.st.resize(base + p.slots, Value::Nil);
        let r = self.stmts(&p.body, base);
        self.st.truncate(base);
        self.depth -= 1;
        match r? {
            Flow::Return(v) => Ok(v),
            Flow::Next => Ok(Value::Nil),
            Flow::Break => Err(Bail),
        }
    }

    fn stmts(&mut self, l: &[S], b: usize) -> R<Flow> {
        for s in l {
            match self.stmt(s, b)? {
                Flow::Next => {}
                f => return Ok(f),
            }
        }
        Ok(Flow::Next)
    }

    fn stmt(&mut self, s: &S, b: usize) -> R<Flow> {
        match s {
            S::Set(at, e) => self.st[b + at] = self.get(e, b)?,
            S::Push(at, e) => {
                let v = self.get(e, b)?;
                let Value::List(l) = &mut self.st[b + at] else { return Err(Bail) };
                if v.depth() >= MAX_DEPTH {
                    return Err(Bail);
                }
                Arc::make_mut(l).push(v);
            }
            S::SetAt(at, path, e) => {
                let v = self.get(e, b)?;
                let path = self.all(path, b)?;
                let slot = &mut self.st[b + at];
                slot.set_at(&path, v).map_err(|_| Bail)?;
                if slot.depth() > MAX_DEPTH {
                    return Err(Bail);
                }
            }
            S::If(c, x, y) => {
                let l = if self.test(c, b)? { x } else { y };
                return self.stmts(l, b);
            }
            S::While(c, l) => {
                while self.test(c, b)? {
                    self.i.tick().map_err(|_| Bail)?;
                    match self.stmts(l, b)? {
                        Flow::Next => {}
                        Flow::Break => break,
                        f => return Ok(f),
                    }
                }
            }
            S::Range(at, x, y, l) => {
                let (Value::Int(x), Value::Int(y)) = (self.get(x, b)?, self.get(y, b)?) else { return Err(Bail) };
                if y.saturating_sub(x) > 10_000_000 {
                    return Err(Bail);
                }
                for k in x..y {
                    self.i.tick().map_err(|_| Bail)?;
                    self.st[b + at] = Value::Int(k);
                    match self.stmts(l, b)? {
                        Flow::Next => {}
                        Flow::Break => break,
                        f => return Ok(f),
                    }
                }
            }
            S::Each(at, e, l) => {
                let all = match self.get(e, b)? {
                    m @ Value::Map(_) => self.i.call("keys", vec![m]).map_err(|_| Bail)?,
                    v => v,
                };
                let Value::List(all) = all else { return Err(Bail) };
                for v in all.iter() {
                    self.i.tick().map_err(|_| Bail)?;
                    self.st[b + at] = v.clone();
                    match self.stmts(l, b)? {
                        Flow::Next => {}
                        Flow::Break => break,
                        f => return Ok(f),
                    }
                }
            }
            S::Return(None) => return Ok(Flow::Return(Value::Nil)),
            S::Return(Some(e)) => return Ok(Flow::Return(self.get(e, b)?)),
            S::Break => return Ok(Flow::Break),
            S::Do(e) => {
                self.get(e, b)?;
            }
        }
        Ok(Flow::Next)
    }

    fn all(&mut self, l: &[C], b: usize) -> R<Vec<Value>> {
        let mut out = Vec::with_capacity(l.len());
        for e in l {
            out.push(self.get(e, b)?);
        }
        Ok(out)
    }
    fn test(&mut self, c: &C, b: usize) -> R<bool> {
        match self.get(c, b)? {
            Value::Bool(x) => Ok(x),
            _ => Err(Bail),
        }
    }
    fn global(&mut self, n: &str) -> R<&Value> {
        self.i.sp.global_read(n);
        self.i.globals.get(n).ok_or(Bail)
    }
    /// Змінна або стала без копіювання.
    fn peek<'s>(&'s self, c: &'s C, b: usize) -> Option<&'s Value> {
        match c {
            C::K(v) => Some(v),
            C::L(at) => Some(&self.st[b + at]),
            _ => None,
        }
    }

    fn get(&mut self, c: &C, b: usize) -> R<Value> {
        Ok(match c {
            C::K(v) => v.clone(),
            C::L(at) => self.st[b + at].clone(),
            C::G(n) => self.global(n)?.clone(),
            C::Bin(op, name, x, y) => {
                if let (Some(x), Some(y)) = (self.peek(x, b), self.peek(y, b)) {
                    return pair(*op, name, x, y);
                }
                let x = self.get(x, b)?;
                if let Some(y) = self.peek(y, b) {
                    return pair(*op, name, &x, y);
                }
                let y = self.get(y, b)?;
                return pair(*op, name, &x, &y);
            }
            C::Un(op, a) => unop(op, &self.get(a, b)?).map_err(|_| Bail)?,
            C::Logic(and, x, y) => {
                if self.test(x, b)? != *and {
                    return Ok(Value::Bool(!*and));
                }
                Value::Bool(self.test(y, b)?)
            }
            C::If(c, x, y) => {
                let e = if self.test(c, b)? { x } else { y };
                return self.get(e, b);
            }
            C::List(l) => shallow(Value::list(self.all(l, b)?))?,
            C::Map(l) => {
                let mut m = Vec::with_capacity(l.len());
                for (k, v) in l {
                    let Value::Str(k) = self.get(k, b)? else { return Err(Bail) };
                    m.push((k, self.get(v, b)?));
                }
                shallow(Value::map(m))?
            }
            C::At(l, i) => {
                let i = self.get(i, b)?;
                let v = if let Some(l) = self.peek(l, b) {
                    index(l, &i)
                } else if let C::G(n) = &**l {
                    index(self.global(n)?, &i)
                } else {
                    index(&self.get(l, b)?, &i)
                };
                v.map_err(|_| Bail)?
            }
            C::Len(l) => match self.peek(l, b) {
                Some(Value::List(l)) => Value::Int(l.len() as i64),
                _ => {
                    let v = self.get(l, b)?;
                    self.i.call("len", vec![v]).map_err(|_| Bail)?
                }
            },
            C::Arrow(map, src, at, body) => {
                let Value::List(l) = self.get(src, b)? else { return Err(Bail) };
                let alone = self.i.may_spread();
                let start = std::time::Instant::now();
                let mut out = Vec::with_capacity(if *map { l.len() } else { 0 });
                for (k, v) in l.iter().enumerate() {
                    self.i.tick().map_err(|_| Bail)?;
                    // Довгу стрілку вигідніше віддати звичайному шляху: він розділить її між ядрами
                    if alone && k > 0 && (k < 16 || k % 16 == 0) && crate::interp::worth_spreading(start.elapsed(), k, l.len()) {
                        return Err(Bail);
                    }
                    self.st[b + at] = v.clone();
                    if *map {
                        out.push(self.get(body, b)?);
                    } else if self.test(body, b)? {
                        out.push(v.clone());
                    }
                }
                shallow(Value::list(out))?
            }
            C::Call(id, args) => {
                // Аргументи одразу лягають у комірки нової функції
                let base = self.st.len();
                for a in args {
                    let v = self.get(a, b)?;
                    self.st.push(v);
                }
                let p = self.i.vm.progs[*id].clone().ok_or(Bail)?;
                return self.enter(&p, base);
            }
            C::Built(n, args) => {
                let args = self.all(args, b)?;
                shallow(self.i.call(n, args).map_err(|_| Bail)?)?
            }
        })
    }
}

fn pair(op: Op, name: &str, a: &Value, b: &Value) -> R<Value> {
    let quick = match (a, b) {
        (Value::Int(a), Value::Int(b)) => int(op, *a, *b),
        (Value::Float(a), Value::Float(b)) => float(op, *a, *b),
        _ => None,
    };
    match quick {
        Some(v) => Ok(v),
        None => shallow(lift2(a, b, &|a, b| binop(name, a, b)).map_err(|_| Bail)?),
    }
}
