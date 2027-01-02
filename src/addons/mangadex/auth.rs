//! The signed-in MangaDex session, read from the localStorage of Firefox or a Chromium browser. Read only: the
//! refresh token is never used, nothing is written to the browser, and the token is never saved or logged.
//! Only the date of the last sign-in is kept.
use crate::{domains::{self, Site}};
use rusqlite::Connection;
use std::{path::{Path, PathBuf}, sync::Mutex, time::{SystemTime, UNIX_EPOCH}};
use super::api;

/// The choices of where the sign-in comes from; the setting is a position in this list.
pub const BROWSERS: [&str; 3] = ["Auto", "Firefox", "Chrome, Edge or Brave"];
const FIREFOX: usize = 1;
const CHROMIUM: usize = 2;

/// A sign-in is trusted for this long without reading the browser again.
const REMEMBER: u64 = 30 * 24 * 60 * 60;

fn now() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()) }

/// Whether the current domain passed the check recently enough.
pub fn remembered() -> bool {
    let config: serde_json::Value = std::fs::read(crate::config()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let last = &config["mangadex_sign_in"];
    last["domain"].as_str() == Some(domains::get(Site::Mangadex).as_str())
        && last["at"].as_u64().is_some_and(|at| now().checked_sub(at).is_some_and(|age| age < REMEMBER))
}

/// Keeps the date of a sign-in, never the token. Called from the UI thread, as other settings are saved there.
pub fn remember() -> std::io::Result<()> {
    crate::save_config(serde_json::json!({ "mangadex_sign_in": { "domain": domains::get(Site::Mangadex), "at": now() } }))
}

fn firefox_profiles() -> Vec<PathBuf> {
    let home = dirs::home_dir().unwrap_or_default();
    let roots = [dirs::config_dir().unwrap_or_default().join("Mozilla/Firefox/Profiles"), dirs::config_dir().unwrap_or_default().join("Firefox/Profiles"), home.join(".mozilla/firefox"),
        home.join("snap/firefox/common/.mozilla/firefox")];
    roots.iter().flat_map(|r| std::fs::read_dir(r).into_iter().flatten().flatten().map(|e| e.path())).collect()
}

/// Snappy's raw block format.
fn unsnappy(data: &[u8]) -> Option<Vec<u8>> {
    let mut at = 0;
    let (mut size, mut shift) = (0usize, 0);
    loop {
        let b = *data.get(at)?;
        at += 1;
        size |= usize::from(b & 0x7f) << shift;
        if b < 0x80 { break; }
        shift += 7;
        if shift > 28 { return None; }
    }
    if size > 1 << 22 { return None; }
    let mut out = Vec::with_capacity(size);
    let number = |at: &mut usize, n: usize| -> Option<usize> {
        let v = data.get(*at..*at + n)?.iter().rev().fold(0usize, |v, &b| v << 8 | usize::from(b));
        *at += n;
        Some(v)
    };
    while at < data.len() {
        let tag = data[at];
        at += 1;
        let (len, back) = match tag & 3 {
            0 => {
                let mut len = usize::from(tag >> 2) + 1;
                if len > 60 { len = number(&mut at, len - 60)? + 1; }
                out.extend_from_slice(data.get(at..at.checked_add(len)?)?);
                at += len;
                continue;
            }
            1 => (usize::from((tag >> 2) & 7) + 4, usize::from(tag >> 5) << 8 | number(&mut at, 1)?),
            2 => (usize::from(tag >> 2) + 1, number(&mut at, 2)?),
            _ => (usize::from(tag >> 2) + 1, number(&mut at, 4)?),
        };
        if back == 0 || back > out.len() || out.len() + len > size { return None; }
        for _ in 0..len { out.push(out[out.len() - back]); }
    }
    (out.len() == size).then_some(out)
}

/// The `Local Storage` database of every profile of the Chromium browsers.
fn chromium_stores() -> Vec<PathBuf> {
    // Windows keeps them under local data with a `User Data` folder; Linux and macOS under config.
    let local = dirs::data_local_dir().unwrap_or_default();
    let config = dirs::config_dir().unwrap_or_default();
    let mut roots: Vec<PathBuf> = ["Google/Chrome", "Microsoft/Edge", "BraveSoftware/Brave-Browser", "Chromium"]
        .iter().map(|b| local.join(b).join("User Data")).collect();
    roots.extend(["google-chrome", "microsoft-edge", "BraveSoftware/Brave-Browser", "chromium", "Google/Chrome", "Microsoft Edge"].iter().map(|b| config.join(b)));
    roots.iter().flat_map(|r| std::fs::read_dir(r).into_iter().flatten().flatten().map(|e| e.path().join("Local Storage/leveldb")))
        .filter(|db| db.join("CURRENT").is_file()).collect()
}

fn temp_dir() -> PathBuf { std::env::temp_dir().join(format!("donmai-md-{}", std::process::id())) }

/// The value of `key` for the site, from a Chromium profile's LevelDB.
fn read_chromium(db: &Path, domain: &str, key: &str) -> Option<String> {
    // A copy, as the browser locks the database and opening one writes to it. Removed at once.
    let dir = temp_dir();
    std::fs::create_dir_all(&dir).ok()?;
    let found = (|| {
        for file in std::fs::read_dir(db).ok()?.flatten() {
            let (path, name) = (file.path(), file.file_name());
            let name = name.to_string_lossy();
            let data = name == "CURRENT" || name.starts_with("MANIFEST-") || [".ldb", ".log", ".sst"].iter().any(|e| name.ends_with(e));
            if data { std::fs::copy(&path, dir.join(name.as_ref())).ok()?; }
        }
        let options = rusty_leveldb::Options { create_if_missing: false, ..Default::default() };
        let mut store = rusty_leveldb::DB::open(&dir, options).ok()?;
        // Chromium's key is "_<origin>", a zero, then the script's key after a byte naming its encoding.
        let value = store.get(format!("_https://{domain}\0\x01{key}").as_bytes())?;
        match value.split_first()? {
            (0, text) => Some(String::from_utf16_lossy(&text.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect::<Vec<_>>())),
            // Latin-1.
            (1, text) => Some(text.iter().map(|&b| char::from(b)).collect()),
            _ => None,
        }
    })();
    let _ = std::fs::remove_dir_all(dir);
    found
}

fn read(db: &Path, key: &str) -> Option<String> {
    // A copy, as the browser may hold the file. It holds the login, so it is removed at once.
    let dir = temp_dir();
    std::fs::create_dir_all(&dir).ok()?;
    let copy = dir.join("data.sqlite");
    let found = (|| {
        std::fs::copy(db, &copy).ok()?;
        let wal = db.with_file_name("data.sqlite-wal");
        if wal.is_file() { std::fs::copy(wal, dir.join("data.sqlite-wal")).ok()?; }
        let c = Connection::open(&copy).ok()?;
        let (value, conversion, compression): (Vec<u8>, i64, i64) = c.query_row(
            "SELECT CAST(value AS BLOB), conversion_type, compression_type FROM data WHERE key=?", [key],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).ok()?;
        let value = if compression == 1 { unsnappy(&value)? } else { value };
        if conversion == 1 { String::from_utf8(value).ok() } else {
            Some(String::from_utf16_lossy(&value.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect::<Vec<_>>()))
        }
    })();
    let _ = std::fs::remove_dir_all(dir);
    found
}

fn changed(db: &Path) -> Option<SystemTime> {
    let time = |p: PathBuf| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    // Chromium's database is a folder: its newest file counts.
    if db.is_dir() { return std::fs::read_dir(db).ok()?.flatten().filter_map(|f| time(f.path())).max(); }
    time(db.to_path_buf()).max(time(db.with_file_name("data.sqlite-wal")))
}

/// Looks for a token that passes the site's check. Asks the site, so not for the UI thread.
pub fn sign_in(browser: usize) -> Result<(), String> {
    // Digests of tokens the site has turned down, so that an expired one is not asked about again.
    static REJECTED: Mutex<Vec<[u8; 16]>> = Mutex::new(Vec::new());
    let domain = domains::get(Site::Mangadex);
    if domain.is_empty() { return Err(domains::NOT_FOUND.into()); }
    let key = format!("oidc.user:https://auth.{domain}/realms/mangadex:mangadex-frontend-stable");
    let mut files: Vec<PathBuf> = vec![];
    if browser != CHROMIUM { files.extend(firefox_profiles().into_iter().map(|p| p.join(format!("storage/default/https+++{domain}/ls/data.sqlite"))).filter(|db| db.is_file())); }
    if browser != FIREFOX { files.extend(chromium_stores()); }
    files.sort_by_key(|db| std::cmp::Reverse(changed(db)));
    let (mut found, mut failed) = (false, None);
    for db in files {
        // A copy taken while the browser is writing may not open, so a few are tried.
        let token = (0..3).find_map(|n| {
            if n > 0 { std::thread::sleep(std::time::Duration::from_millis(300)); }
            let value = if db.is_dir() { read_chromium(&db, &domain, &key) } else { read(&db, &key) }?;
            serde_json::from_str::<serde_json::Value>(&value).ok()?["access_token"].as_str().map(String::from)
        });
        let Some(token) = token else { continue };
        found = true;
        let digest = md5::compute(&token).0;
        if REJECTED.lock().is_ok_and(|r| r.contains(&digest)) { continue; }
        // One profile's failure must not keep the others from being tried.
        match api::check_token(&token) {
            Ok(true) => return Ok(()),
            Ok(false) => if let Ok(mut r) = REJECTED.lock() { r.push(digest); },
            Err(e) if e.contains("status code 401") => if let Ok(mut r) = REJECTED.lock() { r.push(digest); },
            Err(e) => failed = Some(e),
        }
    }
    if let Some(e) = failed { return Err(format!("Could not check the sign-in: {e}")); }
    let name = match browser { FIREFOX => "Firefox", CHROMIUM => "Chrome, Edge or Brave", _ => "your browser" };
    Err(if found { format!("The sign-in has expired. Open or reload MangaDex in {name}.") } else { format!("No MangaDex sign-in was found in {name}.") })
}

#[cfg(test)]
mod tests {
    #[test]
    fn snappy_literal_and_copy() {
        // "abababab": two literal bytes, then a copy of six from two back.
        assert_eq!(super::unsnappy(&[8, 4, b'a', b'b', 9, 2]).as_deref(), Some(&b"abababab"[..]));
    }
}
