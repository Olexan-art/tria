//! Квантовий регістр: точна класична симуляція вектора стану з комплексними амплітудами.
//! Кубіт 0 є наймолодшим бітом номера стану. Пам'ять і час ростуть як 2^n.
use crate::value::Value;
use std::f64::consts::{FRAC_1_SQRT_2, PI};
use std::fmt;
use std::sync::Arc;

type R<T> = Result<T, String>;
/// Комплексне число: дійсна та уявна частини.
pub type C = (f64, f64);

/// Дія над половинами блоку: номер першої амплітуди, нижні, верхні.
type Pair<'a> = dyn Fn(usize, &mut [C], &mut [C]) + Sync + 'a;

pub const MAX_QUBITS: usize = 20;
/// Стани з меншою ймовірністю вважаються похибкою округлення.
const TINY: f64 = 1e-12;

#[derive(Clone, Debug, PartialEq)]
pub struct Reg {
    n: usize,
    amp: Vec<C>,
}

fn mul(a: C, b: C) -> C {
    (a.0 * b.0 - a.1 * b.1, a.0 * b.1 + a.1 * b.0)
}
fn add(a: C, b: C) -> C {
    (a.0 + b.0, a.1 + b.1)
}
fn norm(a: C) -> f64 {
    a.0 * a.0 + a.1 * a.1
}
fn cis(t: f64) -> C {
    (t.cos(), t.sin())
}

impl Reg {
    pub fn new(n: i64, start: i64) -> R<Reg> {
        if !(1..=MAX_QUBITS as i64).contains(&n) {
            return Err(format!("кількість кубітів: від 1 до {}", MAX_QUBITS));
        }
        if !(0..1i64 << n).contains(&start) {
            return Err(format!("початковий стан має бути від 0 до {}", (1i64 << n) - 1));
        }
        let mut amp = vec![(0.0, 0.0); 1 << n];
        amp[start as usize] = (1.0, 0.0);
        Ok(Reg { n: n as usize, amp })
    }

    /// Відновлює регістр із готових амплітуд (наприклад, отриманих мережею).
    pub fn from_amps(amp: Vec<C>) -> Option<Reg> {
        let n = amp.len().checked_ilog2()? as usize;
        let sum: f64 = amp.iter().map(|a| norm(*a)).sum();
        let ok = amp.len().is_power_of_two() && (1..=MAX_QUBITS).contains(&n) && (sum - 1.0).abs() < 1e-6;
        ok.then_some(Reg { n, amp })
    }

    pub fn qubits(&self) -> usize {
        self.n
    }
    pub fn amps(&self) -> &[C] {
        &self.amp
    }

    fn qubit(&self, v: &Value) -> R<usize> {
        match v {
            Value::Int(q) if (0..self.n as i64).contains(q) => Ok(*q as usize),
            Value::Int(q) => Err(format!("немає кубіта {} (у регістрі {}: від 0 до {})", q, self.n, self.n - 1)),
            v => Err(format!("номер кубіта має бути int, а не {}", v.type_name())),
        }
    }

    /// Роздає пари амплітуд, що різняться одним бітом `b`: `f(номер першої, нижні, верхні)`.
    /// Великий регістр ділиться між ядрами.
    fn pairs(&mut self, b: usize, f: &Pair) {
        let line = |base: usize, part: &mut [C]| {
            for (k, c) in part.chunks_mut(2 * b).enumerate() {
                let (lo, hi) = c.split_at_mut(b);
                f(base + k * 2 * b, lo, hi);
            }
        };
        let part = self.amp.len() / threads(self.amp.len());
        if part == self.amp.len() {
            return line(0, &mut self.amp);
        }
        std::thread::scope(|sc| {
            if 2 * b <= part {
                for (t, c) in self.amp.chunks_mut(part).enumerate() {
                    sc.spawn(move || line(t * part, c));
                }
            } else {
                for (k, c) in self.amp.chunks_mut(2 * b).enumerate() {
                    let (lo, hi) = c.split_at_mut(b);
                    for (j, (l, h)) in lo.chunks_mut(part / 2).zip(hi.chunks_mut(part / 2)).enumerate() {
                        sc.spawn(move || f(k * 2 * b + j * part / 2, l, h));
                    }
                }
            }
        });
    }

