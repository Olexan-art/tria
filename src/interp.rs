//! Виконавець TRIA v0.7.
use crate::channel::{Channel, Light, Sound, Udp};
use crate::parser::{Block, Expr, Ix, Kind, Stmt};
use crate::quant::{
    qadd, qdot, qget, qlen, qmax, qmean, qmin, qscale, qsum, QuantBlock4, QuantBlock8,
    MAX_QUANT_LEN,
};
use crate::space::{Coord, Key, Point, Space, SpaceState};
use crate::value::{Value, MAX_STATES};
use crate::wire::{enc, id16, open, seal, Packet};
use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

type R<T> = Result<T, String>;
type LocalScope = Vec<(String, Value)>;
type FnDef = Arc<(Vec<String>, Block)>;

const MAX_HISTORY: usize = 64;

enum Ctl {
    Next,
    Break,
    Return(Value),
}

#[derive(Clone)]
struct SyncMeta {
    clock: u32,
    sender: u16,
    via: String,
    channels: Vec<String>,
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
        if self.history.len() >= MAX_HISTORY {
            self.history.pop_front();
        }
        self.history.push_back(new);
    }
}

pub struct Interp {
    globals: HashMap<String, Value>,
    meta: HashMap<String, VarMeta>,
    frames: Vec<Vec<LocalScope>>,
    fns: HashMap<String, FnDef>,
    flows: HashMap<String, Expr>,
    flow_stack: Vec<String>,
    syncs: HashMap<String, SyncMeta>,
    channels: HashMap<String, Box<dyn Channel>>,
    handlers: Vec<(String, Value, Block)>,
    firing: bool,
    device: u16,
    key: Option<Vec<u8>>,
    rng: u64,
    depth: usize,
    pub(crate) sp: SpaceState,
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

impl Interp {
    pub fn new(key: Option<Vec<u8>>) -> Self {
        let t = unix().as_nanos() as u64 ^ ((std::process::id() as u64) << 32);
        Interp {
            globals: HashMap::new(),
            meta: HashMap::new(),
            frames: vec![vec![]],
            fns: HashMap::new(),
            flows: HashMap::new(),
            flow_stack: vec![],
            syncs: HashMap::new(),
            channels: HashMap::new(),
            handlers: vec![],
            firing: false,
            device: id16(&t.to_string()),
            key,
            rng: t | 1,
            depth: 0,
            sp: SpaceState::default(),
            capture: None,
        }
    }

    pub fn run(&mut self, prog: &Block) -> R<Option<Value>> {
        // Функції та потоки видно звідусіль, порядок оголошення неважливий
        let now = unix_ms();
        for s in prog.iter() {
            match &s.kind {
                Kind::Fn(n, p, b) => {
                    self.fns.insert(n.clone(), Arc::new((p.clone(), b.clone())));
                }
                Kind::Flow(n, e) => {
                    self.flows.insert(n.clone(), e.clone());
                    self.meta.entry(n.clone()).or_insert_with(|| VarMeta::new(Value::Nil, now));
                }
                Kind::Space(n, axes, cells) => self.declare_space(n, axes, cells).map_err(|m| at(s.line, m))?,
                _ => {}
            }
        }
        let mut last = None;
        for s in prog.iter() {
            last = None;
            if let Kind::Expr(e) = &s.kind {
                last = Some(self.eval(e).map_err(|m| at(s.line, m))?);
            } else if !matches!(self.exec(s)?, Ctl::Next) {
                return Err(at(s.line, "return або break поза функцією чи циклом".into()));
            }
        }
        Ok(last)
    }

    fn exec(&mut self, s: &Stmt) -> R<Ctl> {
        self.exec_inner(s).map_err(|m| at(s.line, m))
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
        self.frames.last_mut().unwrap().pop();
        r
    }

    fn top(&self) -> bool {
        self.frames.len() == 1 && self.frames[0].is_empty()
    }

    fn only_top(&self, what: &str) -> R<()> {
        if self.top() { Ok(()) } else { Err(format!("{} можна оголосити лише на верхньому рівні", what)) }
    }

