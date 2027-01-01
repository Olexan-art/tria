# TRIA — Field-Law Programming Language (`tria` v0.1)

Окремий репозиторій мови **TRIA** (Парадигма Польових Законів: **Атрактор + Інваріанти + Потенціали**).  
Нуль зовнішніх залежностей, розмір релізного бінарника — **370 КБ**.

## Що всередині
- `src/` — самостійний рушій `tria` на Rust (`lang.rs`, `runtime.rs`, `sha256.rs`, `bin/tria.rs`).
- `examples/`:
  - [`resilient_fetch.tria`](examples/resilient_fetch.tria) — аналог відмовостійкого `reqwest` (16 рядків).
  - [`fast_sync.tria`](examples/fast_sync.tria) — аналог дельта-синхронізації `sync` (17 рядків).
  - [`quick_app_board.tria`](examples/quick_app_board.tria) — просте офлайн-приложение CRDT Board (16 рядків).
- [`BENCHMARKS.md`](BENCHMARKS.md) — реальні бенчмарки `TRIA` vs `Python 3` vs `Node.js 22` та чесний інженерний висновок.

## Запуск
```bash
cargo test
cargo build --release
python3 bench/run_benchmarks.py
```
