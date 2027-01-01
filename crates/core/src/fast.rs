//! Плоский векторний рушій просторів.
//! Правило виконується над суцільними масивами чисел (колонками), а не над окремими точками.
//! Кожна функція повертає None, коли випадок заскладний або стається помилка: тоді область
//! рахує звичайний шлях в `interp.rs`, який дає той самий результат або точну помилку.
use crate::interp::{binop, fold, lift2, same, unop, FnDef};
use crate::parser::{each_expr, Expr, Ix, Kind};
use crate::space::{Coord, Point, Space, SpaceState};
use crate::value::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

pub const FOLDS: &[&str] = &["sum", "avg", "min", "max", "count", "any", "all"];
/// Розмір шматка, що вміщується в кеш процесора.
const CHUNK: usize = 1 << 14;
const MAX_DEPTH: usize = 2000;

/// Колонка: значення одного виразу для всіх точок області.
#[derive(Clone, Debug)]
pub enum Col {
    /// Однакове всюди.
    K(Value),
    I(Vec<i64>),
    F(Vec<f64>),
    B(Vec<bool>),
    /// Словник: індекс замість тексту чи іншого значення.
    D(Vec<u32>, Vec<Value>),
    V(Vec<Value>),
}
type C = Arc<Col>;
/// Шматки області по порядку: колонка та кількість точок у ній.
pub type Cols = Vec<(C, usize)>;

/// Число з масиву або стала.
enum Src<'a, T> {
    S(&'a [T]),
    K(T),
}

impl Col {
    fn at(&self, i: usize) -> Value {
        match self {
            Col::K(v) => v.clone(),
            Col::I(x) => Value::Int(x[i]),
            Col::F(x) => Value::Float(x[i]),
            Col::B(x) => Value::Bool(x[i]),
            Col::D(x, d) => d[x[i] as usize].clone(),
            Col::V(x) => x[i].clone(),
        }
    }
    pub fn values(&self, n: usize) -> Vec<Value> {
        (0..n).map(|i| self.at(i)).collect()
    }
    fn ints(&self) -> Option<Src<'_, i64>> {
        match self {
            Col::K(Value::Int(k)) => Some(Src::K(*k)),
            Col::I(x) => Some(Src::S(x)),
            _ => None,
        }
    }
    fn bools(&self) -> Option<Src<'_, bool>> {
        match self {
            Col::K(Value::Bool(k)) => Some(Src::K(*k)),
            Col::B(x) => Some(Src::S(x)),
            _ => None,
        }
    }
    /// Дійсні числа; цілі перетворюються.
    fn floats(&self) -> Option<std::borrow::Cow<'_, [f64]>> {
        match self {
            Col::F(x) => Some(x.as_slice().into()),
            Col::I(x) => Some(x.iter().map(|&v| v as f64).collect::<Vec<_>>().into()),
            _ => None,
        }
    }
    fn is_float(&self) -> bool {
        matches!(self, Col::F(_) | Col::K(Value::Float(_)))
    }
    fn pick(&self, idx: &[usize]) -> Col {
        match self {
            Col::K(v) => Col::K(v.clone()),
            Col::I(x) => Col::I(idx.iter().map(|&i| x[i]).collect()),
            Col::F(x) => Col::F(idx.iter().map(|&i| x[i]).collect()),
            Col::B(x) => Col::B(idx.iter().map(|&i| x[i]).collect()),
            Col::D(x, d) => Col::D(idx.iter().map(|&i| x[i]).collect(), d.clone()),
            Col::V(x) => Col::V(idx.iter().map(|&i| x[i].clone()).collect()),
        }
    }
    pub fn count_eq(&self, v: &Value, n: usize) -> usize {
        match (self, v) {
            (Col::K(k), v) => if same(k, v) { n } else { 0 },
            (Col::I(x), Value::Int(k)) => x.iter().filter(|x| *x == k).count(),
            (Col::D(x, d), v) => {
                let hit: Vec<bool> = d.iter().map(|d| same(d, v)).collect();
                x.iter().filter(|i| hit[**i as usize]).count()
            }
            _ => (0..n).filter(|&i| same(&self.at(i), v)).count(),
        }
    }
    /// Довжина числового стовпця.
    fn dense_len(&self) -> Option<usize> {
        match self {
            Col::I(x) => Some(x.len()),
            Col::F(x) => Some(x.len()),
            _ => None,
        }
    }
    /// Розгортає сталу, щоб колонка мала n елементів.
    fn dense(self, n: usize) -> Col {
        match self {
            Col::K(Value::Int(k)) => Col::I(vec![k; n]),
            Col::K(Value::Float(k)) => Col::F(vec![k; n]),
            Col::K(Value::Bool(k)) => Col::B(vec![k; n]),
            Col::K(v) => Col::D(vec![0; n], vec![v]),
            c => c,
        }
    }
}

/// Приводить дві колонки до одного виду.
fn unify(a: &Col, na: usize, b: &Col, nb: usize) -> (Col, Col) {
    let (a, b) = (a.clone().dense(na), b.clone().dense(nb));
    match (a, b) {
        (a @ Col::I(_), b @ Col::I(_)) | (a @ Col::F(_), b @ Col::F(_)) | (a @ Col::B(_), b @ Col::B(_)) => (a, b),
        (Col::D(x, mut d), Col::D(y, e)) if d.len() + e.len() <= 256 => {
            let map: Vec<u32> = e
                .into_iter()
                .map(|v| {
                    d.iter().position(|o| *o == v).unwrap_or_else(|| {
                        d.push(v);
                        d.len() - 1
                    }) as u32
                })
                .collect();
            (Col::D(x, d.clone()), Col::D(y.into_iter().map(|i| map[i as usize]).collect(), d))
        }
        (a, b) => (Col::V(a.values(na)), Col::V(b.values(nb))),
    }
}

