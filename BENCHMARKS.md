# Реальні бенчмарки `TRIA` v0.3 (`--release`) vs Python 3 vs Node.js 22

Нижче наведено **чесні виміри на обох платформах** — Linux (RAM-кешована ФС у VM) та реальний Windows (NTFS + Windows Defender I/O).

---

## 1. Результати на Linux VM (RAM-кешована ФС)

| Бенчмарк | `TRIA` v0.3 (`--release`) | `Python 3` (in-process) | `Node.js 22` (зі стартом) |
|---|---|---|---|
| **1. Resilient Fetch** (200 HTTP-запитів + реальний HMAC через `TRIA_HMAC_KEY`) | **~304 ms** | ~313 ms | ~374 ms |
| **2. Delta File Sync** (50 файлів ~2 МБ, 10 змінених чанків, `s_chunk == d_chunk`) | **~5–6 ms** | ~21 ms | — |
| **3. Просте приложение** (CRDT Board · 100 000 операцій) | **~49 ms** | ~118 ms | ~148 ms |

## 2. Незалежна перевірка на реальному Windows (NTFS + Defender)
У 5–6 прогонах `bench/run_benchmarks.py` на Windows:
- **Benchmark 2 (`Delta File Sync`):** медіана **725 ms** для `TRIA` (зі стартом процесу) vs **373 ms** для `Python` (in-process).
- Всередині `run_sync` на Windows:
  - `SHA-256`: **381.06 ms**
  - `fast_hash64`: **361.85 ms** (~5% виграш)
  - Пряме порівняння байтів (`s_chunk == d_chunk`): **362.89 ms**

### Головний інженерний висновок:
1. На Windows у локальному `sync` **95% часу займає дисковий I/O + сканування Defender + спавн процесу**, а не CPU-хеш. Тому в `v0.3` локальний `run_sync` переведено на точне **`s_chunk == d_chunk`** (нуль ризику колізій), а `fast_hash64` залишено в `src/fast_math.rs` для майбутнього **мережевого sync** (де передаються короткі хеші замість 4 КБ чанків).
2. Щоб прибрати накладні витрати старту процесу на Windows, у `v0.3` додано режим **фонового демона `tria daemon`**.
