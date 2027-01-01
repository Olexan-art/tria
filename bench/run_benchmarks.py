#!/usr/bin/env python3
"""
Реальні бенчмарки TRIA (--release) vs Python 3 vs Node.js 22:
  1. Resilient Fetch (аналог reqwest): 200 реальних HTTP-запитів із фейковим непідписаним сервером + живою реплікою.
  2. Delta File Sync (аналог mini-Syncthing): 50 файлів (~2 МБ), 10 змінених чанків + 2 заборонені .tmp файли.
  3. Simple Offline App (CRDT Board): 100 000 операцій + холодний старт процесу.
"""
import hashlib
import hmac
import http.server
import os
import shutil
import socketserver
import subprocess
import threading
import time
import urllib.request

ROOT = "/home/antigravity/DEV/tria"
TRIA_BIN = os.path.join(ROOT, "target", "release", "tria")
TMP = os.path.join(ROOT, "bench", "tmp_data")
BENCH_HMAC_KEY = b"tria-http-verify-key-v1"


class RogueHandler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "text/plain")
        # Підроблений заголовок X-Tria-Sig — перевіряємо, що TRIA звіряє реальний HMAC, а не наявність заголовка!
        self.send_header("X-Tria-Sig", "hmac:deadbeef000000000000000000000000")
        self.end_headers()
        self.wfile.write(b"FAKE_UNSIGNED_DATA")

    def log_message(self, *args):
        pass


class SignedHandler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        body = b"KYIV_BULLETIN: SHELTER_OK_WATER_400L"
        sig = hmac.new(BENCH_HMAC_KEY, body, hashlib.sha256).hexdigest()
        self.send_response(200)
        self.send_header("Content-Type", "text/plain")
        self.send_header("X-Tria-Sig", f"hmac:{sig}")
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


class ThreadedServer(socketserver.ThreadingMixIn, http.server.HTTPServer):
    allow_reuse_address = True
    daemon_threads = True


def run_cmd_timed(cmd, extra_env=None):
    env = os.environ.copy()
    if extra_env:
        env.update(extra_env)
    t0 = time.perf_counter()
    proc = subprocess.run(cmd, capture_output=True, text=True, check=True, env=env)
    dt_ms = (time.perf_counter() - t0) * 1000.0
    return dt_ms, proc.stdout.strip()


def bench_fetch():
    print("=== BENCHMARK 1: RESILIENT FETCH (Аналог reqwest · 200 реальних HTTP запитів) ===")
    srv_rogue = ThreadedServer(("127.0.0.1", 18091), RogueHandler)
    srv_good = ThreadedServer(("127.0.0.1", 18092), SignedHandler)
    threading.Thread(target=srv_rogue.serve_forever, daemon=True).start()
    threading.Thread(target=srv_good.serve_forever, daemon=True).start()
    time.sleep(0.1)

    eps = "127.0.0.1:18091,127.0.0.1:18092"
    cache_tria = os.path.join(TMP, "cache_tria.txt")
    cache_node = os.path.join(TMP, "cache_node.txt")
    cache_py = os.path.join(TMP, "cache_py.txt")

    tria_ms, tria_out = run_cmd_timed(
        [TRIA_BIN, "run", os.path.join(ROOT, "examples/resilient_fetch.tria"), eps, cache_tria, "200"],
        extra_env={"TRIA_HMAC_KEY": BENCH_HMAC_KEY.decode("utf-8")},
    )
    node_ms, node_out = run_cmd_timed([
        "node", os.path.join(ROOT, "bench/baseline_node.mjs"), "fetch", eps, cache_node, "200"
    ])

    # Python baseline
    t0 = time.perf_counter()
    py_ok = 0
    for _ in range(200):
        for ep in eps.split(","):
            try:
                with urllib.request.urlopen(f"http://{ep}/bulletin", timeout=0.15) as r:
                    if r.status == 200 and r.headers.get("X-Tria-Sig"):
                        body = r.read()
                        with open(cache_py, "wb") as f:
                            f.write(body)
                        py_ok += 1
                        break
            except Exception:
                pass
    py_ms = (time.perf_counter() - t0) * 1000.0

    srv_rogue.shutdown()
    srv_good.shutdown()

    print(f"  TRIA (--release) : {tria_ms:7.2f} ms (включно зі стартом) | {tria_out}")
    print(f"  Node.js 22       : {node_ms:7.2f} ms (включно зі стартом) | {node_out}")
    print(f"  Python 3 urllib  : {py_ms:7.2f} ms (in-process)           | ok={py_ok}/200\n")


