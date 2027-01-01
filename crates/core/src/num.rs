//! Гарячі числові цикли швидких функцій (`vm.rs`).
//! Коли цикл зробив багато кроків, типи його змінних уже відомі. Для них він перекладається у плоский
//! код над 256 комірками по 64 біти: без `Value`, без пошуку типу на кожній дії. Списки й байти лежать поруч.
//! Якщо під час роботи щось не так (переповнення, індекс поза межами, інший тип елемента), весь виклик
//! функції відкидається й рахується звичайним шляхом. Тому тут немає жодного тексту помилок.
use crate::value::Value;
use crate::vm::{uses, Op, C, S};
use std::sync::{Arc, Mutex};

const REGS: usize = 256;
/// Комірки для сталих лежать одразу за змінними.
const CONSTS: usize = 48;
/// Найбільше глобальних змінних у циклі: їхні числа займають останні комірки.
const GLOBALS: usize = 16;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum T {
    /// Невідомий тип: читати не можна.
    No,
    I,
    F,
    B,
    Bytes,
    /// Список; тип елементів припущено за першим із них і перевіряється під час кожного читання.
    ListI,
    ListF,
    ListB,
}
impl T {
    fn of(v: &Value) -> T {
        match v {
            Value::Int(_) => T::I,
            Value::Float(_) => T::F,
            Value::Bool(_) => T::B,
            Value::Bytes(_) => T::Bytes,
            Value::List(l) => match l.first() {
                None | Some(Value::Int(_)) => T::ListI,
                Some(Value::Float(_)) => T::ListF,
                Some(Value::Bool(_)) => T::ListB,
                _ => T::No,
            },
            _ => T::No,
        }
    }
    fn scalar(self) -> bool {
        matches!(self, T::I | T::F | T::B)
    }
    fn object(self) -> bool {
        !self.scalar() && self != T::No
    }
    fn item(self) -> T {
        match self {
            T::ListI | T::Bytes => T::I,
            T::ListF => T::F,
            T::ListB => T::B,
            _ => T::No,
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum O {
    Mov, AddI, SubI, MulI, RemI, DivI, NegI, AbsI, MinI, MaxI, And, Or, Xor, Shl, Shr, Rotl,
    AddF, SubF, MulF, DivF, RemF, NegF, AbsF, SqrtF, SinF, CosF, Floor, Round, ToF, NotZero,
    LtI, LeI, EqI, NeI, LtF, LeF, EqF, NeF, Not,
    Jmp, JmpBack, JF, JT, JnLt, JnLe, JnEq, JnNe,
    LoadB, LoadI, LoadF, LoadBool, Len, StoreB, StoreI, StoreF, StoreBool, PushB, PushI, PushF, PushBool,
    SmallRange, Exit, Fail,
}
/// Дія: куди й звідки; `t` є адресою переходу або номером виходу.
#[derive(Clone, Copy, Debug)]
struct In {
    o: O,
    d: u8,
    a: u8,
    b: u8,
    t: u32,
}

/// Як закінчити: які змінні повернути й що робити далі.
struct Way {
    back: Vec<(u8, T)>,
    /// None: цикл скінчився; Some(None): `return`; Some(Some(e)): `return e`, де e рахує звичайний шлях.
    ret: Option<Option<Arc<C>>>,
}
pub struct Code {
    ins: Vec<In>,
    consts: Vec<(u8, u64)>,
    globals: Vec<(String, u8, T)>,
    ways: Vec<Way>,
}

/// Місце циклу в програмі та переклади для різних наборів типів.
#[derive(Default)]
pub struct Loop {
    /// Змінні з меншими номерами оголошено до циклу, тож їх можуть прочитати після нього.
    pub outer: usize,
    known: Mutex<Vec<Known>>,
}
/// None: цикл із такими типами перекласти не можна.
type Known = (Vec<T>, Option<Arc<Code>>);

/// Який саме цикл і де він зараз.
pub enum Kind<'a> {
    While(&'a C),
    /// Змінна, наступне значення, межа.
    Range(usize, i64, i64),
    /// Змінна, список, наступний номер.
    Each(usize, &'a Value, i64),
}
pub enum End {
    Done,
    Return(Option<Arc<C>>),
    /// Відкинути й рахувати звичайним шляхом.
    Bail,
    /// Припущення про тип елемента списку не справдилося: цикл більше не перекладати.
    Wrong,
}

impl Loop {
    pub fn new(outer: usize) -> Loop {
        Loop { outer, known: Mutex::default() }
    }
    /// Більше не пробувати.
    pub fn forget(&self) {
        if let Ok(mut k) = self.known.lock() {
            k.iter_mut().for_each(|k| k.1 = None);
        }
    }
    /// None: цей цикл треба продовжити звичайним шляхом, стан не змінено.
    pub fn run<'g>(
        &self, kind: Kind, body: &[S], st: &mut [Value], mut global: impl FnMut(&str) -> Option<&'g Value>, stop: &dyn Fn() -> bool,
    ) -> Option<End> {
        let n = st.len();
        // Дві приховані комірки: лічильник і межа циклу for
        if n + 2 + CONSTS + GLOBALS + 16 > REGS {
            return None;
        }
        let mut types: Vec<T> = st.iter().map(T::of).collect();
        types.extend(match &kind {
            Kind::While(_) => [T::No, T::No],
            Kind::Range(..) => [T::I, T::I],
            Kind::Each(_, l, _) => [T::I, T::of(l)],
        });
        let code = {
            let mut known = self.known.lock().ok()?;
            match known.iter().find(|k| k.0 == types) {
                Some(k) => k.1.clone()?,
                None => {
                    if known.len() >= 8 {
                        return None;
                    }
                    let c = Make::new(types.clone(), &mut global).whole(&kind, body, self.outer).map(Arc::new);
                    known.push((types.clone(), c.clone()));
                    c?
                }
            }
        };
        let mut r = [0u64; REGS];
        let mut obj: Vec<Value> = vec![Value::Nil; n + 2 + code.globals.len()];
        for (name, at, t) in &code.globals {
            let v = global(name)?;
            if T::of(v) != *t {
                return None;
            }
            match bits(v) {
                Some(x) => r[*at as usize] = x,
                None => obj[*at as usize] = v.clone(),
            }
        }
        for (k, v) in st.iter_mut().enumerate() {
            match bits(v) {
                Some(x) => r[k] = x,
                None if types[k].object() => std::mem::swap(v, &mut obj[k]),
                None => {}
            }
        }
        match kind {
            Kind::While(_) => {}
            Kind::Range(_, at, to) => (r[n], r[n + 1]) = (at as u64, to as u64),
            Kind::Each(_, l, at) => {
                r[n] = at as u64;
                obj[n + 1] = l.clone();
            }
        }
        code.consts.iter().for_each(|(at, v)| r[*at as usize] = *v);
        let way = match code.go(&mut r, &mut obj, stop) {
            Ok(w) => &code.ways[w as usize],
            Err(wrong) => return Some(if wrong { End::Wrong } else { End::Bail }),
        };
        for (k, v) in st.iter_mut().enumerate() {
            if types[k].object() {
                std::mem::swap(v, &mut obj[k]);
            }
        }
        for (k, t) in &way.back {
            let x = r[*k as usize];
            st[*k as usize] = match t {
                T::I => Value::Int(x as i64),
                T::F => Value::Float(f64::from_bits(x)),
                _ => Value::Bool(x != 0),
            };
        }
        Some(way.ret.as_ref().map_or(End::Done, |e| End::Return(e.clone())))
    }
}
fn bits(v: &Value) -> Option<u64> {
    Some(match v {
        Value::Int(x) => *x as u64,
        Value::Float(x) => x.to_bits(),
        Value::Bool(x) => *x as u64,
        _ => return None,
    })
}

// ---------- Переклад ----------
type Env = Vec<T>;
struct Make<'a, 'g> {
    global: &'a mut dyn FnMut(&str) -> Option<&'g Value>,
    code: Code,
    /// Типи змінних у цьому місці програми.
    env: Env,
    vars: usize,
    /// Наступна вільна тимчасова комірка.
    temp: usize,
    /// Виходи через break поточного циклу: адреса переходу й типи в цю мить.
    breaks: Vec<(usize, Env)>,
    set: Vec<bool>,
}

fn join(a: &mut Env, b: &Env) {
    a.iter_mut().zip(b).filter(|(x, y)| x != y).for_each(|(x, _)| *x = T::No);
}

impl<'a, 'g> Make<'a, 'g> {
    fn new(env: Env, global: &'a mut dyn FnMut(&str) -> Option<&'g Value>) -> Self {
        let vars = env.len();
        let code = Code { ins: vec![], consts: vec![], globals: vec![], ways: vec![] };
        Make { global, code, set: vec![false; vars], env, vars, temp: vars + CONSTS, breaks: vec![] }
    }
    fn whole(mut self, kind: &Kind, body: &[S], outer: usize) -> Option<Code> {
        let n = self.vars - 2;
        match kind {
            Kind::While(c) => self.repeat(Some(c), None, body)?,
            Kind::Range(at, ..) => self.repeat(None, Some((*at, n, n + 1)), body)?,
            Kind::Each(at, ..) => self.repeat(None, Some((*at, n, n + 1)), body)?,
        };
        self.leave(None);
        // Змінна, яку прочитають після циклу, мусить мати певний тип на кожному виході
        for w in &self.code.ways {
            let lost = |k: usize| self.set[k] && !w.back.iter().any(|b| b.0 as usize == k);
            let bad = match &w.ret {
                None => (0..outer.min(n)).any(lost),
                Some(Some(e)) => (0..n).any(|k| lost(k) && uses(e, k) > 0),
                Some(None) => false,
            };
            if bad {
                return None;
            }
        }
        Some(self.code)
    }
    /// Вихід із коду: запам'ятовує, які змінні зараз мають певний тип.
    fn leave(&mut self, ret: Option<Option<Arc<C>>>) {
        let back = (0..self.vars - 2).filter(|k| self.env[*k].scalar()).map(|k| (k as u8, self.env[k])).collect();
        self.code.ways.push(Way { back, ret });
        let t = self.code.ways.len() as u32 - 1;
        self.code.ins.push(In { o: O::Exit, d: 0, a: 0, b: 0, t });
    }
    fn put(&mut self, o: O, d: u8, a: u8, b: u8) -> usize {
        self.code.ins.push(In { o, d, a, b, t: 0 });
        self.code.ins.len() - 1
    }
    fn land(&mut self, at: usize) {
        self.code.ins[at].t = self.code.ins.len() as u32;
    }
    fn fresh(&mut self) -> Option<u8> {
        self.temp += 1;
        u8::try_from(self.temp - 1).ok().filter(|t| (*t as usize) < REGS - GLOBALS)
    }
    fn constant(&mut self, v: u64) -> Option<u8> {
        if let Some(c) = self.code.consts.iter().find(|c| c.1 == v) {
            return Some(c.0);
        }
        let k = self.code.consts.len();
        if k >= CONSTS {
            return None;
        }
        self.code.consts.push(((self.vars + k) as u8, v));
        Some((self.vars + k) as u8)
    }

    /// Цикл while (`c`) або for (`step`: змінна, лічильник, межа чи список).
    /// Типи на вході мають збігатися з типами після кожного кроку; інакше змінна стає невідомою і пробуємо ще.
    fn repeat(&mut self, c: Option<&C>, step: Option<(usize, usize, usize)>, body: &[S]) -> Option<()> {
        let outer_breaks = std::mem::take(&mut self.breaks);
        let (from, ways) = (self.code.ins.len(), self.code.ways.len());
        loop {
            let start = self.env.clone();
            self.code.ins.truncate(from);
            self.code.ways.truncate(ways);
            self.breaks.clear();
            let mut out = vec![];
            if let Some(c) = c {
                out = self.unless(c)?;
            }
            if let Some((var, at, to)) = step {
                let t = self.env[to];
                let end = if t == T::I {
                    to as u8
                } else {
                    let d = self.fresh()?;
                    self.put(O::Len, d, to as u8, 0);
                    d
                };
                out.push(self.put(O::JnLt, 0, at as u8, end));
                self.assign(var, if t == T::I { T::I } else { t.item() });
                if t == T::I {
                    self.put(O::Mov, var as u8, at as u8, 0);
                } else {
                    self.put(load(t)?, var as u8, to as u8, at as u8);
                }
                let one = self.constant(1)?;
                self.put(O::AddI, at as u8, at as u8, one);
            }
            let exit = self.env.clone();
            let live = self.block(body)?;
            if live {
                let t = from as u32;
                self.code.ins.push(In { o: O::JmpBack, d: 0, a: 0, b: 0, t });
                let end = std::mem::replace(&mut self.env, start.clone());
                join(&mut self.env, &end);
            } else {
                self.env = start.clone();
            }
            if self.env != start {
                continue;
            }
            self.env = exit;
            out.iter().for_each(|p| self.land(*p));
            for (p, env) in std::mem::replace(&mut self.breaks, outer_breaks) {
                self.land(p);
                join(&mut self.env, &env);
            }
            return Some(());
        }
    }
    fn assign(&mut self, at: usize, t: T) {
        self.env[at] = t;
        self.set[at] = true;
    }

    /// true: після блоку виконання йде далі.
    fn block(&mut self, l: &[S]) -> Option<bool> {
        for s in l {
            self.temp = self.temp.max(self.vars + CONSTS);
            let keep = self.temp;
            let live = self.stmt(s)?;
            self.temp = keep;
            if !live {
                return Some(false);
            }
        }
        Some(true)
    }
    fn stmt(&mut self, s: &S) -> Option<bool> {
        match s {
            S::Set(at, e) => {
                if self.env[*at].object() {
                    return None;
                }
                let (t, r) = self.expr(e, Some(*at as u8))?;
                if !t.scalar() {
                    return None;
                }
                if r != *at as u8 {
                    self.put(O::Mov, *at as u8, r, 0);
                }
                self.assign(*at, t);
            }
            S::Grow(at, e) => {
                if !self.env[*at].scalar() {
                    return None;
                }
                let (t, _) = self.binary(Op::Add, "+", (self.env[*at], *at as u8), e, Some(*at as u8))?;
                self.assign(*at, t);
            }
            S::Push(at, e) => {
                let (t, r) = self.expr(e, None)?;
                let o = match (self.env[*at], t) {
                    (T::Bytes, T::I) => O::PushB,
                    (T::ListI, T::I) => O::PushI,
                    (T::ListF, T::F) => O::PushF,
                    (T::ListB, T::B) => O::PushBool,
                    _ => return None,
                };
                self.put(o, *at as u8, r, 0);
            }
            S::SetAt(at, path, e) => {
                // Спершу значення, потім індекс: як і в звичайному шляху
                let (t, v) = self.expr(e, None)?;
                let [i] = path.as_slice() else { return None };
                let (T::I, i) = self.expr(i, None)? else { return None };
                let o = match (self.env[*at], t) {
                    (T::Bytes, T::I) => O::StoreB,
                    (T::ListI, T::I) => O::StoreI,
                    (T::ListF, T::F) => O::StoreF,
                    (T::ListB, T::B) => O::StoreBool,
                    _ => return None,
                };
                self.put(o, *at as u8, v, i);
            }
            S::If(c, a, b) => {
                let no = self.unless(c)?;
                let before = self.env.clone();
                let a_live = self.block(a)?;
                let skip = if a_live && !b.is_empty() { Some(self.put(O::Jmp, 0, 0, 0)) } else { None };
                let after = std::mem::replace(&mut self.env, before);
                no.iter().for_each(|p| self.land(*p));
                let b_live = self.block(b)?;
                if let Some(p) = skip {
                    self.land(p);
                }
                match (a_live, b_live) {
                    (true, true) => join(&mut self.env, &after),
                    (true, false) => self.env = after,
                    (false, false) => return Some(false),
                    _ => {}
                }
            }
            S::While(c, l, _) => self.repeat(Some(c), None, l)?,
            S::Range(at, x, y, l, _) => {
                let (T::I, x) = self.expr(x, None)? else { return None };
                let (T::I, y) = self.expr(y, None)? else { return None };
                // Власні комірки: тіло може змінити і змінну циклу, і змінні меж
                let (i, to) = (self.fresh()?, self.fresh()?);
                self.put(O::Mov, i, x, 0);
                self.put(O::Mov, to, y, 0);
                self.put(O::SmallRange, 0, i, to);
                let keep = self.env.len();
                self.env.resize(keep.max(to as usize + 1), T::No);
                self.env[to as usize] = T::I;
                self.repeat(None, Some((*at, i as usize, to as usize)), l)?;
                self.env.truncate(keep);
            }
            S::Return(e) => {
                let ret = e.clone();
                self.leave(Some(ret));
                return Some(false);
            }
            S::Break => {
                let p = self.put(O::Jmp, 0, 0, 0);
                let env = self.env.clone();
                self.breaks.push((p, env));
                return Some(false);
            }
            S::Do(C::Built(n, _)) if n == "fail" => {
                self.put(O::Fail, 0, 0, 0);
                return Some(false);
            }
            _ => return None,
        }
        Some(true)
    }

    /// Переходи, що спрацюють, коли умова хибна.
    fn unless(&mut self, c: &C) -> Option<Vec<usize>> {
        if let C::Logic(and, x, y) = c {
            if *and {
                let mut l = self.unless(x)?;
                l.extend(self.unless(y)?);
                return Some(l);
            }
            let (T::B, r) = self.expr(x, None)? else { return None };
            let yes = self.put(O::JT, 0, r, 0);
            let l = self.unless(y)?;
            self.land(yes);
            return Some(l);
        }
        if let C::Bin(op, _, x, y) = c {
            let (p, q) = (self.expr(x, None)?, self.expr(y, None)?);
            if (p.0, q.0) == (T::I, T::I) {
                let (o, a, b) = match op {
                    Op::Lt => (O::JnLt, p.1, q.1),
                    Op::Gt => (O::JnLt, q.1, p.1),
                    Op::Le => (O::JnLe, p.1, q.1),
                    Op::Ge => (O::JnLe, q.1, p.1),
                    Op::Eq => (O::JnEq, p.1, q.1),
                    Op::Ne => (O::JnNe, p.1, q.1),
                    _ => return None,
                };
                return Some(vec![self.put(o, 0, a, b)]);
            }
            let (T::B, r) = self.apply(*op, "", p, q, None)? else { return None };
            return Some(vec![self.put(O::JF, 0, r, 0)]);
        }
        let (T::B, r) = self.expr(c, None)? else { return None };
        Some(vec![self.put(O::JF, 0, r, 0)])
    }

    fn named(&mut self, n: &str) -> Option<(T, u8)> {
        if let Some(g) = self.code.globals.iter().find(|g| g.0 == n) {
            return Some((g.2, g.1));
        }
        let t = T::of((self.global)(n)?);
        let k = self.code.globals.len();
        if t == T::No || k >= GLOBALS {
            return None;
        }
        // Число лежить у верхніх комірках, об'єкт: у списку об'єктів за змінними
        let at = if t.scalar() { REGS - 1 - k } else { self.vars + k } as u8;
        self.code.globals.push((n.into(), at, t));
        Some((t, at))
    }

    fn binary(&mut self, op: Op, name: &str, p: (T, u8), y: &C, want: Option<u8>) -> Option<(T, u8)> {
        let q = self.expr(y, None)?;
        self.apply(op, name, p, q, want)
    }
    fn as_float(&mut self, x: (T, u8)) -> Option<u8> {
        if x.0 == T::F {
            return Some(x.1);
        }
        let d = self.fresh()?;
        self.put(O::ToF, d, x.1, 0);
        Some(d)
    }
    fn apply(&mut self, op: Op, name: &str, p: (T, u8), q: (T, u8), want: Option<u8>) -> Option<(T, u8)> {
        if !p.0.scalar() || !q.0.scalar() {
            return None;
        }
        let d = match want {
            Some(d) => d,
            None => self.fresh()?,
        };
        let ints = (p.0, q.0) == (T::I, T::I);
        let (mut a, mut b) = (p.1, q.1);
        if (p.0, q.0) == (T::B, T::B) {
            let o = match op {
                Op::Eq => O::EqI,
                Op::Ne => O::NeI,
                _ => return None,
            };
            self.put(o, d, a, b);
            return Some((T::B, d));
        }
        if p.0 == T::B || q.0 == T::B {
            return None;
        }
        if matches!(op, Op::Gt | Op::Ge) {
            (a, b) = (b, a);
        }
        if ints {
            let (o, t) = match op {
                Op::Add => (O::AddI, T::I),
                Op::Sub => (O::SubI, T::I),
                Op::Mul => (O::MulI, T::I),
                Op::Rem => (O::RemI, T::I),
                Op::And => (O::And, T::I),
                Op::Or => (O::Or, T::I),
                Op::Xor => (O::Xor, T::I),
                Op::Shl => (O::Shl, T::I),
                Op::Shr => (O::Shr, T::I),
                Op::Rotl => (O::Rotl, T::I),
                Op::Lt | Op::Gt => (O::LtI, T::B),
                Op::Le | Op::Ge => (O::LeI, T::B),
                Op::Eq => (O::EqI, T::B),
                Op::Ne => (O::NeI, T::B),
                Op::Other if name == "/" => {
                    self.put(O::NotZero, 0, b, 0);
                    let (x, y) = (self.as_float(p)?, self.as_float(q)?);
                    self.put(O::DivF, d, x, y);
                    return Some((T::F, d));
                }
                Op::Other => return None,
            };
            self.put(o, d, a, b);
            return Some((t, d));
        }
        let division = op == Op::Rem || (op == Op::Other && name == "/");
        if division && q.0 == T::I {
            self.put(O::NotZero, 0, q.1, 0);
        }
        let (x, y) = (self.as_float(p)?, self.as_float(q)?);
        let (a, b) = if matches!(op, Op::Gt | Op::Ge) { (y, x) } else { (x, y) };
        let (o, t) = match op {
            Op::Add => (O::AddF, T::F),
            Op::Sub => (O::SubF, T::F),
            Op::Mul => (O::MulF, T::F),
            Op::Rem => (O::RemF, T::F),
            Op::Lt | Op::Gt => (O::LtF, T::B),
            Op::Le | Op::Ge => (O::LeF, T::B),
            Op::Eq => (O::EqF, T::B),
            Op::Ne => (O::NeF, T::B),
            Op::Other if name == "/" => (O::DivF, T::F),
            _ => return None,
        };
        self.put(o, d, a, b);
        Some((t, d))
    }

    /// Тип і комірка результату. `want`: куди його бажано покласти.
    fn expr(&mut self, c: &C, want: Option<u8>) -> Option<(T, u8)> {
        Some(match c {
            C::K(v) => {
                let t = T::of(v);
                if !t.scalar() {
                    return None;
                }
                (t, self.constant(bits(v)?)?)
            }
            C::L(at) | C::Take(at) => match self.env[*at] {
                T::No => return None,
                t => (t, *at as u8),
            },
            C::G(n) => self.named(n)?,
            C::Bin(op, name, x, y) => {
                let p = self.expr(x, None)?;
                self.binary(*op, name, p, y, want)?
            }
            C::Un(op, x) => {
                let (t, a) = self.expr(x, None)?;
                let o = match (*op, t) {
                    ("-", T::I) => O::NegI,
                    ("-", T::F) => O::NegF,
                    ("not", T::B) => O::Not,
                    _ => return None,
                };
                let d = want.or_else(|| self.fresh())?;
                self.put(o, d, a, 0);
                (t, d)
            }
            C::Logic(..) => {
                let d = self.fresh()?;
                let (no, yes) = (self.constant(0)?, self.constant(1)?);
                let skip = self.unless(c)?;
                self.put(O::Mov, d, yes, 0);
                let end = self.put(O::Jmp, 0, 0, 0);
                skip.iter().for_each(|p| self.land(*p));
                self.put(O::Mov, d, no, 0);
                self.land(end);
                (T::B, d)
            }
            C::If(c, x, y) => {
                let d = self.fresh()?;
                let no = self.unless(c)?;
                let (t, r) = self.expr(x, None)?;
                self.put(O::Mov, d, r, 0);
                let end = self.put(O::Jmp, 0, 0, 0);
                no.iter().for_each(|p| self.land(*p));
                let (u, r) = self.expr(y, None)?;
                self.put(O::Mov, d, r, 0);
                self.land(end);
                if t != u || !t.scalar() {
                    return None;
                }
                (t, d)
            }
            C::At(l, i) => {
                let (T::I, i) = self.expr(i, None)? else { return None };
                let (t, l) = self.expr(l, None)?;
                let d = want.or_else(|| self.fresh())?;
                self.put(load(t)?, d, l, i);
                (t.item(), d)
            }
            C::Len(l) => {
                let (t, l) = self.expr(l, None)?;
                if !t.object() {
                    return None;
                }
                let d = want.or_else(|| self.fresh())?;
                self.put(O::Len, d, l, 0);
                (T::I, d)
            }
            C::Built(n, args) => match (n.as_str(), args.as_slice()) {
                ("div", [x, y]) => {
                    let (T::I, x) = self.expr(x, None)? else { return None };
                    let (T::I, y) = self.expr(y, None)? else { return None };
                    let d = want.or_else(|| self.fresh())?;
                    self.put(O::DivI, d, x, y);
                    (T::I, d)
                }
                ("min" | "max", [C::List(l)]) if l.len() == 2 => {
                    let (T::I, x) = self.expr(&l[0], None)? else { return None };
                    let (T::I, y) = self.expr(&l[1], None)? else { return None };
                    let d = want.or_else(|| self.fresh())?;
                    self.put(if n == "min" { O::MinI } else { O::MaxI }, d, x, y);
                    (T::I, d)
                }
                ("abs" | "floor" | "round" | "sqrt" | "sin" | "cos", [x]) => {
                    let p = self.expr(x, None)?;
                    let (o, t) = match (n.as_str(), p.0) {
                        ("abs", T::I) => (O::AbsI, T::I),
                        ("abs", T::F) => (O::AbsF, T::F),
                        ("floor" | "round", T::I) => return Some(p),
                        ("floor", T::F) => (O::Floor, T::I),
                        ("round", T::F) => (O::Round, T::I),
                        ("sqrt", T::I | T::F) => (O::SqrtF, T::F),
                        ("sin", T::I | T::F) => (O::SinF, T::F),
                        ("cos", T::I | T::F) => (O::CosF, T::F),
                        _ => return None,
                    };
                    let a = if t == T::F && p.0 == T::I { self.as_float(p)? } else { p.1 };
                    let d = want.or_else(|| self.fresh())?;
                    self.put(o, d, a, 0);
                    (t, d)
                }
                _ => return None,
            },
            _ => return None,
        })
    }
}
fn load(t: T) -> Option<O> {
    Some(match t {
        T::Bytes => O::LoadB,
        T::ListI => O::LoadI,
        T::ListF => O::LoadF,
        T::ListB => O::LoadBool,
        _ => return None,
    })
}

// ---------- Виконання ----------
impl Code {
    /// Номер виходу; Err(true): тип елемента не той, що припускали; Err(false): щось інше.
    fn go(&self, r: &mut [u64; REGS], obj: &mut [Value], stop: &dyn Fn() -> bool) -> Result<u32, bool> {
        let (mut pc, mut steps) = (0usize, 0u32);
        macro_rules! i {
            ($x:expr) => {
                r[$x as usize] as i64
            };
        }
        macro_rules! f {
            ($x:expr) => {
                f64::from_bits(r[$x as usize])
            };
        }
        macro_rules! ok {
            ($x:expr) => {
                $x.ok_or(false)? as u64
            };
        }
        macro_rules! list {
            ($n:expr, $v:pat => $x:expr) => {{
                let Value::List(l) = &obj[$n.a as usize] else { return Err(true) };
                match l.get(r[$n.b as usize] as usize) {
                    Some($v) => $x,
                    Some(_) => return Err(true),
                    None => return Err(false),
                }
            }};
        }
        macro_rules! item {
            ($n:expr, $make:expr) => {{
                let Value::List(l) = &mut obj[$n.d as usize] else { return Err(true) };
                let v = $make;
                if !Arc::make_mut(l).replace(r[$n.b as usize] as usize, v) {
                    return Err(false);
                }
                continue;
            }};
        }
        macro_rules! push {
            ($n:expr, $make:expr) => {{
                let Value::List(l) = &mut obj[$n.d as usize] else { return Err(true) };
                let v = $make;
                Arc::make_mut(l).push(v);
                continue;
            }};
        }
        macro_rules! jump {
            ($n:expr, $if:expr) => {{
                if $if {
                    pc = $n.t as usize;
                }
                continue;
            }};
        }
        while let Some(n) = self.ins.get(pc) {
            pc += 1;
            r[n.d as usize] = match n.o {
                O::Mov => r[n.a as usize],
                O::AddI => ok!(i!(n.a).checked_add(i!(n.b))),
                O::SubI => ok!(i!(n.a).checked_sub(i!(n.b))),
                O::MulI => ok!(i!(n.a).checked_mul(i!(n.b))),
                O::RemI => ok!(i!(n.a).checked_rem(i!(n.b))),
                O::DivI => ok!(i!(n.a).checked_div(i!(n.b))),
                O::NegI => ok!(i!(n.a).checked_neg()),
                O::AbsI => ok!(i!(n.a).checked_abs()),
                O::MinI => i!(n.a).min(i!(n.b)) as u64,
                O::MaxI => i!(n.a).max(i!(n.b)) as u64,
                O::And => r[n.a as usize] & r[n.b as usize],
                O::Or => r[n.a as usize] | r[n.b as usize],
                O::Xor => r[n.a as usize] ^ r[n.b as usize],
                O::Shl if r[n.b as usize] < 64 => r[n.a as usize] << r[n.b as usize],
                O::Shr if r[n.b as usize] < 64 => r[n.a as usize] >> r[n.b as usize],
                O::Rotl if r[n.b as usize] < 64 => (r[n.a as usize] as u32).rotate_left(r[n.b as usize] as u32) as u64,
                O::AddF => (f!(n.a) + f!(n.b)).to_bits(),
                O::SubF => (f!(n.a) - f!(n.b)).to_bits(),
                O::MulF => (f!(n.a) * f!(n.b)).to_bits(),
                O::DivF => (f!(n.a) / f!(n.b)).to_bits(),
                O::RemF => (f!(n.a) % f!(n.b)).to_bits(),
                O::NegF => (-f!(n.a)).to_bits(),
                O::AbsF => f!(n.a).abs().to_bits(),
                O::SqrtF if f!(n.a) >= 0.0 => f!(n.a).sqrt().to_bits(),
                O::SinF => f!(n.a).sin().to_bits(),
                O::CosF => f!(n.a).cos().to_bits(),
                O::Floor | O::Round => {
                    let x = if let O::Floor = n.o { f!(n.a).floor() } else { f!(n.a).round() };
                    if !(-9.2e18..=9.2e18).contains(&x) {
                        return Err(false);
                    }
                    x as i64 as u64
                }
                O::ToF => (i!(n.a) as f64).to_bits(),
                O::NotZero => {
                    if r[n.a as usize] == 0 {
                        return Err(false);
                    }
                    continue;
                }
                O::LtI => (i!(n.a) < i!(n.b)) as u64,
                O::LeI => (i!(n.a) <= i!(n.b)) as u64,
                O::EqI => (r[n.a as usize] == r[n.b as usize]) as u64,
                O::NeI => (r[n.a as usize] != r[n.b as usize]) as u64,
                O::LtF => (f!(n.a) < f!(n.b)) as u64,
                O::LeF => (f!(n.a) <= f!(n.b)) as u64,
                O::EqF => (f!(n.a) == f!(n.b)) as u64,
                O::NeF => (f!(n.a) != f!(n.b)) as u64,
                O::Not => r[n.a as usize] ^ 1,
                O::Jmp => jump!(n, true),
                O::JmpBack => {
                    steps = steps.wrapping_add(1);
                    if steps & 4095 == 0 && stop() {
                        return Err(false);
                    }
                    jump!(n, true)
                }
                O::JF => jump!(n, r[n.a as usize] == 0),
                O::JT => jump!(n, r[n.a as usize] != 0),
                O::JnLt => jump!(n, i!(n.a) >= i!(n.b)),
                O::JnLe => jump!(n, i!(n.a) > i!(n.b)),
                O::JnEq => jump!(n, r[n.a as usize] != r[n.b as usize]),
                O::JnNe => jump!(n, r[n.a as usize] == r[n.b as usize]),
                O::LoadB => {
                    let Value::Bytes(l) = &obj[n.a as usize] else { return Err(true) };
                    *l.get(r[n.b as usize] as usize).ok_or(false)? as u64
                }
                O::LoadI => list!(n, Value::Int(x) => *x as u64),
                O::LoadF => list!(n, Value::Float(x) => x.to_bits()),
                O::LoadBool => list!(n, Value::Bool(x) => *x as u64),
                O::Len => match &obj[n.a as usize] {
                    Value::List(l) => l.len() as u64,
                    Value::Bytes(l) => l.len() as u64,
                    _ => return Err(true),
                },
                O::StoreB => {
                    let Value::Bytes(l) = &mut obj[n.d as usize] else { return Err(true) };
                    let v = u8::try_from(i!(n.a)).map_err(|_| false)?;
                    *Arc::make_mut(l).get_mut(r[n.b as usize] as usize).ok_or(false)? = v;
                    continue;
                }
                O::StoreI => item!(n, Value::Int(i!(n.a))),
                O::StoreF => item!(n, Value::Float(f!(n.a))),
                O::StoreBool => item!(n, Value::Bool(r[n.a as usize] != 0)),
                O::PushB => {
                    let Value::Bytes(l) = &mut obj[n.d as usize] else { return Err(true) };
                    Arc::make_mut(l).push(u8::try_from(i!(n.a)).map_err(|_| false)?);
                    continue;
                }
                O::PushI => push!(n, Value::Int(i!(n.a))),
                O::PushF => push!(n, Value::Float(f!(n.a))),
                O::PushBool => push!(n, Value::Bool(r[n.a as usize] != 0)),
                O::SmallRange => {
                    if i!(n.b).saturating_sub(i!(n.a)) > 10_000_000 {
                        return Err(false);
                    }
                    continue;
                }
                O::Exit => return Ok(n.t),
                O::Shl | O::Shr | O::Rotl | O::SqrtF | O::Fail => return Err(false),
            };
        }
        Err(false)
    }
}
