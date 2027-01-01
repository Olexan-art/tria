//! Модулі: `import "geo.tria" as geo`.
//! Імена модуля отримують префікс (`geo.area`), тож файли не заважають один одному.
//! Сам файл читає той, хто підключає мову: ядро доступу до диска не має.
use crate::parser::{parse, Block, Expr, Ix, Kind, Stmt};
use crate::value::Value;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

type R<T> = Result<T, String>;
/// (файл, з якого імпортують; шлях із тексту) -> (унікальна назва файла, його текст)
pub type Loader<'a> = dyn FnMut(Option<&str>, &str) -> R<(String, String)> + 'a;

/// Імена верхнього рівня одного файла.
#[derive(Default, Clone)]
struct Names {
    fns: HashSet<String>,
    /// Змінні, потоки, простори, канали.
    vars: HashSet<String>,
}
impl Names {
    fn of(b: &Block) -> Names {
        let mut n = Names::default();
        for s in b.iter() {
            match &s.kind {
                Kind::Fn(f, ..) => n.fns.insert(f.clone()),
                Kind::Let(v, _) => n.vars.insert(v.to_string()),
                Kind::Flow(v, _) | Kind::Sync(v, ..) | Kind::Channel(v, ..) | Kind::Space(v, ..) => n.vars.insert(v.clone()),
                _ => false,
            };
        }
        n
    }
}

struct Module {
    prefix: String,
    names: Names,
}

/// Пам'ятає вже підключені файли: модуль, імпортований двічі, існує в одному екземплярі.
#[derive(Default)]
pub struct Linker {
    done: HashMap<String, Arc<Module>>,
    open: Vec<String>,
    /// Псевдоніми головної програми; у REPL живуть між рядками.
    root: HashMap<String, Arc<Module>>,
}

impl Linker {
    /// Підставляє модулі в програму: спершу йдуть інструкції модулів, потім її власні.
    pub fn link(&mut self, prog: &Block, from: Option<&str>, load: &mut Loader<'_>) -> R<Block> {
        let mut out = Vec::new();
        let mut alias = std::mem::take(&mut self.root);
        let r = self.imports(prog, from, load, &mut alias, &mut out);
        self.open.clear();
        if r.is_ok() && !alias.is_empty() {
            let names = Names::default();
            let mut re = Rename { names: &names, prefix: "", alias: &alias, scopes: vec![], file: None };
            let own = re.stmts(prog);
            self.root = alias;
            out.extend(own?);
            return Ok(Arc::new(out));
        }
        self.root = alias;
        r.map(|_| prog.clone())
    }

    fn imports(
        &mut self, prog: &Block, from: Option<&str>, load: &mut Loader<'_>, alias: &mut HashMap<String, Arc<Module>>, out: &mut Vec<Stmt>,
    ) -> R<()> {
        let own = Names::of(prog);
        for s in prog.iter() {
            let Kind::Import(path, name) = &s.kind else { continue };
            let at = |m: String| if m.starts_with("Рядок ") { m } else { format!("Рядок {}: {}", s.line, m) };
            if own.vars.contains(name) || own.fns.contains(name) {
                return Err(at(format!("ім'я '{}' вже зайняте, оберіть інше після as", name)));
            }
            let m = self.module(path, name, from, load, out).map_err(at)?;
            if alias.insert(name.clone(), m.clone()).is_some_and(|old| !Arc::ptr_eq(&old, &m)) {
                return Err(at(format!("ім'я '{}' вже має інший модуль", name)));
            }
        }
        Ok(())
    }

    fn module(&mut self, path: &str, name: &str, from: Option<&str>, load: &mut Loader<'_>, out: &mut Vec<Stmt>) -> R<Arc<Module>> {
        let (id, src) = load(from, path)?;
        if let Some(m) = self.done.get(&id) {
            return Ok(m.clone());
        }
        if self.open.contains(&id) {
            return Err(format!("модулі імпортують один одного по колу: {}", path));
        }
        if self.open.len() >= 100 {
            return Err("завеликий ланцюг import".into());
        }
        let named = |e: String| e.replacen(": ", &format!(" ({}): ", path), 1);
        let prog = parse(&src).map_err(named)?;
        self.open.push(id.clone());
        let mut alias = HashMap::new();
        self.imports(&prog, Some(&id), load, &mut alias, out).map_err(|e| if e.contains(" (") { e } else { named(e) })?;
        self.open.pop();
        let mut prefix = name.to_string();
        while self.done.values().any(|m| m.prefix == prefix) {
            prefix.push('_');
        }
        let names = Names::of(&prog);
        let mut re = Rename { names: &names, prefix: &prefix, alias: &alias, scopes: vec![], file: Some(path.into()) };
        out.extend(re.stmts(&prog)?);
        let m = Arc::new(Module { prefix, names });
        self.done.insert(id, m.clone());
        Ok(m)
    }
}

