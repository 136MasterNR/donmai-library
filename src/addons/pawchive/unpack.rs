//! Zip attachments. Only pictures and videos are ever taken out of one, told by their first bytes; everything else
//! in it is ignored. Nothing is written to disk under a name from the zip, and nothing from it is run.
use std::{fs::File, io::{self, Read, Seek, SeekFrom}, sync::Arc};
use crate::{browser, player};
use super::api;

/// The largest zip downloaded, and the largest video taken out of one.
const MAX_ZIP: u64 = 5_000_000_000;
/// The most pictures and videos taken from one zip.
const MAX_ENTRIES: usize = 2000;
/// How much is asked for at a time when only a zip's index is read, and the most such requests.
const BLOCK: u64 = 65_536;
const MAX_REQUESTS: u32 = 128;

/// Whether a path is a zip that can be looked into.
pub fn is_zip(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, e)| e.eq_ignore_ascii_case("zip") || e.eq_ignore_ascii_case("cbz"))
}

fn extension(name: &str) -> String { name.rsplit_once('.').map_or_else(String::new, |x| x.1.to_ascii_lowercase()) }

fn picture_name(name: &str) -> bool { matches!(extension(name).as_str(), "jpg" | "jpeg" | "png" | "gif" | "webp") }

/// Whether an entry's name is a picture's or a video's. Folders that macOS adds hold no real files.
fn media_name(name: &str) -> bool {
    !name.starts_with("__MACOSX/") && (picture_name(name) || player::is_video(name))
}

/// Whether the content is what the name says it is.
fn genuine(name: &str, head: &[u8]) -> bool {
    use image::ImageFormat::{Gif, Jpeg, Png, WebP};
    if player::is_video(name) { player::container(head).is_some() }
    else { matches!(image::guess_format(head), Ok(Jpeg | Png | Gif | WebP)) }
}

/// A file on the server, read a block at a time.
struct Remote { url: String, len: u64, at: u64, start: u64, block: Vec<u8>, requests: u32 }

impl Read for Remote {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.at >= self.len || out.is_empty() { return Ok(0); }
        if self.at < self.start || self.at >= self.start + self.block.len() as u64 {
            self.requests += 1;
            if self.requests > MAX_REQUESTS { return Err(io::Error::other("The zip's index is too large")); }
            self.start = self.at / BLOCK * BLOCK;
            self.block = api::range(&self.url, self.start, (self.start + BLOCK).min(self.len)).map_err(io::Error::other)?.0;
        }
        let from = (self.at - self.start) as usize;
        let mut have = self.block.get(from..).filter(|b| !b.is_empty()).ok_or_else(|| io::Error::other("The server sent too little"))?;
        let n = have.read(out)?;
        self.at += n as u64;
        Ok(n)
    }
}

impl Seek for Remote {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let at = match to {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::End(n) => self.len.checked_add_signed(n),
            SeekFrom::Current(n) => self.at.checked_add_signed(n),
        };
        self.at = at.ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        Ok(self.at)
    }
}

/// Whether the zip on the server names any picture or video, from its index alone. An error means it cannot be told.
pub fn has_media(url: &str) -> Result<bool, String> {
    let (_, len) = api::range(url, 0, 4)?;
    let remote = Remote { url: url.to_string(), len, at: 0, start: 0, block: vec![], requests: 0 };
    let zip = zip::ZipArchive::new(remote).map_err(|e| e.to_string())?;
    let found = zip.file_names().any(media_name);
    Ok(found)
}

struct Entry { index: usize, name: String }

/// A downloaded zip and the pictures and videos in it. The file is removed when this is dropped.
pub struct Archive { file: Arc<player::TempFile>, entries: Vec<Entry>, password: Option<String> }

/// A downloaded zip with pictures or videos behind a password. `open_files` counts those that need none.
#[derive(Clone)]
pub struct Locked { file: Arc<player::TempFile>, pub open_files: usize, pub wrong: bool }

pub enum Opened {
    /// The media, and how many could not be opened.
    Ready(Arc<Archive>, usize),
    Locked(Locked),
}

/// An entry, decrypted when it needs to be. The password is ignored by one that needs none.
fn entry<'a>(zip: &'a mut zip::ZipArchive<File>, index: usize, password: Option<&str>) -> zip::result::ZipResult<zip::read::ZipFile<'a, File>> {
    match password {
        Some(p) => zip.by_index_decrypt(index, p.as_bytes()),
        None => zip.by_index(index),
    }
}

fn open(file: &player::TempFile) -> Result<zip::ZipArchive<File>, String> {
    let file = File::open(file.path()).map_err(|e| e.to_string())?;
    zip::ZipArchive::new(file).map_err(|e| format!("The zip could not be read: {e}"))
}

/// Downloads a zip and lists its media.
pub fn fetch(url: &str, progress: &player::Progress) -> Result<Opened, String> {
    let temp = player::TempFile::new("zip");
    let mut to = File::create(temp.path()).map_err(|e| e.to_string())?;
    api::fetch_to(url, &mut to, MAX_ZIP, progress)?;
    drop(to);
    list(Arc::new(temp), None, false, progress)
}

