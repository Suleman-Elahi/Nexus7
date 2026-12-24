//! Past notifications, kept in memory so that one missed on screen can still be read.
use std::sync::{
    Mutex, MutexGuard, PoisonError,
    atomic::{AtomicUsize, Ordering},
};

const KEEP: usize = 50;

#[derive(Clone)]
pub struct Notice {
    pub at: i64,
    pub text: String,
}

/// Newest first.
static ENTRIES: Mutex<Vec<Notice>> = Mutex::new(Vec::new());
static UNREAD: AtomicUsize = AtomicUsize::new(0);

fn lock() -> MutexGuard<'static, Vec<Notice>> {
    ENTRIES.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn record(text: &str) {
    let mut v = lock();
    v.insert(0, Notice { at: crate::util::now() as i64, text: text.to_string() });
    v.truncate(KEEP);
    UNREAD.store((UNREAD.load(Ordering::Relaxed) + 1).min(KEEP), Ordering::Relaxed);
}

pub fn entries() -> Vec<Notice> {
    lock().clone()
}

pub fn clear() {
    lock().clear();
    mark_read();
}

pub fn unread() -> usize {
    UNREAD.load(Ordering::Relaxed)
}

pub fn mark_read() {
    UNREAD.store(0, Ordering::Relaxed);
}
