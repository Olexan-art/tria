//! Виконавець TRIA v0.13.
use crate::bytes::byte;
use crate::codec::enc;
use crate::fast::{self, Region};
use crate::json;
use crate::parser::{each_expr, plain_ix, Block, Expr, Ix, Kind, Name, Stmt};
use crate::plugin::{Host, Plugin, HOST_FNS};
use crate::quant::{
    qadd, qdot, qget, qlen, qmax, qmean, qmin, qscale, qsum, QuantBlock4, QuantBlock8,
    MAX_QUANT_LEN,
};
use crate::quantum::{self, Reg};
use crate::space::{Build, Coord, Key, Point, Space, SpaceState};
use crate::value::{Value, MAX_DEPTH, MAX_STATES};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

type R<T> = Result<T, String>;
type LocalScope = Vec<(Name, Value)>;
pub(crate) type FnDef = Arc<(Vec<Name>, Block)>;

/// Спільна для потоків таблиця: копіюється лише тоді, коли її хтось міняє під час спільного читання.
type Table<T> = Arc<HashMap<String, T, Build>>;

const MAX_HISTORY: usize = 64;
/// Стрілка, що вже працює довше, розходиться по ядрах процесора.
const SPREAD_AFTER: Duration = Duration::from_millis(3);

enum Ctl {
    Next,
    Break,
    Return(Value),
}

#[derive(Clone)]
struct VarMeta {
    written_ms: u64,
    ver: u64,
    prev: Value,
    history: VecDeque<Value>,
    custom: HashMap<String, Value>,
}

impl VarMeta {
    fn new(initial: Value, now_ms: u64) -> Self {
        let mut history = VecDeque::with_capacity(8);
        history.push_back(initial);
        Self {
            written_ms: now_ms,
            ver: 1,
            prev: Value::Nil,
            history,
            custom: HashMap::new(),
        }
    }

    fn record_write(&mut self, old: Value, new: Value, now_ms: u64) {
        self.prev = old;
        self.ver = self.ver.saturating_add(1);
        self.written_ms = now_ms;
        // Великий регістр займає мегабайти: історія тримає лише поточний стан
        if matches!(&new, Value::Qubits(r) if r.qubits() > 12) {
            self.history.clear();
        }
        if self.history.len() >= MAX_HISTORY {
            self.history.pop_front();
        }
        self.history.push_back(new);
    }
}

pub struct Interp {
    pub(crate) globals: Table<Value>,
    meta: Table<VarMeta>,
    frames: Vec<Vec<LocalScope>>,
    /// Звільнені кадри й області: наступний виклик бере їх без виділення пам'яті.
    spare_frames: Vec<Vec<LocalScope>>,
    spare_scopes: Vec<LocalScope>,
    pub(crate) fns: Table<FnDef>,
    pub(crate) vm: crate::vm::Cache,
    flows: Table<Expr>,
    flow_stack: Vec<String>,
    /// Синхронізація (необов'язкова).
    pub plugin: Option<Box<dyn Plugin>>,
    /// Файли, ввід, аргументи (необов'язкові).
    pub host: Option<Box<dyn Host>>,
    synced: HashSet<String>,
    /// Знімок вимірів плагіна для потоків.
    plugin_dims: HashMap<(String, String), Value>,
    /// Ще не обчислені `let` верхнього рівня: рахуються тоді, коли знадобляться.
    pending: HashMap<String, Expr>,
    preparing: bool,
    forced: HashSet<String>,
    handlers: Vec<(String, Value, Block)>,
    firing: bool,
    rng: u64,
    pub(crate) depth: usize,
    pub(crate) sp: SpaceState,
    /// Вимикає швидкий рушій (для звірки результатів у тестах).
    pub slow: bool,
    /// Скільки кроків цикл робить звичайним чином, перш ніж його варто перекладати (`num.rs`).
    pub warm: u32,
    /// Скільки циклів доробив числовий код.
    pub hot_runs: usize,
    /// Скільки областей порахував швидкий рушій.
    pub fast_runs: usize,
    /// Some: це помічник, що рахує частину стрілки. Йому заборонено будь-які зміни назовні,
    /// а прапорець каже зупинитися, бо інший помічник уже натрапив на таку зміну чи помилку.
    pub(crate) abort: Option<Arc<AtomicBool>>,
    /// Більше 0: правило рахується пакетом, і помилка може зникнути під час поточкового рахунку.
    batching: usize,
    /// Скільки разів стрілка розійшлася по ядрах.
    pub spreads: usize,
    /// Якщо Some, print пише сюди (для тестів).
    pub capture: Option<Vec<String>>,
}

fn unix() -> Duration {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default()
}
fn unix_ms() -> u64 {
    unix().as_millis().min(u64::MAX as u128) as u64
}
fn truthy(v: &Value) -> R<bool> {
    match v {
        Value::Bool(b) => Ok(*b),
        Value::Maybe(_) => Err("умова ще має кілька станів: спершу collapse(...) або likely(...)".into()),
        v => Err(format!("умова має бути true/false, а не {}", v.type_name())),
    }
}
fn bytes_of(v: &Value) -> Vec<u8> {
    let mut b = Vec::new();
    let _ = enc(v, &mut b, 0);
    b
}

impl Default for Interp {
    fn default() -> Self {
        Self::new()
    }
}

impl Interp {
    pub fn new() -> Self {
        let t = unix().as_nanos() as u64 ^ ((std::process::id() as u64) << 32);
        Interp {
            globals: Table::default(),
            meta: Table::default(),
            frames: vec![vec![]],
            spare_frames: vec![],
            spare_scopes: vec![],
            fns: Table::default(),
            vm: Default::default(),
            flows: Table::default(),
            flow_stack: vec![],
            plugin: None,
            host: None,
            synced: HashSet::new(),
            plugin_dims: HashMap::new(),
            pending: HashMap::new(),
            preparing: false,
            forced: HashSet::new(),
            handlers: vec![],
            firing: false,
            rng: t | 1,
            depth: 0,
            sp: SpaceState::default(),
            slow: false,
            warm: 32,
            hot_runs: 0,
            fast_runs: 0,
            abort: None,
            batching: 0,
            spreads: 0,
            capture: None,
        }
    }

    pub fn run(&mut self, prog: &Block) -> R<Option<Value>> {
        // Програма не читається зверху вниз: функції, потоки, простори й let видно звідусіль
        self.pending.clear();
        self.forced.clear();
        self.vm = Default::default();
        let now = unix_ms();
        for s in prog.iter() {
            match &s.kind {
                Kind::Fn(n, p, b) => {
                    Arc::make_mut(&mut self.fns).insert(n.clone(), Arc::new((p.clone(), b.clone())));
                }
                Kind::Flow(n, e) => {
                    Arc::make_mut(&mut self.flows).insert(n.clone(), e.clone());
                    Arc::make_mut(&mut self.meta).entry(n.clone()).or_insert_with(|| VarMeta::new(Value::Nil, now));
                }
                Kind::Let(n, e) if !self.globals.contains_key(&**n) && !self.pending.contains_key(&**n) => {
                    self.pending.insert(n.to_string(), e.clone());
                }
                Kind::Space(n, axes, cells) => self.declare_space(n, axes, cells).map_err(|m| at(s, m))?,
                _ => {}
            }
        }
        let mut last = None;
        for s in prog.iter() {
            last = None;
            if let Kind::Expr(e) = &s.kind {
                last = Some(self.eval(e).map_err(|m| at(s, m))?);
            } else if !matches!(self.exec(s)?, Ctl::Next) {
                return Err(at(s, "return або break поза функцією чи циклом".into()));
            }
        }
        Ok(last)
    }

    fn exec(&mut self, s: &Stmt) -> R<Ctl> {
        self.exec_inner(s).map_err(|m| at(s, m))
    }

    fn exec_stmts(&mut self, b: &Block) -> R<Ctl> {
        for s in b.iter() {
            let r = self.exec(s)?;
            if !matches!(r, Ctl::Next) {
                return Ok(r);
            }
        }
        Ok(Ctl::Next)
    }

    fn block(&mut self, b: &Block, init: LocalScope) -> R<Ctl> {
        self.frames.last_mut().unwrap().push(init);
        let r = self.exec_stmts(b);
        if let Some(mut s) = self.frames.last_mut().unwrap().pop() {
            s.clear();
            self.spare_scopes.push(s);
        }
        r
    }

    /// Помічник зупиняється, щойно паралельна спроба втратила сенс.
    pub(crate) fn tick(&self) -> R<()> {
        match &self.abort {
            Some(a) if a.load(Ordering::Relaxed) => Err("зупинено".into()),
            _ => Ok(()),
        }
    }

    fn top(&self) -> bool {
        self.frames.len() == 1 && self.frames[0].is_empty()
    }

    /// Виконує `f`; помилка стає значенням, а стан виконавця повертається до початку спроби.
    /// Помічник і пакетний рахунок помилок не ловлять: для них помилка означає «рахувати інакше».
    fn attempt<T>(&mut self, f: impl FnOnce(&mut Self) -> R<T>) -> R<Result<T, String>> {
        let (frames, scopes) = (self.frames.len(), self.frames.last().map_or(0, |f| f.len()));
        let (here, stack, flows, depth) = (self.sp.here.len(), self.sp.stack.len(), self.flow_stack.len(), self.depth);
        match f(self) {
            Ok(v) => Ok(Ok(v)),
            Err(e) if self.abort.is_some() || self.batching > 0 => Err(e),
            Err(e) => {
                self.frames.truncate(frames);
                if let Some(f) = self.frames.last_mut() {
                    f.truncate(scopes);
                }
                self.sp.here.truncate(here);
                self.sp.stack.truncate(stack);
                self.flow_stack.truncate(flows);
                self.depth = depth;
                // Номер рядка потрібен людині в терміналі, а програмі потрібна сама причина
                let mut m = e.as_str();
                while let Some((_, rest)) = m.strip_prefix("Рядок ").and_then(|r| r.split_once(": ")) {
                    m = rest;
                }
                Ok(Err(m.to_string()))
            }
        }
    }

    fn only_top(&self, what: &str) -> R<()> {
        if self.top() { Ok(()) } else { Err(format!("{} можна оголосити лише на верхньому рівні", what)) }
    }

    fn set_global_with_meta(&mut self, n: &str, v: Value) {
        let now = unix_ms();
        self.sp.global_changed(n);
        let (globals, meta) = (Arc::make_mut(&mut self.globals), Arc::make_mut(&mut self.meta));
        if let Some(slot) = globals.get_mut(n) {
            let old = std::mem::replace(slot, v.clone());
            if let Some(m) = meta.get_mut(n) {
                m.record_write(old, v, now);
                return;
            }
        } else {
            globals.insert(n.to_string(), v.clone());
        }
        meta.insert(n.to_string(), VarMeta::new(v, now));
    }