/// Opens a locked zip with a password.
pub fn unlock(locked: Locked, password: &str, progress: &player::Progress) -> Result<Opened, String> {
    // The quick check of a password lets some wrong ones through, so one encrypted file is read to its end,
    // where its checksum is compared. The smallest is taken.
    let mut zip = open(&locked.file)?;
    let mut smallest: Option<(u64, usize)> = None;
    for index in 0..zip.len() {
        let size = match zip.by_index_raw(index) {
            Ok(f) if !f.is_dir() && media_name(f.name()) => f.size(),
            _ => continue,
        };
        if needs_password(&mut zip, index) && smallest.map_or(true, |s| size < s.0) { smallest = Some((size, index)); }
    }
    if let Some((_, index)) = smallest {
        let right = match entry(&mut zip, index, Some(password)) {
            Ok(f) => io::copy(&mut f.take(MAX_ZIP), &mut io::sink()).is_ok(),
            Err(zip::result::ZipError::InvalidPassword) => false,
            Err(e) => return Err(format!("The zip could not be opened: {e}")),
        };
        if !right { return Ok(Opened::Locked(Locked { wrong: true, ..locked })); }
    }
    list(locked.file, Some(password.to_string()), false, progress)
}

/// Opens a locked zip for the files that need no password.
pub fn without_password(locked: Locked, progress: &player::Progress) -> Result<Opened, String> {
    list(locked.file, None, true, progress)
}

fn needs_password(zip: &mut zip::ZipArchive<File>, index: usize) -> bool {
    use zip::result::ZipError;
    matches!(zip.by_index(index), Err(ZipError::UnsupportedArchive(why)) if why == ZipError::PASSWORD_REQUIRED)
}

/// The media of a downloaded zip, in name order. Unless `skip` is set, one that needs a password which was not
/// given makes the whole zip locked.
fn list(temp: Arc<player::TempFile>, password: Option<String>, skip: bool, progress: &player::Progress) -> Result<Opened, String> {
    let mut zip = open(&temp)?;
    let (mut entries, mut locked, mut secret) = (vec![], 0, false);
    for index in 0..zip.len() {
        if progress.cancelled() { return Err("Cancelled".into()); }
        if entries.len() >= MAX_ENTRIES { break; }
        let name = match zip.by_index_raw(index) {
            Ok(f) if !f.is_dir() && media_name(f.name()) => f.name().to_string(),
            _ => continue,
        };
        if password.is_none() && needs_password(&mut zip, index) {
            secret = true;
            locked += 1;
            continue;
        }
        // Another password and unknown compression fail here.
        let Ok(f) = entry(&mut zip, index, password.as_deref()) else { locked += 1; continue };
        let mut head = vec![];
        if f.take(16).read_to_end(&mut head).is_ok() && genuine(&name, &head) { entries.push(Entry { index, name }); }
    }
    entries.sort_by_cached_key(|e| natural(&e.name));
    if secret && !skip { return Ok(Opened::Locked(Locked { file: temp, open_files: entries.len(), wrong: false })); }
    Ok(Opened::Ready(Arc::new(Archive { file: temp, entries, password }), locked))
}

/// Sorts "2.png" before "10.png".
fn natural(name: &str) -> Vec<(String, u64)> {
    let (mut out, mut word, mut number) = (vec![], String::new(), None::<u64>);
    for c in name.chars() {
        match c.to_digit(10) {
            Some(d) => number = Some(number.unwrap_or(0).saturating_mul(10).saturating_add(d.into())),
            None => {
                if let Some(n) = number.take() { out.push((std::mem::take(&mut word), n)); }
                word.extend(c.to_lowercase());
            }
        }
    }
    out.push((word, number.unwrap_or(0)));
    out
}

impl Archive {
    pub fn len(&self) -> usize { self.entries.len() }

    pub fn name(&self, n: usize) -> &str { self.entries.get(n).map_or("", |e| &e.name) }

    pub fn is_video(&self, n: usize) -> bool { player::is_video(self.name(n)) }

    /// Copies one entry out, stopping at `limit` bytes whatever size the zip claims for it.
    fn copy(&self, n: usize, to: &mut impl io::Write, limit: u64) -> Result<(), String> {
        let index = self.entries.get(n).ok_or("No such file in the zip")?.index;
        let mut zip = open(&self.file)?;
        let f = entry(&mut zip, index, self.password.as_deref()).map_err(|e| e.to_string())?;
        if io::copy(&mut f.take(limit + 1), to).map_err(|e| e.to_string())? > limit { return Err("The file is too large".into()); }
        Ok(())
    }

    /// A picture's bytes.
    pub fn picture(&self, n: usize) -> Result<Vec<u8>, String> {
        let mut out = vec![];
        self.copy(n, &mut out, browser::MAX_FILE)?;
        Ok(out)
    }

    /// A video, put in a temporary file of our own naming for ffmpeg to play.
    pub fn video(&self, n: usize) -> Result<player::Media, String> {
        let ext = extension(self.name(n));
        if !player::is_video(self.name(n)) { return Err("Not a video".into()); }
        let temp = player::TempFile::new(&ext);
        let mut to = File::create(temp.path()).map_err(|e| e.to_string())?;
        self.copy(n, &mut to, MAX_ZIP)?;
        Ok(player::Media::temp(temp))
    }
}