/// Там, де умова правдива, береться a, інакше b.
fn select(c: &[bool], a: &Col, b: &Col) -> Col {
    fn go<T: Clone>(c: &[bool], a: &[T], b: &[T]) -> Vec<T> {
        c.iter().zip(a.iter().zip(b)).map(|(&c, (a, b))| if c { a.clone() } else { b.clone() }).collect()
    }
    let n = c.len();
    match unify(a, n, b, n) {
        (Col::I(a), Col::I(b)) => Col::I(go(c, &a, &b)),
        (Col::F(a), Col::F(b)) => Col::F(go(c, &a, &b)),
        (Col::B(a), Col::B(b)) => Col::B(go(c, &a, &b)),
        (Col::D(a, _), Col::D(b, d)) => Col::D(go(c, &a, &b), d),
        (a, b) => Col::V(go(c, &a.values(n), &b.values(n))),
    }
}

/// Склеює дві області вздовж осі: outer разів по ia елементів a та ib елементів b.
fn concat(a: &Col, b: &Col, outer: usize, ia: usize, ib: usize) -> Col {
    fn go<T: Clone>(a: &[T], b: &[T], ia: usize, ib: usize) -> Vec<T> {
        let mut o = Vec::with_capacity(a.len() + b.len());
        for (x, y) in a.chunks(ia).zip(b.chunks(ib)) {
            o.extend_from_slice(x);
            o.extend_from_slice(y);
        }
        o
    }
    if let (Col::K(x), Col::K(y)) = (a, b) {
        if x == y && x.type_name() == y.type_name() {
            return Col::K(x.clone());
        }
    }
    match unify(a, outer * ia, b, outer * ib) {
        (Col::I(a), Col::I(b)) => Col::I(go(&a, &b, ia, ib)),
        (Col::F(a), Col::F(b)) => Col::F(go(&a, &b, ia, ib)),
        (Col::B(a), Col::B(b)) => Col::B(go(&a, &b, ia, ib)),
        (Col::D(a, _), Col::D(b, d)) => Col::D(go(&a, &b, ia, ib), d),
        (a, b) => Col::V(go(&a.values(outer * ia), &b.values(outer * ib), ia, ib)),
    }
}

fn zip<T: Copy, U: Copy, O>(a: Src<T>, b: Src<U>, n: usize, mut f: impl FnMut(T, U) -> O) -> Vec<O> {
    match (a, b) {
        (Src::S(a), Src::S(b)) => a.iter().zip(b).map(|(&a, &b)| f(a, b)).collect(),
        (Src::S(a), Src::K(b)) => a.iter().map(|&a| f(a, b)).collect(),
        (Src::K(a), Src::S(b)) => b.iter().map(|&b| f(a, b)).collect(),
        (Src::K(a), Src::K(b)) => (0..n).map(|_| f(a, b)).collect(),
    }
}

fn checked(a: Src<i64>, b: Src<i64>, n: usize, f: impl Fn(i64, i64) -> (i64, bool)) -> Option<Col> {
    let mut bad = false;
    let r = zip(a, b, n, |x, y| {
        let (r, o) = f(x, y);
        bad |= o;
        r
    });
    (!bad).then_some(Col::I(r))
}

fn bin(op: &str, a: &Col, b: &Col, n: usize) -> Option<Col> {
    if let (Col::K(a), Col::K(b)) = (a, b) {
        return lift2(a, b, &|a, b| binop(op, a, b)).ok().map(Col::K);
    }
    if let (Some(x), Some(y)) = (a.ints(), b.ints()) {
        return match op {
            "+" => checked(x, y, n, i64::overflowing_add),
            "-" => checked(x, y, n, i64::overflowing_sub),
            "*" => checked(x, y, n, i64::overflowing_mul),
            "%" => match y {
                // Ділення на малу додатну сталу швидше у 32 бітах
                Src::K(k) if k > 0 && k <= i32::MAX as i64 => Some(Col::I(zip(x, Src::K(k), n, |x, k| {
                    if x as i32 as i64 == x { (x as i32 % k as i32) as i64 } else { x % k }
                }))),
                y => checked(x, y, n, |x, y| match x.checked_rem(y) {
                    Some(r) => (r, false),
                    None => (0, true),
                }),
            },
            "/" => {
                let mut zero = false;
                let r = zip(x, y, n, |x, y| {
                    zero |= y == 0;
                    x as f64 / y as f64
                });
                (!zero).then_some(Col::F(r))
            }
            "<" => Some(Col::B(zip(x, y, n, |x, y| x < y))),
            ">" => Some(Col::B(zip(x, y, n, |x, y| x > y))),
            "<=" => Some(Col::B(zip(x, y, n, |x, y| x <= y))),
            ">=" => Some(Col::B(zip(x, y, n, |x, y| x >= y))),
            "==" => Some(Col::B(zip(x, y, n, |x, y| x == y))),
            "!=" => Some(Col::B(zip(x, y, n, |x, y| x != y))),
            _ => None,
        };
    }
    if (a.is_float() || a.ints().is_some()) && (b.is_float() || b.ints().is_some()) {
        if matches!(op, "/" | "%") && b.count_int_zero() {
            return None;
        }
        let (fa, fb) = (a.floats(), b.floats());
        let src = |c: &Col, f: &Option<std::borrow::Cow<'_, [f64]>>| match c {
            Col::K(v) => v.num().ok(),
            _ => f.as_ref().map(|_| 0.0),
        };
        let (ka, kb) = (src(a, &fa)?, src(b, &fb)?);
        let x = fa.as_deref().map_or(Src::K(ka), Src::S);
        let y = fb.as_deref().map_or(Src::K(kb), Src::S);
        return Some(match op {
            "+" => Col::F(zip(x, y, n, |x, y| x + y)),
            "-" => Col::F(zip(x, y, n, |x, y| x - y)),
            "*" => Col::F(zip(x, y, n, |x, y| x * y)),
            "/" => Col::F(zip(x, y, n, |x, y| x / y)),
            "%" => Col::F(zip(x, y, n, |x, y| x % y)),
            "<" => Col::B(zip(x, y, n, |x, y| x < y)),
            ">" => Col::B(zip(x, y, n, |x, y| x > y)),
            "<=" => Col::B(zip(x, y, n, |x, y| x <= y)),
            ">=" => Col::B(zip(x, y, n, |x, y| x >= y)),
            "==" => Col::B(zip(x, y, n, |x, y| x == y)),
            "!=" => Col::B(zip(x, y, n, |x, y| x != y)),
            _ => return None,
        });
    }
    let one = |a: &Value, b: &Value| lift2(a, b, &|a, b| binop(op, a, b)).ok();
    match (a, b) {
        // Операція над словником виконується один раз для кожного різного значення
        (Col::D(x, d), Col::K(k)) => dict(x, d.iter().map(|v| one(v, k)).collect::<Option<_>>()?),
        (Col::K(k), Col::D(x, d)) => dict(x, d.iter().map(|v| one(k, v)).collect::<Option<_>>()?),
        _ => (0..n).map(|i| one(&a.at(i), &b.at(i))).collect::<Option<Vec<_>>>().map(typed),
    }
}