    fn exec_inner(&mut self, s: &Stmt) -> R<Ctl> {
        match &s.kind {
            Kind::Let(n, e) => {
                if self.top() && self.forced.remove(&**n) {
                    return Ok(Ctl::Next); // уже обчислено на запит із іншого місця програми
                }
                if self.top() && self.pending.contains_key(&**n) && !self.flows.contains_key(&**n) {
                    self.force(n)?;
                    self.forced.remove(&**n);
                    self.fire()?;
                    return Ok(Ctl::Next);
                }
                let v = self.eval(e)?;
                if self.top() {
                    if self.synced.contains(&**n) || self.flows.contains_key(&**n) {
                        return Err(format!("'{}' уже оголошено", n));
                    }
                    self.set_global_with_meta(n, v);
                    self.fire()?;
                } else {
                    let cur = self.frames.last_mut().unwrap().last_mut().unwrap();
                    if let Some((_, slot)) = cur.iter_mut().rev().find(|(k, _)| k == n) {
                        *slot = v;
                    } else {
                        cur.push((n.clone(), v));
                    }
                }
            }
            Kind::Assign(n, e) => {
                if self.push_in_place(n, e)? {
                    return Ok(Ctl::Next);
                }
                let v = self.eval(e)?;
                self.assign(n, v)?;
            }
            Kind::AssignDim(n, d, e) => {
                if matches!(d.as_str(), "time" | "ver" | "prev" | "history" | "dims" | "from" | "via") {
                    return Err(format!("вимір '@{}' системний і доступний лише для читання", d));
                }
                self.pure("змінювати виміри")?;
                let v = self.eval(e)?;
                self.force(n)?;
                let m = Arc::make_mut(&mut self.meta)
                    .get_mut(n)
                    .ok_or_else(|| format!("'{}' не оголошено на верхньому рівні (виміри належать змінним/потокам)", n))?;
                m.custom.insert(d.clone(), v);
                m.written_ms = unix_ms();
                self.sp.global_changed(n);
                self.fire()?;
            }
            Kind::Flow(n, e) => {
                self.only_top("flow")?;
                if self.globals.contains_key(n) {
                    return Err(format!("'{}' уже оголошено", n));
                }
                Arc::make_mut(&mut self.flows).insert(n.clone(), e.clone());
                Arc::make_mut(&mut self.meta).entry(n.clone()).or_insert_with(|| VarMeta::new(Value::Nil, unix_ms()));
            }
            Kind::Sync(n, e, ch) => {
                self.only_top("sync")?;
                if self.globals.contains_key(n) || self.flows.contains_key(n) {
                    return Err(format!("'{}' уже оголошено", n));
                }
                let v = self.eval(e)?;
                self.sync_plugin()?.declare(n, &v, ch)?;
                self.synced.insert(n.clone());
                self.set_global_with_meta(n, v);
            }
            Kind::Channel(n, kind, args) => {
                self.only_top("channel")?;
                let mut a = Vec::new();
                for e in args {
                    match self.eval(e)? {
                        Value::Str(s) => a.push(s),
                        _ => return Err("параметри каналу мають бути текстом".into()),
                    }
                }
                self.sync_plugin()?.channel(n, kind, a)?;
            }
            Kind::Device(e) => {
                let name = self.eval(e)?.to_string();
                self.sync_plugin()?.device(&name);
            }
            Kind::Fn(n, p, b) => {
                self.only_top("fn")?;
                // Зазвичай функцію вже додано на початку run
                if !self.fns.get(n).is_some_and(|f| Arc::ptr_eq(&f.1, b)) {
                    Arc::make_mut(&mut self.fns).insert(n.clone(), Arc::new((p.clone(), b.clone())));
                    self.vm = Default::default();
                }
            }
            Kind::On(n, b) => {
                self.only_top("on")?;
                let v = self.global(n)?;
                self.handlers.push((n.clone(), v, b.clone()));
            }
            Kind::If(c, a, b) => {
                let c = self.eval(c)?;
                if truthy(&c)? {
                    return self.block(a, LocalScope::new());
                } else if let Some(b) = b {
                    return self.block(b, LocalScope::new());
                }
            }
            Kind::Try(a, n, b) => match self.attempt(|w| w.block(a, LocalScope::new()))? {
                Ok(c) => return Ok(c),
                Err(m) => {
                    let scope = n.iter().map(|n| (n.clone(), Value::Str(m.clone()))).collect();
                    return self.block(b, scope);
                }
            },
            Kind::While(c, b) => {
                self.frames.last_mut().unwrap().push(LocalScope::new());
                let res = loop {
                    if let Err(e) = self.tick() {
                        break Err(e);
                    }
                    let cond = match self.eval(c) {
                        Ok(v) => v,
                        Err(e) => break Err(e),
                    };
                    match truthy(&cond) {
                        Ok(false) => break Ok(Ctl::Next),
                        Err(e) => break Err(e),
                        Ok(true) => {}
                    }
                    self.frames.last_mut().unwrap().last_mut().unwrap().clear();
                    match self.exec_stmts(b) {
                        Ok(Ctl::Break) => break Ok(Ctl::Next),
                        Ok(Ctl::Next) => {}
                        other => break other,
                    }
                };
                self.frames.last_mut().unwrap().pop();
                return res;
            }
            Kind::For(n, e, b) => {
                // Zero-allocation fast path for `for i in range(a, b)`
                if let Expr::Call(fname, args) = e {
                    if fname == "range" && args.len() == 2 && !self.fns.contains_key("range") {
                        let (a, z) = (self.eval(&args[0])?, self.eval(&args[1])?);
                        let (Value::Int(start), Value::Int(end)) = (a, z) else {
                            return Err("range(): не ті аргументи".into());
                        };
                        if end.saturating_sub(start) > 10_000_000 {
                            return Err("завеликий range".into());
                        }
                        self.frames.last_mut().unwrap().push(vec![(n.clone(), Value::Int(start))]);
                        let mut res = Ok(Ctl::Next);
                        for idx in start..end {
                            if let Err(e) = self.tick() {
                                res = Err(e);
                                break;
                            }
                            let scope = self.frames.last_mut().unwrap().last_mut().unwrap();
                            scope.truncate(1);
                            scope[0].1 = Value::Int(idx);
                            match self.exec_stmts(b) {
                                Ok(Ctl::Break) => break,
                                Ok(Ctl::Next) => {}
                                other => {
                                    res = other;
                                    break;
                                }
                            }
                        }
                        self.frames.last_mut().unwrap().pop();
                        return res;
                    }
                }
                let l = match self.eval(e)? {
                    Value::List(l) => l,
                    Value::Map(m) => match keys(&m) {
                        Value::List(l) => l,
                        _ => return Ok(Ctl::Next),
                    },
                    _ => return Err("for працює зі списком або map".into()),
                };
                self.frames.last_mut().unwrap().push(vec![(n.clone(), Value::Nil)]);
                let mut res = Ok(Ctl::Next);
                for v in l.iter() {
                    let scope = self.frames.last_mut().unwrap().last_mut().unwrap();
                    scope.truncate(1);
                    scope[0].1 = v.clone();
                    match self.exec_stmts(b) {
                        Ok(Ctl::Break) => break,
                        Ok(Ctl::Next) => {}
                        other => {
                            res = other;
                            break;
                        }
                    }
                }
                self.frames.last_mut().unwrap().pop();
                return res;
            }
            Kind::Return(e) => {
                return Ok(Ctl::Return(match e {
                    Some(e) => self.eval(e)?,
                    None => Value::Nil,
                }))
            }
            Kind::Break => return Ok(Ctl::Break),
            Kind::Import(p, _) => return Err(format!("import \"{}\": модулі підключає команда tria", p)),
            Kind::Space(..) => self.only_top("space")?,
            Kind::SetAt(n, path, e) => {
                let v = self.eval(e)?;
                let path = self.args(path)?;
                self.set_at(n, path, v)?;
            }
            Kind::Put(sp, c, ixs, e) if !self.sp.spaces.contains_key(sp) => {
                let v = self.eval(e)?;
                let (root, mut path) = self.dotted(sp)?;
                path.push(Value::Str(c.clone()));
                path.push(self.eval(plain_ix(ixs).ok_or(format!("простору '{}' немає", sp))?)?);
                self.set_at(&root, path, v)?;
            }
            Kind::Put(sp, c, ixs, e) => {
                self.pure("змінювати клітинки")?;
                let v = self.eval(e)?;
                let (keys, _) = self.keys(Some(sp), c, ixs)?;
                self.sp.put(keys, v);
                self.fire()?;
            }
            Kind::Expr(e) => {
                self.eval(e)?;
            }
        }
        Ok(Ctl::Next)
    }

    fn assign(&mut self, n: &str, v: Value) -> R<()> {
        if let Some(slot) = self
            .frames
            .last_mut()
            .unwrap()
            .iter_mut()
            .rev()
            .find_map(|s| s.iter_mut().rev().find(|(k, _)| **k == *n).map(|(_, val)| val))
        {
            *slot = v;
            return Ok(());
        }
        self.pure("змінювати глобальні значення")?;
        if self.flows.contains_key(n) {
            return Err(format!("'{}' є потоком (flow): він обчислюється сам", n));
        }
        self.force(n)?;
        if !self.globals.contains_key(n) {
            return Err(format!("'{}' не оголошено, спершу let {} = ...", n, n));
        }
        if !self.synced.is_empty() && self.synced.contains(n) {
            self.sync_plugin()?.write(n, &v)?;
        }
        self.set_global_with_meta(n, v);
        self.fire()
    }

    /// `user.addr` -> змінна `user` і шлях `addr`. Ім'я змінної модуля саме містить крапку.
    fn dotted(&self, s: &str) -> R<(String, Vec<Value>)> {
        let parts: Vec<&str> = s.split('.').collect();
        for k in (1..=parts.len()).rev() {
            let n = parts[..k].join(".");
            if self.peek_var(&n).is_some() || self.pending.contains_key(&n) || self.flows.contains_key(&n) {
                return Ok((n, parts[k..].iter().map(|p| Value::Str(p.to_string())).collect()));
            }
        }
        Err(format!("'{}' не оголошено: такого простору чи змінної немає", s.split('#').next().unwrap_or(s)))
    }

    fn set_at(&mut self, n: &str, path: Vec<Value>, v: Value) -> R<()> {
        let scopes = self.frames.last_mut().unwrap().iter_mut().rev();
        let local = scopes.flat_map(|s| s.iter_mut().rev()).find(|(k, _)| **k == *n);
        let deep = |v: &Value| {
            if v.depth() > MAX_DEPTH { Err(format!("списки вкладені глибше ніж на {} рівнів", MAX_DEPTH)) } else { Ok(()) }
        };
        if v.depth() as usize + path.len() > MAX_DEPTH as usize {
            deep(&v)?;
        }
        if let Some((_, slot)) = local {
            slot.set_at(&path, v)?;
            return deep(slot);
        }
        if self.flows.contains_key(n) {
            return Err(format!("'{}' є потоком (flow): він обчислюється сам", n));
        }
        let mut whole = self.global(n)?;
        whole.set_at(&path, v)?;
        deep(&whole)?;
        self.assign(n, whole)
    }

    fn sync_plugin(&mut self) -> R<&mut Box<dyn Plugin>> {
        self.plugin.as_mut().ok_or("синхронізація вимкнена: ця збірка TRIA без плагіна sync".into())
    }