    fn set_global_with_meta(&mut self, n: String, v: Value) {
        let now = unix_ms();
        self.sp.global_changed(&n);
        if let Some(old) = self.globals.insert(n.clone(), v.clone()) {
            if let Some(m) = self.meta.get_mut(&n) {
                m.record_write(old, v, now);
                return;
            }
        }
        self.meta.insert(n, VarMeta::new(v, now));
    }

    fn exec_inner(&mut self, s: &Stmt) -> R<Ctl> {
        match &s.kind {
            Kind::Let(n, e) => {
                let v = self.eval(e)?;
                if self.top() {
                    if self.syncs.contains_key(n) || self.flows.contains_key(n) {
                        return Err(format!("'{}' уже оголошено", n));
                    }
                    self.set_global_with_meta(n.clone(), v);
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
                let v = self.eval(e)?;
                self.assign(n, v)?;
            }
            Kind::AssignDim(n, d, e) => {
                if matches!(d.as_str(), "time" | "ver" | "prev" | "history" | "dims" | "from" | "via") {
                    return Err(format!("вимір '@{}' системний і доступний лише для читання", d));
                }
                self.pure("змінювати виміри")?;
                let v = self.eval(e)?;
                let m = self
                    .meta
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
                self.flows.insert(n.clone(), e.clone());
                self.meta.entry(n.clone()).or_insert_with(|| VarMeta::new(Value::Nil, unix_ms()));
            }
            Kind::Sync(n, e, ch) => {
                self.only_top("sync")?;
                if self.key.is_none() {
                    return Err("для sync задайте спільний ключ у змінній середовища TRIA_KEY".into());
                }
                if let Some(c) = ch.iter().find(|c| !self.channels.contains_key(*c)) {
                    return Err(format!("канал '{}' не оголошено", c));
                }
                if self.globals.contains_key(n) || self.flows.contains_key(n) {
                    return Err(format!("'{}' уже оголошено", n));
                }
                if let Some(o) = self.syncs.keys().find(|o| id16(o) == id16(n)) {
                    return Err(format!("коди імен '{}' і '{}' збігаються, перейменуйте одне", o, n));
                }
                let v = self.eval(e)?;
                self.set_global_with_meta(n.clone(), v);
                let m = SyncMeta { clock: 0, sender: 0, via: "local".into(), channels: ch.clone() };
                self.syncs.insert(n.clone(), m);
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
                let c: Box<dyn Channel> = match (kind.as_str(), a.len()) {
                    ("udp", 1..) => Box::new(Udp::new(&a[0], &a[1..])?),
                    ("sound", 2) => Box::new(Sound::new(&a[0], &a[1])),
                    ("light", 2) => Box::new(Light::new(&a[0], &a[1])),
                    ("udp", _) => return Err("udp(\"моя адреса\", \"адреса сусіда\", ...)".into()),
                    ("sound" | "light", _) => return Err(format!("{}(\"файл передачі\", \"файл прийому\")", kind)),
                    _ => return Err(format!("невідомий вид каналу '{}' (є: udp, sound, light)", kind)),
                };
                self.channels.insert(n.clone(), c);
            }
            Kind::Device(e) => self.device = id16(&self.eval(e)?.to_string()),
            Kind::Fn(n, p, b) => {
                self.only_top("fn")?;
                self.fns.insert(n.clone(), Arc::new((p.clone(), b.clone())));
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
            Kind::While(c, b) => {
                self.frames.last_mut().unwrap().push(LocalScope::new());
                let res = loop {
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
                let Value::List(l) = self.eval(e)? else { return Err("for працює зі списком".into()) };
                self.frames.last_mut().unwrap().push(vec![(n.clone(), Value::Nil)]);
                let mut res = Ok(Ctl::Next);
                for v in l {
                    let scope = self.frames.last_mut().unwrap().last_mut().unwrap();
                    scope.truncate(1);
                    scope[0].1 = v;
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
            Kind::Space(..) => self.only_top("space")?,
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
            .find_map(|s| s.iter_mut().rev().find(|(k, _)| k == n).map(|(_, val)| val))
        {
            *slot = v;
            return Ok(());
        }
        self.pure("змінювати глобальні значення")?;
        if self.flows.contains_key(n) {
            return Err(format!("'{}' є потоком (flow): він обчислюється сам", n));
        }
        if !self.globals.contains_key(n) {
            return Err(format!("'{}' не оголошено, спершу let {} = ...", n, n));
        }
        if let Some(m) = self.syncs.get(n) {
            // Гібридний годинник: росте після кожного запису й переживає перезапуск
            let clock = m.clock.saturating_add(1).max(unix().as_secs().min(u32::MAX as u64) as u32);
            let p = Packet { name: id16(n), clock, sender: self.device, value: v.clone() };
            let chans = m.channels.clone();
            self.transmit(&p, &chans, None)?;
            let m = self.syncs.get_mut(n).unwrap();
            (m.clock, m.sender, m.via) = (clock, p.sender, "local".into());
        }
        self.set_global_with_meta(n.to_string(), v);
        self.fire()
    }

    /// Канал, що відмовив, не заважає іншим; помилка лише тоді, коли не спрацював жоден.
    fn transmit(&mut self, p: &Packet, chans: &[String], skip: Option<&str>) -> R<()> {
        let data = seal(p, self.key.as_ref().ok_or("немає TRIA_KEY")?)?;
        let (mut ok, mut errs) = (0, Vec::new());
        for c in chans.iter().filter(|c| Some(c.as_str()) != skip) {
            match self.channels.get_mut(c).unwrap().send(&data) {
                Ok(t) => {
                    ok += 1;
                    if t > 0.0 {
                        eprintln!("[{}] {} байтів, передача триватиме {:.1} с", c, data.len(), t);
                    }
                }
                Err(e) => errs.push(format!("{}: {}", c, e)),
            }
        }
        if ok == 0 && !errs.is_empty() {
            return Err(format!("жоден канал не спрацював ({})", errs.join("; ")));
        }
        errs.iter().for_each(|e| eprintln!("[увага] {}", e));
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
        let (start, mut beat) = (Instant::now(), None::<Instant>);
        loop {
            if beat.is_none_or(|b| b.elapsed() > Duration::from_secs(1)) {
                beat = Some(Instant::now());
                self.repeat_states()?;
            }
            let names: Vec<String> = self.channels.keys().cloned().collect();
            for c in names {
                for raw in self.channels.get_mut(&c).unwrap().recv() {
                    let Some(p) = open(&raw, self.key.as_deref().unwrap_or(b"")) else { continue };
                    if self.key.is_some() {
                        self.merge(p, &c)?;
                    }
                }
            }
            if start.elapsed().as_secs_f64() >= secs {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Живі канали щосекунди чують поточний стан, тож втрачені пакети не страшні.
    fn repeat_states(&mut self) -> R<()> {
        let mut todo = Vec::new();
        for (n, m) in self.syncs.iter().filter(|(_, m)| m.clock > 0) {
            let live: Vec<String> = m.channels.iter().filter(|c| self.channels[*c].live()).cloned().collect();
            let value = self.globals[n].clone();
            todo.push((Packet { name: id16(n), clock: m.clock, sender: m.sender, value }, live));
        }
        for (p, live) in todo {
            if let Err(e) = self.transmit(&p, &live, None) {
                eprintln!("[увага] {}", e);
            }
        }
        Ok(())
    }

    /// CRDT-злиття (last-writer-wins): порядок, втрати й повтори не впливають на підсумок.
    fn merge(&mut self, p: Packet, via: &str) -> R<()> {
        let Some(n) = self.syncs.keys().find(|n| id16(n) == p.name).cloned() else { return Ok(()) };
        let m = &self.syncs[&n];
        if !m.channels.iter().any(|c| c == via) {
            return Ok(());
        }
        let mine = (m.clock, m.sender, bytes_of(&self.globals[&n]));
        if (p.clock, p.sender, bytes_of(&p.value)) <= mine {
            return Ok(());
        }
        let chans = m.channels.clone();
        // Ретрансляція: почуте в одному каналі йде в решту
        if let Err(e) = self.transmit(&p, &chans, Some(via)) {
            eprintln!("[увага] {}", e);
        }
        let m = self.syncs.get_mut(&n).unwrap();
        (m.clock, m.sender, m.via) = (p.clock, p.sender, via.to_string());
        self.set_global_with_meta(n, p.value);
        self.fire()
    }

    fn global(&mut self, n: &str) -> R<Value> {
        if let Some(v) = self.globals.get(n) {
            self.sp.global_read(n);
            return Ok(v.clone());
        }
        let Some(e) = self.flows.get(n).cloned() else { return Err(format!("'{}' не оголошено", n)) };
        if self.flow_stack.iter().any(|x| x == n) {
            return Err(format!("потік '{}' залежить сам від себе", n));
        }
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
        if let Some(sm) = self.syncs.get(n) {
            match d {
                "time" => return Ok(Value::Int(sm.clock as i64)),
                "from" => return Ok(Value::Str(format!("#{:04x}", sm.sender))),
                "via" => return Ok(Value::Str(sm.via.clone())),
                _ => {}
            }
        }
        let Some(meta) = self.meta.get(n) else {
            return Err(format!("'{}' не має вимірів (оголосіть на верхньому рівні)", n));
        };
        match d {
            "time" => Ok(Value::Int(meta.written_ms as i64)),
            "ver" => Ok(Value::Int(meta.ver as i64)),
            "prev" => Ok(meta.prev.clone()),
            "history" => Ok(Value::List(meta.history.iter().cloned().collect())),
            "dims" => {
                let mut names: Vec<String> = vec![
                    "time".into(),
                    "ver".into(),
                    "prev".into(),
                    "history".into(),
                ];
                if self.syncs.contains_key(n) {
                    names.push("from".into());
                    names.push("via".into());
                }
                names.extend(meta.custom.keys().cloned());
                names.sort();
                Ok(Value::List(names.into_iter().map(Value::Str).collect()))
            }
            other => meta
                .custom
                .get(other)
                .cloned()
                .ok_or_else(|| format!("невідомий вимір '@{}' у '{}' (базові: time, ver, prev, history, dims)", other, n)),
        }
    }

    fn eval(&mut self, e: &Expr) -> R<Value> {
        Ok(match e {
            Expr::Lit(v) => v.clone(),
            Expr::Var(n) => match self
                .frames
                .last()
                .unwrap()
                .iter()
                .rev()
                .find_map(|s| s.iter().rev().find(|(k, _)| k == n).map(|(_, v)| v))
            {
                Some(v) => v.clone(),
                None => match self.here_var(n)? {
                    Some(v) => v,
                    None => self.global(n)?,
                },
            },
            Expr::If(c, a, b) => {
                let c = self.eval(c)?;
                let e = if truthy(&c)? { a } else { b };
                self.eval(e)?
            }
            Expr::Cell(None, n, ixs) if !self.is_here_cell(n) => {
                let [Ix { axis: None, from, to: None }] = ixs.as_slice() else {
                    return Err(format!("'{}' не клітинка цього простору, тож індекс має бути один", n));
                };
                return self.eval(&Expr::Index(Box::new(Expr::Var(n.clone())), Box::new(from.clone())));
            }
            Expr::Cell(sp, n, ixs) => {
                let (keys, many) = self.keys(sp.as_deref(), n, ixs)?;
                let mut v = self.cells(keys)?;
                if many { Value::List(v) } else { v.pop().unwrap() }
            }
            Expr::Near { diag, name, ixs, axes } => {
                let keys = self.neighbours(*diag, name, ixs, axes)?;
                Value::List(self.cells(keys)?)
            }
            Expr::Dim(n, d) => {
                self.sp.global_read(n);
                self.eval_dim(n, d)?
            }
            Expr::List(l) => Value::List(self.args(l)?),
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
                lift2(&a, &b, &|a, b| binop(op, a, b))?
            }
            Expr::Index(l, i) => {
                let (l, i) = (self.eval(l)?, self.eval(i)?);
                match (l, i) {
                    (Value::List(l), Value::Int(i)) => {
                        let n = l.len();
                        usize::try_from(i)
                            .ok()
                            .and_then(|idx| l.into_iter().nth(idx))
                            .ok_or(format!("немає елемента {} (довжина {})", i, n))?
                    }
                    (Value::Quant(b), Value::Int(i)) => {
                        let idx = usize::try_from(i).map_err(|_| format!("від'ємний індекс {}", i))?;
                        Value::Float(qget(&b, idx)?)
                    }
                    _ => return Err("індекс: список[ціле] або quant[ціле]".into()),
                }
            }
            Expr::Call(n, a) => {
                let a = self.args(a)?;
                self.call(n, a)?
            }
        })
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

    fn call(&mut self, n: &str, a: Vec<Value>) -> R<Value> {
        if let Some(f) = self.fns.get(n).cloned() {
            let (ps, b) = &*f;
            if ps.len() != a.len() {
                return Err(format!("{}() приймає {} аргументів, а не {}", n, ps.len(), a.len()));
            }
            if self.depth >= 2000 {
                return Err("завелика глибина рекурсії".into());
            }
            self.depth += 1;
            self.frames.push(vec![]);
            let mut scope = LocalScope::with_capacity(ps.len());
            for (p, v) in ps.iter().zip(a) {
                scope.push((p.clone(), v));
            }
            self.sp.here.push(None);
            let r = self.block(b, scope);
            self.sp.here.pop();
            self.frames.pop();
            self.depth -= 1;
            return match r? {
                Ctl::Return(v) => Ok(v),
                Ctl::Next => Ok(Value::Nil),
                Ctl::Break => Err("break поза циклом".into()),
            };
        }
        if ["print", "listen", "collapse", "seed", "now", "now_ms"].contains(&n) {
            self.pure(&format!("викликати {}()", n))?;
        }
        Ok(match (n, a.as_slice()) {
            ("sum" | "avg" | "min" | "max" | "count" | "any" | "all", [Value::List(l)]) => fold(n, l)?,
            ("join", [Value::List(l), Value::Str(s)]) => {
                Value::Str(l.iter().map(|v| v.to_string()).collect::<Vec<_>>().join(s))
            }
            ("point", [Value::Int(k), v]) if (0..=10_000).contains(k) => Value::List(vec![v.clone(); *k as usize]),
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
            ("size", [v]) => Value::Int(bytes_of(v).len() as i64),
            ("push", [Value::List(l), v]) => {
                let mut l = l.clone();
                l.push(v.clone());
                Value::List(l)
            }
            ("range", [Value::Int(a), Value::Int(b)]) => {
                if b.saturating_sub(*a) > 10_000_000 {
                    return Err("завеликий range".into());
                }
                Value::List((*a..*b).map(Value::Int).collect())
            }
            ("zeros", [Value::Int(n)]) => {
                let n = usize::try_from(*n).map_err(|_| "zeros(): розмір >= 0")?;
                if n > MAX_QUANT_LEN {
                    return Err("zeros(): перевищено ліміт довжини (65536)".into());
                }
                Value::List(vec![Value::Float(0.0); n])
            }
            ("linspace", [a, b, Value::Int(n)]) => {
                let (a, b) = (a.num()?, b.num()?);
                let n = usize::try_from(*n).map_err(|_| "linspace(): n >= 0")?;
                if n > MAX_QUANT_LEN {
                    return Err("linspace(): перевищено ліміт довжини (65536)".into());
                }
                if n == 0 {
                    Value::List(vec![])
                } else if n == 1 {
                    Value::List(vec![Value::Float(a)])
                } else {
                    let step = (b - a) / ((n - 1) as f64);
                    Value::List((0..n).map(|i| Value::Float(a + step * (i as f64))).collect())
                }
            }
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
                Value::List(f.into_iter().map(|x| Value::Float(x as f64)).collect())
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
                | "any" | "all" | "join" | "point" | "computed",
                _,
            ) => return Err(format!("{}(): не ті аргументи", n)),
            _ => return Err(format!("функції '{}' немає", n)),
        })
    }
}

fn at(line: usize, m: String) -> String {
    if m.starts_with("Рядок ") { m } else { format!("Рядок {}: {}", line, m) }
}

/// Згортання списку; nil (немає даних) пропускається.
fn fold(n: &str, l: &[Value]) -> R<Value> {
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

fn unop(op: &str, v: &Value) -> R<Value> {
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
fn lift2(a: &Value, b: &Value, f: F2) -> R<Value> {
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

fn binop(op: &str, a: &Value, b: &Value) -> R<Value> {
    use Value::*;
    let over = || "переповнення цілого числа".to_string();
    Ok(match (op, a, b) {
        ("==" | "!=", a, b) => {
            let eq = match (a, b) {
                (Int(_), Float(_)) | (Float(_), Int(_)) => a.num()? == b.num()?,
                _ => a == b,
            };
            Bool(eq == (op == "=="))
        }
        ("+", Str(_), _) | ("+", _, Str(_)) => Str(format!("{}{}", a, b)),
        ("+", List(x), List(y)) => List(x.iter().chain(y).cloned().collect()),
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
        if self.sp.stack.is_empty() { Ok(()) } else { Err(format!("правило простору не може {}", what)) }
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
            return Ok(Some(Value::List(p.iter().map(|c| c.value()).collect())));
        }
        if let Some(&id) = s.cells.get(n) {
            let k = (id, p.clone());
            return self.cell(k).map(Some);
        }
        Ok(None)
    }

    /// Перетворює індекси на точки. Діапазони перемножуються; true = результат є списком.
    fn keys(&mut self, sp: Option<&str>, cell: &str, ixs: &[Ix]) -> R<(Vec<Key>, bool)> {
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
        let mut per: Vec<(usize, Vec<Coord>)> = Vec::new();
        let (mut many, mut total, mut next) = (false, 1usize, 0);
        for ix in ixs {
            let a = self.eval(&ix.from)?;
            let set = match &ix.to {
                Some(e) => {
                    many = true;
                    let (Value::Int(a), Value::Int(b)) = (a, self.eval(e)?) else {
                        return Err("діапазон a..b потребує цілих чисел".into());
                    };
                    if b.saturating_sub(a) >= 10_000_000 {
                        return Err("завеликий діапазон".into());
                    }
                    (a..=b).map(Coord::Int).collect()
                }
                None => match a {
                    // Список координат розкладається по осях підряд
                    Value::List(l) if ix.axis.is_none() => {
                        for v in &l {
                            per.push((next, vec![Coord::from(v)?]));
                            next += 1;
                        }
                        continue;
                    }
                    v => vec![Coord::from(&v)?],
                },
            };
            let at = match &ix.axis {
                Some(n) => *space.axis.get(n).ok_or(format!("у просторі '{}' немає осі '{}'", space.name, n))?,
                None => next,
            };
            next += 1;
            total = total.saturating_mul(set.len());
            per.push((at, set));
        }
        if named == 0 && next != dims {
            return Err(format!("простір '{}' має {} вимірів, а вказано {}", space.name, dims, next));
        }
        if total > 10_000_000 {
            return Err("забагато точок за раз (понад 10 млн)".into());
        }
        let mut pts = vec![base.to_vec()];
        for (at, set) in per {
            if let [one] = set.as_slice() {
                pts.iter_mut().for_each(|p| p[at] = one.clone());
            } else {
                pts = pts
                    .iter()
                    .flat_map(|p| {
                        set.iter().map(move |c| {
                            let mut q = p.clone();
                            q[at] = c.clone();
                            q
                        })
                    })
                    .collect();
            }
        }
        Ok((pts.into_iter().map(|p| (id, p.into())).collect(), many))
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
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get()).min(16);
        if self.sp.stack.is_empty() && !self.sp.worker && cores > 1 {
            let todo: Vec<&Key> = keys.iter().filter(|k| !self.sp.known(k)).collect();
            if todo.len() >= 4096 {
                self.sp.freeze();
                let size = todo.len().div_ceil(cores);
                let (globals, fns, flows, sp) = (&self.globals, &self.fns, &self.flows, &self.sp);
                let (meta, syncs) = (&self.meta, &self.syncs);
                let done = std::thread::scope(|sc| {
                    let hs: Vec<_> = todo
                        .chunks(size)
                        .map(|part| {
                            let run = move || {
                                let mut w = Interp::new(None);
                                w.globals = globals.clone();
                                w.meta = meta.clone();
                                w.syncs = syncs.clone();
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
            let r = self.batch(&rule, id, &space, &pts);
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
        Some(lens.into_iter().map(|n| Value::List(v.by_ref().take(n).collect())).collect())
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