    /// Матриця 2x2 на кубіті `q`; діє лише там, де всі біти `ctrl` дорівнюють 1.
    fn apply(&mut self, ctrl: usize, q: usize, m: [C; 4]) {
        let one = move |x: &mut C, y: &mut C| {
            let (a, b) = (*x, *y);
            *x = add(mul(m[0], a), mul(m[1], b));
            *y = add(mul(m[2], a), mul(m[3], b));
        };
        self.pairs(1 << q, &|base, lo, hi| {
            if ctrl == 0 {
                lo.iter_mut().zip(hi).for_each(|(x, y)| one(x, y));
            } else {
                let on = lo.iter_mut().zip(hi).enumerate().filter(|(i, _)| (base + i) & ctrl == ctrl);
                on.for_each(|(_, (x, y))| one(x, y));
            }
        });
    }

    /// Множить на e^(i·t) стани, де всі біти `mask` дорівнюють 1.
    fn turn(&mut self, mask: usize, t: f64) {
        let c = cis(t);
        // Старший біт маски ділить регістр навпіл: нижня половина не змінюється
        let b = 1usize << mask.ilog2();
        self.pairs(b, &|base, _, hi| {
            let on = hi.iter_mut().enumerate().filter(|(i, _)| (base + b + i) & mask == mask);
            on.for_each(|(_, a)| *a = mul(*a, c));
        });
    }

    fn swap(&mut self, a: usize, b: usize) {
        for i in 0..self.amp.len() {
            if i >> a & 1 == 1 && i >> b & 1 == 0 {
                self.amp.swap(i, i ^ (1 << a) ^ (1 << b));
            }
        }
    }

    /// Квантове перетворення Фур'є над `k` кубітами, починаючи з `first`.
    fn qft(&mut self, first: usize, k: usize, inverse: bool) {
        let h = hadamard();
        let sign = if inverse { -1.0 } else { 1.0 };
        let swaps = |r: &mut Reg| (0..k / 2).for_each(|i| r.swap(first + i, first + k - 1 - i));
        let turns = |r: &mut Reg, j: usize| {
            for c in 0..j {
                r.turn(1 << (first + c) | 1 << (first + j), sign * PI / (1u64 << (j - c)) as f64);
            }
        };
        if inverse {
            swaps(self);
            for j in 0..k {
                turns(self, j);
                self.apply(0, first + j, h);
            }
        } else {
            for j in (0..k).rev() {
                self.apply(0, first + j, h);
                turns(self, j);
            }
            swaps(self);
        }
    }

    /// Розподіл результатів вимірювання; `qs[0]` стає молодшим бітом результату.
    fn probs(&self, qs: &[usize]) -> Vec<f64> {
        let mut out = vec![0.0; 1 << qs.len()];
        for (i, a) in self.amp.iter().enumerate() {
            let k = qs.iter().enumerate().fold(0, |k, (at, q)| k | (i >> q & 1) << at);
            out[k] += norm(*a);
        }
        out
    }

    pub fn outcomes(&self, which: Option<&[Value]>) -> R<Value> {
        let qs = match which {
            None => (0..self.n).collect(),
            Some(l) => {
                let qs = l.iter().map(|v| self.qubit(v)).collect::<R<Vec<_>>>()?;
                distinct(&qs)?;
                if qs.is_empty() {
                    return Err("outcomes(): список кубітів порожній".into());
                }
                qs
            }
        };
        let p = self.probs(&qs);
        let live: Vec<(Value, f64)> =
            p.iter().enumerate().filter(|x| *x.1 > TINY).map(|(i, p)| (Value::Int(i as i64), *p)).collect();
        if live.len() > crate::value::MAX_STATES {
            return Err("забагато можливих результатів (понад 4096): виберіть частину кубітів, outcomes(r, [0, 1])".into());
        }
        let sum: f64 = live.iter().map(|x| x.1).sum();
        // Результати вже різні, тож попарне злиття Value::maybe не потрібне
        Ok(Value::Maybe(live.into_iter().map(|(v, p)| (v, p / sum)).collect()))
    }

    /// Один результат вимірювання всього регістра; `u` є випадковим числом від 0 до 1.
    pub fn sample(&self, u: f64) -> i64 {
        let total: f64 = self.amp.iter().map(|a| norm(*a)).sum();
        let (mut left, mut last) = (u * total, 0);
        for (i, p) in self.amp.iter().map(|a| norm(*a)).enumerate().filter(|x| x.1 > TINY) {
            last = i;
            left -= p;
            if left < 0.0 {
                break;
            }
        }
        last as i64
    }