    /// Обчислює відкладений `let`, якщо він ще не обчислений.
    fn force(&mut self, n: &str) -> R<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let Some(e) = self.pending.remove(n) else { return Ok(()) };
        self.flow_stack.push(n.to_string());
        self.frames.push(vec![]);
        self.sp.here.push(None);
        let r = self.eval(&e);
        self.sp.here.pop();
        self.frames.pop();
        self.flow_stack.pop();
        let v = match r {
            Ok(v) => v,
            Err(m) => {
                // try міг перехопити помилку: змінна має лишитися оголошеною
                self.pending.insert(n.to_string(), e);
                return Err(m);
            }
        };
        self.set_global_with_meta(n, v);
        self.forced.insert(n.to_string());
        Ok(())
    }

    /// Запускає обробники `on`, доки зміни не вщухнуть.
    fn fire(&mut self) -> R<()> {
        if self.firing || self.handlers.is_empty() {
            return Ok(());
        }
        self.firing = true;
        let r = self.fire_inner();
        self.firing = false;
        r
    }
    fn fire_inner(&mut self) -> R<()> {
        for _ in 0..1000 {
            let mut quiet = true;
            for i in 0..self.handlers.len() {
                let (n, old, b) = self.handlers[i].clone();
                let now = self.global(&n)?;
                if now != old {
                    quiet = false;
                    self.handlers[i].1 = now;
                    self.frames.push(vec![]);
                    let r = self.block(&b, LocalScope::new());
                    self.frames.pop();
                    r?;
                }
            }
            if quiet {
                return Ok(());
            }
        }
        Err("обробники on нескінченно змінюють одне одного".into())
    }

    fn listen(&mut self, secs: f64) -> R<()> {
        if self.firing {
            return Err("listen не можна викликати всередині on".into());
        }
        if !(0.0..=1e9).contains(&secs) {
            return Err("некоректний час для listen".into());
        }
        let start = Instant::now();
        loop {
            if let Some(p) = &mut self.plugin {
                for (n, v) in p.poll()? {
                    self.set_global_with_meta(&n, v);
                    self.fire()?;
                }
            }
            if start.elapsed().as_secs_f64() >= secs {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn global(&mut self, n: &str) -> R<Value> {
        self.force(n)?;
        if let Some(v) = self.globals.get(n) {
            self.sp.global_read(n);
            return Ok(v.clone());
        }
        if self.flow_stack.iter().any(|x| x == n) {
            return Err(format!("'{}' залежить сам від себе", n));
        }
        let Some(e) = self.flows.get(n).cloned() else { return Err(format!("'{}' не оголошено", n)) };
        self.flow_stack.push(n.to_string());
        self.frames.push(vec![]);
        self.sp.here.push(None);
        let r = self.eval(&e);
        self.sp.here.pop();
        self.frames.pop();
        self.flow_stack.pop();
        r
    }

    fn eval_dim(&self, n: &str, d: &str) -> R<Value> {
        if self.synced.contains(n) {
            let v = match &self.plugin {
                Some(p) => p.dim(n, d),
                None => self.plugin_dims.get(&(n.to_string(), d.to_string())).cloned(),
            };
            if let Some(v) = v {
                return Ok(v);
            }
        }
        let Some(meta) = self.meta.get(n) else {
            return Err(format!("'{}' не має вимірів (оголосіть на верхньому рівні)", n));
        };
        match d {
            "time" => Ok(Value::Int(meta.written_ms as i64)),
            "ver" => Ok(Value::Int(meta.ver as i64)),
            "prev" => Ok(meta.prev.clone()),
            "history" => Ok(Value::list(meta.history.iter().cloned().collect())),
            "dims" => {
                let mut names: Vec<String> = vec![
                    "time".into(),
                    "ver".into(),
                    "prev".into(),
                    "history".into(),
                ];
                if self.synced.contains(n) {
                    names.push("from".into());
                    names.push("via".into());
                }
                names.extend(meta.custom.keys().cloned());
                names.sort();
                Ok(Value::list(names.into_iter().map(Value::Str).collect()))
            }
            other => meta
                .custom
                .get(other)
                .cloned()
                .ok_or_else(|| format!("невідомий вимір '@{}' у '{}' (базові: time, ver, prev, history, dims)", other, n)),
        }
    }

    fn eval(&mut self, e: &Expr) -> R<Value> {
        let v = self.eval_inner(e)?;
        if matches!(v, Value::List(_) | Value::Map(_)) && v.depth() > MAX_DEPTH {
            return Err(format!("списки вкладені глибше ніж на {} рівнів", MAX_DEPTH));
        }
        Ok(v)
    }

    /// Локальна або глобальна змінна без копіювання. None: ім'я належить простору, потоку тощо.
    fn peek_var(&self, n: &str) -> Option<(&Value, bool)> {
        let local = self.frames.last()?.iter().rev().find_map(|s| s.iter().rev().find(|(k, _)| **k == *n));
        if let Some((_, v)) = local {
            return Some((v, true));
        }
        if self.here().is_some_and(|(s, _)| n == "here" || s.axis.contains_key(n) || s.cells.contains_key(n)) {
            return None;
        }
        self.globals.get(n).map(|v| (v, false))
    }

    /// Вираз, обчислення якого точно нічого не змінює: лише змінні, числа та дії над ними.
    fn plain(&self, e: &Expr) -> bool {
        match e {
            Expr::Lit(_) => true,
            Expr::Var(n) => self.peek_var(n).is_some(),
            Expr::Un(_, a) => self.plain(a),
            Expr::Bin(_, a, b) => self.plain(a) && self.plain(b),
            _ => false,
        }
    }

    /// `l = push(l, v)` для локальної змінної: список росте на місці, без копії.
    fn push_in_place(&mut self, n: &str, e: &Expr) -> R<bool> {
        let Expr::Call(f, a) = e else { return Ok(false) };
        let [Expr::Var(m), v] = a.as_slice() else { return Ok(false) };
        if f != "push" || m != n || self.fns.contains_key("push") || !matches!(self.peek_var(n), Some((Value::List(_) | Value::Bytes(_), true))) {
            return Ok(false);
        }
        let v = self.eval(v)?;
        let scopes = self.frames.last_mut().unwrap().iter_mut().rev();
        let slot = scopes.flat_map(|s| s.iter_mut().rev()).find(|(k, _)| **k == *n);
        let l = match slot {
            Some((_, Value::List(l))) => l,
            Some((_, Value::Bytes(b))) => {
                Arc::make_mut(b).push(byte(&v)?);
                return Ok(true);
            }
            _ => return Ok(false),
        };
        if v.depth() >= MAX_DEPTH {
            return Err(format!("списки вкладені глибше ніж на {} рівнів", MAX_DEPTH));
        }
        Arc::make_mut(l).push(v);
        Ok(true)
    }

    fn eval_inner(&mut self, e: &Expr) -> R<Value> {
        Ok(match e {
            Expr::Lit(v) => v.clone(),
            Expr::Var(n) => match self
                .frames
                .last()
                .unwrap()
                .iter()
                .rev()
                .find_map(|s| s.iter().rev().find(|(k, _)| **k == **n).map(|(_, v)| v))
            {
                Some(v) => v.clone(),
                None => match self.here_var(n)? {
                    Some(v) => v,
                    None => self.global(n)?,
                },
            },
            Expr::If(c, a, b) => {
                let v = self.eval(c)?;
                if let Value::Maybe(l) = v {
                    self.explode(e, c, l, a, b)?
                } else {
                    let e = if truthy(&v)? { a } else { b };
                    self.eval(e)?
                }
            }
            Expr::Burst(l) => {
                let mut out = Vec::new();
                for (c, v) in l {
                    let c = self.eval(c)?;
                    if truthy(&c)? {
                        out.push(self.eval(v)?);
                    }
                }
                Value::list(out)
            }
            Expr::Cell(None, n, ixs) if !self.is_here_cell(n) => {
                let [Ix { axis: None, from, to: None }] = ixs.as_slice() else {
                    let n = n.split('#').next().unwrap_or(n);
                    return Err(format!("'{}' не клітинка цього простору, тож індекс має бути один", n));
                };
                // Один елемент береться прямо зі списку, сам список не копіюється
                if self.plain(from) {
                    if let Some((_, local)) = self.peek_var(n) {
                        let i = self.eval(from)?;
                        if !local {
                            self.sp.global_read(n);
                        }
                        return index(self.peek_var(n).unwrap().0, &i);
                    }
                }
                return self.eval(&Expr::Index(Box::new(Expr::Var(n.clone())), Box::new(from.clone())));
            }
            Expr::Cell(Some(sp), n, ixs) if !self.sp.spaces.contains_key(sp) => {
                let (root, path) = self.dotted(sp)?;
                let i = plain_ix(ixs).ok_or(format!("простору '{}' немає", sp))?;
                let mut v = self.eval(&Expr::Var(root))?;
                for k in path.iter().chain([&Value::Str(n.clone())]) {
                    v = index(&v, k)?;
                }
                index(&v, &self.eval(i)?)?
            }
            Expr::Cell(Some(sp), n, ixs) if self.sp.stack.is_empty() && ixs.iter().any(|i| i.to.is_some()) => {
                let spec = self.spec(Some(sp), n, ixs)?;
                let small = spec.total() <= 10_000_000;
                match if small { self.fast(&spec)? } else { None } {
                    Some(c) => Value::list(c.iter().flat_map(|(c, n)| c.values(*n)).collect()),
                    None => Value::list(self.cells(spec.keys()?)?),
                }
            }
            Expr::Cell(sp, n, ixs) => {
                let (keys, many) = self.keys(sp.as_deref(), n, ixs)?;
                let mut v = self.cells(keys)?;
                if many { Value::list(v) } else { v.pop().unwrap() }
            }
            Expr::Near { diag, name, ixs, axes } => {
                let keys = self.neighbours(*diag, name, ixs, axes)?;
                Value::list(self.cells(keys)?)
            }
            Expr::Dim(n, d) => {
                self.force(n)?;
                self.sp.global_read(n);
                self.eval_dim(n, d)?
            }
            Expr::List(l) => Value::list(self.args(l)?),
            Expr::Map(l) => {
                let mut m = Vec::with_capacity(l.len());
                for (k, v) in l {
                    let Value::Str(k) = self.eval(k)? else { return Err("ключ map має бути текстом".into()) };
                    m.push((k, self.eval(v)?));
                }
                Value::map(m)
            }
            Expr::Maybe(l) => {
                let mut o = Vec::new();
                for (v, w) in l {
                    o.push((self.eval(v)?, self.eval(w)?.num()?));
                }
                Value::maybe(o)?
            }
            Expr::Un(op, e) => {
                let v = self.eval(e)?;
                unop(op, &v)?
            }
            Expr::Bin(op @ ("and" | "or"), a, b) => {
                let a = self.eval(a)?;
                if let Value::Bool(x) = a {
                    if x == (*op == "or") {
                        return Ok(a);
                    }
                }
                let b = self.eval(b)?;
                lift2(&a, &b, &|a, b| match (a, b) {
                    (Value::Bool(a), Value::Bool(b)) => Ok(Value::Bool(if *op == "and" { *a && *b } else { *a || *b })),
                    _ => Err(format!("'{}' потребує true/false", op)),
                })?
            }
            Expr::Bin(op, a, b) => {
                let (a, b) = (self.eval(a)?, self.eval(b)?);
                if let (Value::Int(x), Value::Int(y)) = (&a, &b) {
                    if let Some(v) = quick_int(op, *x, *y) {
                        return Ok(v);
                    }
                }
                lift2(&a, &b, &|a, b| binop(op, a, b))?
            }
            Expr::Index(l, i) => {
                let (l, i) = (self.eval(l)?, self.eval(i)?);
                index(&l, &i)?
            }
            Expr::Try(a, n, b) => match self.attempt(|w| w.eval(a))? {
                Ok(v) => v,
                Err(m) => {
                    let scope = n.iter().map(|n| (n.clone(), Value::Str(m.clone()))).collect();
                    self.frames.last_mut().unwrap().push(scope);
                    let r = self.eval(b);
                    self.frames.last_mut().unwrap().pop();
                    r?
                }
            },
            Expr::Each(op, src, var, body) => {
                let src = self.eval(src)?;
                self.frames.last_mut().unwrap().push(vec![(var.clone(), Value::Nil)]);
                let r = self.each(op, src, body);
                self.frames.last_mut().unwrap().pop();
                r?
            }
            Expr::Call(n, a) => {
                // Згортка області: числа не перетворюються на список значень
                if let Some(Expr::Cell(Some(sp), c, ixs)) = a.first() {
                    if fast::FOLDS.contains(&n.as_str()) && self.sp.stack.is_empty() && !self.fns.contains_key(n) && self.sp.spaces.contains_key(sp) {
                        let spec = self.spec(Some(sp), c, ixs)?;
                        // Спершу потоком, без зберігання області; None: потрібні всі значення одразу
                        if a.len() == 1 || (a.len() == 2 && n == "count") {
                            let what = if a.len() == 2 { Some(self.eval(&a[1])?) } else { None };
                            if let Some(v) = self.fast_with(&spec, |w, r, moves| fast::run_fold(w, spec.id, r, moves, n, what.as_ref()))? {
                                return Ok(v);
                            }
                            // Другий аргумент уже обчислено: вдруге його рахувати не можна
                            if let Some(v) = what {
                                let all = self.eval(&a[0])?;
                                return self.call(n, vec![all, v]);
                            }
                        }
                        if let Some(cols) = self.fast(&spec)? {
                            return match a.len() {
                                1 => fast::fold_cols(n, &cols),
                                _ => Err(format!("{}(): не ті аргументи", n)),
                            };
                        }
                    }
                }
                let a = self.args(a)?;
                self.call(n, a)?
            }
        })
    }

    /// Значення стрілки для `v` (її змінна лежить у верхньому scope).
    fn arrow(&mut self, body: &Expr, v: Value) -> R<Value> {
        self.tick()?;
        self.frames.last_mut().unwrap().last_mut().unwrap()[0].1 = v;
        self.eval(body)
    }

    pub(crate) fn may_spread(&self) -> bool {
        self.abort.is_none() && self.sp.stack.is_empty() && !self.sp.worker && !self.slow
    }

    /// Стрілка для всіх `n` входів; результати завжди в порядку входів.
    /// Довга робота сама розходиться по ядрах, якщо стрілка нічого не змінює назовні.
    fn arrows(&mut self, body: &Expr, n: usize, item: &(dyn Fn(usize) -> Value + Sync)) -> R<Vec<Value>> {
        let mut out = Vec::with_capacity(n);
        let start = Instant::now();
        let mut may = self.may_spread();
        while out.len() < n {
            let i = out.len();
            if may && i > 0 && (i < 16 || i % 16 == 0) && worth_spreading(start.elapsed(), i, n) {
                may = false;
                if let Some(rest) = self.spread(body, i, n, item) {
                    out.extend(rest);
                    break;
                }
            }
            out.push(self.arrow(body, item(i))?);
        }
        Ok(out)
    }

    /// Рахує входи `from..n` кількома помічниками. None: стрілка змінює щось назовні, читає простір
    /// або помиляється; тоді результати відкидаються, а робота йде звичайним порядком.
    /// Частини роздаються за зростанням, тож перша така зміна завжди буде знайдена.
    fn spread(&mut self, body: &Expr, from: usize, n: usize, item: &(dyn Fn(usize) -> Value + Sync)) -> Option<Vec<Value>> {
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get()).min(16).min(n - from);
        if cores < 2 {
            return None;
        }
        let (abort, next) = (Arc::new(AtomicBool::new(false)), AtomicUsize::new(from));
        let size = (n - from).div_ceil(cores * 8);
        let dims = self.plugin_snapshot();
        let (me, abort, next, dims) = (Shared::of(self), &abort, &next, &dims);
        let (me, depth) = (&me, self.depth);
        let parts = std::thread::scope(|sc| {
            let hs: Vec<_> = (0..cores)
                .map(|_| {
                    let run = move || {
                        let mut w = me.worker();
                        w.plugin_dims = dims.clone();
                        w.depth = depth;
                        w.abort = Some(abort.clone());
                        let mut done = Vec::new();
                        loop {
                            let a = next.fetch_add(size, Ordering::Relaxed);
                            if a >= n {
                                return Some(done);
                            }
                            let part: R<Vec<Value>> = (a..(a + size).min(n)).map(|i| w.arrow(body, item(i))).collect();
                            match part {
                                Ok(p) => done.push((a, p)),
                                Err(_) => {
                                    abort.store(true, Ordering::Relaxed);
                                    return None;
                                }
                            }
                        }
                    };
                    let h = std::thread::Builder::new().stack_size(512 << 20).spawn_scoped(sc, run);
                    if h.is_err() {
                        abort.store(true, Ordering::Relaxed);
                    }
                    h
                })
                .collect();
            // Дочекатися всіх, навіть якщо хтось уже відмовився
            let all: Vec<_> = hs.into_iter().map(|h| h.ok().and_then(|h| h.join().ok()).flatten()).collect();
            all.into_iter().collect::<Option<Vec<_>>>()
        })?;
        let mut parts: Vec<(usize, Vec<Value>)> = parts.into_iter().flatten().collect();
        parts.sort_by_key(|p| p.0);
        self.spreads += 1;
        Some(parts.into_iter().flat_map(|p| p.1).collect())
    }

    fn each(&mut self, op: &str, src: Value, body: &Expr) -> R<Value> {
        match (op, src) {
            ("map", Value::List(l)) => Ok(Value::list(self.arrows(body, l.len(), &|i| l[i].clone())?)),
            ("filter", Value::List(l)) => {
                let keep = self.arrows(body, l.len(), &|i| l[i].clone())?;
                let mut out = Vec::new();
                for (v, k) in l.iter().zip(&keep) {
                    if truthy(k)? {
                        out.push(v.clone());
                    }
                }
                Ok(Value::list(out))
            }
            ("sort", Value::List(l)) => {
                let by = self.arrows(body, l.len(), &|i| l[i].clone())?;
                let mut all: Vec<(Value, Value)> = by.into_iter().zip(l.iter().cloned()).collect();
                sort_by_key(&mut all)?;
                Ok(Value::list(all.into_iter().map(|x| x.1).collect()))
            }
            // Кожен стан обробляється цілим, тому зв'язок між його частинами не губиться
            ("map", Value::Maybe(l)) => {
                let mut out = Vec::new();
                let to = self.arrows(body, l.len(), &|i| l[i].0.clone())?;
                for (v, (_, p)) in to.into_iter().zip(l) {
                    match v {
                        Value::Maybe(m) => out.extend(m.into_iter().map(|(v, q)| (v, p * q))),
                        v => out.push((v, p)),
                    }
                }
                Value::maybe(out)
            }
            // Умовна ймовірність: лишаються стани, сумісні з умовою
            ("filter", Value::Maybe(l)) => {
                let mut out = Vec::new();
                let keep = self.arrows(body, l.len(), &|i| l[i].0.clone())?;
                for ((v, p), k) in l.into_iter().zip(&keep) {
                    if truthy(k)? {
                        out.push((v, p));
                    }
                }
                if out.iter().all(|x| x.1 == 0.0) {
                    return Err("filter(): жоден стан не відповідає умові".into());
                }
                Value::maybe(out)
            }
            ("mark", Value::Qubits(mut r)) => {
                let hit = self.arrows(body, r.amps().len(), &|i| Value::Int(i as i64))?;
                Arc::make_mut(&mut r).mark(|i| truthy(&hit[i as usize]))?;
                Ok(Value::Qubits(r))
            }
            ("permute", Value::Qubits(mut r)) => {
                let to = self.arrows(body, r.amps().len(), &|i| Value::Int(i as i64))?;
                Arc::make_mut(&mut r).permute(|i| Ok(to[i as usize].clone()))?;
                Ok(Value::Qubits(r))
            }
            (op, v) => Err(format!("{}() не працює з {}", op, v.type_name())),
        }
    }

    fn args(&mut self, l: &[Expr]) -> R<Vec<Value>> {
        let mut out = Vec::with_capacity(l.len());
        for e in l {
            out.push(self.eval(e)?);
        }
        Ok(out)
    }

    fn random(&mut self) -> f64 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        (self.rng >> 11) as f64 / (1u64 << 53) as f64
    }

    pub(crate) fn call(&mut self, n: &str, a: Vec<Value>) -> R<Value> {
        if let Some(f) = self.fns.get(n).cloned() {
            if !self.slow {
                if let Some(v) = crate::vm::call(self, n, &a) {
                    return Ok(v);
                }
            }
            let (ps, b) = &*f;
            if ps.len() != a.len() {
                return Err(format!("{}() приймає {} аргументів, а не {}", n, ps.len(), a.len()));
            }
            if self.depth >= 2000 {
                return Err("завелика глибина рекурсії".into());
            }
            self.tick()?;
            self.depth += 1;
            let frame = self.spare_frames.pop().unwrap_or_default();
            self.frames.push(frame);
            let mut scope = self.spare_scopes.pop().unwrap_or_default();
            for (p, v) in ps.iter().zip(a) {
                scope.push((p.clone(), v));
            }
            self.sp.here.push(None);
            let r = self.block(b, scope);
            self.sp.here.pop();
            if let Some(mut f) = self.frames.pop() {
                f.clear();
                self.spare_frames.push(f);
            }
            self.depth -= 1;
            return match r? {
                Ctl::Return(v) => Ok(v),
                Ctl::Next => Ok(Value::Nil),
                Ctl::Break => Err("break поза циклом".into()),
            };
        }
        if ["print", "listen", "collapse", "seed", "now", "now_ms", "measure", "observe"].contains(&n)
            || (n == "computed" && self.abort.is_some())
        {
            self.pure(&format!("викликати {}()", n))?;
        }
        if quantum::is_gate(n) {
            return quantum::gate(n, a);
        }
        if HOST_FNS.contains(&n) {
            self.pure(&format!("викликати {}()", n))?;
            let host = self.host.as_mut().ok_or(format!("{}(): немає доступу до файлів, вводу й мережі", n))?;
            return host.call(n, &a);
        }
        Ok(match (n, a.as_slice()) {
            ("sum" | "avg" | "min" | "max" | "count" | "any" | "all", [Value::List(l)]) => fold(n, l)?,
            ("count", [Value::List(l), x]) => Value::Int(l.iter().filter(|v| same(v, x)).count() as i64),
            ("join", [Value::List(l), Value::Str(s)]) => {
                Value::Str(l.iter().map(|v| v.to_string()).collect::<Vec<_>>().join(s))
            }
            ("point", [Value::Int(k), v]) if (0..=10_000).contains(k) => Value::list(vec![v.clone(); *k as usize]),
            ("computed", []) => Value::Int(self.sp.computed as i64),
            ("print", a) => {
                let s = a.iter().map(|v| v.to_string()).collect::<Vec<_>>().join(" ");
                match &mut self.capture {
                    Some(c) => c.push(s),
                    None => {
                        let _ = writeln!(std::io::stdout(), "{}", s);
                    }
                }
                Value::Nil
            }
            ("listen", [s]) => {
                self.listen(s.num()?)?;
                Value::Nil
            }
            ("len", [Value::List(l)]) => Value::Int(l.len() as i64),
            ("len", [Value::Str(s)]) => Value::Int(s.chars().count() as i64),
            ("len", [Value::Quant(b)]) => Value::Int(qlen(b)? as i64),
            ("len", [Value::Bytes(b)]) => Value::Int(b.len() as i64),
            ("push", [Value::Bytes(b), v]) => {
                let mut b = b.clone();
                Arc::make_mut(&mut b).push(byte(v)?);
                Value::Bytes(b)
            }
            ("contains", [Value::Bytes(_), Value::Bytes(_) | Value::Str(_)]) => {
                Value::Bool(self.call("find", a)? != Value::Int(-1))
            }
            ("size", [v]) => Value::Int(bytes_of(v).len() as i64),
            ("push", [Value::List(l), v]) => {
                let mut l = l.clone();
                Arc::make_mut(&mut l).push(v.clone());
                Value::List(l)
            }
            ("range", [Value::Int(a), Value::Int(b)]) => {
                if b.saturating_sub(*a) > 10_000_000 {
                    return Err("завеликий range".into());
                }
                Value::list((*a..*b).map(Value::Int).collect())
            }
            ("zeros", [Value::Int(n)]) => {
                let n = usize::try_from(*n).map_err(|_| "zeros(): розмір >= 0")?;
                if n > MAX_QUANT_LEN {
                    return Err("zeros(): перевищено ліміт довжини (65536)".into());
                }
                Value::list(vec![Value::Float(0.0); n])
            }
            ("linspace", [a, b, Value::Int(n)]) => {
                let (a, b) = (a.num()?, b.num()?);
                let n = usize::try_from(*n).map_err(|_| "linspace(): n >= 0")?;
                if n > MAX_QUANT_LEN {
                    return Err("linspace(): перевищено ліміт довжини (65536)".into());
                }
                if n == 0 {
                    Value::list(vec![])
                } else if n == 1 {
                    Value::list(vec![Value::Float(a)])
                } else {
                    let step = (b - a) / ((n - 1) as f64);
                    Value::list((0..n).map(|i| Value::Float(a + step * (i as f64))).collect())
                }
            }
            ("len", [Value::Map(m)]) => Value::Int(m.len() as i64),
            ("keys", [Value::Map(m)]) => keys(m),
            ("values", [Value::Map(m)]) => Value::list(m.values().cloned().collect()),
            ("has", [Value::Map(m), Value::Str(k)]) => Value::Bool(m.contains_key(k)),
            ("get", [Value::Map(m), Value::Str(k), other]) => m.get(k).unwrap_or(other).clone(),
            ("get", [Value::List(l), Value::Int(i), other]) => {
                usize::try_from(*i).ok().and_then(|i| l.get(i)).unwrap_or(other).clone()
            }
            ("remove", [Value::Map(m), Value::Str(k)]) => {
                let mut m = m.clone();
                Arc::make_mut(&mut m).remove(k);
                Value::Map(m)
            }
            ("to_json", [v]) => {
                let mut s = String::new();
                json::write(v, &mut s)?;
                Value::Str(s)
            }
            ("from_json", [Value::Str(s)]) => json::read(s)?,
            ("split", [Value::Str(s)]) => Value::list(s.split_whitespace().map(|p| Value::Str(p.into())).collect()),
            ("split", [Value::Str(s), Value::Str(by)]) if !by.is_empty() => {
                Value::list(s.split(by.as_str()).map(|p| Value::Str(p.into())).collect())
            }
            ("trim", [Value::Str(s)]) => Value::Str(s.trim().into()),
            ("upper", [Value::Str(s)]) => Value::Str(s.to_uppercase()),
            ("upper", [Value::Bytes(b)]) => Value::Bytes(Arc::new(b.to_ascii_uppercase())),
            ("lower", [Value::Bytes(b)]) => Value::Bytes(Arc::new(b.to_ascii_lowercase())),
            ("lower", [Value::Str(s)]) => Value::Str(s.to_lowercase()),
            ("replace", [Value::Str(s), Value::Str(a), Value::Str(b)]) if !a.is_empty() => Value::Str(s.replace(a.as_str(), b)),
            ("contains", [Value::Str(s), Value::Str(p)]) => Value::Bool(s.contains(p.as_str())),
            ("contains", [Value::List(l), v]) => Value::Bool(l.iter().any(|x| same(x, v))),
            ("num", [Value::Str(s)]) => {
                let s = s.trim();
                match (s.parse::<i64>(), s.parse::<f64>()) {
                    (Ok(n), _) => Value::Int(n),
                    (_, Ok(f)) if f.is_finite() => Value::Float(f),
                    _ => Value::Nil,
                }
            }
            ("num", [v @ (Value::Int(_) | Value::Float(_))]) => v.clone(),
            ("slice", [v, Value::Int(a), Value::Int(b)]) if 0 <= *a && a <= b => {
                let (a, n) = (*a as usize, (b - a) as usize);
                match v {
                    Value::Str(s) => Value::Str(s.chars().skip(a).take(n).collect()),
                    Value::List(l) => Value::list(l.iter().skip(a).take(n).cloned().collect()),
                    Value::Bytes(b) => crate::bytes::of(b.iter().skip(a).take(n).copied().collect()),
                    _ => return Err("slice(): потрібен text, list або bytes".into()),
                }
            }
            ("sort", [Value::List(l)]) => {
                let mut all: Vec<(Value, ())> = l.iter().map(|v| (v.clone(), ())).collect();
                sort_by_key(&mut all)?;
                Value::list(all.into_iter().map(|x| x.0).collect())
            }
            ("fail", [v]) => return Err(v.to_string()),
            ("pi", []) => Value::Float(std::f64::consts::PI),
            ("sqrt", [v]) => match v.num()? {
                x if x >= 0.0 => Value::Float(x.sqrt()),
                _ => return Err("sqrt(): число має бути >= 0".into()),
            },
            ("sin", [v]) => Value::Float(v.num()?.sin()),
            ("cos", [v]) => Value::Float(v.num()?.cos()),
            ("abs", [Value::Int(n)]) => Value::Int(n.checked_abs().ok_or("переповнення цілого числа")?),
            ("abs", [v]) => Value::Float(v.num()?.abs()),
            ("floor" | "round", [Value::Int(n)]) => Value::Int(*n),
            ("floor" | "round", [v]) => {
                let x = if n == "floor" { v.num()?.floor() } else { v.num()?.round() };
                if !(-9.2e18..=9.2e18).contains(&x) {
                    return Err(format!("{}(): число не вміщується в int", n));
                }
                Value::Int(x as i64)
            }
            ("div", [Value::Int(_), Value::Int(0)]) => return Err("ділення на нуль".into()),
            ("div", [Value::Int(a), Value::Int(b)]) => Value::Int(a.checked_div(*b).ok_or("переповнення цілого числа")?),
            ("bit", [Value::Int(a), Value::Int(k)]) if (0..64).contains(k) => Value::Int(a >> k & 1),
            ("qubits", [Value::Int(n)]) => Value::Qubits(Reg::new(*n, 0)?.into()),
            ("qubits", [Value::Int(n), Value::Int(k)]) => Value::Qubits(Reg::new(*n, *k)?.into()),
            ("len", [Value::Qubits(r)]) => Value::Int(r.qubits() as i64),
            ("amps", [Value::Qubits(r)]) => {
                Value::list(r.amps().iter().map(|a| Value::list(vec![Value::Float(a.0), Value::Float(a.1)])).collect())
            }
            ("outcomes", [Value::Qubits(r)]) => r.outcomes(None)?,
            ("outcomes", [Value::Qubits(r), Value::List(l)]) => r.outcomes(Some(l))?,
            ("measure", [Value::Qubits(r)]) => Value::Int(r.sample(self.random())),
            ("observe", [Value::Qubits(r), q]) => {
                let (bit, after) = r.observe(q, self.random())?;
                Value::list(vec![Value::Int(bit), Value::Qubits(after.into())])
            }
            ("entanglement", [Value::Qubits(r), q]) => Value::Float(r.entanglement(q)?),
            ("map" | "filter" | "mark" | "permute", _) => return Err(format!("{}(значення, x => вираз): потрібна стрілка", n)),
            ("text", [v]) => Value::Str(v.to_string()),
            ("type", [v]) => Value::Str(v.type_name().into()),
            ("now", []) => Value::Int(unix().as_secs() as i64),
            ("now_ms", []) => Value::Int(unix_ms() as i64),
            ("seed", [Value::Int(s)]) => {
                self.rng = (*s as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
                Value::Nil
            }
            ("quant8" | "quant4", [Value::List(l)]) => {
                let f = l.iter().map(|v| v.num().map(|x| x as f32)).collect::<R<Vec<f32>>>()?;
                Value::Quant(if n == "quant8" {
                    QuantBlock8::encode(&f)?.to_bytes()
                } else {
                    QuantBlock4::encode(&f)?.to_bytes()
                })
            }
            ("dequant", [Value::Quant(b)]) => {
                let f = QuantBlock8::from_bytes(b)
                    .map(|q| q.decode())
                    .or_else(|_| QuantBlock4::from_bytes(b).map(|q| q.decode()))?;
                Value::list(f.into_iter().map(|x| Value::Float(x as f64)).collect())
            }
            ("qdot", [Value::Quant(a), Value::Quant(b)]) => Value::Float(qdot(a, b)?),
            ("qsum", [Value::Quant(b)]) => Value::Float(qsum(b)?),
            ("qmean", [Value::Quant(b)]) => Value::Float(qmean(b)?),
            ("qmin", [Value::Quant(b)]) => Value::Float(qmin(b)?),
            ("qmax", [Value::Quant(b)]) => Value::Float(qmax(b)?),
            ("collapse", [Value::Maybe(l)]) => {
                let mut r = self.random();
                for (v, p) in l {
                    r -= p;
                    if r < 0.0 {
                        return Ok(v.clone());
                    }
                }
                l.last().unwrap().0.clone()
            }
            ("likely", [Value::Maybe(l)]) => {
                let mut best = &l[0];
                for x in l {
                    if x.1 > best.1 {
                        best = x;
                    }
                }
                best.0.clone()
            }
            ("collapse" | "likely", [v]) => v.clone(),
            ("chance", [v]) => return self.call("chance", vec![v.clone(), Value::Bool(true)]),
            ("chance", [Value::Maybe(l), x]) => Value::Float(l.iter().find(|(v, _)| v == x).map_or(0.0, |v| v.1)),
            ("chance", [v, x]) => Value::Float((v == x) as u8 as f64),
            ("expect", [Value::Maybe(l)]) => {
                let mut acc = 0.0;
                for (v, p) in l {
                    acc += v.num()? * p;
                }
                Value::Float(acc)
            }
            ("expect", [v]) => Value::Float(v.num()?),
            ("entropy", [Value::Maybe(l)]) => {
                let mut h = 0.0;
                for (_, p) in l {
                    if *p > 0.0 {
                        h -= p * p.log2();
                    }
                }
                Value::Float(h)
            }
            ("entropy", [_]) => Value::Float(0.0),
            (
                "listen" | "len" | "size" | "push" | "range" | "zeros" | "linspace" | "text" | "type" | "now"
                | "now_ms" | "seed" | "quant8" | "quant4" | "dequant" | "qdot" | "qsum" | "qmean" | "qmin" | "qmax"
                | "collapse" | "likely" | "chance" | "expect" | "entropy" | "sum" | "avg" | "min" | "max" | "count"
                | "any" | "all" | "join" | "point" | "computed" | "pi" | "sqrt" | "sin" | "cos" | "abs" | "floor"
                | "round" | "div" | "bit" | "qubits" | "amps" | "outcomes" | "measure" | "observe" | "entanglement"
                | "keys" | "values" | "has" | "get" | "remove" | "to_json" | "from_json" | "split" | "trim" | "upper"
                | "lower" | "replace" | "contains" | "num" | "slice" | "sort" | "fail",
                _,
            ) => return Err(format!("{}(): не ті аргументи", n)),
            (_, a) => return crate::bytes::call(n, a).unwrap_or_else(|| Err(format!("функції '{}' немає", n))),
        })
    }
}

/// Чи варто ділити решту роботи: `done` із `n` входів уже забрали `spent`.
pub(crate) fn worth_spreading(spent: Duration, done: usize, n: usize) -> bool {
    n - done > 1 && spent > SPREAD_AFTER && spent.mul_f64((n - done) as f64 / done as f64) > SPREAD_AFTER
}

/// Незмінне під час паралельної роботи: помічники читають ті самі таблиці, нічого не копіюючи.
struct Shared {
    globals: Table<Value>,
    meta: Table<VarMeta>,
    fns: Table<FnDef>,
    flows: Table<Expr>,
    synced: HashSet<String>,
    /// Лише імена: `s.a[0]` у помічника має лишитися простором, а не змінною.
    spaces: HashMap<String, Arc<Space>>,
    frame: Vec<LocalScope>,
}
impl Shared {
    fn of(i: &Interp) -> Self {
        Shared {
            globals: i.globals.clone(),
            meta: i.meta.clone(),
            fns: i.fns.clone(),
            flows: i.flows.clone(),
            synced: i.synced.clone(),
            spaces: i.sp.spaces.clone(),
            frame: i.frames.last().cloned().unwrap_or_default(),
        }
    }
    fn worker(&self) -> Interp {
        let mut w = Interp::new();
        w.globals = self.globals.clone();
        w.meta = self.meta.clone();
        w.fns = self.fns.clone();
        w.flows = self.flows.clone();
        w.synced = self.synced.clone();
        w.sp.spaces = self.spaces.clone();
        w.frames = vec![self.frame.clone()];
        w
    }
}

/// Стійке сортування за зростанням ключів: усі числа або весь текст.
fn sort_by_key<T>(l: &mut [(Value, T)]) -> R<()> {
    use std::cmp::Ordering::Equal;
    let text = l.iter().all(|v| matches!(v.0, Value::Str(_)));
    let ints = l.iter().all(|v| matches!(v.0, Value::Int(_)));
    let nums = l.iter().all(|v| matches!(v.0, Value::Int(_)) || matches!(v.0, Value::Float(f) if !f.is_nan()));
    if !text && !nums {
        return Err("sort(): усі ключі мають бути або числами, або текстом".into());
    }
    l.sort_by(|(a, _), (b, _)| match (a, b) {
        (Value::Str(a), Value::Str(b)) => a.cmp(b),
        (Value::Int(a), Value::Int(b)) if ints => a.cmp(b),
        // Серед дійсних усі порівнюються однаково, інакше порядок міг би суперечити сам собі
        _ => a.num().unwrap_or(0.0).partial_cmp(&b.num().unwrap_or(0.0)).unwrap_or(Equal),
    });
    Ok(())
}

fn keys(m: &crate::value::Fields) -> Value {
    Value::list(m.keys().map(|k| Value::Str(k.clone())).collect())
}

pub(crate) fn index(l: &Value, i: &Value) -> R<Value> {
    match (l, i) {
        (Value::Map(m), Value::Str(k)) => m.get(k).cloned().ok_or_else(|| format!("немає поля '{}'", k)),
        (Value::List(l), Value::Int(i)) => {
            let v = usize::try_from(*i).ok().and_then(|k| l.get(k));
            v.cloned().ok_or_else(|| format!("немає елемента {} (довжина {})", i, l.len()))
        }
        (Value::Bytes(b), Value::Int(i)) => {
            let v = usize::try_from(*i).ok().and_then(|k| b.get(k));
            v.map(|x| Value::Int(*x as i64)).ok_or_else(|| format!("немає байта {} (довжина {})", i, b.len()))
        }
        (Value::Quant(b), Value::Int(i)) => {
            let idx = usize::try_from(*i).map_err(|_| format!("від'ємний індекс {}", i))?;
            Ok(Value::Float(qget(b, idx)?))
        }
        (l, i) => Err(format!("індекс: list[int], bytes[int], quant[int] або map[text], а не {}[{}]", l.type_name(), i.type_name())),
    }
}

/// Дія над двома цілими без проміжних викликів. None: звичайний шлях (ділення, переповнення).
fn quick_int(op: &str, a: i64, b: i64) -> Option<Value> {
    Some(match op.as_bytes() {
        b"+" => Value::Int(a.checked_add(b)?),
        b"-" => Value::Int(a.checked_sub(b)?),
        b"*" => Value::Int(a.checked_mul(b)?),
        b"%" => Value::Int(a.checked_rem(b)?),
        b"<" => Value::Bool(a < b),
        b">" => Value::Bool(a > b),
        b"<=" => Value::Bool(a <= b),
        b">=" => Value::Bool(a >= b),
        b"==" => Value::Bool(a == b),
        b"!=" => Value::Bool(a != b),
        _ => return None,
    })
}

fn at(s: &Stmt, m: String) -> String {
    match &s.file {
        _ if m.starts_with("Рядок ") => m,
        Some(f) => format!("Рядок {} ({}): {}", s.line, f, m),
        None => format!("Рядок {}: {}", s.line, m),
    }
}

/// Згортання списку; nil (немає даних) пропускається.
pub(crate) fn fold(n: &str, l: &[Value]) -> R<Value> {
    let l: Vec<&Value> = l.iter().filter(|v| **v != Value::Nil).collect();
    if n == "any" || n == "all" {
        for v in &l {
            if truthy(v)? == (n == "any") {
                return Ok(Value::Bool(n == "any"));
            }
        }
        return Ok(Value::Bool(n == "all"));
    }
    if n == "count" {
        return Ok(Value::Int(l.iter().filter(|v| ***v != Value::Bool(false)).count() as i64));
    }
    let Some(first) = l.first() else { return Ok(if n == "sum" { Value::Int(0) } else { Value::Nil }) };
    let mut acc = (*first).clone();
    acc.num()?;
    for v in &l[1..] {
        v.num()?;
        acc = match n {
            "min" | "max" => {
                let less = truthy(&binop("<", v, &acc)?)?;
                let more = truthy(&binop(">", v, &acc)?)?;
                if (n == "min" && less) || (n == "max" && more) { (*v).clone() } else { acc }
            }
            _ => binop("+", &acc, v)?,
        };
    }
    if n == "avg" { binop("/", &acc, &Value::Int(l.len() as i64)) } else { Ok(acc) }
}

/// Швидкий шлях для цілих: операція обирається один раз на весь прохід.
fn int_op(op: &str) -> Option<fn(i64, i64) -> Option<Value>> {
    Some(match op {
        "+" => |a, b| a.checked_add(b).map(Value::Int),
        "-" => |a, b| a.checked_sub(b).map(Value::Int),
        "*" => |a, b| a.checked_mul(b).map(Value::Int),
        "%" => |a, b| a.checked_rem(b).map(Value::Int),
        "<" => |a, b| Some(Value::Bool(a < b)),
        ">" => |a, b| Some(Value::Bool(a > b)),
        "<=" => |a, b| Some(Value::Bool(a <= b)),
        ">=" => |a, b| Some(Value::Bool(a >= b)),
        "==" => |a, b| Some(Value::Bool(a == b)),
        "!=" => |a, b| Some(Value::Bool(a != b)),
        _ => return None,
    })
}

pub(crate) fn unop(op: &str, v: &Value) -> R<Value> {
    lift1(v, &|v| match (op, v) {
        ("-", Value::Int(n)) => n.checked_neg().map(Value::Int).ok_or("переповнення".into()),
        ("-", Value::Float(f)) => Ok(Value::Float(-f)),
        ("not", Value::Bool(b)) => Ok(Value::Bool(!b)),
        (_, v) => Err(format!("'{}' не працює з {}", op, v.type_name())),
    })
}

type F1<'a> = &'a dyn Fn(&Value) -> R<Value>;
type F2<'a> = &'a dyn Fn(&Value, &Value) -> R<Value>;

/// Операція над `maybe` виконується одразу для всіх можливих станів.
fn lift1(a: &Value, f: F1) -> R<Value> {
    match a {
        Value::Maybe(l) => Value::maybe(l.iter().map(|(v, p)| Ok((f(v)?, *p))).collect::<R<_>>()?),
        v => f(v),
    }
}
pub(crate) fn lift2(a: &Value, b: &Value, f: F2) -> R<Value> {
    match (a, b) {
        (Value::Maybe(x), Value::Maybe(y)) => {
            if x.len() * y.len() > MAX_STATES * 16 {
                return Err("забагато комбінацій станів".into());
            }
            let mut o = Vec::new();
            for (v, p) in x {
                for (w, q) in y {
                    o.push((f(v, w)?, p * q));
                }
            }
            Value::maybe(o)
        }
        (Value::Maybe(_), b) => lift1(a, &|v| f(v, b)),
        (a, Value::Maybe(_)) => lift1(b, &|v| f(a, v)),
        (a, b) => f(a, b),
    }
}

pub(crate) fn same(a: &Value, b: &Value) -> bool {
    matches!(binop("==", a, b), Ok(Value::Bool(true)))
}
/// Рівність мови: 1 == 1.0 і на верхньому рівні, і всередині списків та словників.
fn equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Int(x), Value::Float(y)) | (Value::Float(y), Value::Int(x)) => *x as f64 == *y,
        (Value::List(x), Value::List(y)) => x.len() == y.len() && x.iter().zip(y.iter()).all(|(x, y)| equal(x, y)),
        (Value::Map(x), Value::Map(y)) => x.len() == y.len() && x.iter().zip(y.iter()).all(|(x, y)| x.0 == y.0 && equal(x.1, y.1)),
        _ => a == b,
    }
}
pub(crate) fn binop(op: &str, a: &Value, b: &Value) -> R<Value> {
    use Value::*;
    let over = || "переповнення цілого числа".to_string();
    Ok(match (op, a, b) {
        ("==" | "!=", a, b) => {
            let eq = match (a, b) {
                (Int(_), Float(_)) | (Float(_), Int(_)) => a.num()? == b.num()?,
                _ => equal(a, b),
            };
            Bool(eq == (op == "=="))
        }
        ("+", Str(_), _) | ("+", _, Str(_)) => Str(format!("{}{}", a, b)),
        ("+", Bytes(x), Bytes(y)) => crate::bytes::of([x.as_slice(), y].concat()),
        ("+", List(x), List(y)) => Value::list(x.iter().chain(y.iter()).cloned().collect()),
        ("+", Map(x), Map(y)) => {
            let mut m = x.clone();
            let all = Arc::make_mut(&mut m);
            y.iter().for_each(|(k, v)| all.insert(k.clone(), v.clone()));
            Map(m)
        }
        ("+", Quant(x), Quant(y)) => Quant(qadd(x, y)?),
        ("*", Quant(x), Int(_) | Float(_)) => Quant(qscale(x, b.num()?)?),
        ("*", Int(_) | Float(_), Quant(y)) => Quant(qscale(y, a.num()?)?),
        ("<" | ">" | "<=" | ">=", a, b) => {
            let o = match (a, b) {
                (Str(x), Str(y)) => Some(x.cmp(y)),
                (Int(x), Int(y)) => Some(x.cmp(y)),
                _ => a.num()?.partial_cmp(&b.num()?),
            };
            Bool(o.is_some_and(|o| match op {
                "<" => o.is_lt(),
                ">" => o.is_gt(),
                "<=" => o.is_le(),
                _ => o.is_ge(),
            }))
        }
        ("/" | "%", _, Int(0)) => return Err("ділення на нуль".into()),
        ("+", Int(x), Int(y)) => Int(x.checked_add(*y).ok_or_else(over)?),
        ("-", Int(x), Int(y)) => Int(x.checked_sub(*y).ok_or_else(over)?),
        ("*", Int(x), Int(y)) => Int(x.checked_mul(*y).ok_or_else(over)?),
        ("%", Int(x), Int(y)) => Int(x.checked_rem(*y).ok_or_else(over)?),
        _ => {
            let (x, y) = (a.num()?, b.num()?);
            Float(match op {
                "+" => x + y,
                "-" => x - y,
                "*" => x * y,
                "/" => x / y,
                _ => x % y,
            })
        }
    })
}