impl Col {
    fn count_int_zero(&self) -> bool {
        match self {
            Col::K(Value::Int(0)) => true,
            Col::I(x) => x.contains(&0),
            _ => false,
        }
    }
}

fn dict(x: &[u32], d: Vec<Value>) -> Option<Col> {
    if let Some(b) = d.iter().map(|v| if let Value::Bool(b) = v { Some(*b) } else { None }).collect::<Option<Vec<_>>>() {
        return Some(Col::B(x.iter().map(|&i| b[i as usize]).collect()));
    }
    Some(Col::D(x.to_vec(), d))
}

/// Якщо всі значення одного числового виду, стискає їх у масив чисел.
fn typed(v: Vec<Value>) -> Col {
    match v.first() {
        Some(Value::Int(_)) if v.iter().all(|x| matches!(x, Value::Int(_))) => {
            Col::I(v.iter().map(|x| if let Value::Int(n) = x { *n } else { 0 }).collect())
        }
        Some(Value::Float(_)) if v.iter().all(|x| matches!(x, Value::Float(_))) => {
            Col::F(v.iter().map(|x| if let Value::Float(n) = x { *n } else { 0.0 }).collect())
        }
        Some(Value::Bool(_)) if v.iter().all(|x| matches!(x, Value::Bool(_))) => {
            Col::B(v.iter().map(|x| matches!(x, Value::Bool(true))).collect())
        }
        _ => Col::V(v),
    }
}

/// Прямокутна область. `ext`: (вісь, початок, довжина >= 2), осі за зростанням.
#[derive(Clone, Debug, PartialEq)]
pub struct Region {
    base: Vec<Coord>,
    ext: Vec<(usize, i64, usize)>,
}

impl Region {
    pub fn new(mut base: Vec<Coord>, mut ext: Vec<(usize, i64, usize)>) -> Self {
        ext.sort();
        for (a, s, _) in &ext {
            base[*a] = Coord::Int(*s);
        }
        ext.retain(|e| e.2 != 1);
        Region { base, ext }
    }
    fn vol(&self) -> usize {
        self.ext.iter().fold(1, |n, e| n.saturating_mul(e.2))
    }
    /// (початок, довжина) уздовж осі.
    fn span(&self, a: usize) -> Option<(i64, usize)> {
        match self.ext.iter().find(|e| e.0 == a) {
            Some(e) => Some((e.1, e.2)),
            None => match self.base[a] {
                Coord::Int(c) => Some((c, 1)),
                _ => None,
            },
        }
    }
    fn with(&self, changes: &[(usize, i64, usize)]) -> Region {
        let mut ext: Vec<_> = self.ext.iter().filter(|e| changes.iter().all(|c| c.0 != e.0)).copied().collect();
        ext.extend_from_slice(changes);
        Region::new(self.base.clone(), ext)
    }
    fn halves(&self, i: usize) -> (Region, Region) {
        let (a, s, n) = self.ext[i];
        (self.with(&[(a, s, n / 2)]), self.with(&[(a, s + (n / 2) as i64, n - n / 2)]))
    }
    fn strides(&self) -> Vec<usize> {
        let mut s = vec![1; self.ext.len()];
        for i in (0..s.len().saturating_sub(1)).rev() {
            s[i] = s[i + 1] * self.ext[i + 1].2;
        }
        s
    }
    /// Індекси точок області `inner` у масиві області `self` (inner лежить усередині).
    fn index_of(&self, inner: &Region) -> Vec<usize> {
        let st = self.strides();
        let mut idx = vec![0usize];
        for (i, e) in self.ext.iter().enumerate() {
            let (s, n) = inner.span(e.0).unwrap_or((e.1, 1));
            let off = (s - e.1) as usize * st[i];
            if n == 1 {
                idx.iter_mut().for_each(|x| *x += off);
            } else {
                let step = st[i];
                idx = idx.iter().flat_map(|&x| (0..n).map(move |k| x + off + k * step)).collect();
            }
        }
        idx
    }
    fn contains(&self, o: &Region) -> bool {
        self.base.len() == o.base.len()
            && o.ext.iter().all(|e| self.ext.iter().any(|x| x.0 == e.0))
            && (0..self.base.len()).all(|a| match self.ext.iter().find(|e| e.0 == a) {
                None => self.base[a] == o.base[a],
                Some(e) => o.span(a).is_some_and(|(s, n)| s >= e.1 && s as i128 + n as i128 <= e.1 as i128 + e.2 as i128),
            })
    }
    fn position(&self, p: &Point) -> Option<usize> {
        let mut at = 0;
        for (a, c) in p.iter().enumerate() {
            match self.ext.iter().find(|e| e.0 == a) {
                None if *c == self.base[a] => {}
                Some(e) => {
                    let Coord::Int(c) = c else { return None };
                    let d = c.checked_sub(e.1)?;
                    if d < 0 || d >= e.2 as i64 {
                        return None;
                    }
                }
                _ => return None,
            }
        }
        for e in &self.ext {
            if let Coord::Int(c) = p[e.0] {
                at = at * e.2 + (c - e.1) as usize;
            }
        }
        Some(at)
    }
}

/// Незмінний знімок програми, спільний для всіх потоків.
pub struct World<'a> {
    pub sp: &'a SpaceState,
    pub globals: &'a HashMap<String, Value, crate::space::Build>,
    pub fns: &'a HashMap<String, FnDef, crate::space::Build>,
    pub dims: &'a HashMap<(String, String), Value>,
}
struct Shared<'a> {
    cells: &'a [(Arc<Space>, Arc<Expr>)],
    w: &'a World<'a>,
}

