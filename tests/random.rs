//! Випадкові, але правильні програми: швидкі шляхи (`vm.rs`, `fast.rs`, пакети, помічники)
//! мають давати точно те саме, що й звичайний, разом із текстом помилок.
//! Довший прогін: `TRIA_RANDOM=20000 cargo test --release --test random`.
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use tria_core::{interp::Interp, parser::parse};

/// Стан генератора: випадкове число та скільки чого вже оголошено.
struct G { s: u64, fns: usize, cells: usize, rule: bool, arrows: usize }
impl G {
    fn r(&mut self, n: usize) -> usize { self.s ^= self.s << 13; self.s ^= self.s >> 7; self.s ^= self.s << 17; (self.s >> 11) as usize % n }
    fn pick(&mut self, l: &[&str]) -> String { let i = self.r(l.len()); l[i].into() }
    fn var(&mut self, v: &[String]) -> String { let i = self.r(v.len()); v[i].clone() }
    fn e(&mut self, d: usize, v: &[String]) -> String {
        if d == 0 || self.r(6) == 0 {
            return match self.r(9) { 0..=4 => self.var(v), 5 => self.pick(&["0", "1", "2", "3", "7", "-1", "100"]), 6 => self.pick(&["0.5", "2.0", "1.25", "-3.5"]),
                7 => self.pick(&["true", "false", "nil", "\"a\"", "\"їж\"", "9223372036854775807"]), _ => self.pick(&["[1, 2, 3]", "{a: 1, b: [2, 5]}", "[]", "?{1: 1, 3: 1}", "bytes([7, 0xff, 32])", "bytes(\"їж a\")"]) };
        }
        let d = d - 1;
        match self.r(if self.rule { 20 } else { 17 }) {
            0 if self.r(2) == 0 => { let f = self.pick(&["band", "bor", "bxor", "shl", "shr", "rotl32", "find", "contains", "push"]); format!("{}({}, {})", f, self.e(d, v), self.e(d, v)) }
            0..=4 => { let o = self.pick(&["+", "-", "*", "/", "%", "+", "-"]); format!("({} {} {})", self.e(d, v), o, self.e(d, v)) }
            5 | 6 => format!("(if {} {{ {} }} else {{ {} }})", self.c(d, v), self.e(d, v), self.e(d, v)),
            7 => self.c(d, v),
            8 => format!("[{}, {}]", self.e(d, v), self.e(d, v)),
            9 => format!("{{a: {}, c: {}}}", self.e(d, v), self.e(d, v)),
            10 => { let x = self.var(v); format!("{}[{}]", x, self.e(d, v)) }
            11 => { let x = self.var(v); format!("{}.{}", x, self.pick(&["a", "b", "c", "b[1]", "a[0]"])) }
            12 | 13 => { self.arrows += 1; let n = if self.r(3) == 0 { "x".into() } else { format!("w{}", self.arrows) }; let src = if self.r(3) == 0 { self.e(d, v) } else { self.pick(&["range(0, 5)", "[3, 1, 2]", "range(-2, 6)"]) };
                let mut w = v.to_vec(); w.push(n.clone()); w.push(n.clone());
                match self.r(4) { 0 => format!("({} |> filter({} => {}))", src, n, self.c(d, &w)), 1 => format!("({} |> sort({} => {}))", src, n, self.e(d, &w)), _ => format!("({} |> map({} => {}))", src, n, self.e(d, &w)) } }
            14 => { let f = self.pick(&["len", "sum", "max", "min", "text", "type", "abs", "floor", "keys", "sort", "to_json", "count", "avg", "expect", "num", "bytes", "hex", "utf8", "utf8_lossy", "sha256", "split", "lower"]); format!("{}({})", f, self.e(d, v)) }
            15 => { let n = if self.r(2) == 0 { "" } else { "er " }; let mut w = v.to_vec(); if n == "er " { w.push("er".into()) } format!("(try {{ {} }} else {}{{ {} }})", self.e(d, v), n, self.e(d, &w)) }
            16 if self.fns > 0 => { let f = self.r(self.fns); format!("f{}({}, {})", f, self.e(d, v), self.e(d, v)) }
            17 if self.cells > 0 => { let c = self.r(self.cells); format!("c{}[x: x {} {}]", c, self.pick(&["+", "-"]), self.r(3)) }
            18 if self.cells > 0 => { let c = self.r(self.cells); let f = self.pick(&["sum", "max", "min", "avg", "count"]); let n = self.pick(&["near", "around"]); format!("{}({}(c{}))", f, n, c) }
            19 if self.cells > 0 => format!("c{}", self.r(self.cells)),
            _ => self.var(v),
        }
    }
    fn c(&mut self, d: usize, v: &[String]) -> String {
        let d = d.saturating_sub(1);
        match self.r(8) { 0 => format!("({} and {})", self.c(d, v), self.c(d, v)), 1 => format!("({} or {})", self.c(d, v), self.c(d, v)), 2 => format!("(not {})", self.c(d, v)),
            _ => { let o = self.pick(&["<", ">", "<=", ">=", "==", "!="]); format!("({} {} {})", self.e(d, v), o, self.e(d, v)) } }
    }
    fn block(&mut self, d: usize, v: &[String], own: usize, lp: bool, o: &mut String) {
        let mut v = v.to_vec(); let mut own = own; // останні own імен можна змінювати
        for _ in 0..1 + self.r(4) {
            let e = self.e(2, &v);
            match self.r(12) {
                0..=2 => { let n = format!("v{}", self.r(4)); o.push_str(&format!("let {} = {}\n", n, e)); v.push(n); own += 1 }
                3..=5 if own > 0 => { let n = v[v.len() - 1 - self.r(own)].clone(); match self.r(5) { 0 => o.push_str(&format!("{} = push({}, {})\n", n, n, e)), 1 => o.push_str(&format!("{}[{}] = {}\n", n, self.pick(&["0", "1", "\"a\""]), e)), 2 => o.push_str(&format!("{}.a = {}\n", n, e)), _ => o.push_str(&format!("{} = {}\n", n, e)) } }
                6 if d > 0 => { o.push_str(&format!("if {} {{\n", self.c(2, &v))); self.block(d - 1, &v, own, lp, o); if self.r(2) == 0 { o.push_str("} else {\n"); self.block(d - 1, &v, own, lp, o) } o.push_str("}\n") }
                7 | 8 if d > 0 => { let n = format!("i{}", d); o.push_str(&format!("for {} in {} {{\n", n, if self.r(4) == 0 { e } else { format!("range({}, {})", self.r(3), self.r(9)) })); let mut w = v.clone(); w.push(n); self.block(d - 1, &w, 1, true, o); o.push_str("}\n") }
                9 if d > 0 => { o.push_str("try {\n"); self.block(d - 1, &v, own, lp, o); o.push_str("} else er {\n"); let mut w = v.clone(); w.push("er".into()); self.block(d - 1, &w, 1, lp, o); o.push_str("}\n") }
                10 if lp => { o.push_str(&format!("if {} {{ break }}\n", self.c(1, &v))) }
                11 if self.r(3) == 0 => { o.push_str(&format!("g1 = {}\n", e)) }
                _ => {}
            }
        }
    }
    fn program(&mut self) -> String {
        let mut o = String::new();
        let g: Vec<String> = ["g0", "g1", "g2"].iter().map(|s| s.to_string()).collect();
        o.push_str(&format!("let g0 = {}\nlet g1 = {}\nlet g2 = {}\n", self.r(9), self.pick(&["[4, 5, 6]", "1.5", "3"]), self.pick(&["{a: 2, b: [1, 7], c: 3}", "g0 + 1", "\"t\""])));
        for k in 0..3 {
            let mut v = g.clone(); v.push("a".into()); v.push("b".into()); v.push("a".into());
            o.push_str(&format!("fn f{}(a, b) {{\n", k)); self.block(2, &v, 3, false, &mut o); let e = self.e(2, &v); o.push_str(&format!("return {}\n}}\n", e)); self.fns += 1;
        }
        let sp = self.r(2) == 0;
        if sp {
            o.push_str("space s[x, y] {\n"); self.rule = true;
            let v: Vec<String> = ["x", "y", "x", "y", "g0", "g1"].iter().map(|s| s.to_string()).collect();
            for k in 0..3 { let e = self.e(3, &v); o.push_str(&format!("c{} = {}\n", k, e)); self.cells += 1 }
            o.push_str("}\n"); self.rule = false;
            o.push_str(&format!("s.c0[1, 1] = {}\n", self.pick(&["5", "0.5", "\"q\"", "nil"])));
            for _ in 0..2 { let c = self.r(3); let f = self.pick(&["sum", "max", "count", "min", "avg", "len"]); o.push_str(&format!("print(try {{ s.c{c}[-1..4, 0..4] }} else e {{ e }})\nprint(try {{ {f}(s.c{c}[0..69, 0..69]) }} else e {{ \"err\" }})\n")) }
            o.push_str("g0 = g0 + 1\nprint(try { s.c2[0..4, 0..4] } else e { e })\n");
        }
        for k in 0..3 { o.push_str(&format!("print(try {{ f{k}({}, {}) }} else e {{ e }}, g1)\n", self.e(1, &g), self.e(1, &g))) }
        let mut t = g.clone(); t.push("g1".into()); self.block(1, &t, 0, false, &mut o);
        o
    }
}