// ---------- Простір ----------
impl Interp {
    fn pure(&self, what: &str) -> R<()> {
        if self.sp.stack.is_empty() && self.abort.is_none() { Ok(()) } else { Err(format!("правило простору не може {}", what)) }
    }

    fn declare_space(&mut self, n: &str, axes: &[(String, Option<usize>)], cells: &[(String, Expr)]) -> R<()> {
        let s = Space::new(n, axes, cells, self.sp.cells.len())?;
        for (_, e) in cells {
            self.sp.cells.push((s.clone(), Arc::new(e.clone())));
        }
        self.sp.spaces.insert(n.to_string(), s);
        Ok(())
    }

    fn here(&self) -> Option<&(Arc<Space>, Point)> {
        self.sp.here.last().and_then(|h| h.as_ref())
    }
    fn is_here_cell(&self, n: &str) -> bool {
        self.here().is_some_and(|(s, _)| s.cells.contains_key(n))
    }

    fn here_var(&mut self, n: &str) -> R<Option<Value>> {
        let Some((s, p)) = self.here() else { return Ok(None) };
        if let Some(&i) = s.axis.get(n) {
            return Ok(Some(p[i].value()));
        }
        if n == "here" {
            return Ok(Some(Value::list(p.iter().map(|c| c.value()).collect())));
        }
        if let Some(&id) = s.cells.get(n) {
            let k = (id, p.clone());
            return self.cell(k).map(Some);
        }
        Ok(None)
    }

