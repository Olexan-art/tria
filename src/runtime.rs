//! Виконавчий рушій TRIA v0.1:
//! 1. `run_fetch` — аналог відмовостійкого `reqwest` поверх реальних TCP/HTTP-сокетів + локальний кеш.
//! 2. `run_sync`  — аналог `sync` (дельта-синхронізація реальних файлів по SHA-256 чанках).
//! 3. `run_app_board` — просте реальне офлайн-приложение (CRDT-дошка оголошень/задач).

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::time::{Duration, Instant};

use crate::crypto3d::{ct_eq, hmac_sha256};
use crate::lang::TriaProgram;

/// Перевіряє реальний HMAC-SHA256 тіла відповіді за сталий час ключем із `TRIA_HMAC_KEY` (fail-closed).
fn verify_http_hmac(sig_header: Option<&str>, body: &str) -> bool {
    let Ok(key_str) = std::env::var("TRIA_HMAC_KEY") else {
        return false; // Без ключа перевірка за замовчуванням провалюється (fail-closed)
    };
    let Some(val) = sig_header else {
        return false;
    };
    let expected_bytes = hmac_sha256(key_str.as_bytes(), body.as_bytes());
    let expected_hex: String = expected_bytes.iter().map(|b| format!("{:02x}", b)).collect();
    let trimmed = val
        .trim()
        .strip_prefix("hmac:")
        .unwrap_or(val.trim())
        .to_ascii_lowercase();
    ct_eq(trimmed.as_bytes(), expected_hex.as_bytes())
}

/// Результат реального HTTP-запиту через TRIA Fetch (аналог reqwest).
#[derive(Debug)]
pub struct FetchOutcome {
    pub source_used: String,
    pub body: String,
    pub latency_us: u128,
    pub fallback_used: bool,
    pub rejected_sources: Vec<String>,
}

/// Реальний мінімальний HTTP/1.1 GET поверх `TcpStream` із жорстким таймаутом.
fn raw_http_get(addr: &str, path: &str, timeout_ms: u64) -> Result<(u16, Option<String>, String), String> {
    let sock: SocketAddr = addr
        .parse()
        .map_err(|_| format!("Некоректна адреса '{}'", addr))?;
    let timeout = Duration::from_millis(timeout_ms);
    let mut stream = TcpStream::connect_timeout(&sock, timeout)
        .map_err(|e| format!("connect error: {}", e))?;
    stream.set_read_timeout(Some(timeout)).ok();
    stream.set_write_timeout(Some(timeout)).ok();

    let req = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
        path, addr
    );
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("write error: {}", e))?;

    let mut resp = Vec::new();
    stream
        .read_to_end(&mut resp)
        .map_err(|e| format!("read error: {}", e))?;
    let text = String::from_utf8_lossy(&resp).to_string();

    let mut split = text.splitn(2, "\r\n\r\n");
    let headers = split.next().unwrap_or("");
    let body = split.next().unwrap_or("").to_string();

    let status_code = headers
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .unwrap_or(0);

    let sig_header = headers.lines().find_map(|l| {
        let lower = l.to_ascii_lowercase();
        if lower.starts_with("x-tria-sig:") {
            l.split_once(':').map(|(_, v)| v.trim().to_string())
        } else {
            None
        }
    });

    Ok((status_code, sig_header, body))
}

/// Виконання `mode fetch` (аналог reqwest із польовим вибором маршруту, HMAC-перевіркою й кешем).
pub fn run_fetch(prog: &TriaProgram, endpoints: &[String], cache_file: Option<&Path>) -> Result<FetchOutcome, String> {
    let started = Instant::now();
    let timeout_ms = prog.inv_u64("timeout_ms", 150);
    let require_sig = prog.inv_bool("require_sig", true);
    let path = prog
        .attractor
        .get("path")
        .map(|s| s.as_str())
        .unwrap_or("/status");

    let mut rejected = Vec::new();

    for (i, ep) in endpoints.iter().enumerate() {
        match raw_http_get(ep, path, timeout_ms) {
            Ok((200, sig_hdr, body)) => {
                if require_sig && !verify_http_hmac(sig_hdr.as_deref(), &body) {
                    rejected.push(format!("{} -> INVARIANT_REJECT (невалідний HMAC X-Tria-Sig)", ep));
                    continue;
                }
                if let Some(cf) = cache_file {
                    let _ = fs::write(cf, &body);
                }
                return Ok(FetchOutcome {
                    source_used: ep.clone(),
                    body,
                    latency_us: started.elapsed().as_micros(),
                    fallback_used: i > 0,
                    rejected_sources: rejected,
                });
            }
            Ok((code, _, _)) => {
                rejected.push(format!("{} -> HTTP {}", ep, code));
            }
            Err(e) => {
                rejected.push(format!("{} -> {}", ep, e));
            }
        }
    }

    // Якщо живі вузли недоступні, а Інваріант дозволяє кеш — віддаємо локальний кеш
    if prog.inv_bool("allow_cache", true) {
        if let Some(cf) = cache_file {
            if let Ok(cached) = fs::read_to_string(cf) {
                return Ok(FetchOutcome {
                    source_used: format!("local_cache:{}", cf.display()),
                    body: cached,
                    latency_us: started.elapsed().as_micros(),
                    fallback_used: true,
                    rejected_sources: rejected,
                });
            }
        }
    }

    Err(format!("Атрактор fetch не виконано: {:?}", rejected))
}