/// Числові цикли: змінні з певними типами, щоб більшість програм доходила до кінця.
struct N {
    g: G,
    o: String,
    /// Ім'я та тип: i, f, b (bool), y (bytes), l (список int), m (список float).
    vars: Vec<(String, char)>,
    depth: usize,
    made: usize,
}
impl N {
    fn var(&mut self, t: char) -> Option<String> {
        let l: Vec<String> = self.vars.iter().filter(|v| v.1 == t).map(|v| v.0.clone()).collect();
        if l.is_empty() { None } else { Some(self.g.var(&l)) }
    }
    fn e(&mut self, t: char, d: usize) -> String {
        if d == 0 || self.g.r(5) == 0 {
            if self.g.r(4) > 0 {
                if let Some(v) = self.var(t) {
                    return v;
                }
            }
            return self.g.pick(match t {
                'i' => &["0", "1", "2", "3", "7", "-5", "255", "0xffff"],
                'f' => &["0.5", "2.0", "-1.25", "1000.1", "0.0"],
                'b' => &["true", "false"],
                'y' => &["bytes(3)", "bytes([1, 200, 7])"],
                'l' => &["[1, 2, 3]", "[]", "range(0, 9)"],
                _ => &["[0.5, 1.5]", "[2.0]"],
            });
        }
        let d = d - 1;
        match (t, self.g.r(12)) {
            ('i', 0..=3) => format!("({} {} {})", self.e('i', d), self.g.pick(&["+", "-", "*", "%", "+"]), self.e('i', d)),
            ('i', 4 | 5) => format!("{}({}, {})", self.g.pick(&["band", "bor", "bxor", "div"]), self.e('i', d), self.e('i', d)),
            ('i', 6) => format!("{}({}, band({}, 31))", self.g.pick(&["shl", "shr", "rotl32"]), self.e('i', d), self.e('i', d)),
            ('i', 7) => { let c = self.g.pick(&["y", "l"]).remove(0); let l = self.e(c, 0); format!("{}[band({}, {})]", l.replace("bytes(3)", "g3"), self.e('i', d), self.g.pick(&["1", "1", "3"])).replace("[]", "g2") }
            ('i', 8) => format!("{}({})", self.g.pick(&["floor", "round"]), self.e('f', d)),
            ('i', 9) => { let c = self.g.pick(&["y", "l", "m"]).remove(0); format!("len({})", self.e(c, 0)) }
            ('i', 10) => format!("{}([{}, {}])", self.g.pick(&["min", "max"]), self.e('i', d), self.e('i', d)),
            ('f', 0..=5) => { let t = self.g.pick(&["i", "f", "f"]).remove(0); format!("({} {} {})", self.e(t, d), self.g.pick(&["+", "-", "*", "/", "%"]), self.e('f', d)) }
            ('f', 6) => format!("({} / {})", self.e('i', d), self.e('i', d)),
            ('f', 7) => format!("{}({})", self.g.pick(&["sin", "cos", "abs"]), self.e('f', d)),
            ('b', 0..=5) => { let (x, y) = (self.g.pick(&["i", "i", "f"]).remove(0), self.g.pick(&["i", "i", "f"]).remove(0)); format!("({} {} {})", self.e(x, d), self.g.pick(&["<", ">", "<=", ">=", "==", "!="]), self.e(y, d)) }
            ('b', 6 | 7) => format!("({} {} {})", self.e('b', d), self.g.pick(&["and", "or", "==", "!="]), self.e('b', d)),
            ('b', 8) => format!("(not {})", self.e('b', d)),
            ('i' | 'f' | 'b', _) => format!("(if {} {{ {} }} else {{ {} }})", self.e('b', d), self.e(t, d), self.e(t, d)),
            _ => self.e(t, 0),
        }
    }
    fn block(&mut self, lp: bool) {
        let keep = self.vars.len();
        for _ in 0..1 + self.g.r(5) {
            let t = self.g.pick(&["i", "i", "f", "b"]).remove(0);
            match self.g.r(13) {
                0 | 1 => { self.made += 1; let n = format!("v{}", self.g.r(3) + self.depth * 3); let e = self.e(t, 2); self.o += &format!("let {n} = {e}\n"); self.vars.retain(|v| v.0 != n); self.vars.push((n, t)) }
                2..=5 => if let Some(n) = self.var(t) { let e = self.e(t, 3); self.o += &format!("{n} = {e}\n") },
                6 => { let c = self.g.pick(&["y", "l", "m"]).remove(0); if let Some(n) = self.var(c) { let e = self.e(if c == 'm' { 'f' } else { 'i' }, 1); let e = if c == 'y' { format!("band({e}, 255)") } else { e }; self.o += &format!("{n} = push({n}, {e})\n") } }
                7 => { let c = self.g.pick(&["y", "l", "m"]).remove(0); if let Some(n) = self.var(c) { let (e, k) = (self.e(if c == 'm' { 'f' } else { 'i' }, 1), self.g.r(3)); let e = if c == 'y' { format!("band({e}, 255)") } else { e }; self.o += &format!("{n}[{k}] = {e}\n") } }
                8 | 9 => { let c = self.e('b', 2); self.o += &format!("if {c} {{\n"); self.block(lp); if self.g.r(2) == 0 { self.o += "} else {\n"; self.block(lp) } self.o += "}\n" }
                10 if self.depth < 2 => {
                    self.depth += 1;
                    let n = format!("i{}", self.depth);
                    let keep = self.vars.clone();
                    self.vars.retain(|v| v.0 != n);
                    let all = self.g.r(4) == 0;
                    let src = if all { self.g.pick(&["g2", "[3, 1, 2]", "[g0, k]"]) } else { format!("range({}, {})", self.g.r(4), self.g.r(14)) };
                    self.o += &format!("for {n} in {src} {{\n");
                    self.vars.push((n, 'i'));
                    self.block(true);
                    self.o += "}\n";
                    self.vars = keep;
                    self.depth -= 1;
                }
                11 if lp => { let (c, w) = (self.e('b', 1), if self.g.r(4) == 0 { format!("return [{}, {}]", self.e('i', 1), self.e('f', 1)) } else { "break".into() }); self.o += &format!("if {c} {{ {w} }}\n") }
                _ => if let Some(n) = self.var('f') { let t = self.g.pick(&["i", "f"]).remove(0); let e = self.e(t, 2); self.o += &format!("{n} = {n} + {e}\n") },
            }
        }
        // Зовнішні змінні, сховані внутрішніми, знову видно: простіше вважати відомими лише старі
        self.vars.truncate(keep);
    }
    fn program(g: G) -> String {
        let vars = [("a", 'i'), ("b", 'f'), ("c", 'b'), ("y", 'y'), ("l", 'l'), ("m", 'm'), ("g0", 'i'), ("g1", 'f'), ("g2", 'l'), ("g3", 'y')];
        let mut n = N { g, o: String::new(), vars: vec![], depth: 0, made: 0 };
        n.o += "let g0 = 13\nlet g1 = 2.5\nlet g2 = [4, 5, 6, 7]\nlet g3 = bytes([9, 8, 7, 250])\nfn f(a, b, c, y, l, m) {\nlet k = 0\nwhile k < 40 {\nk = k + 1\n";
        n.vars = vars.iter().map(|v| (v.0.to_string(), v.1)).collect();
        // Глобальні лише читаємо
        n.block(true);
        let mut s = String::new();
        for line in n.o.lines() {
            let writes = line.len() > 2 && line.starts_with('g') && (line.contains(" = ")) && !line.starts_with("g.");
            s += if writes { "" } else { line };
            s += "\n";
        }
        s + "}\nreturn [k, a, b, c, y, l, m]\n}\nfor q in range(0, 3) {\nprint(try { f(q, q + 0.5, q == 1, bytes([q, 2, 3, 4]), [q, 5, 6, 7], [0.5, 1.5, 2.5]) } else e { e })\n}\nprint(try { f(1, 2, true, bytes(4), [1.5, 2, 3], [1, 2, 3]) } else e { e })\n"
    }
}