/// Усі колонки області по порядку.
pub fn run(w: &World, id: usize, region: Region, moves: bool) -> Option<(Cols, usize)> {
    let mut cols = Vec::new();
    let n = parts(w, id, region, moves, &|c, n| Some((c, n)), &mut |x| {
        cols.push(x);
        Some(())
    })?;
    Some((cols, n))
}

/// Підсумок одного шматка.
enum Part {
    /// Сума цілих і сам шматок: після дійсного числа його додають поелементно.
    Int(i64, C),
    /// Дійсні числа додаються строго по порядку, тож шматок передається цілим.
    Raw(C),
    One(Value),
    Count(usize),
}

/// Додає стовпець до суми в порядку точок, як це робить `fold`. Повертає, скільки чисел додано.
fn add_col(acc: &mut Option<Value>, c: &Col) -> Option<usize> {
    match (&mut *acc, c) {
        (Some(Value::Float(a)), Col::F(x)) => {
            *a = x.iter().fold(*a, |a, b| a + b);
            return Some(x.len());
        }
        (Some(Value::Float(a)), Col::I(x)) => {
            *a = x.iter().fold(*a, |a, b| a + *b as f64);
            return Some(x.len());
        }
        (None, Col::F(x)) => {
            *acc = Some(Value::Float(x.iter().copied().reduce(|a, b| a + b)?));
            return Some(x.len());
        }
        _ => {}
    }
    let n = match c {
        Col::I(x) => x.len(),
        Col::F(x) => x.len(),
        Col::V(x) => x.len(),
        _ => return None,
    };
    let mut added = 0;
    for i in 0..n {
        let v = c.at(i);
        let next = match (acc.as_ref(), &v) {
            (_, Value::Nil) => continue,
            (None, Value::Int(_) | Value::Float(_)) => v,
            (Some(Value::Int(a)), Value::Int(b)) => Value::Int(a.checked_add(*b)?),
            (Some(a), Value::Int(_) | Value::Float(_)) => Value::Float(a.num().ok()? + v.num().ok()?),
            _ => return None,
        };
        *acc = Some(next);
        added += 1;
    }
    Some(added)
}

/// Число, яке порівнюється однаково точно і як ціле, і як дійсне.
fn exact(v: &Value) -> bool {
    match v {
        Value::Int(n) => n.unsigned_abs() <= 1 << 53,
        Value::Float(f) => !f.is_nan(),
        v => *v == Value::Nil,
    }
}

/// Згортка області без зберігання самої області: кожен шматок зникає одразу після підсумку.
/// None: випадок незвичний, і його порахує `fold_cols` з тим самим результатом.
pub fn run_fold(w: &World, id: usize, region: Region, moves: bool, name: &str, what: Option<&Value>) -> Option<(Value, usize)> {
    let live = |v: &Value| !matches!(v, Value::Nil | Value::Bool(false));
    let small = |c: C, n: usize| -> Option<Part> {
        Some(match (name, &*c) {
            ("count", c) if what.is_some() => Part::Count(c.count_eq(what?, n)),
            ("count", Col::I(_) | Col::F(_)) => Part::Count(n),
            ("count", Col::B(x)) => Part::Count(x.iter().filter(|b| **b).count()),
            ("count", Col::D(x, d)) => {
                let live: Vec<bool> = d.iter().map(live).collect();
                Part::Count(x.iter().filter(|i| live[**i as usize]).count())
            }
            ("count", Col::V(x)) => Part::Count(x.iter().filter(|v| live(v)).count()),
            ("sum" | "avg", Col::I(x)) => Part::Int(x.iter().try_fold(0i64, |a, &b| a.checked_add(b))?, c.clone()),
            ("sum" | "avg", Col::K(Value::Int(k))) => Part::Int(k.checked_mul(n as i64)?, Arc::new((*c).clone().dense(n))),
            ("sum" | "avg", Col::F(_) | Col::V(_)) => Part::Raw(c.clone()),
            ("min" | "max", Col::K(v @ Value::Int(_))) => Part::One(v.clone()),
            ("min", Col::I(x)) => Part::One(Value::Int(*x.iter().min()?)),
            ("max", Col::I(x)) => Part::One(Value::Int(*x.iter().max()?)),
            ("min" | "max", Col::F(x)) if x.iter().all(|f| !f.is_nan()) => {
                let better = |a: f64, b: f64| if (name == "min" && b < a) || (name == "max" && b > a) { b } else { a };
                Part::One(Value::Float(x.iter().copied().reduce(better)?))
            }
            ("min" | "max", Col::V(x)) if x.iter().all(exact) => Part::One(fold(name, x).ok()?),
            ("any", Col::B(x)) => Part::One(Value::Bool(x.contains(&true))),
            ("all", Col::B(x)) => Part::One(Value::Bool(!x.contains(&false))),
            _ => return None,
        })
    };
    let (mut acc, mut added): (Option<Value>, usize) = (None, 0);
    let computed = parts(w, id, region, moves, &small, &mut |p| {
        match (acc.as_mut(), p) {
            (_, Part::Count(n)) => added += n,
            (None, Part::Int(s, c)) => {
                acc = Some(Value::Int(s));
                added += c.dense_len()?;
            }
            (Some(Value::Int(a)), Part::Int(s, c)) => {
                *a = a.checked_add(s)?;
                added += c.dense_len()?;
            }
            (_, Part::Int(_, c) | Part::Raw(c)) => added += add_col(&mut acc, &c)?,
            (None, Part::One(v)) => acc = Some(v),
            (Some(Value::Bool(a)), Part::One(Value::Bool(b))) => *a = if name == "any" { *a | b } else { *a & b },
            (Some(a), Part::One(b)) if a.type_name() == b.type_name() || (exact(a) && exact(&b)) => {
                *a = fold(name, &[a.clone(), b]).ok()?;
            }
            _ => return None,
        }
        Some(())
    })?;
    let v = match name {
        "count" => Value::Int(added as i64),
        "avg" => Value::Float(acc?.num().ok()? / added as f64),
        _ => acc?,
    };
    Some((v, computed))
}

