# TRIA v0.6 — Багатовимірна мова програмування з першокласним квантуванням

Окрема мова з власним синтаксисом, REPL і швидким Rust-рушієм без зовнішніх залежностей.

> **Повна специфікація для розробників та AI-агентів:** [`LANGUAGE_SPEC.md`](LANGUAGE_SPEC.md) (формальна EBNF-граматика, типи, виміри `@dim`, квантована математика, суперпозиція, правила та типові помилки).

---

## Швидкий старт (Rust 1.88+)

```bash
cargo build --release
./target/release/tria run examples/07_dimensions_and_quant.tria
./target/release/tria repl
```

---

## Головні можливості мови (v0.6)

| Концепція | Синтаксис / API | Що дає |
|---|---|---|
| **Базова мова** | `let`, `fn`, `if/else`, `while`, `for i in range(a, b)` | Звична виразність + Unicode-ідентифікатори (`температура`, `місто`) |
| **Багатовимірні змінні (`@dim`)** | `x@time`, `x@ver`, `x@prev`, `x@history`, `x@dims`, `x@trust = 95` | Кожна змінна автоматично зберігає час (мс), версію, попереднє значення, історію (до 64 записів) і довільні користувацькі виміри |
| **Першокласне квантування (`TQ8`/`TQ4`)** | `quant8`, `quant4`, `dequant`, `len(q)`, `q[i]`, `qdot`, `qsum`, `qmean`, `qmin`, `qmax`, `a + b`, `q * k` | Стиснення векторів у 4× / 8× і прямі обчислення по стиснених блоках через цілочисельну редукцію без розпакування |
| **Суперпозиція (`maybe`)** | `?{ 18: 20, 20: 50, 24: 30 }`, `expect`, `entropy`, `chance`, `likely`, `collapse` | Арифметика та порівняння автоматично піднімаються на всі можливі стани; `if`/`while` вимагають явного рішення |
| **Реактивність** | `flow y = x * 2`, `on y { ... }` | Лінивий граф залежностей із перевіркою циклів та спостерігачі |
| **Синхронізація (опційно)** | `channel`, `sync ... via ...`, `listen`, `@from`, `@via` | CRDT-злиття стану через `udp`, `sound`, `light` (потрібен `TRIA_KEY`) |

---

## Приклад (`examples/07_dimensions_and_quant.tria`)

```tria
let temp = 18.5
temp@unit = "°C"
temp@geo = "Київ"
temp@trust = 98

temp = 19.2
temp = 20.0

print(temp, temp@prev, temp@ver, temp@unit, temp@trust)
print(temp@history)

let forecast = ?{ 18: 20, 20: 50, 24: 30 }
print("E[T] =", expect(forecast), "H =", entropy(forecast))

let a = quant8(linspace(0, 10, 1000))
let b = quant8(linspace(1, 2, 1000))
print("size:", size(a), "qdot:", qdot(a, b), "mean(2a+b):", qmean(a * 2 + b))
```

---

## Реальні бенчмарки (v0.5 → v0.6, `--release`, Linux, медіана 5 запусків)

| Тест | TRIA v0.5 | TRIA v0.6 | Прискорення |
|---|---:|---:|---:|
| `fib(24)` (150 049 викликів функцій) | 94.64 мс | **57.41 мс** | **1.65×** (−39.3%) |
| `for i in range(0, 100000)` (сума глобальної змінної + історія) | 51.01 мс | **35.46 мс** | **1.44×** (−30.5%) |
| `qdot(a, b)` (10 000 ел. × 1 000 ітерацій = 10M операцій) | *не було* | **12.22 мс** | ~818M квантованих ops/s |

За рахунок чого прискорено:
- Плоскі локальні фрейми `Vec<(String, Value)>` замість `HashMap` на кожен виклик і блок.
- Zero-allocation fast-path для `for i in range(a, b)` (без створення `Vec<Value>` на 100 000 елементів) і повторне використання scope у `while`/`for`.
- `Rc<(Vec<String>, Block)>` для визначень функцій та short-circuit у `fire()` без обробників `on`.
- Точна цілочисельна редукція у `qdot` та `qsum` і `O(1)` масштабування `q * k` (для `k >= 0`).

---

## Тести та якість

```bash
cargo clippy --all-targets -- -D warnings
cargo test
```

- **0 зовнішніх залежностей** у `Cargo.toml`.
- **0 попереджень** `cargo clippy --all-targets -- -D warnings`.
- **13/13** інтеграційних тестів (`tests/lang.rs`).
