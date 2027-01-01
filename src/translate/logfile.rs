//! The translator's log, which the app and the helper's stderr both add to.
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

/// Past this size the log is set aside, replacing the one set aside before.
const LARGEST: u64 = 2_000_000;

pub fn path() -> PathBuf { dirs::config_dir().unwrap_or_default().join("donmai-translator.log") }

pub fn open() -> std::io::Result<File> { OpenOptions::new().create(true).append(true).open(path()) }

pub fn rotate() {
    if std::fs::metadata(path()).is_ok_and(|m| m.len() > LARGEST) {
        let _ = std::fs::rename(path(), path().with_extension("old.log"));
    }
}

/// One line, stamped with the time of day in UTC and the seconds since 1970.
pub fn log(text: impl AsRef<str>) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let line = format!("{now} {:02}:{:02}:{:02}Z app: {}\n", now / 3600 % 24, now / 60 % 60, now % 60, text.as_ref());
    // A log that cannot be written must not stop the translator.
    if let Ok(mut file) = open() { let _ = file.write_all(line.as_bytes()); }
}
