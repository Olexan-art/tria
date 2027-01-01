# TRIA v0.2 — Мінімальна Нелінійна Мова з Вбудованим 3D-Крипто Зв'язком

> **Нелінійний граф вузлів + Автоматичний зв'язок між пристроями + Подвійна 3D-криптографія.**  
> Нуль зовнішніх залежностей, чистий Rust-рушій (`tria` / `tria.exe`).

## Що закладено у першій реальній ітерації мови (`v0.2`)

1. **Справжня нелінійна модель виконання (`src/parser.rs`, `src/ir.rs`, `src/engine.rs`):**
   - Програма `.tria` — це **граф вузлів і потоків (`->`)**, а не лінійний скрипт.
   - Порядок оголошення вузлів у файлі не має значення: вузол прокидається сам, щойно на його входи прийшли дані.
   - Польовий вибір без `if/else` (`route` + `select(w_latency=..., w_battery=...)`) автоматично відкидає непідписані маршрути й обирає шлях із найменшою енергією.
2. **Вбудований зв'язок між пристроями (`src/fabric.rs`):**
   - Нативні вузли `peer_emit()` та `peer_recv()` працюють поверх реальних **UDP-сокетів** (готові під підключення Wi-Fi Direct, BLE, PLC, QR).
3. **Подвійний захист (`src/crypto3d.rs`):**
   - **3D-прив'язка (Dimensional Lock):** кожен пакет прив'язаний одночасно до `Dim X` (простір + відправник), `Dim Y` (хеш вузла графу) та `Dim Z` (точна мілісекунда `written_ms` + часовий слот `slot_id`).
   - **Криптографія зверху:** унікальний ефемерний ключ на кожен пакет + Encrypt-then-MAC (`HMAC-SHA256` по всьому 88-байтному 3D-заголовку AAD + шифротекст) + байтове затирання ключів у RAM (`write_volatile` + `compiler_fence`).

## Приклади програм (`.tria`)
- [`examples/nonlinear_hello.tria`](examples/nonlinear_hello.tria) — нелінійне виконання (вузол `Out` оголошений першим, але виконується останнім).
- [`examples/resilient_route.tria`](examples/resilient_route.tria) — вибір маршруту через Інваріанти й Потенціали без `if/else`.
- [`examples/peer_mesh_alert.tria`](examples/peer_mesh_alert.tria) — реальний обмін між двома пристроями по UDP у 3D-криптоконверті `TR3D`.

## Запуск
```bash
cargo test
cargo run --bin tria -- check     examples/nonlinear_hello.tria
cargo run --bin tria -- run       examples/nonlinear_hello.tria
cargo run --bin tria -- run       examples/resilient_route.tria
cargo run --bin tria -- peer-demo examples/peer_mesh_alert.tria
```

Також у репозиторії збережено результати бенчмарків у [`BENCHMARKS.md`](BENCHMARKS.md).
