//! Багатовимірні простори: точки, пам'ять обчислень і залежності між клітинками.
use crate::parser::Expr;
use crate::value::Value;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Coord {
    Int(i64),
    Str(Arc<str>),
}
impl Coord {
    pub fn from(v: &Value) -> Result<Coord, String> {
        match v {
            Value::Int(n) => Ok(Coord::Int(*n)),
            Value::Str(s) => Ok(Coord::Str(s.as_str().into())),
            v => Err(format!("координата має бути цілим числом або текстом, а не {}", v.type_name())),
        }
    }
    pub fn value(&self) -> Value {
        match self {
            Coord::Int(n) => Value::Int(*n),
            Coord::Str(s) => Value::Str(s.to_string()),
        }
    }
}

pub type Point = Arc<[Coord]>;
/// (номер правила, точка)
pub type Key = (usize, Point);

#[derive(Debug)]
pub struct Space {
    pub name: String,
    pub axes: Vec<String>,
    pub axis: HashMap<String, usize>,
    pub cells: HashMap<String, usize>,
}
impl Space {
    pub fn new(name: &str, decl: &[(String, Option<usize>)], cells: &[(String, Expr)], first: usize) -> Result<Arc<Self>, String> {
        let mut s = Space { name: name.into(), axes: vec![], axis: HashMap::new(), cells: HashMap::new() };
        for (n, many) in decl {
            match many {
                None => s.axes.push(n.clone()),
                Some(k) => s.axes.extend((1..=*k).map(|i| format!("{}{}", n, i))),
            }
        }
        if s.axes.is_empty() {
            return Err("простору потрібна хоча б одна вісь".into());
        }
        for (i, a) in s.axes.iter().enumerate() {
            if a == "here" || s.axis.insert(a.clone(), i).is_some() {
                return Err(format!("вісь '{}' повторюється або зарезервована", a));
            }
        }
        for (i, (c, _)) in cells.iter().enumerate() {
            if c == "here" || s.axis.contains_key(c) || s.cells.insert(c.clone(), first + i).is_some() {
                return Err(format!("клітинка '{}' повторює інше ім'я", c));
            }
        }
        Ok(Arc::new(s))
    }
}

/// Швидкий хеш для точок (ключі свої, не з мережі, тож стійкість до атак не потрібна).
#[derive(Default, Clone, Copy)]
pub struct Fast(u64);
impl std::hash::Hasher for Fast {
    fn finish(&self) -> u64 {
        self.0 ^ (self.0 >> 29)
    }
    fn write(&mut self, b: &[u8]) {
        for c in b.chunks(8) {
            let mut x = [0u8; 8];
            x[..c.len()].copy_from_slice(c);
            self.write_u64(u64::from_le_bytes(x));
        }
    }
    fn write_u64(&mut self, n: u64) {
        self.0 = (self.0.rotate_left(23) ^ n).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    }
    fn write_i64(&mut self, n: i64) {
        self.write_u64(n as u64)
    }
    fn write_usize(&mut self, n: usize) {
        self.write_u64(n as u64)
    }
    fn write_isize(&mut self, n: isize) {
        self.write_u64(n as u64)
    }
}
pub type Build = std::hash::BuildHasherDefault<Fast>;
pub type KeySet = HashSet<Key, Build>;
type Memo = HashMap<Key, Value, Build>;

#[derive(Default)]
pub struct SpaceState {
    pub spaces: HashMap<String, Arc<Space>>,
    pub cells: Vec<(Arc<Space>, Arc<Expr>)>,
    points: Arc<Memo>,
    /// Задані вручну точки кожного правила.
    pub set: HashMap<usize, Vec<Point>>,
    pub memo: Memo,
    /// Спільна для потоків пам'ять, лише для читання.
    base: Arc<Memo>,
    /// Хто прочитав цю клітинку: саме їх треба перерахувати після зміни.
    readers: HashMap<Key, Vec<Key>, Build>,
    /// Журнал читань (що, хто); у `readers` розкладається лише перед зміною.
    reads: Vec<Vec<(Key, Key)>>,
    /// Які правила читали цю глобальну змінну.
    globals: HashMap<String, HashSet<usize>, Build>,
    pub here: Vec<Option<(Arc<Space>, Point)>>,
    pub stack: Vec<Key>,
    pub active: KeySet,
    pub computed: usize,
    pub worker: bool,
}