    /// Точки за індексами; true = результат є списком.
    fn keys(&mut self, sp: Option<&str>, cell: &str, ixs: &[Ix]) -> R<(Vec<Key>, bool)> {
        let s = self.spec(sp, cell, ixs)?;
        Ok((s.keys()?, s.many))
    }

    fn spec(&mut self, sp: Option<&str>, cell: &str, ixs: &[Ix]) -> R<Spec> {
        if self.abort.is_some() {
            return Err("помічник не рахує простори".into());
        }
        let here = self.here().cloned();
        let (space, base) = match sp {
            Some(n) => {
                let s = self.sp.spaces.get(n).cloned().ok_or(format!("простору '{}' немає", n))?;
                let zero: Point = vec![Coord::Int(0); s.axes.len()].into();
                match here {
                    Some((h, p)) if h.name == s.name => (s, p),
                    _ => (s, zero),
                }
            }
            None => here.ok_or("клітинка без простору")?,
        };
        let id = *space.cells.get(cell).ok_or(format!("у просторі '{}' немає клітинки '{}'", space.name, cell))?;
        let dims = space.axes.len();
        let named = ixs.iter().filter(|i| i.axis.is_some()).count();
        if named != 0 && named != ixs.len() {
            return Err("або всі індекси з назвою осі, або жоден".into());
        }
        let mut per: Vec<(usize, Span)> = Vec::new();
        let (mut many, mut next) = (false, 0);
        for ix in ixs {
            let a = self.eval(&ix.from)?;
            let set = match &ix.to {
                Some(e) => {
                    many = true;
                    let (Value::Int(a), Value::Int(b)) = (a, self.eval(e)?) else {
                        return Err("діапазон a..b потребує цілих чисел".into());
                    };
                    Span::Range(a, if b < a { 0 } else { b.saturating_sub(a).saturating_add(1) as usize })
                }
                None => match a {
                    // Список координат розкладається по осях підряд
                    Value::List(l) if ix.axis.is_none() => {
                        for v in l.iter() {
                            per.push((next, Span::One(Coord::from(v)?)));
                            next += 1;
                        }
                        continue;
                    }
                    v => Span::One(Coord::from(&v)?),
                },
            };
            let at = match &ix.axis {
                Some(n) => *space.axis.get(n).ok_or(format!("у просторі '{}' немає осі '{}'", space.name, n))?,
                None => next,
            };
            next += 1;
            if named > 0 && per.iter().any(|p| p.0 == at) {
                return Err("вісь вказана двічі".into());
            }
            per.push((at, set));
        }
        if named == 0 && next != dims {
            return Err(format!("простір '{}' має {} вимірів, а вказано {}", space.name, dims, next));
        }
        Ok(Spec { id, base, per, many })
    }

