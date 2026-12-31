//! Tag lookups kept between runs, so suggestions and tag checks answer at once the second time.
//! One small file in the cache folder; an entry is used for a week, then asked for again.
use serde_json::Value;
use std::{collections::HashMap, path::PathBuf, sync::{Mutex, OnceLock}, time::{SystemTime, UNIX_EPOCH}};

const FRESH_SECS: u64 = 7 * 24 * 3600;
const MAX_ENTRIES: usize = 20_000;
/// The file is rewritten at most this often while lookups come in, and once more on exit.
const SAVE_EVERY: u64 = 20;

struct Store { map: HashMap<String, (u64, Value)>, dirty: bool, saved: u64 }

fn path() -> PathBuf { dirs::cache_dir().or_else(dirs::config_dir).unwrap_or_default().join("donmai-library-tags.json") }

fn now() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()) }

fn store() -> &'static Mutex<Store> {
    static STORE: OnceLock<Mutex<Store>> = OnceLock::new();
    STORE.get_or_init(|| {
        let map = std::fs::read(path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Mutex::new(Store { map, dirty: false, saved: now() })
    })
}

fn write(s: &mut Store) {
    if let Ok(bytes) = serde_json::to_vec(&s.map) {
        // Renamed into place, so a crash never leaves half a file.
        let tmp = path().with_extension("tmp");
        let _ = std::fs::write(&tmp, bytes).and_then(|_| std::fs::rename(&tmp, path()));
    }
    (s.dirty, s.saved) = (false, now());
}

/// What was remembered for this lookup, if it is still fresh. A remembered "no such tag" comes back as
/// Some(Null), which is different from never having been asked.
pub fn get(kind: &str, key: &str) -> Option<Value> {
    let s = store().lock().ok()?;
    let (at, value) = s.map.get(&format!("{kind}:{key}"))?;
    if now().saturating_sub(*at) > FRESH_SECS { return None; }
    Some(value.clone())
}

/// Remembers an answer. Failed lookups are not answers, so they are never put here.
pub fn put(kind: &str, key: &str, value: Value) {
    let Ok(mut s) = store().lock() else { return };
    s.map.insert(format!("{kind}:{key}"), (now(), value));
    s.dirty = true;
    if s.map.len() > MAX_ENTRIES {
        // The oldest tenth goes.
        let mut ages: Vec<u64> = s.map.values().map(|e| e.0).collect();
        ages.sort_unstable();
        let cut = ages[MAX_ENTRIES / 10];
        s.map.retain(|_, e| e.0 > cut);
    }
    if now().saturating_sub(s.saved) >= SAVE_EVERY { write(&mut s); }
}

/// Writes what has not been written yet; called when the window closes.
pub fn flush() {
    if let Ok(mut s) = store().lock() { if s.dirty { write(&mut s); } }
}