    /// Вимірює один кубіт: результат і регістр після вимірювання.
    pub fn observe(&self, q: &Value, u: f64) -> R<(i64, Reg)> {
        let q = self.qubit(q)?;
        let p = self.probs(&[q]);
        let one = if p[0] <= TINY { true } else { p[1] > TINY && u * (p[0] + p[1]) >= p[0] };
        let k = p[one as usize].sqrt();
        let keep = |i: usize| (i >> q & 1 == 1) == one;
        let amp = self.amp.iter().enumerate().map(|(i, a)| if keep(i) { (a.0 / k, a.1 / k) } else { (0.0, 0.0) });
        Ok((one as i64, Reg { n: self.n, amp: amp.collect() }))
    }

    /// Ентропія фон Неймана одного кубіта в бітах: 0 = незалежний, 1 = повністю заплутаний.
    pub fn entanglement(&self, q: &Value) -> R<f64> {
        let b = 1 << self.qubit(q)?;
        let (mut p, mut c) = ([0.0, 0.0], (0.0, 0.0));
        for i in (0..self.amp.len()).filter(|i| i & b == 0) {
            let (x, y) = (self.amp[i], self.amp[i | b]);
            p[0] += norm(x);
            p[1] += norm(y);
            c = add(c, mul((x.0, -x.1), y));
        }
        let d = ((p[0] - p[1]).powi(2) + 4.0 * norm(c)).sqrt();
        let h = |l: f64| if l > TINY { -l * l.log2() } else { 0.0 };
        Ok((h((1.0 + d) / 2.0) + h((1.0 - d) / 2.0)).max(0.0))
    }

    /// Оракул: міняє знак амплітуди станів, де `f` істинне.
    pub fn mark(&mut self, mut f: impl FnMut(i64) -> R<bool>) -> R<()> {
        for i in 0..self.amp.len() {
            if f(i as i64)? {
                self.amp[i] = (-self.amp[i].0, -self.amp[i].1);
            }
        }
        Ok(())
    }

    /// Переставляє стани: i переходить у f(i). Дозволено лише оборотні функції.
    pub fn permute(&mut self, mut f: impl FnMut(i64) -> R<Value>) -> R<()> {
        let mut from: Vec<Option<usize>> = vec![None; self.amp.len()];
        for i in 0..self.amp.len() {
            let to = match f(i as i64)? {
                Value::Int(k) if (0..self.amp.len() as i64).contains(&k) => k as usize,
                v => return Err(format!("permute(): стан {} переходить у {}, а треба int від 0 до {}", i, v, self.amp.len() - 1)),
            };
            if let Some(other) = from[to].replace(i) {
                return Err(format!("permute(): функція необоротна, стани {} і {} обидва переходять у {}", other, i, to));
            }
        }
        self.amp = from.into_iter().map(|i| i.map_or((0.0, 0.0), |i| self.amp[i])).collect();
        Ok(())
    }
}

/// Скільки потоків варте такого регістра (завжди степінь двійки).
fn threads(len: usize) -> usize {
    if len < 1 << 17 {
        return 1;
    }
    let n = std::thread::available_parallelism().map_or(1, |n| n.get()).min(8);
    1 << n.ilog2()
}
fn hadamard() -> [C; 4] {
    let h = (FRAC_1_SQRT_2, 0.0);
    [h, h, h, (-FRAC_1_SQRT_2, 0.0)]
}
fn distinct(qs: &[usize]) -> R<()> {
    if (1..qs.len()).any(|i| qs[..i].contains(&qs[i])) { Err("той самий кубіт указано двічі".into()) } else { Ok(()) }
}

/// Гейти: назва, скільки кубітів, чи є кут.
const GATES: &[(&str, usize, bool)] = &[
    ("h", 1, false), ("x", 1, false), ("y", 1, false), ("z", 1, false), ("s", 1, false), ("t", 1, false),
    ("rx", 1, true), ("ry", 1, true), ("rz", 1, true), ("phase", 1, true),
    ("cnot", 2, false), ("cz", 2, false), ("swap", 2, false), ("cphase", 2, true), ("toffoli", 3, false),
];

pub fn is_gate(n: &str) -> bool {
    n == "qft" || n == "iqft" || GATES.iter().any(|g| g.0 == n)
}