/// Ділить область на шматки й рахує їх на всіх ядрах: `small` працює паралельно,
/// `take` отримує результати строго по порядку. Повертає кількість порахованих клітинок.
fn parts<T: Send>(
    w: &World, id: usize, region: Region, moves: bool, small: &(dyn Fn(C, usize) -> Option<T> + Sync),
    take: &mut (dyn FnMut(T) -> Option<()> + Send),
) -> Option<usize> {
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get()).min(32);
    let vol = region.vol();
    // Якщо правило дивиться на сусідів, дрібні шматки рахували б їх по кілька разів
    let size = if moves { vol.div_ceil(cores).max(CHUNK) } else { CHUNK };
    let mut parts = Vec::new();
    let mut todo = vec![region];
    while let Some(r) = todo.pop() {
        if r.vol() > size && !r.ext.is_empty() {
            let (a, b) = r.halves(0);
            todo.push(b);
            todo.push(a);
        } else {
            parts.push(r);
        }
    }
    let (next, fail, count) = (AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0));
    // Номер наступного шматка за порядком і ті, що випередили чергу
    let queue = Mutex::new((0usize, HashMap::<usize, T>::new(), take));
    let shared = Shared { cells: &w.sp.cells, w };
    std::thread::scope(|sc| {
        for _ in 0..cores.min(parts.len()) {
            let job = || loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                if i >= parts.len() || fail.load(Ordering::Relaxed) > 0 {
                    return;
                }
                let budget = parts[i].vol().saturating_mul(3000).saturating_add(20_000_000);
                let mut e = Engine { s: &shared, cache: vec![], held: 0, depth: 0, budget, computed: 0 };
                let out = e.cell(id, &parts[i]).and_then(|c| small(c, parts[i].vol()));
                let ok = out.and_then(|t| {
                    let mut q = queue.lock().ok()?;
                    q.1.insert(i, t);
                    loop {
                        let at = q.0;
                        let Some(t) = q.1.remove(&at) else { return Some(()) };
                        q.0 += 1;
                        (q.2)(t)?;
                    }
                });
                if ok.is_none() {
                    fail.fetch_add(1, Ordering::Relaxed);
                }
                count.fetch_add(e.computed, Ordering::Relaxed);
            };
            if std::thread::Builder::new().stack_size(512 << 20).spawn_scoped(sc, job).is_err() {
                fail.fetch_add(1, Ordering::Relaxed);
            }
        }
    });
    (fail.into_inner() == 0 && queue.into_inner().ok()?.0 == parts.len()).then(|| count.into_inner())
}

/// sum, avg, ... над усією областю.
pub fn fold_cols(name: &str, cols: &[(C, usize)]) -> Result<Value, String> {
    let n: usize = cols.iter().map(|c| c.1).sum();
    if matches!(name, "sum" | "avg") {
        if let Some(s) = cols.iter().map(|(c, n)| match &**c {
            Col::I(x) => x.iter().try_fold(0i64, |a, &b| a.checked_add(b)),
            Col::K(Value::Int(k)) => k.checked_mul(*n as i64),
            _ => None,
        }).try_fold(0i64, |a, b| a.checked_add(b?)) {
            return Ok(if name == "sum" { Value::Int(s) } else { Value::Float(s as f64 / n as f64) });
        }
        if cols.iter().all(|(c, _)| matches!(**c, Col::F(_))) {
            let mut it = cols.iter().flat_map(|(c, _)| if let Col::F(x) = &**c { x.as_slice() } else { &[] });
            let first = *it.next().unwrap_or(&0.0);
            let s = it.fold(first, |a, b| a + b);
            return Ok(Value::Float(if name == "sum" { s } else { s / n as f64 }));
        }
    }
    if name == "count" && cols.iter().all(|(c, _)| matches!(**c, Col::B(_))) {
        return Ok(Value::Int(cols.iter().map(|(c, n)| c.count_eq(&Value::Bool(true), *n)).sum::<usize>() as i64));
    }
    if matches!(name, "min" | "max") {
        // Спершу по шматках, потім між ними
        let part = |c: &Col| match c {
            Col::I(x) => (if name == "min" { x.iter().min() } else { x.iter().max() }).map(|v| Value::Int(*v)),
            Col::K(v @ Value::Int(_)) => Some(v.clone()),
            _ => None,
        };
        if let Some(l) = cols.iter().map(|(c, _)| part(c)).collect::<Option<Vec<_>>>() {
            return fold(name, &l);
        }
    }
    fold(name, &cols.iter().flat_map(|(c, n)| c.values(*n)).collect::<Vec<_>>())
}

struct Engine<'a> {
    s: &'a Shared<'a>,
    cache: Vec<(usize, Region, C)>,
    held: usize,
    depth: usize,
    budget: usize,
    computed: usize,
}

