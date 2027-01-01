//! Випадкові, але правильні програми: швидкі шляхи (`vm.rs`, `fast.rs`, пакети, помічники)
//! мають давати точно те саме, що й звичайний, разом із текстом помилок.
//! Довший прогін: `TRIA_RANDOM=20000 cargo test --release --test random`.
use std::panic::{catch_unwind, AssertUnwindSafe};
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
                7 => self.pick(&["true", "false", "nil", "\"a\"", "\"їж\"", "9223372036854775807"]), _ => self.pick(&["[1, 2, 3]", "{a: 1, b: [2, 5]}", "[]", "?{1: 1, 3: 1}"]) };
        }
        let d = d - 1;
        match self.r(if self.rule { 20 } else { 17 }) {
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
            14 => { let f = self.pick(&["len", "sum", "max", "min", "text", "type", "abs", "floor", "keys", "sort", "to_json", "count", "avg", "expect", "num"]); format!("{}({})", f, self.e(d, v)) }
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

type Outcome = Result<(Vec<String>, Option<String>), String>;

fn go(src: &str, slow: bool) -> Outcome {
    let p = parse(src)?;
    catch_unwind(AssertUnwindSafe(|| {
        let mut i = Interp::new();
        i.slow = slow;
        i.capture = Some(vec![]);
        let e = i.run(&p).err();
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
                    let mut g = G { s: (k + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1, fns: 0, cells: 0, rule: false, arrows: 0 };
                    let p = g.program();
                    let (fast, slow) = (go(&p, false), go(&p, true));
                    assert!(fast.is_ok() && fast == slow, "програма {k}:\n{p}\nшвидко:  {fast:?}\nзвичайно: {slow:?}");
                }
            };
            std::thread::Builder::new().stack_size(512 << 20).spawn_scoped(sc, job).unwrap();
        }
    });
}