/// `гейт(регістр, кубіти..., кут)`: новий регістр. Без копіювання, якщо старий більше ніхто не тримає.
pub fn gate(name: &str, mut a: Vec<Value>) -> R<Value> {
    if !matches!(a.first(), Some(Value::Qubits(_))) {
        return Err(format!("{}(): перший аргумент має бути квантовим регістром, qubits(n)", name));
    }
    let Value::Qubits(mut reg) = a.remove(0) else { unreachable!() };
    if name == "qft" || name == "iqft" {
        let (first, k) = match a.as_slice() {
            [] => (0, reg.n),
            [f, Value::Int(k)] => {
                let f = reg.qubit(f)?;
                if *k < 1 || *k > (reg.n - f) as i64 {
                    return Err(format!("{}(регістр, перший, скільки): кубіти виходять за межі регістра", name));
                }
                (f, *k as usize)
            }
            _ => return Err(format!("{}(регістр) або {}(регістр, перший, скільки)", name, name)),
        };
        Arc::make_mut(&mut reg).qft(first, k, name == "iqft");
        return Ok(Value::Qubits(reg));
    }
    let Some(&(_, k, angle)) = GATES.iter().find(|g| g.0 == name) else { return Err(format!("гейта '{}' немає", name)) };
    if a.len() != k + angle as usize {
        let tail = if angle { ", кут" } else { "" };
        return Err(format!("{}(регістр, {}{}): не ті аргументи", name, vec!["кубіт"; k].join(", "), tail));
    }
    let q = a[..k].iter().map(|v| reg.qubit(v)).collect::<R<Vec<_>>>()?;
    distinct(&q)?;
    let t = if angle { a[k].num()? } else { 0.0 };
    if !t.is_finite() {
        return Err("кут має бути скінченним числом".into());
    }
    let (zero, one) = ((0.0, 0.0), (1.0, 0.0));
    let flip = [zero, one, one, zero];
    let (c, s) = ((t / 2.0).cos(), (t / 2.0).sin());
    let r = Arc::make_mut(&mut reg);
    match name {
        "h" => r.apply(0, q[0], hadamard()),
        "x" => r.apply(0, q[0], flip),
        "y" => r.apply(0, q[0], [zero, (0.0, -1.0), (0.0, 1.0), zero]),
        "z" => r.apply(0, q[0], [one, zero, zero, (-1.0, 0.0)]),
        "s" => r.apply(0, q[0], [one, zero, zero, (0.0, 1.0)]),
        "t" => r.turn(1 << q[0], PI / 4.0),
        "phase" => r.turn(1 << q[0], t),
        "rx" => r.apply(0, q[0], [(c, 0.0), (0.0, -s), (0.0, -s), (c, 0.0)]),
        "ry" => r.apply(0, q[0], [(c, 0.0), (-s, 0.0), (s, 0.0), (c, 0.0)]),
        "rz" => r.apply(0, q[0], [cis(-t / 2.0), zero, zero, cis(t / 2.0)]),
        "cnot" => r.apply(1 << q[0], q[1], flip),
        "toffoli" => r.apply(1 << q[0] | 1 << q[1], q[2], flip),
        "cz" => r.apply(1 << q[0], q[1], [one, zero, zero, (-1.0, 0.0)]),
        "cphase" => r.turn(1 << q[0] | 1 << q[1], t),
        _ => r.swap(q[0], q[1]),
    }
    Ok(Value::Qubits(reg))
}

impl fmt::Display for Reg {
    /// `0.707|00⟩ + 0.707|11⟩`: старший кубіт ліворуч, найбільше 16 доданків.
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let live: Vec<_> = self.amp.iter().enumerate().filter(|(_, a)| norm(**a) > TINY).collect();
        for (k, (i, a)) in live.iter().take(16).enumerate() {
            let tiny = |x: f64| x.abs() < 5e-4;
            let (re, im) = **a;
            let (neg, text) = match (tiny(re), tiny(im)) {
                (false, true) => (re < 0.0, format!("{:.3}", re.abs())),
                (true, false) => (im < 0.0, format!("{:.3}i", im.abs())),
                _ => (false, format!("({:.3}{:+.3}i)", re, im)),
            };
            let sign = match (k, neg) {
                (0, false) => "",
                (0, true) => "-",
                (_, false) => " + ",
                (_, true) => " - ",
            };
            write!(f, "{}{}|{:0w$b}⟩", sign, text, i, w = self.n)?;
        }
        if live.len() > 16 {
            write!(f, " + ... (ще {})", live.len() - 16)?;
        }
        Ok(())
    }
}