impl SpaceState {
    pub fn known(&self, k: &Key) -> bool {
        self.points.contains_key(k) || self.memo.contains_key(k) || self.base.contains_key(k)
    }
    pub fn get(&mut self, k: &Key) -> Option<Value> {
        if let Some(r) = self.stack.last().cloned() {
            self.log(k.clone(), r);
        }
        self.peek(k)
    }
    pub fn log(&mut self, what: Key, who: Key) {
        if self.reads.is_empty() {
            self.reads.push(vec![]);
        }
        self.reads[0].push((what, who));
    }
    pub fn point(&self, k: &Key) -> Option<&Value> {
        self.points.get(k)
    }
    pub fn peek(&self, k: &Key) -> Option<Value> {
        self.points.get(k).or_else(|| self.memo.get(k)).or_else(|| self.base.get(k)).cloned()
    }
    pub fn put(&mut self, keys: Vec<Key>, v: Value) {
        self.thaw();
        for (what, who) in std::mem::take(&mut self.reads).into_iter().flatten() {
            self.readers.entry(what).or_default().push(who);
        }
        let pts = Arc::make_mut(&mut self.points);
        let mut todo = keys.clone();
        for k in keys {
            let (id, p) = (k.0, k.1.clone());
            if pts.insert(k, v.clone()).is_none() {
                self.set.entry(id).or_default().push(p);
            }
        }
        while let Some(k) = todo.pop() {
            self.memo.remove(&k);
            todo.extend(self.readers.remove(&k).into_iter().flatten());
        }
    }
    pub fn global_read(&mut self, n: &str) {
        let Some((id, _)) = self.stack.last() else { return };
        if !self.globals.get(n).is_some_and(|s| s.contains(id)) {
            self.globals.entry(n.into()).or_default().insert(*id);
        }
    }
    pub fn global_changed(&mut self, n: &str) {
        if self.globals.is_empty() {
            return;
        }
        // Забуваємо лише правила, що читали змінну, і ті, що читали їх
        let Some(mut hit) = self.globals.remove(n) else { return };
        self.thaw();
        let logged = self.reads.iter().flatten().map(|(a, b)| (a.0, b.0));
        let sorted = self.readers.iter().flat_map(|(a, l)| l.iter().map(|b| (a.0, b.0)));
        let edges: HashSet<(usize, usize)> = logged.chain(sorted).collect();
        let mut todo: Vec<usize> = hit.iter().copied().collect();
        while let Some(id) = todo.pop() {
            for (_, who) in edges.iter().filter(|e| e.0 == id) {
                if hit.insert(*who) {
                    todo.push(*who);
                }
            }
        }
        self.memo.retain(|k, _| !hit.contains(&k.0));
        self.reads.iter_mut().for_each(|l| l.retain(|(_, who)| !hit.contains(&who.0)));
        self.readers.retain(|_, l| {
            l.retain(|who| !hit.contains(&who.0));
            !l.is_empty()
        });
    }
    pub fn freeze(&mut self) {
        self.thaw();
        self.base = Arc::new(std::mem::take(&mut self.memo));
    }
    fn thaw(&mut self) {
        if !self.base.is_empty() {
            let b = std::mem::take(&mut self.base);
            let b = Arc::try_unwrap(b).unwrap_or_else(|a| (*a).clone());
            if self.memo.is_empty() { self.memo = b } else { self.memo.extend(b) }
        }
    }
    pub fn for_worker(&self) -> Self {
        SpaceState {
            spaces: self.spaces.clone(),
            cells: self.cells.clone(),
            points: self.points.clone(),
            base: self.base.clone(),
            worker: true,
            ..Default::default()
        }
    }
    pub fn absorb(&mut self, w: SpaceState) {
        if self.memo.is_empty() { self.memo = w.memo } else { self.memo.extend(w.memo) }
        if self.reads.is_empty() {
            self.reads.push(vec![]);
        }
        self.reads.extend(w.reads);
        for (n, ids) in w.globals {
            self.globals.entry(n).or_default().extend(ids);
        }
        self.computed += w.computed;
    }
    pub fn show(&self, k: &Key) -> String {
        let s = &self.cells[k.0].0;
        let n = s.cells.iter().find(|(_, &i)| i == k.0).map_or("?", |(n, _)| n);
        let p: Vec<String> = k.1.iter().take(6).map(|c| c.value().to_string()).collect();
        format!("{}.{}[{}{}]", s.name, n, p.join(", "), if k.1.len() > 6 { ", ..." } else { "" })
    }
}
