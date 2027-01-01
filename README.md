# TRIA v0.4 — Мінімальна Нелінійна Мова з Квантуванням та 3D-Крипто Зв'язком

> **Нелінійний граф вузлів + Квантування даних і Потенціалів (Q8/Q4/3B) + Автоматичний 3D-крипто зв'язок між пристроями.**  
> Нуль зовнішніх залежностей, чистий Rust-рушій (`tria` / `tria.exe`), 0 попереджень `clippy`.

## Що закладено у `TRIA v0.4`

1. **Справжня нелінійна модель виконання (`src/parser.rs`, `src/ir.rs`, `src/engine.rs`):**
   - Програма `.tria` — це ациклічний **граф вузлів і потоків (`->`)** (перевірка циклів алгоритмом Кана під час `check`, явний звіт `unexecuted_nodes` без тихого успіху).
   - Реальна криптографічна перевірка маршрутів `sig="..."` через `TRIA_TRUST_KEY` (булеве `signed=true` заборонено, порівняння за сталий час `ct_eq`).
2. **Квантування даних і Потенціалів (`src/quant.rs`):**
   - `quant8()` (`TQ8`, 4x стиснення) та `quant4()` (`TQ4`, 8x стиснення, 2 значення в 1 байті) із захистом від `NaN`/`Inf`, `f32`-переповнення `span`, непарних довжин і квотами до виділення пам'яті.
   - `qselect(...)` — 3-байтовий квантований профіль маршруту (`[u8; 3]`, у 8 разів компактніший для LoRa/FM/QR) і 100% детермінована цілочисельна енергія без переповнень і `float`.
3. **Вбудований зв'язок між пристроями (`src/fabric.rs`) + Подвійна 3D-криптографія (`src/crypto3d.rs`):**
   - `peer_emit()` / `peer_recv()` поверх реальних UDP-сокетів із обмеженим **анти-дублікат кешем** у межах часового слота + режим фонового демона `tria daemon`.
   - 3D-конверт `TR3D` (`Dim X: space+sender`, `Dim Y: node`, `Dim Z: ms-slot`) + Encrypt-then-MAC (`HMAC-SHA256` по 88B AAD) + `write_volatile` zeroize ключів.

## Приклади програм (`.tria`)
- [`examples/nonlinear_hello.tria`](examples/nonlinear_hello.tria) — нелінійне виконання.
- [`examples/resilient_route.tria`](examples/resilient_route.tria) — крипто-підписаний вибір маршруту без `if/else`.
- [`examples/quant_telemetry.tria`](examples/quant_telemetry.tria) — квантування телеметрії `quant4()` + квантовані потенціали `qselect()`.
- [`examples/peer_mesh_alert.tria`](examples/peer_mesh_alert.tria) — живий UDP-обмін у 3D-криптоконверті `TR3D`.

## Запуск
```bash
cargo clippy --all-targets -- -D warnings
cargo test
TRIA_TRUST_KEY=demo-trust-key cargo run --bin tria -- run examples/quant_telemetry.tria
TRIA_TRUST_KEY=demo-trust-key cargo run --bin tria -- run examples/resilient_route.tria
cargo run --bin tria -- peer-demo examples/peer_mesh_alert.tria
```

Чесні бенчмарки на Linux (RAM-кеш) та Windows (NTFS + Defender) — у [`BENCHMARKS.md`](BENCHMARKS.md).