/// Де виконується вираз: у правилі простору або в тілі функції з параметрами.
#[derive(Clone, Copy)]
enum Env<'e> {
    Rule(&'e Space),
    Fn(&'e [(crate::parser::Name, C)]),
}

impl Engine<'_> {
    fn cell(&mut self, id: usize, r: &Region) -> Option<C> {
        if let Some((_, big, c)) = self.cache.iter().rev().find(|(i, b, _)| *i == id && b.contains(r)) {
            return Some(if big == r { c.clone() } else { Arc::new(c.pick(&big.index_of(r))) });
        }
        let vol = r.vol();
        self.budget = self.budget.checked_sub(vol)?;
        self.computed += vol;
        let (space, rule) = &self.s.cells[id];
        let mut c = self.eval(rule, r, Env::Rule(space))?;
        if let Some(pts) = self.s.w.sp.set.get(&id) {
            let hits: Vec<(usize, Value)> = if pts.len() > vol.saturating_mul(4) {
                self.points(r).enumerate().filter_map(|(i, p)| Some((i, self.s.w.sp.point(&(id, p))?.clone()))).collect()
            } else {
                pts.iter().filter_map(|p| Some((r.position(p)?, self.s.w.sp.point(&(id, p.clone()))?.clone()))).collect()
            };
            if !hits.is_empty() {
                c = Arc::new(overlay((*c).clone().dense(vol), hits, vol));
            }
        }
        if self.held > 32_000_000 || self.cache.len() > 4000 {
            self.cache.clear();
            self.held = 0;
        }
        self.held += vol;
        self.cache.push((id, r.clone(), c.clone()));
        Some(c)
    }

    fn points<'r>(&self, r: &'r Region) -> impl Iterator<Item = Point> + 'r {
        let st = r.strides();
        (0..r.vol()).map(move |i| {
            let mut p = r.base.clone();
            for (k, e) in r.ext.iter().enumerate() {
                p[e.0] = Coord::Int(e.1 + (i / st[k] % e.2) as i64);
            }
            p.into()
        })
    }

    fn eval(&mut self, e: &Expr, r: &Region, env: Env) -> Option<C> {
        if self.depth >= MAX_DEPTH {
            return None;
        }
        self.depth += 1;
        let v = self.eval_inner(e, r, env);
        self.depth -= 1;
        v
    }

    fn eval_inner(&mut self, e: &Expr, r: &Region, env: Env) -> Option<C> {
        let n = r.vol();
        Some(match e {
            Expr::Lit(v) => Arc::new(Col::K(v.clone())),
            Expr::Var(name) => {
                match env {
                    Env::Fn(ps) => {
                        if let Some((_, c)) = ps.iter().rev().find(|(k, _)| **k == **name) {
                            return Some(c.clone());
                        }
                    }
                    Env::Rule(s) => {
                        if let Some(&a) = s.axis.get(name) {
                            return Some(Arc::new(axis(r, a)));
                        }
                        if let Some(&id) = s.cells.get(name) {
                            return self.cell(id, r);
                        }
                        if name == "here" {
                            return None;
                        }
                    }
                }
                Arc::new(Col::K(self.s.w.globals.get(name)?.clone()))
            }
            Expr::Dim(a, d) => Arc::new(Col::K(self.s.w.dims.get(&(a.clone(), d.clone()))?.clone())),
            Expr::Un(op, a) => {
                let a = self.eval(a, r, env)?;
                Arc::new(match (&*a, *op) {
                    (Col::K(v), _) => Col::K(unop(op, v).ok()?),
                    (Col::B(x), "not") => Col::B(x.iter().map(|b| !b).collect()),
                    (Col::F(x), "-") => Col::F(x.iter().map(|v| -v).collect()),
                    (Col::I(x), "-") => Col::I(x.iter().map(|v| v.checked_neg()).collect::<Option<_>>()?),
                    _ => return None,
                })
            }
            Expr::Bin(op @ ("and" | "or"), a, b) => {
                let a = self.eval(a, r, env)?;
                if let Col::K(Value::Bool(x)) = &*a {
                    if *x == (*op == "or") {
                        return Some(a);
                    }
                }
                let b = self.eval(b, r, env)?;
                let and = *op == "and";
                match (&*a, &*b) {
                    (Col::K(Value::Bool(_)), Col::K(Value::Bool(_)) | Col::B(_)) => b.clone(),
                    _ => Arc::new(Col::B(zip(a.bools()?, b.bools()?, n, |a, b| if and { a & b } else { a | b }))),
                }
            }
            Expr::Bin(op, a, b) => {
                let (a, b) = (self.eval(a, r, env)?, self.eval(b, r, env)?);
                Arc::new(bin(op, &a, &b, n)?)
            }
            Expr::If(c, a, b) => {
                let v = self.eval(c, r, env)?;
                let mask = match &*v {
                    Col::K(Value::Bool(c)) => return self.eval(if *c { a } else { b }, r, env),
                    Col::B(m) => m,
                    _ => return None,
                };
                if let Some(&first) = mask.first() {
                    if mask.iter().all(|m| *m == first) {
                        return self.eval(if first { a } else { b }, r, env);
                    }
                }
                // Межа проходить по осі (наприклад, t == 0): ріжемо область, а не рахуємо зайве
                if let (Env::Rule(s), Some(i)) = (env, self.cut(c, a, b, r, env)) {
                    let (x, y) = r.halves(i);
                    let inner: usize = r.ext[i + 1..].iter().map(|e| e.2).product();
                    let (ca, cb) = (self.eval(e, &x, Env::Rule(s))?, self.eval(e, &y, Env::Rule(s))?);
                    let len = r.ext[i].2;
                    return Some(Arc::new(concat(&ca, &cb, n / (len * inner), len / 2 * inner, (len - len / 2) * inner)));
                }
                // Обидві гілки рахуються для всіх точок, маска обирає потрібне
                let (a, b) = (self.eval(a, r, env)?, self.eval(b, r, env)?);
                Arc::new(select(mask, &a, &b))
            }
            Expr::Burst(l) => {
                let mut cols = Vec::new();
                for (c, v) in l {
                    let c = self.eval(c, r, env)?;
                    if matches!(&*c, Col::K(Value::Bool(false))) {
                        continue;
                    }
                    c.bools()?;
                    cols.push((c, self.eval(v, r, env)?));
                }
                if cols.len() <= 8 && cols.iter().all(|(_, v)| matches!(&**v, Col::K(_))) {
                    // Кожна комбінація гілок стає одним записом словника
                    let mut ids = vec![0u32; n];
                    for (k, (c, _)) in cols.iter().enumerate() {
                        match c.bools()? {
                            Src::K(b) => ids.iter_mut().for_each(|i| *i |= (b as u32) << k),
                            Src::S(x) => ids.iter_mut().zip(x).for_each(|(i, b)| *i |= (*b as u32) << k),
                        }
                    }
                    let all = (0..1usize << cols.len())
                        .map(|m| Value::list(cols.iter().enumerate().filter(|(k, _)| m >> k & 1 == 1).map(|(_, (_, v))| v.at(0)).collect()));
                    return Some(Arc::new(Col::D(ids, all.collect())));
                }
                let yes = Value::Bool(true);
                Arc::new(Col::V(
                    (0..n)
                        .map(|i| Value::list(cols.iter().filter(|(c, _)| c.at(i) == yes).map(|(_, v)| v.at(i)).collect()))
                        .collect(),
                ))
            }
            Expr::Cell(None, name, ixs) => {
                let Env::Rule(s) = env else { return None };
                let id = *s.cells.get(name)?;
                let (to, lost) = self.shift(s, ixs, r, env)?;
                let c = self.cell(id, &to)?;
                if lost.is_empty() {
                    return Some(c);
                }
                // Сталу координату бачать усі точки осі: повторюємо значення
                let st = to.strides();
                let mut idx = vec![0usize];
                for x in &r.ext {
                    let step = to.ext.iter().position(|t| t.0 == x.0).map_or(0, |i| st[i]);
                    idx = idx.iter().flat_map(|&i| (0..x.2).map(move |k| i + k * step)).collect();
                }
                Arc::new(c.pick(&idx))
            }
            Expr::Call(name, args) => {
                if let Some(f) = self.s.w.fns.get(name) {
                    // Функція з одного `return вираз` підставляється на місце виклику
                    let [st] = f.1.as_slice() else { return None };
                    let Kind::Return(Some(body)) = &st.kind else { return None };
                    if f.0.len() != args.len() {
                        return None;
                    }
                    let mut ps = Vec::new();
                    for (p, a) in f.0.iter().zip(args) {
                        ps.push((p.clone(), self.eval(a, r, env)?));
                    }
                    return self.eval(body, r, Env::Fn(&ps));
                }
                match (args.as_slice(), env) {
                    ([Expr::Near { diag, name: cell, ixs, axes }], Env::Rule(s)) if FOLDS.contains(&name.as_str()) => {
                        Arc::new(self.near(name, *diag, cell, ixs, axes, r, s)?)
                    }
                    _ => return None,
                }
            }
            _ => return None,
        })
    }

    /// Вісь, по якій варто різати область для if: умова залежить лише від координат,
    /// а гілки читають інші клітинки.
    fn cut(&self, c: &Expr, a: &Expr, b: &Expr, r: &Region, env: Env) -> Option<usize> {
        let Env::Rule(s) = env else { return None };
        let reads = |e: &Expr, calls: bool| {
            let mut hit = false;
            each_expr(e, &mut |e| match e {
                Expr::Var(n) => hit |= s.cells.contains_key(n),
                Expr::Cell(..) | Expr::Near { .. } => hit = true,
                Expr::Call(..) => hit |= calls,
                _ => {}
            });
            hit
        };
        if reads(c, false) || !(reads(a, true) || reads(b, true)) {
            return None;
        }
        let mut names = Vec::new();
        each_expr(c, &mut |e| {
            if let Expr::Var(n) = e {
                names.extend(s.axis.get(n).copied());
            }
        });
        r.ext.iter().position(|e| names.contains(&e.0))
    }

    /// Зсунута область і осі, що стали сталими.
    fn shift(&mut self, s: &Space, ixs: &[Ix], r: &Region, env: Env) -> Option<(Region, Vec<usize>)> {
        let (mut to, mut lost, mut moved) = (r.clone(), vec![], vec![]);
        for ix in ixs {
            if ix.to.is_some() {
                return None;
            }
            let name = ix.axis.as_ref()?;
            let a = *s.axis.get(name)?;
            let own = |e: &Expr| matches!(e, Expr::Var(n) if n == name);
            let off = match &ix.from {
                e if own(e) => Some(0),
                Expr::Bin(op @ ("+" | "-"), x, y) if own(x) => match &*self.eval(y, r, env)? {
                    Col::K(Value::Int(d)) => Some(if *op == "+" { *d } else { d.checked_neg()? }),
                    _ => None,
                },
                _ => None,
            };
            match (off, r.span(a)) {
                (Some(d), Some((st, n))) => {
                    st.checked_add(d)?.checked_add(n as i64)?;
                    moved.push((a, st + d, n));
                }
                _ => {
                    let c = self.eval(&ix.from, r, env)?;
                    let Col::K(v) = &*c else { return None };
                    if r.ext.iter().any(|e| e.0 == a) {
                        lost.push(a);
                    }
                    to.ext.retain(|e| e.0 != a);
                    to.base[a] = Coord::from(v).ok()?;
                }
            }
        }
        Some((to.with(&moved), lost))
    }

    #[allow(clippy::too_many_arguments)]
    fn near(&mut self, f: &str, diag: bool, cell: &str, ixs: &[Ix], axes: &[String], r: &Region, s: &Space) -> Option<Col> {
        let id = *s.cells.get(cell)?;
        let (to, lost) = self.shift(s, ixs, r, Env::Rule(s))?;
        if !lost.is_empty() {
            return None;
        }
        let ax: Vec<usize> = if axes.is_empty() {
            (0..to.base.len()).filter(|&a| matches!(to.base[a], Coord::Int(_))).collect()
        } else {
            axes.iter().map(|n| s.axis.get(n).copied().filter(|&a| matches!(to.base[a], Coord::Int(_)))).collect::<Option<_>>()?
        };
        if ax.is_empty() || (diag && ax.len() > 10) || (1..ax.len()).any(|i| ax[..i].contains(&ax[i])) {
            return None;
        }
        // Той самий порядок сусідів, що й у звичайному шляху: дробові суми збігаються до біта
        let mut offs: Vec<Vec<(usize, i64)>> = Vec::new();
        if diag {
            offs.push(vec![]);
            for &a in &ax {
                let more: Vec<_> = offs
                    .iter()
                    .flat_map(|q| [-1, 1].map(|d| q.iter().copied().chain([(a, d)]).collect::<Vec<_>>()))
                    .collect();
                offs.extend(more);
            }
            offs.remove(0);
        } else {
            offs.extend(ax.iter().flat_map(|&a| [vec![(a, -1)], vec![(a, 1)]]));
        }
        let grown: Vec<(usize, i64, usize)> = ax
            .iter()
            .map(|&a| {
                let (st, n) = to.span(a)?;
                st.checked_add(n as i64 + 1)?;
                Some((a, st.checked_sub(1)?, n + 2))
            })
            .collect::<Option<_>>()?;
        let big = to.with(&grown);
        let n = r.vol();
        // Одна розширена область на всіх сусідів або окрема на кожного (багато вимірів)
        let mut views: Vec<C> = Vec::new();
        let (row, mut starts, mut step, mut deltas) = (r.ext.last().map_or(1, |e| e.2), vec![], 1, vec![0isize; offs.len()]);
        if big.vol() <= n.saturating_mul(offs.len()).max(4096) {
            let c = self.cell(id, &big)?;
            let c = if matches!(*c, Col::K(_)) { Arc::new((*c).clone().dense(big.vol())) } else { c };
            let st = big.strides();
            let stride = |a: usize| big.ext.iter().position(|e| e.0 == a).map_or(0, |i| st[i]);
            let mut first = to.clone();
            if let Some(l) = r.ext.last() {
                step = stride(l.0);
                first = first.with(&[(l.0, first.span(l.0)?.0, 1)]);
            }
            starts = big.index_of(&first);
            for (d, o) in deltas.iter_mut().zip(&offs) {
                *d = o.iter().map(|(a, k)| stride(*a) as isize * *k as isize).sum();
            }
            views = vec![c; offs.len()];
        } else {
            for o in &offs {
                let m: Vec<_> = o.iter().map(|(a, d)| to.span(*a).map(|(s, n)| (*a, s + d, n))).collect::<Option<_>>()?;
                let c = self.cell(id, &to.with(&m))?;
                views.push(Arc::new((*c).clone().dense(n)));
            }
            starts.extend((0..n).step_by(row));
        }
        let plan = Plan { n, row, starts, step, deltas };
        let k = offs.len();
        if let Some(v) = views.iter().map(|c| if let Col::I(x) = &**c { Some(x.as_slice()) } else { None }).collect::<Option<Vec<_>>>() {
            let mut bad = false;
            return Some(match f {
                "sum" | "avg" => {
                    let s = plan.fold(&v, |a, b| {
                        let (r, o) = a.overflowing_add(b);
                        bad |= o;
                        r
                    });
                    if bad {
                        return None;
                    }
                    if f == "sum" { Col::I(s) } else { Col::F(s.into_iter().map(|s| s as f64 / k as f64).collect()) }
                }
                "min" => Col::I(plan.fold(&v, i64::min)),
                "max" => Col::I(plan.fold(&v, i64::max)),
                "count" => Col::K(Value::Int(k as i64)),
                _ => return None,
            });
        }
        if let Some(v) = views.iter().map(|c| if let Col::F(x) = &**c { Some(x.as_slice()) } else { None }).collect::<Option<Vec<_>>>() {
            return Some(match f {
                "sum" => Col::F(plan.fold(&v, |a, b| a + b)),
                "avg" => Col::F(plan.fold(&v, |a, b| a + b).into_iter().map(|s| s / k as f64).collect()),
                "min" => Col::F(plan.fold(&v, |a, b| if b < a { b } else { a })),
                "max" => Col::F(plan.fold(&v, |a, b| if b > a { b } else { a })),
                "count" => Col::K(Value::Int(k as i64)),
                _ => return None,
            });
        }
        if let Some(v) = views.iter().map(|c| if let Col::B(x) = &**c { Some(x.as_slice()) } else { None }).collect::<Option<Vec<_>>>() {
            return Some(match f {
                "any" => Col::B(plan.fold(&v, |a, b| a | b)),
                "all" => Col::B(plan.fold(&v, |a, b| a & b)),
                "count" => {
                    let w: Vec<Vec<i64>> = v.iter().map(|x| x.iter().map(|b| *b as i64).collect()).collect();
                    Col::I(plan.fold(&w.iter().map(|x| x.as_slice()).collect::<Vec<_>>(), |a, b| a + b))
                }
                _ => return None,
            });
        }
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            let l: Vec<Value> = views.iter().zip(&plan.deltas).map(|(c, d)| c.at(plan.at(i, *d))).collect();
            out.push(fold(f, &l).ok()?);
        }
        Some(typed(out))
    }
}

