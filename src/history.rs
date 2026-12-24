//! Recently copied texts. Kept in memory only, so that copied passwords never reach the disk.
use std::sync::{Mutex, MutexGuard, PoisonError};

const KEEP: usize = 30;
const MAX_LEN: usize = 1 << 20;

/// Newest first.
static ENTRIES: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn lock() -> MutexGuard<'static, Vec<String>> {
    ENTRIES.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn record(text: &str) {
    if text.trim().is_empty() || text.len() > MAX_LEN {
        return;
    }
    let mut v = lock();
    v.retain(|e| e != text);
    v.insert(0, text.to_string());
    v.truncate(KEEP);
}

pub fn entries() -> Vec<String> {
    lock().clone()
}

pub fn remove(text: &str) {
    lock().retain(|e| e != text);
}

pub fn clear() {
    lock().clear();
}