    fn neighbours(&mut self, diag: bool, cell: &str, ixs: &[Ix], names: &[String]) -> R<Vec<Key>> {
        let Some((s, p)) = self.here().cloned() else { return Err("near/around працюють лише в правилі простору".into()) };
        let (id, base) = if ixs.is_empty() {
            (*s.cells.get(cell).ok_or(format!("немає клітинки '{}'", cell))?, p)
        } else {
            let (mut k, many) = self.keys(None, cell, ixs)?;
            if many {
                return Err("near/around не приймають діапазон".into());
            }
            k.pop().unwrap()
        };
        let mut ax = Vec::new();
        for n in names {
            let i = *s.axis.get(n).ok_or(format!("немає осі '{}'", n))?;
            if !matches!(base[i], Coord::Int(_)) {
                return Err(format!("вісь '{}' не числова, сусідів немає", n));
            }
            ax.push(i);
        }
        if names.is_empty() {
            ax = (0..base.len()).filter(|&i| matches!(base[i], Coord::Int(_))).collect();
        }
        let shift = |p: &[Coord], i: usize, d: i64| -> Option<Vec<Coord>> {
            let Coord::Int(c) = p[i] else { return None };
            let mut q = p.to_vec();
            q[i] = Coord::Int(c.checked_add(d)?);
            Some(q)
        };
        let mut out: Vec<Vec<Coord>> = Vec::new();
        if diag {
            if ax.len() > 10 {
                return Err(format!("around для {} осей це 3^{} точок; візьміть near або менше осей", ax.len(), ax.len()));
            }
            out.push(base.to_vec());
            for &i in &ax {
                let more: Vec<_> = out.iter().flat_map(|q| [-1, 1].into_iter().filter_map(|d| shift(q, i, d))).collect();
                out.extend(more);
            }
            out.remove(0);
        } else {
            for &i in &ax {
                out.extend([-1, 1].into_iter().filter_map(|d| shift(&base, i, d)));
            }
        }
        Ok(out.into_iter().map(|q| (id, q.into())).collect())
    }