def bench_sync():
    print("=== BENCHMARK 2: DELTA FILE SYNC (Аналог sync · 50 файлів ~2 МБ, 10 змінених чанків) ===")
    src = os.path.join(TMP, "sync_src")
    dst_tria = os.path.join(TMP, "sync_dst_tria")
    dst_py = os.path.join(TMP, "sync_dst_py")
    for d in (src, dst_tria, dst_py):
        if os.path.exists(d):
            shutil.rmtree(d)
        os.makedirs(d)

    # Генеруємо 50 файлів по 40 КБ (~2 МБ) + 2 заборонені .tmp файли
    for i in range(50):
        data = os.urandom(40 * 1024)
        with open(os.path.join(src, f"file_{i:02d}.dat"), "wb") as f:
            f.write(data)
        # Копіюємо в dst, але в 10 файлах змінюємо 1 чанк (4 КБ)
        dst_data = bytearray(data)
        if i < 10:
            dst_data[8192:8250] = b"X" * 58
        with open(os.path.join(dst_tria, f"file_{i:02d}.dat"), "wb") as f:
            f.write(dst_data)
        with open(os.path.join(dst_py, f"file_{i:02d}.dat"), "wb") as f:
            f.write(dst_data)

    for j in range(2):
        with open(os.path.join(src, f"junk_{j}.tmp"), "wb") as f:
            f.write(b"FORBIDDEN_TEMP")

    tria_ms, tria_out = run_cmd_timed([
        TRIA_BIN, "run", os.path.join(ROOT, "examples/fast_sync.tria"), src, dst_tria
    ])

    # Python baseline (SHA-256 chunk delta)
    t0 = time.perf_counter()
    py_tx = 0
    py_skip = 0
    for fn in os.listdir(src):
        if fn.endswith((".tmp", ".bak")):
            continue
        sp = os.path.join(src, fn)
        dp = os.path.join(dst_py, fn)
        sb = open(sp, "rb").read()
        db = bytearray(open(dp, "rb").read()) if os.path.exists(dp) else bytearray(len(sb))
        dirty = False
        for off in range(0, len(sb), 4096):
            sc = sb[off:off + 4096]
            dc = db[off:off + 4096]
            if hashlib.sha256(sc).digest() == hashlib.sha256(dc).digest():
                py_skip += len(sc)
            else:
                db[off:off + 4096] = sc
                py_tx += len(sc)
                dirty = True
        if dirty:
            open(dp, "wb").write(db)
    py_ms = (time.perf_counter() - t0) * 1000.0

    print(f"  TRIA (--release) : {tria_ms:7.2f} ms (включно зі стартом) | {tria_out}")
    print(f"  Python 3 hashlib : {py_ms:7.2f} ms (in-process)           | bytes_tx={py_tx} bytes_skipped={py_skip}\n")


def bench_app_board():
    print("=== BENCHMARK 3: ПРОСТЕ ПРИЛОЖЕННЯ (CRDT Board · 100 000 операцій) ===")
    tria_ms, tria_out = run_cmd_timed([
        TRIA_BIN, "run", os.path.join(ROOT, "examples/quick_app_board.tria"), "100000"
    ])
    node_ms, node_out = run_cmd_timed([
        "node", os.path.join(ROOT, "bench/baseline_node.mjs"), "app_board", "100000"
    ])

    t0 = time.perf_counter()
    board = {}
    rejected = 0
    for i in range(100000):
        key = f"task_{i % 500}"
        author = "phone" if i % 2 == 0 else "laptop"
        text = "" if i % 17 == 0 else f"Повідомлення #{i} від {author}"
        if not text:
            rejected += 1
            continue
        if key not in board and len(board) >= 2048:
            rejected += 1
            continue
        ts = 1767280000000 + (i // 2)
        old = board.get(key)
        if old is None or (ts, author, text) > old:
            board[key] = (ts, author, text)
    py_ms = (time.perf_counter() - t0) * 1000.0

    print(f"  TRIA (--release) : {tria_ms:7.2f} ms (включно зі стартом) | {tria_out}")
    print(f"  Node.js 22       : {node_ms:7.2f} ms (включно зі стартом) | {node_out}")
    print(f"  Python 3         : {py_ms:7.2f} ms (in-process)           | active={len(board)} rejected={rejected}\n")


if __name__ == "__main__":
    os.makedirs(TMP, exist_ok=True)
    bench_fetch()
    bench_sync()
    bench_app_board()