/// Переписує імена файла з урахуванням локальних змінних, осей і клітинок.
struct Rename<'a> {
    names: &'a Names,
    prefix: &'a str,
    alias: &'a HashMap<String, Arc<Module>>,
    scopes: Vec<HashSet<String>>,
    file: Option<Arc<str>>,
}

impl Rename<'_> {
    fn local(&self, n: &str) -> bool {
        n.contains('#') || self.scopes.iter().any(|s| s.contains(n))
    }
    fn with(&self, n: &str) -> String {
        if self.prefix.is_empty() { n.into() } else { format!("{}.{}", self.prefix, n) }
    }
    fn var(&self, n: &str) -> String {
        if !self.local(n) && self.names.vars.contains(n) { self.with(n) } else { n.into() }
    }
    fn module(&self, n: &str) -> Option<&Module> {
        if self.local(n) { None } else { self.alias.get(n).map(|m| &**m) }
    }
    fn member(&self, m: &Module, alias: &str, n: &str, call: bool) -> R<String> {
        let set = if call { &m.names.fns } else { &m.names.vars };
        if set.contains(n) {
            return Ok(format!("{}.{}", m.prefix, n));
        }
        Err(format!("у модулі '{}' немає {} '{}'", alias, if call { "функції" } else { "змінної чи простору" }, n))
    }
    /// `a.b.c`, де `a` є модулем або власним ім'ям.
    fn dotted(&self, s: &str) -> R<String> {
        let (first, rest) = s.split_once('.').map_or((s, None), |(a, b)| (a, Some(b)));
        let (head, rest) = match (self.module(first), rest) {
            (Some(m), Some(r)) => {
                let (n, rest) = r.split_once('.').map_or((r, None), |(a, b)| (a, Some(b)));
                (self.member(m, first, n, false)?, rest)
            }
            _ => (self.var(first), rest),
        };
        Ok(rest.map_or(head.clone(), |r| format!("{}.{}", head, r)))
    }

    fn stmts(&mut self, b: &Block) -> R<Vec<Stmt>> {
        let mut out = Vec::with_capacity(b.len());
        for s in b.iter() {
            let kind = self.kind(&s.kind).map_err(|m| {
                if m.starts_with("Рядок ") { return m }
                let file = self.file.as_ref().map_or(String::new(), |f| format!(" ({})", f));
                format!("Рядок {}{}: {}", s.line, file, m)
            })?;
            if let Some(kind) = kind {
                out.push(Stmt { line: s.line, file: self.file.clone(), kind });
            }
        }
        Ok(out)
    }
    fn block(&mut self, b: &Block, locals: impl IntoIterator<Item = String>) -> R<Block> {
        self.scopes.push(locals.into_iter().collect());
        let r = self.stmts(b);
        self.scopes.pop();
        Ok(Arc::new(r?))
    }
    fn all(&self, l: &[Expr]) -> R<Vec<Expr>> {
        l.iter().map(|e| self.expr(e)).collect()
    }
    fn pairs(&self, l: &[(Expr, Expr)]) -> R<Vec<(Expr, Expr)>> {
        l.iter().map(|(a, b)| Ok((self.expr(a)?, self.expr(b)?))).collect()
    }
    fn ixs(&self, l: &[Ix]) -> R<Vec<Ix>> {
        let one = |i: &Ix| Ok(Ix { axis: i.axis.clone(), from: self.expr(&i.from)?, to: i.to.as_ref().map(|e| self.expr(e)).transpose()? });
        l.iter().map(one).collect()
    }

    fn kind(&mut self, k: &Kind) -> R<Option<Kind>> {
        let foreign = |n: &str| Err(format!("'{}' належить модулю: міняти його змінні може лише він сам, через свої функції", n));
        Ok(Some(match k {
            Kind::Import(..) => return Ok(None),
            Kind::Let(n, e) => {
                let e = self.expr(e)?;
                match self.scopes.last_mut() {
                    Some(s) => {
                        s.insert(n.to_string());
                        Kind::Let(n.clone(), e)
                    }
                    None => Kind::Let(self.with(n).into(), e),
                }
            }
            Kind::Assign(n, e) => Kind::Assign(self.var(n), self.expr(e)?),
            Kind::AssignDim(n, d, e) => Kind::AssignDim(self.var(n), d.clone(), self.expr(e)?),
            Kind::SetAt(n, l, e) => {
                if self.module(n).is_some() {
                    return foreign(n);
                }
                Kind::SetAt(self.var(n), self.all(l)?, self.expr(e)?)
            }
            Kind::Put(s, c, l, e) => {
                let first = s.split('.').next().unwrap_or(s);
                if self.module(first).is_some() {
                    return foreign(first);
                }
                Kind::Put(self.dotted(s)?, c.clone(), self.ixs(l)?, self.expr(e)?)
            }
            Kind::Flow(n, e) => Kind::Flow(self.with(n), self.expr(e)?),
            Kind::Sync(n, e, ch) => Kind::Sync(self.with(n), self.expr(e)?, ch.iter().map(|c| self.var(c)).collect()),
            Kind::Channel(n, k, l) => Kind::Channel(self.with(n), k.clone(), self.all(l)?),
            Kind::Device(e) => Kind::Device(self.expr(e)?),
            Kind::Fn(n, ps, b) => Kind::Fn(self.with(n), ps.clone(), self.block(b, ps.iter().map(|p| p.to_string()))?),
            Kind::On(n, b) => Kind::On(self.var(n), self.block(b, [])?),
            Kind::If(c, a, b) => {
                let b = b.as_ref().map(|b| self.block(b, [])).transpose()?;
                Kind::If(self.expr(c)?, self.block(a, [])?, b)
            }
            Kind::Try(a, n, b) => Kind::Try(self.block(a, [])?, n.clone(), self.block(b, n.iter().map(|n| n.to_string()))?),
            Kind::While(c, b) => Kind::While(self.expr(c)?, self.block(b, [])?),
            Kind::For(n, e, b) => Kind::For(n.clone(), self.expr(e)?, self.block(b, [n.to_string()])?),
            Kind::Return(e) => Kind::Return(e.as_ref().map(|e| self.expr(e)).transpose()?),
            Kind::Break => Kind::Break,
            Kind::Space(n, axes, cells) => {
                let mut here: HashSet<String> = cells.iter().map(|c| c.0.clone()).chain(["here".into()]).collect();
                for (a, many) in axes {
                    match many {
                        None => {
                            here.insert(a.clone());
                        }
                        Some(k) => here.extend((1..=*k).map(|i| format!("{}{}", a, i))),
                    }
                }
                self.scopes.push(here);
                let r = cells.iter().map(|(c, e)| Ok((c.clone(), self.expr(e)?))).collect::<R<Vec<_>>>();
                self.scopes.pop();
                Kind::Space(self.with(n), axes.clone(), r?)
            }
            Kind::Expr(e) => Kind::Expr(self.expr(e)?),
        }))
    }

    fn expr(&self, e: &Expr) -> R<Expr> {
        let go = |e: &Expr| Ok::<_, String>(Box::new(self.expr(e)?));
        Ok(match e {
            Expr::Lit(v) => Expr::Lit(v.clone()),
            Expr::Var(n) if self.module(n).is_some() => return Err(format!("'{}' є модулем: пишіть {}.ім'я", n, n)),
            Expr::Var(n) => Expr::Var(self.var(n)),
            Expr::Dim(n, d) => Expr::Dim(self.var(n), d.clone()),
            Expr::List(l) => Expr::List(self.all(l)?),
            Expr::Maybe(l) => Expr::Maybe(self.pairs(l)?),
            Expr::Map(l) => Expr::Map(self.pairs(l)?),
            Expr::Burst(l) => Expr::Burst(self.pairs(l)?),
            Expr::Un(op, a) => Expr::Un(op, go(a)?),
            Expr::Bin(op, a, b) => Expr::Bin(op, go(a)?, go(b)?),
            Expr::If(c, a, b) => Expr::If(go(c)?, go(a)?, go(b)?),
            Expr::Each(op, a, v, b) => Expr::Each(op, go(a)?, v.clone(), go(b)?),
            Expr::Try(a, n, b) => Expr::Try(go(a)?, n.clone(), go(b)?),
            Expr::Call(n, l) => {
                let f = match n.split_once('.') {
                    Some((a, f)) => match self.module(a) {
                        Some(m) => self.member(m, a, f, true)?,
                        None => n.clone(),
                    },
                    None if self.names.fns.contains(n) => self.with(n),
                    None => n.clone(),
                };
                Expr::Call(f, self.all(l)?)
            }
            Expr::Index(a, i) => match (&**a, &**i) {
                (Expr::Var(a), Expr::Lit(Value::Str(f))) => match self.module(a) {
                    Some(m) => Expr::Var(self.member(m, a, f, false)?),
                    None => Expr::Index(Box::new(Expr::Var(self.var(a))), go(i)?),
                },
                _ => Expr::Index(go(a)?, go(i)?),
            },
            Expr::Cell(None, n, l) => Expr::Cell(None, self.var(n), self.ixs(l)?),
            Expr::Cell(Some(s), c, l) => match self.module(s) {
                Some(m) => Expr::Cell(None, self.member(m, s, c, false)?, self.ixs(l)?),
                None => Expr::Cell(Some(self.dotted(s)?), c.clone(), self.ixs(l)?),
            },
            Expr::Near { diag, name, ixs, axes } => {
                Expr::Near { diag: *diag, name: name.clone(), ixs: self.ixs(ixs)?, axes: axes.clone() }
            }
        })
    }
}