    /// Багато точок за один раз. Велика область ділиться між ядрами процесора.
    fn cells(&mut self, keys: Vec<Key>) -> R<Vec<Value>> {
        if let Some(k) = keys.first().filter(|_| self.sp.stack.is_empty()) {
            self.prepare(k.0)?;
        }
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get()).min(16);
        if self.sp.stack.is_empty() && !self.sp.worker && cores > 1 {
            let todo: Vec<&Key> = keys.iter().filter(|k| !self.sp.known(k)).collect();
            if todo.len() >= 4096 {
                self.sp.freeze();
                let size = todo.len().div_ceil(cores);
                let (globals, fns, flows, sp) = (&self.globals, &self.fns, &self.flows, &self.sp);
                let (meta, synced, dims) = (&self.meta, &self.synced, self.plugin_snapshot());
                let dims = &dims;
                let done = std::thread::scope(|sc| {
                    let hs: Vec<_> = todo
                        .chunks(size)
                        .map(|part| {
                            let run = move || {
                                let mut w = Interp::new();
                                w.globals = globals.clone();
                                w.meta = meta.clone();
                                w.synced = synced.clone();
                                w.plugin_dims = dims.clone();
                                w.fns = fns.clone();
                                w.flows = flows.clone();
                                w.sp = sp.for_worker();
                                let part: Vec<Key> = part.iter().map(|k| (*k).clone()).collect();
                                if w.batch_cells(&part).is_none() {
                                    for k in part {
                                        w.cell(k)?;
                                    }
                                }
                                Ok::<_, String>(w.sp)
                            };
                            std::thread::Builder::new().stack_size(512 << 20).spawn_scoped(sc, run)
                        })
                        .collect();
                    hs.into_iter()
                        .map(|h| h.map_err(|e| e.to_string())?.join().map_err(|_| "збій потоку".to_string())?)
                        .collect::<R<Vec<_>>>()
                })?;
                done.into_iter().for_each(|w| self.sp.absorb(w));
            }
        }
        if self.sp.stack.is_empty() && keys.len() >= 16 {
            if let Some(v) = self.batch_cells(&keys) {
                return Ok(v);
            }
        }
        keys.into_iter().map(|k| self.cell(k)).collect()
    }

    // ----- Один прохід правила одразу над усіма точками -----
    // None = «пакетом не вийшло» (помилка або точки залежать одна від одної):
    // тоді те саме рахується поточково, з точним повідомленням про помилку.

    fn batch_cells(&mut self, keys: &[Key]) -> Option<Vec<Value>> {
        let mut groups: Vec<(usize, Vec<Point>)> = Vec::new();
        let mut seen = crate::space::KeySet::default();
        for k in keys {
            if self.sp.known(k) || !seen.insert(k.clone()) {
                continue;
            }
            if self.sp.active.contains(k) {
                return None;
            }
            match groups.iter_mut().find(|g| g.0 == k.0) {
                Some(g) => g.1.push(k.1.clone()),
                None => groups.push((k.0, vec![k.1.clone()])),
            }
        }
        for (id, pts) in groups {
            if self.depth >= 1000 {
                return None;
            }
            self.depth += 1;
            let (space, rule) = self.sp.cells[id].clone();
            self.sp.active.extend(pts.iter().map(|p| (id, p.clone())));
            self.batching += 1;
            let r = self.batch(&rule, id, &space, &pts);
            self.batching -= 1;
            self.depth -= 1;
            for p in &pts {
                self.sp.active.remove(&(id, p.clone()));
            }
            let r = r?;
            self.sp.computed += pts.len();
            self.sp.memo.extend(pts.into_iter().map(|p| (id, p)).zip(r));
        }
        keys.iter().map(|k| self.sp.peek(k)).collect()
    }

    /// Виконує `f` так, ніби рахується одна точка.
    fn at_point<T>(&mut self, id: usize, s: &Arc<Space>, p: &Point, f: impl FnOnce(&mut Self) -> R<T>) -> Option<T> {
        self.sp.stack.push((id, p.clone()));
        self.sp.here.push(Some((s.clone(), p.clone())));
        self.frames.push(vec![]);
        let r = f(self);
        self.frames.pop();
        self.sp.here.pop();
        self.sp.stack.pop();
        r.ok()
    }

    fn batch(&mut self, e: &Expr, id: usize, s: &Arc<Space>, pts: &[Point]) -> Option<Vec<Value>> {
        if pts.is_empty() {
            return Some(vec![]);
        }
        Some(match e {
            Expr::Lit(v) => vec![v.clone(); pts.len()],
            Expr::Var(n) if s.axis.contains_key(n) => {
                let i = s.axis[n];
                pts.iter().map(|p| p[i].value()).collect()
            }
            Expr::Var(n) if s.cells.contains_key(n) => {
                let c = s.cells[n];
                self.batch_read(id, pts, pts.iter().map(|p| (c, p.clone())).collect())?
            }
            Expr::Var(n) if n != "here" && self.globals.contains_key(n) => {
                self.sp.stack.push((id, pts[0].clone()));
                self.sp.global_read(n);
                self.sp.stack.pop();
                vec![self.globals[n].clone(); pts.len()]
            }
            Expr::Un(op, a) => {
                let a = self.batch(a, id, s, pts)?;
                a.iter().map(|v| unop(op, v).ok()).collect::<Option<_>>()?
            }
            Expr::If(c, a, b) => {
                let c = self.batch(c, id, s, pts)?;
                let c = c.iter().map(|v| truthy(v).ok()).collect::<Option<Vec<bool>>>()?;
                self.batch_split(&c, a, b, id, s, pts)?
            }
            // Права частина рахується лише там, де ліва ще не вирішила
            Expr::Bin(op @ ("and" | "or"), a, b) => {
                let c = self.batch(a, id, s, pts)?;
                let c = c.iter().map(|v| truthy(v).ok()).collect::<Option<Vec<bool>>>()?;
                let fixed = Expr::Lit(Value::Bool(*op == "or"));
                let r = if *op == "and" {
                    self.batch_split(&c, b, &fixed, id, s, pts)?
                } else {
                    self.batch_split(&c, &fixed, b, id, s, pts)?
                };
                r.iter().all(|v| matches!(v, Value::Bool(_))).then_some(r)?
            }
            Expr::Bin(op, a, b) => {
                let (a, b) = (self.batch(a, id, s, pts)?, self.batch(b, id, s, pts)?);
                let int = int_op(op);
                a.iter()
                    .zip(&b)
                    .map(|(a, b)| match (int, a, b) {
                        (Some(f), Value::Int(x), Value::Int(y)) => f(*x, *y),
                        _ => lift2(a, b, &|a, b| binop(op, a, b)).ok(),
                    })
                    .collect::<Option<_>>()?
            }
            Expr::Cell(None, n, ixs)
                if s.cells.contains_key(n) && ixs.iter().all(|i| i.axis.is_some() && i.to.is_none()) =>
            {
                let mut q: Vec<Vec<Coord>> = pts.iter().map(|p| p.to_vec()).collect();
                for ix in ixs {
                    let i = *s.axis.get(ix.axis.as_ref()?)?;
                    let v = self.batch(&ix.from, id, s, pts)?;
                    for (q, v) in q.iter_mut().zip(&v) {
                        q[i] = Coord::from(v).ok()?;
                    }
                }
                let c = s.cells[n];
                self.batch_read(id, pts, q.into_iter().map(|q| (c, q.into())).collect())?
            }
            Expr::Near { diag, name, ixs, axes } => {
                let mut per = Vec::new();
                for p in pts {
                    per.push(self.at_point(id, s, p, |w| w.neighbours(*diag, name, ixs, axes))?);
                }
                self.batch_lists(id, pts, per)?
            }
            Expr::Cell(None, n, ixs) if s.cells.contains_key(n) && ixs.iter().any(|i| i.to.is_some()) => {
                let mut per = Vec::new();
                for p in pts {
                    per.push(self.at_point(id, s, p, |w| w.keys(None, n, ixs))?.0);
                }
                self.batch_lists(id, pts, per)?
            }
            Expr::Call(n, args) => {
                let mut cols = Vec::new();
                for a in args {
                    cols.push(self.batch(a, id, s, pts)?.into_iter());
                }
                let quick = !self.fns.contains_key(n)
                    && ["sum", "avg", "min", "max", "count", "any", "all"].contains(&n.as_str())
                    && cols.len() == 1;
                let mut out = Vec::with_capacity(pts.len());
                for p in pts {
                    let a: Vec<Value> = cols.iter_mut().map(|c| c.next().unwrap()).collect();
                    out.push(match a.as_slice() {
                        [Value::List(l)] if quick => fold(n, l).ok()?,
                        _ => self.at_point(id, s, p, |w| w.call(n, a))?,
                    });
                }
                out
            }
            _ => {
                let mut out = Vec::with_capacity(pts.len());
                for p in pts {
                    out.push(self.at_point(id, s, p, |w| w.eval(e))?);
                }
                out
            }
        })
    }

    /// Гілки if: кожна отримує лише свої точки, усі разом за один прохід.
    fn batch_split(&mut self, c: &[bool], a: &Expr, b: &Expr, id: usize, s: &Arc<Space>, pts: &[Point]) -> Option<Vec<Value>> {
        let part = |want: bool| -> Vec<Point> {
            pts.iter().zip(c).filter(|(_, c)| **c == want).map(|(p, _)| p.clone()).collect()
        };
        let mut yes = self.batch(a, id, s, &part(true))?.into_iter();
        let mut no = self.batch(b, id, s, &part(false))?.into_iter();
        c.iter().map(|&c| if c { yes.next() } else { no.next() }).collect()
    }

    fn batch_read(&mut self, id: usize, pts: &[Point], keys: Vec<Key>) -> Option<Vec<Value>> {
        let v = self.batch_cells(&keys)?;
        for (k, p) in keys.into_iter().zip(pts) {
            self.sp.log(k, (id, p.clone()));
        }
        Some(v)
    }

    fn batch_lists(&mut self, id: usize, pts: &[Point], per: Vec<Vec<Key>>) -> Option<Vec<Value>> {
        let who: Vec<Point> = per.iter().zip(pts).flat_map(|(k, p)| k.iter().map(move |_| p.clone())).collect();
        let lens: Vec<usize> = per.iter().map(|k| k.len()).collect();
        let mut v = self.batch_read(id, &who, per.into_iter().flatten().collect())?.into_iter();
        let out: Vec<Value> = lens.into_iter().map(|n| Value::list(v.by_ref().take(n).collect())).collect();
        out.iter().all(|v| v.depth() <= MAX_DEPTH).then_some(out)
    }

    fn cell(&mut self, k: Key) -> R<Value> {
        if let Some(v) = self.sp.get(&k) {
            return Ok(v);
        }
        if self.sp.active.contains(&k) {
            return Err(format!("клітинка {} залежить сама від себе", self.sp.show(&k)));
        }
        if self.sp.stack.len() >= 10_000 {
            return Err("ланцюг залежностей довший за 10000: рахуйте частинами, від початку".into());
        }
        let (space, rule) = self.sp.cells[k.0].clone();
        self.sp.active.insert(k.clone());
        self.sp.stack.push(k.clone());
        self.sp.here.push(Some((space, k.1.clone())));
        self.frames.push(vec![]);
        let r = self.eval(&rule);
        self.frames.pop();
        self.sp.here.pop();
        self.sp.stack.pop();
        self.sp.active.remove(&k);
        let v = r.map_err(|e| if e.contains("клітинка ") { e } else { format!("клітинка {}: {}", self.sp.show(&k), e) })?;
        self.sp.computed += 1;
        self.sp.memo.insert(k, v.clone());
        Ok(v)
    }
}

