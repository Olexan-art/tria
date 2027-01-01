//! Виконавець TRIA v0.6.
use crate::channel::{Channel, Light, Sound, Udp};
use crate::parser::{Block, Expr, Kind, Stmt};
use crate::quant::{
    qadd, qdot, qget, qlen, qmax, qmean, qmin, qscale, qsum, QuantBlock4, QuantBlock8,
    MAX_QUANT_LEN,
};
use crate::value::{Value, MAX_STATES};
use crate::wire::{enc, id16, open, seal, Packet};
use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

type R<T> = Result<T, String>;
type LocalScope = Vec<(String, Value)>;
type FnDef = Rc<(Vec<String>, Block)>;

const MAX_HISTORY: usize = 64;

enum Ctl {
    Next,
    Break,
    Return(Value),
}

struct SyncMeta {
    clock: u32,
    sender: u16,
    via: String,
    channels: Vec<String>,
}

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
            capture: None,
        }
    }

    pub fn run(&mut self, prog: &Block) -> R<Option<Value>> {
        // Функції та потоки видно звідусіль, порядок оголошення неважливий
        let now = unix_ms();
        for s in prog.iter() {
            match &s.kind {
                Kind::Fn(n, p, b) => {
                    self.fns.insert(n.clone(), Rc::new((p.clone(), b.clone())));
                }
                Kind::Flow(n, e) => {
                    self.flows.insert(n.clone(), e.clone());
                    self.meta.entry(n.clone()).or_insert_with(|| VarMeta::new(Value::Nil, now));
                }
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
                let v = self.eval(e)?;
                let m = self
                    .meta
                    .get_mut(n)
                    .ok_or_else(|| format!("'{}' не оголошено на верхньому рівні (виміри належать змінним/потокам)", n))?;
                m.custom.insert(d.clone(), v);
                m.written_ms = unix_ms();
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
                self.fns.insert(n.clone(), Rc::new((p.clone(), b.clone())));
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
            return Ok(v.clone());
        }
        let Some(e) = self.flows.get(n).cloned() else { return Err(format!("'{}' не оголошено", n)) };
        if self.flow_stack.iter().any(|x| x == n) {
            return Err(format!("потік '{}' залежить сам від себе", n));
        }
        self.flow_stack.push(n.to_string());
        self.frames.push(vec![]);
        let r = self.eval(&e);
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
                None => self.global(n)?,
            },
            Expr::Dim(n, d) => self.eval_dim(n, d)?,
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
                lift1(&v, &|v| match (*op, v) {
                    ("-", Value::Int(n)) => n.checked_neg().map(Value::Int).ok_or("переповнення".into()),
                    ("-", Value::Float(f)) => Ok(Value::Float(-f)),
                    ("not", Value::Bool(b)) => Ok(Value::Bool(!b)),
                    (_, v) => Err(format!("'{}' не працює з {}", op, v.type_name())),
                })?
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
            let r = self.block(b, scope);
            self.frames.pop();
            self.depth -= 1;
            return match r? {
                Ctl::Return(v) => Ok(v),
                Ctl::Next => Ok(Value::Nil),
                Ctl::Break => Err("break поза циклом".into()),
            };
        }
        Ok(match (n, a.as_slice()) {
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
                | "collapse" | "likely" | "chance" | "expect" | "entropy",
                _,
            ) => return Err(format!("{}(): не ті аргументи", n)),
            _ => return Err(format!("функції '{}' немає", n)),
        })
    }
}

fn at(line: usize, m: String) -> String {
    if m.starts_with("Рядок ") { m } else { format!("Рядок {}: {}", line, m) }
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