/// Результат реальної дельта-синхронізації каталогів (аналог mini-Syncthing).
#[derive(Debug)]
pub struct SyncOutcome {
    pub files_scanned: usize,
    pub files_updated: usize,
    pub chunks_total: usize,
    pub chunks_transferred: usize,
    pub bytes_transferred: usize,
    pub bytes_skipped: usize,
    pub blocked_by_invariants: usize,
    pub elapsed_us: u128,
}

/// Виконання `mode sync`: реальна дельта-синхронізація файлів по SHA-256 чанках.
pub fn run_sync(prog: &TriaProgram, src_dir: &Path, dst_dir: &Path) -> Result<SyncOutcome, String> {
    let started = Instant::now();
    let chunk_size = prog.inv_u64("chunk_bytes", 4096).max(256) as usize;
    let max_file_bytes = prog.inv_u64("max_file_bytes", 10 * 1024 * 1024) as usize;
    let forbid_ext: Vec<String> = prog
        .invariants
        .get("forbid_ext")
        .map(|s| s.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect())
        .unwrap_or_default();

    fs::create_dir_all(dst_dir).map_err(|e| format!("mkdir dst: {}", e))?;

    let mut files_scanned = 0usize;
    let mut files_updated = 0usize;
    let mut chunks_total = 0usize;
    let mut chunks_transferred = 0usize;
    let mut bytes_transferred = 0usize;
    let mut bytes_skipped = 0usize;
    let mut blocked_by_invariants = 0usize;

    let entries = fs::read_dir(src_dir).map_err(|e| format!("read_dir src: {}", e))?;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        files_scanned += 1;

        // Перевірка Інваріанту заборонених розширень
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            if forbid_ext.iter().any(|f| f == ext) {
                blocked_by_invariants += 1;
                continue;
            }
        }

        let src_bytes = fs::read(&path).map_err(|e| format!("read src: {}", e))?;
        if src_bytes.len() > max_file_bytes {
            blocked_by_invariants += 1;
            continue;
        }

        let dst_path = dst_dir.join(entry.file_name());
        let mut dst_bytes = fs::read(&dst_path).unwrap_or_default();

        let num_chunks = src_bytes.len().div_ceil(chunk_size).max(1);
        let mut file_dirty = !dst_path.exists() || dst_bytes.len() != src_bytes.len();
        if dst_bytes.len() < src_bytes.len() {
            dst_bytes.resize(src_bytes.len(), 0);
        }

        for i in 0..num_chunks {
            chunks_total += 1;
            let start = i * chunk_size;
            let end = (start + chunk_size).min(src_bytes.len());
            let s_chunk = &src_bytes[start..end];
            let d_chunk = if end <= dst_bytes.len() {
                &dst_bytes[start..end]
            } else {
                &[]
            };

            // Локально обидва чанки вже в пам'яті: пряме порівняння байтів — точне й без ризику колізій
            if d_chunk == s_chunk {
                bytes_skipped += s_chunk.len();
            } else {
                dst_bytes[start..end].copy_from_slice(s_chunk);
                chunks_transferred += 1;
                bytes_transferred += s_chunk.len();
                file_dirty = true;
            }
        }

        if file_dirty {
            dst_bytes.truncate(src_bytes.len());
            fs::write(&dst_path, &dst_bytes).map_err(|e| format!("write dst: {}", e))?;
            files_updated += 1;
        }
    }

    Ok(SyncOutcome {
        files_scanned,
        files_updated,
        chunks_total,
        chunks_transferred,
        bytes_transferred,
        bytes_skipped,
        blocked_by_invariants,
        elapsed_us: started.elapsed().as_micros(),
    })
}

/// Результат бенчмарку простого додатку `app_board` (офлайн CRDT-дошка задач/оголошень).
#[derive(Debug)]
pub struct AppBoardOutcome {
    pub ops_executed: usize,
    pub active_items: usize,
    pub rejected_by_invariants: usize,
    pub elapsed_us: u128,
}

#[derive(Clone)]
struct BoardItem {
    ts: u64,
    author: String,
    text: String,
}

/// Виконання `mode app_board`: N операцій додавання/злиття/фільтрації з Інваріантами (квота + non-empty).
pub fn run_app_board(prog: &TriaProgram, ops_count: usize) -> AppBoardOutcome {
    let started = Instant::now();
    let max_items = prog.inv_u64("max_items", 2048) as usize;
    let require_non_empty = prog.inv_bool("require_non_empty", true);

    let mut board: BTreeMap<String, BoardItem> = BTreeMap::new();
    let mut rejected = 0usize;

    for i in 0..ops_count {
        let key = format!("task_{}", i % 500);
        let author = if i % 2 == 0 { "phone" } else { "laptop" };
        let text = if i % 17 == 0 {
            String::new() // кожна 17-та подія порожня -> має відкидатися Інваріантом
        } else {
            format!("Повідомлення #{} від {}", i, author)
        };

        if require_non_empty && text.is_empty() {
            rejected += 1;
            continue;
        }
        if !board.contains_key(&key) && board.len() >= max_items {
            rejected += 1;
            continue;
        }

        let cand = BoardItem {
            ts: 1_767_280_000_000 + (i as u64 / 2),
            author: author.to_string(),
            text,
        };
        match board.get(&key) {
            Some(old) if (cand.ts, &cand.author, &cand.text) <= (old.ts, &old.author, &old.text) => {}
            _ => {
                board.insert(key, cand);
            }
        }
    }

    AppBoardOutcome {
        ops_executed: ops_count,
        active_items: board.len(),
        rejected_by_invariants: rejected,
        elapsed_us: started.elapsed().as_micros(),
    }
}