#[derive(Clone)]
enum Span {
    One(Coord),
    /// початок, довжина
    Range(i64, usize),
}

/// Запитана область: правило, базова точка та розмах по осях.
struct Spec {
    id: usize,
    base: Point,
    per: Vec<(usize, Span)>,
    many: bool,
}
impl Spec {
    fn total(&self) -> usize {
        self.per.iter().fold(1, |n, (_, s)| if let Span::Range(_, l) = s { n.saturating_mul(*l) } else { n })
    }
    fn keys(&self) -> R<Vec<Key>> {
        if self.total() > 10_000_000 {
            return Err("забагато точок за раз (понад 10 млн)".into());
        }
        let mut pts = vec![self.base.to_vec()];
        for (at, set) in &self.per {
            match set {
                Span::One(c) => pts.iter_mut().for_each(|p| p[*at] = c.clone()),
                Span::Range(a, n) => {
                    pts = pts
                        .iter()
                        .flat_map(|p| {
                            (0..*n as i64).map(move |i| {
                                let mut q = p.clone();
                                q[*at] = Coord::Int(a + i);
                                q
                            })
                        })
                        .collect()
                }
            }
        }
        Ok(pts.into_iter().map(|p| (self.id, p.into())).collect())
    }
    /// Область для швидкого рушія (осі мають іти по порядку).
    fn region(&self) -> Option<Region> {
        let (mut p, mut ext) = (self.base.to_vec(), Vec::new());
        for (at, set) in &self.per {
            match set {
                Span::One(c) => p[*at] = c.clone(),
                Span::Range(a, n) => {
                    a.checked_add(*n as i64)?;
                    p[*at] = Coord::Int(*a);
                    ext.push((*at, *a, *n));
                }
            }
        }
        ext.is_sorted().then(|| Region::new(p, ext))
    }
}

/// Усе, від чого залежить правило (разом із функціями та потоками).
#[derive(Default)]
struct Needs {
    /// У порядку, в якому їх видно з правила: від нього залежить порядок обчислення.
    vars: Vec<String>,
    dims: HashSet<(String, String)>,
    /// Правило дивиться на інші точки, тож області краще ділити крупно.
    moves: bool,
}

impl Interp {
    fn needs(&self, id: usize) -> Needs {
        let (mut out, mut ids, mut names) = (Needs::default(), vec![id], Vec::<String>::new());
        let (mut seen, mut known) = (HashSet::from([id]), HashSet::new());
        loop {
            let mut found: Vec<(Option<String>, String)> = Vec::new();
            let mut visit = |e: &Expr| match e {
                Expr::Var(n) | Expr::Call(n, _) => found.push((None, n.clone())),
                Expr::Dim(n, d) => {
                    out.dims.insert((n.clone(), d.clone()));
                    found.push((None, n.clone()));
                }
                Expr::Cell(Some(s), ..) if !self.sp.spaces.contains_key(s) => {
                    let mut at = s.as_str();
                    while !at.is_empty() {
                        found.push((None, at.to_string()));
                        at = at.rfind('.').map_or("", |i| &at[..i]);
                    }
                }
                Expr::Cell(s, n, _) => {
                    out.moves = true;
                    found.push((s.clone(), n.clone()));
                }
                Expr::Near { name, .. } => {
                    out.moves = true;
                    found.push((None, name.clone()));
                }
                _ => {}
            };
            let space = if let Some(id) = ids.pop() {
                let (s, e) = &self.sp.cells[id];
                each_expr(e, &mut visit);
                Some(s.clone())
            } else if let Some(n) = names.pop() {
                if let Some(f) = self.fns.get(&n) {
                    crate::parser::each_in_block(&f.1, &mut visit);
                }
                if let Some(e) = self.flows.get(&n).or_else(|| self.pending.get(&n)) {
                    each_expr(e, &mut visit);
                }
                None
            } else {
                return out;
            };
            for (s, n) in found {
                let sp = match &s {
                    Some(s) => self.sp.spaces.get(s).cloned(),
                    None => space.clone(),
                };
                match sp.and_then(|s| s.cells.get(&n).copied()) {
                    Some(c) => {
                        if seen.insert(c) {
                            ids.push(c);
                        }
                    }
                    None => {
                        if known.insert(n.clone()) {
                            out.vars.push(n.clone());
                            names.push(n);
                        }
                    }
                }
            }
        }
    }

    /// Перед входом у простір обчислює `let`, які йому можуть знадобитися.
    /// Помилка тут ще нічого не означає: правило могло й не дійти до цієї змінної.
    /// Якщо дійде, звичайне читання повторить помилку на своєму місці.
    fn prepare(&mut self, id: usize) -> R<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let outer = std::mem::replace(&mut self.preparing, true);
        let vars = self.needs(id).vars;
        let r = vars.iter().try_for_each(|n| match self.attempt(|w| w.force(n))? {
            // Вкладена підготовка зупиняється одразу, щоб ланцюг помилок не рахувався знову й знову
            Err(e) if outer => Err(e),
            _ => Ok(()),
        });
        self.preparing = outer;
        r
    }

    fn plugin_snapshot(&self) -> HashMap<(String, String), Value> {
        let mut out = HashMap::new();
        if let Some(p) = &self.plugin {
            for n in &self.synced {
                for d in ["time", "from", "via"] {
                    if let Some(v) = p.dim(n, d) {
                        out.insert((n.clone(), d.to_string()), v);
                    }
                }
            }
        }
        out
    }

    /// Плоский векторний рушій. None = правило для нього заскладне, рахуємо звичайним шляхом.
    fn fast(&mut self, spec: &Spec) -> R<Option<fast::Cols>> {
        self.fast_with(spec, |w, r, moves| fast::run(w, spec.id, r, moves))
    }

    fn fast_with<T>(&mut self, spec: &Spec, go: impl FnOnce(&fast::World, Region, bool) -> Option<(T, usize)>) -> R<Option<T>> {
        let total = spec.total();
        if self.slow || !(4096..=100_000_000).contains(&total) || !self.sp.stack.is_empty() || self.sp.worker {
            return Ok(None);
        }
        let Some(region) = spec.region() else { return Ok(None) };
        self.prepare(spec.id)?;
        let needs = self.needs(spec.id);
        let mut dims = HashMap::new();
        for (n, d) in needs.dims {
            if let Ok(v) = self.eval_dim(&n, &d) {
                dims.insert((n, d), v);
            }
        }
        let w = fast::World { sp: &self.sp, globals: &self.globals, fns: &self.fns, dims: &dims };
        let Some((cols, n)) = go(&w, region, needs.moves) else { return Ok(None) };
        self.sp.computed += n;
        self.fast_runs += 1;
        Ok(Some(cols))
    }

    /// `if` із кількома можливими станами не обирає: він іде в усі гілки одразу.
    /// У кожній гілці змінні з умови мають саме той стан, який туди привів.
    fn explode(&mut self, whole: &Expr, cond: &Expr, l: Vec<(Value, f64)>, a: &Expr, b: &Expr) -> R<Value> {
        let mut names = Vec::new();
        each_expr(cond, &mut |e| {
            if let Expr::Var(n) = e {
                // Змінна стрілки, що живе лише всередині самої умови, тут ще не існує
                let inner = n.contains('#') && !self.frames.last().unwrap().iter().flatten().any(|(k, _)| **k == **n);
                if !inner && !names.contains(n) {
                    names.push(n.clone());
                }
            }
        });
        let mut worlds: Vec<(LocalScope, f64)> = vec![(vec![], 1.0)];
        for n in names {
            if let Value::Maybe(states) = self.eval(&Expr::Var(n.clone()))? {
                if worlds.len() * states.len() > MAX_STATES {
                    return Err("забагато комбінацій станів".into());
                }
                worlds = worlds
                    .iter()
                    .flat_map(|(w, p)| {
                        let n = &n;
                        states.iter().map(move |(v, q)| {
                            let mut w = w.clone();
                            w.push((n.as_str().into(), v.clone()));
                            (w, p * q)
                        })
                    })
                    .collect();
            }
        }
        let mut out = Vec::new();
        let mut add = |v: Value, p: f64| match v {
            Value::Maybe(l) => out.extend(l.into_iter().map(|(v, q)| (v, p * q))),
            v => out.push((v, p)),
        };
        if worlds[0].0.is_empty() {
            for (c, p) in l {
                let e = if truthy(&c)? { a } else { b };
                add(self.eval(e)?, p);
            }
        } else {
            for (w, p) in worlds {
                self.frames.last_mut().unwrap().push(w);
                let r = self.eval(whole);
                self.frames.last_mut().unwrap().pop();
                add(r?, p);
            }
        }
        Value::maybe(out)
    }
}