type Outcome = Result<(Vec<String>, Option<String>), String>;

static HOT: AtomicUsize = AtomicUsize::new(0);
static WHOLE: AtomicUsize = AtomicUsize::new(0);

fn go(src: &str, slow: bool, warm: u32) -> Outcome {
    let p = parse(src)?;
    catch_unwind(AssertUnwindSafe(|| {
        let mut i = Interp::new();
        i.slow = slow;
        i.warm = warm;
        i.capture = Some(vec![]);
        let e = i.run(&p).err();
        HOT.fetch_add(i.hot_runs, Relaxed);
        WHOLE.fetch_add(i.capture.iter().flatten().filter(|l| l.starts_with("[40, ")).count(), Relaxed);
        (i.capture.unwrap(), e)
    }))
    .map_err(|_| "паніка".into())
}

#[test]
fn random_programs_fast_equals_slow() {
    let total: u64 = std::env::var("TRIA_RANDOM").ok().and_then(|n| n.parse().ok()).unwrap_or(1200);
    std::thread::scope(|sc| {
        for t in 0..4 {
            let job = move || {
                for k in (t..total).step_by(4) {
                    let g = || G { s: (k + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1, fns: 0, cells: 0, rule: false, arrows: 0 };
                    for p in [g().program(), N::program(g())] {
                        let warm = 1 + k as u32 % 3;
                        let (fast, slow) = (go(&p, false, warm), go(&p, true, warm));
                        // NaN не дорівнює собі, але тут порівнюються тексти
                        assert!(fast.is_ok() && fast == slow, "програма {k}:\n{p}\nшвидко:  {fast:?}\nзвичайно: {slow:?}");
                    }
                }
            };
            std::thread::Builder::new().stack_size(512 << 20).spawn_scoped(sc, job).unwrap();
        }
    });
    // Тест мусить справді доходити до числового коду, а не лише до помилок
    let (hot, whole) = (HOT.load(Relaxed), WHOLE.load(Relaxed));
    println!("програм {}, числових циклів {hot}, викликів до кінця {whole}", total * 2);
    assert!(hot as u64 > total / 4 && whole as u64 > total / 4, "{hot} {whole}");
}
