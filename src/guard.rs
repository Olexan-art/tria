//! Межі для програми: скільки пам'яті й часу вона може взяти. Без меж усе працює як завжди.
use std::alloc::{GlobalAlloc, Layout, System};
use std::io::Write;
use std::sync::atomic::{AtomicIsize, Ordering::Relaxed};
use std::time::Duration;

/// Код завершення, коли програма вийшла за межі.
const OVER: i32 = 3;
/// 0 = без обмеження.
static LIMIT: AtomicIsize = AtomicIsize::new(0);
static USED: AtomicIsize = AtomicIsize::new(0);

pub struct Meter;

fn count(more: isize) {
    let max = LIMIT.load(Relaxed);
    if max > 0 && USED.fetch_add(more, Relaxed) + more > max && more > 0 {
        // Сам вихід теж потребує пам'яті, тому межа знімається
        LIMIT.store(0, Relaxed);
        stop("програма вичерпала ліміт пам'яті\n");
    }
}

fn stop(why: &str) -> ! {
    let _ = std::io::stderr().write_all(why.as_bytes());
    std::process::exit(OVER)
}

// SAFETY: усі запити без змін передаються системному розподільнику; тут лише лічильник.
unsafe impl GlobalAlloc for Meter {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        count(l.size() as isize);
        unsafe { System.alloc(l) }
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        count(l.size() as isize);
        unsafe { System.alloc_zeroed(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        count(-(l.size() as isize));
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        count(n as isize - l.size() as isize);
        unsafe { System.realloc(p, l, n) }
    }
}

pub fn limit_memory(mb: usize) {
    LIMIT.store(mb.saturating_mul(1 << 20).min(isize::MAX as usize) as isize, Relaxed);
}

/// Окремий потік зупиняє програму, що б вона не робила.
pub fn limit_time(secs: u64) {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(secs));
        stop("програма вичерпала ліміт часу\n")
    });
}