/// Як дістатися сусідів: рядки області всередині більшого масиву.
struct Plan {
    n: usize,
    row: usize,
    starts: Vec<usize>,
    step: usize,
    deltas: Vec<isize>,
}
impl Plan {
    fn at(&self, i: usize, d: isize) -> usize {
        (self.starts[i / self.row] + i % self.row * self.step).wrapping_add_signed(d)
    }
    fn fold<T: Copy>(&self, v: &[&[T]], mut f: impl FnMut(T, T) -> T) -> Vec<T> {
        let mut acc: Vec<T> = (0..self.n).map(|i| v[0][self.at(i, self.deltas[0])]).collect();
        for (v, &d) in v.iter().zip(&self.deltas).skip(1) {
            for (out, &s) in acc.chunks_mut(self.row).zip(&self.starts) {
                let s = s.wrapping_add_signed(d);
                if self.step == 1 {
                    out.iter_mut().zip(&v[s..s + self.row]).for_each(|(a, b)| *a = f(*a, *b));
                } else {
                    out.iter_mut().enumerate().for_each(|(i, a)| *a = f(*a, v[s + i * self.step]));
                }
            }
        }
        acc
    }
}

/// Координата точки вздовж осі.
fn axis(r: &Region, a: usize) -> Col {
    let Some(i) = r.ext.iter().position(|e| e.0 == a) else { return Col::K(r.base[a].value()) };
    let (_, start, len) = r.ext[i];
    let inner: usize = r.ext[i + 1..].iter().map(|e| e.2).product();
    let mut out = Vec::with_capacity(r.vol());
    while out.len() < r.vol() {
        for k in 0..len as i64 {
            out.extend(std::iter::repeat_n(start + k, inner));
        }
    }
    Col::I(out)
}

fn overlay(c: Col, hits: Vec<(usize, Value)>, n: usize) -> Col {
    match c {
        Col::I(mut x) if hits.iter().all(|h| matches!(h.1, Value::Int(_))) => {
            hits.iter().for_each(|(i, v)| if let Value::Int(v) = v { x[*i] = *v });
            Col::I(x)
        }
        Col::F(mut x) if hits.iter().all(|h| matches!(h.1, Value::Float(_))) => {
            hits.iter().for_each(|(i, v)| if let Value::Float(v) = v { x[*i] = *v });
            Col::F(x)
        }
        Col::B(mut x) if hits.iter().all(|h| matches!(h.1, Value::Bool(_))) => {
            hits.iter().for_each(|(i, v)| x[*i] = *v == Value::Bool(true));
            Col::B(x)
        }
        c => {
            let mut v = c.values(n);
            hits.into_iter().for_each(|(i, h)| v[i] = h);
            typed(v)
        }
    }
}
