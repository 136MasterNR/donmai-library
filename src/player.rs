//! Playback for videos (decoded by ffmpeg) and Pixiv ugoira (a zip of still frames with a
//! delay for each), with minimal controls: play/pause (Space, or the media key while the video is in a viewer and the app has the focus), a
//! seek bar and mute (M).
//! Everything loops. Playback starts muted, and hovering over a tile plays it silently.
use super::*;
use std::{io::{BufRead, BufReader, Read, Write}, ops::Range, path::{Path, PathBuf}, process::{Child, ChildStdout, Command, Stdio}, sync::{mpsc, Arc}, time::{Duration, Instant, SystemTime}};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

const RATE: u32 = 48_000;
/// Stereo samples in one second.
const PER_SECOND: f64 = (RATE * 2) as f64;
const NO_FFMPEG: &str = "Video playback needs ffmpeg: put it beside this app or on PATH";
const TEMP_PREFIX: &str = "donmai-video-";

/// Kept from one video to the next, but only until the app closes.
static MUTED_ALL: AtomicBool = AtomicBool::new(true);
/// How long the pointer rests on a tile before it plays, so sweeping across starts nothing.
const HOVER_DELAY: Duration = Duration::from_millis(300);

/// Online media already downloaded, kept for one search. A new search swaps in an empty one, so
/// that a download still running for the old search is not kept. Dropping it deletes the files.
pub type Cache = Arc<std::sync::Mutex<std::collections::HashMap<String, Arc<Media>>>>;

pub fn cached(cache: &Cache, key: &str) -> Option<Arc<Media>> { cache.lock().ok()?.get(key).cloned() }

/// What is kept under `key`, else what `fetch` brings, which is then kept. Failures are not.
pub fn keep(cache: &Cache, key: String, fetch: impl FnOnce() -> Result<Media, String>) -> Result<Arc<Media>, String> {
    if let Some(m) = cached(cache, &key) { return Ok(m); }
    let media = Arc::new(fetch()?);
    if let Ok(mut c) = cache.lock() { c.insert(key, media.clone()); }
    Ok(media)
}

/// Online picture files already downloaded, kept for one search, by address. Like `Cache`, a new search
/// swaps in an empty one.
#[cfg(any(addon_pixiv, addon_nhentai, addon_pawchive, addon_mangadex))]
pub type Files = Arc<std::sync::Mutex<std::collections::HashMap<String, Arc<[u8]>>>>;

/// The file kept under `key`, else what `fetch` brings. Only pictures are kept, so that a failure or an
/// error page is asked for again.
#[cfg(any(addon_pixiv, addon_nhentai, addon_pawchive, addon_mangadex))]
pub fn file(files: &Files, key: &str, fetch: impl FnOnce() -> Result<Vec<u8>, String>) -> Result<Arc<[u8]>, String> {
    if let Some(bytes) = files.lock().ok().and_then(|f| f.get(key).cloned()) { return Ok(bytes); }
    let bytes: Arc<[u8]> = fetch()?.into();
    if image::guess_format(&bytes).is_ok() {
        if let Ok(mut f) = files.lock() { f.insert(key.to_string(), bytes.clone()); }
    }
    Ok(bytes)
}

/// How far a download has got. Shared between the thread doing it and the screen.
#[derive(Default)]
pub struct Progress { done: AtomicU64, total: AtomicU64, cancel: AtomicBool }

impl Progress {
    /// Stops the download at its next chunk.
    pub fn cancel(&self) { self.cancel.store(true, Ordering::Relaxed); }

    pub fn cancelled(&self) -> bool { self.cancel.load(Ordering::Relaxed) }

    /// Shows how far another download has got, for something that is waiting on it.
    pub fn follow(&self, other: &Progress) {
        self.done.store(other.done.load(Ordering::Relaxed), Ordering::Relaxed);
        self.total.store(other.total.load(Ordering::Relaxed), Ordering::Relaxed);
    }

    /// Shows progress counted in something other than the bytes of one file, such as pages.
    #[cfg(any(addon_nhentai, addon_pawchive, addon_mangadex))]
    pub fn set(&self, done: u64, total: u64) {
        self.done.store(done, Ordering::Relaxed);
        self.total.store(total, Ordering::Relaxed);
    }

    /// Marks something already here as fully downloaded.
    pub fn complete(&self) {
        self.done.store(1, Ordering::Relaxed);
        self.total.store(1, Ordering::Relaxed);
    }

    /// From 0 to 1, when the size is known.
    pub fn fraction(&self) -> Option<f32> {
        let total = self.total.load(Ordering::Relaxed);
        (total > 0).then(|| (self.done.load(Ordering::Relaxed) as f64 / total as f64).min(1.0) as f32)
    }

    pub fn text(&self) -> String {
        let mb = |n: u64| n as f64 / 1_000_000.0;
        let (done, total) = (self.done.load(Ordering::Relaxed), self.total.load(Ordering::Relaxed));
        match self.fraction() {
            Some(f) => format!("Downloading… {:.0}%  ·  {:.1} of {:.1} MB", f * 100.0, mb(done), mb(total)),
            None if done > 0 => format!("Downloading… {:.1} MB", mb(done)),
            None => "Loading…".into(),
        }
    }
}

/// Reads a response into `to`, at most `limit` bytes, keeping `progress` up to date.
pub fn copy(response: ureq::Response, to: &mut impl Write, limit: u64, progress: &Progress) -> Result<u64, String> {
    let total = response.header("Content-Length").and_then(|n| n.parse().ok()).unwrap_or(0);
    progress.done.store(0, Ordering::Relaxed);
    progress.total.store(total, Ordering::Relaxed);
    let mut from = response.into_reader().take(limit);
    let mut chunk = vec![0; 1 << 16];
    let mut size = 0;
    loop {
        if progress.cancel.load(Ordering::Relaxed) { return Err("Cancelled".into()); }
        let n = match from.read(&mut chunk) {
            Ok(0) => return Ok(size),
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.to_string()),
        };
        to.write_all(&chunk[..n]).map_err(|e| e.to_string())?;
        size += n as u64;
        progress.done.store(size, Ordering::Relaxed);
    }
}

/// A thin progress bar.
pub fn bar(painter: &egui::Painter, at: Rect, fraction: f32) {
    let round = at.height() / 2.0;
    painter.rect_filled(at, round, Color32::from_white_alpha(60));
    painter.rect_filled(Rect::from_min_size(at.min, vec2(at.width() * fraction.clamp(0.0, 1.0), at.height())), round, ACCENT);
}

pub fn is_video(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, e)| ["mp4", "webm", "mkv", "mov", "m4v"].iter().any(|v| e.eq_ignore_ascii_case(v)))
}

pub const FFMPEG_NAME: &str = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };

/// Where ffmpeg goes beside the app, whether or not it is there.
pub fn beside_app() -> Option<PathBuf> {
    std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join(FFMPEG_NAME)))
}

/// ffmpeg beside the app if it is there, else the one on PATH.
fn ffmpeg() -> Command {
    command(&beside_app().filter(|p| p.is_file()).unwrap_or_else(|| FFMPEG_NAME.into()))
}

/// A run of the ffmpeg at `program`.
pub fn command(program: &Path) -> Command {
    let mut c = Command::new(program);
    c.args(["-hide_banner", "-nostdin"]).stdin(Stdio::null());
    // Without this a console window flashes up for every run on Windows.
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000);
    c
}

/// The demuxer for a video, told by its first bytes and not by its name.
pub fn container(head: &[u8]) -> Option<&'static str> {
    if head.get(4..8) == Some(b"ftyp".as_slice()) { Some("mov") }
    else if head.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) { Some("matroska") }
    else { None }
}

/// Adds `-i path`. A downloaded file may be anything, such as a playlist that names other files or addresses,
/// so ffmpeg may open nothing but files for it, and is told its format when the content shows it.
/// An address (not a file here) is passed as it is.
fn input<'a>(c: &'a mut Command, path: &Path) -> &'a mut Command {
    if path.is_file() {
        c.args(["-protocol_whitelist", "file"]);
        let mut head = [0; 8];
        if std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut head)).is_ok() {
            if let Some(format) = container(&head) { c.args(["-f", format]); }
        }
    }
    c.arg("-i").arg(path)
}

/// A still from the start of a video, for the library's tiles.
pub fn thumbnail(src: &Path, dst: &Path) {
    let done = input(ffmpeg().args(["-y", "-v", "error"]), src)
        .args(["-frames:v", "1", "-vf", "scale=w='min(iw,1280)':h='min(ih,960)':force_original_aspect_ratio=decrease", "-q:v", "3"])
        .arg(dst).stderr(Stdio::null()).status();
    // A half-written picture would never be made again.
    if !done.is_ok_and(|s| s.success()) { let _ = std::fs::remove_file(dst); }
}

/// The same still as picture bytes, from a file or an address. ffmpeg reads only as much of an address as it needs.
pub fn still(src: &Path) -> Option<Vec<u8>> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let temp = TempFile(std::env::temp_dir().join(format!("{TEMP_PREFIX}{}-still-{n}.jpg", std::process::id())));
    thumbnail(src, &temp.0);
    std::fs::read(&temp.0).ok()
}

/// A video's width and height, as ffmpeg reports them.
pub fn video_size(path: &Path) -> Option<(u32, u32)> {
    let out = input(&mut ffmpeg(), path).output().ok()?;
    let text = String::from_utf8_lossy(&out.stderr);
    let line = text.lines().find(|l| l.trim_start().starts_with("Stream #") && l.contains("Video:"))?;
    line.split([',', ' ']).find_map(|part| {
        let (w, h) = part.split_once('x')?;
        let (w, h) = (w.parse::<u32>().ok()?, h.parse::<u32>().ok()?);
        (w > 0 && h > 0).then_some((w, h))
    })
}

/// An ugoira as an MP4, which the library can keep and play. Each frame stays up as long as it did.
/// Colour is kept at full resolution (4:4:4), so that edges stay sharp.
pub fn ugoira_video(media: &Media) -> Result<Vec<u8>, String> {
    let Media::Ugoira { zip, frames } = media else { return Err("This is not an ugoira".into()) };
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("{TEMP_PREFIX}ugoira-{}-{n}", std::process::id()));
    let made = encode(&dir, zip, frames);
    let _ = std::fs::remove_dir_all(&dir);
    made
}

fn encode(dir: &Path, zip: &[u8], frames: &[(Range<usize>, f64)]) -> Result<Vec<u8>, String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut list = String::from("ffconcat version 1.0\n");
    let mut last = String::new();
    // The longest step, in milliseconds, that every frame's time is a whole number of.
    let mut step = 0u64;
    for (n, (range, delay)) in frames.iter().enumerate() {
        let data = &zip[range.clone()];
        let ext = image::guess_format(data).map_err(|e| format!("A frame could not be read: {e}"))?.extensions_str()[0];
        last = format!("{n:06}.{ext}");
        std::fs::write(dir.join(&last), data).map_err(|e| e.to_string())?;
        list += &format!("file '{last}'\nduration {delay:.3}\n");
        let (mut a, mut b) = ((delay * 1000.0).round() as u64, step);
        while b != 0 { (a, b) = (b, a % b); }
        step = a;
    }
    // The last time only counts when something follows it.
    list += &format!("file '{last}'\n");
    std::fs::write(dir.join("frames.txt"), list).map_err(|e| e.to_string())?;
    // A steady rate, as the player expects, and no more than 60 a second.
    let rate = if step < 17 { "60".to_string() } else { format!("1000/{}", step.min(1000)) };
    let length: f64 = frames.iter().map(|f| f.1).sum();
    let out = dir.join("out.mp4");
    let done = ffmpeg().args(["-y", "-v", "error", "-f", "concat", "-i"]).arg(dir.join("frames.txt"))
        .args(["-vf", &format!("fps={rate},format=yuv444p"), "-t", &format!("{length:.3}"), "-c:v", "libx264", "-crf", "16", "-movflags", "+faststart"])
        .arg(&out).output()
        .map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { "Saving an animation needs ffmpeg: put it beside this app or on PATH".into() } else { format!("Could not run ffmpeg: {e}") })?;
    if !done.status.success() { return Err(format!("ffmpeg could not make the video: {}", String::from_utf8_lossy(&done.stderr).trim())); }
    std::fs::read(out).map_err(|e| e.to_string())
}

/// A downloaded file, such as a video, removed once nothing is using it.
pub struct TempFile(PathBuf);
impl TempFile {
    /// A new name in the temporary folder. The file is not made yet.
    pub fn new(ext: &str) -> TempFile {
        sweep_old();
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        TempFile(std::env::temp_dir().join(format!("{TEMP_PREFIX}{}-file-{n}.{ext}", std::process::id())))
    }

    pub fn path(&self) -> &Path { &self.0 }
}
impl Drop for TempFile { fn drop(&mut self) { let _ = std::fs::remove_file(&self.0); } }

/// Removes downloads left behind when the app was closed during playback.
fn sweep_old() {
    static DONE: std::sync::Once = std::sync::Once::new();
    DONE.call_once(|| for e in std::fs::read_dir(std::env::temp_dir()).into_iter().flatten().flatten() {
        if !e.file_name().to_string_lossy().starts_with(TEMP_PREFIX) { continue; }
        let old = e.metadata().and_then(|m| m.modified()).ok()
            .and_then(|t| SystemTime::now().duration_since(t).ok()).is_some_and(|a| a > Duration::from_secs(86_400));
        if old { let _ = std::fs::remove_file(e.path()); }
    });
}

pub enum Media {
    Video { path: PathBuf, _temp: Option<TempFile> },
    /// The zip, and for each frame where it lies in it and how long it shows, in seconds.
    Ugoira { zip: Vec<u8>, frames: Vec<(Range<usize>, f64)> },
}

impl Media {
    pub fn file(path: PathBuf) -> Media { Media::Video { path, _temp: None } }

    /// A video in a temporary file, which goes when the media does.
    #[cfg(addon_pawchive)]
    pub fn temp(temp: TempFile) -> Media { Media::Video { path: temp.path().to_path_buf(), _temp: Some(temp) } }

    /// Downloads an online video to a temporary file, so that seeking does not ask the site again.
    pub fn download(url: &str, ext: &str, progress: &Progress) -> Result<Media, String> {
        Media::download_with(browser::agent(), browser::MAX_FILE, url, ext, progress)
    }

    /// A video of any size. Only a stalled connection times out, not a long download.
    pub fn download_any_size(url: &str, ext: &str, progress: &Progress) -> Result<Media, String> {
        let agent = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(30)).timeout_read(Duration::from_secs(120))
            .user_agent("donmai-library/0.1").build();
        Media::download_with(agent, u64::MAX, url, ext, progress)
    }

    fn download_with(agent: ureq::Agent, limit: u64, url: &str, ext: &str, progress: &Progress) -> Result<Media, String> {
        sweep_old();
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("{TEMP_PREFIX}{}-{n}.{ext}", std::process::id()));
        let response = agent.get(url).call().map_err(|e| e.to_string())?;
        let temp = TempFile(path.clone());
        let mut file = std::fs::File::create(&path).map_err(|e| e.to_string())?;
        let size = copy(response, &mut file, limit.saturating_add(1), progress)?;
        if size > limit { return Err("The video is too large".into()); }
        Ok(Media::Video { path, _temp: Some(temp) })
    }

    /// `delays` are file names inside the zip with their time on screen in milliseconds, in order.
    pub fn ugoira(zip: Vec<u8>, delays: &[(String, u64)]) -> Result<Media, String> {
        let entries = stored_entries(&zip)?;
        let frames = delays.iter().map(|(name, ms)| {
            let range = entries.get(name.as_str()).cloned().ok_or_else(|| format!("The ugoira zip has no frame {name}"))?;
            Ok((range, (*ms).max(10) as f64 / 1000.0))
        }).collect::<Result<Vec<_>, String>>()?;
        if frames.is_empty() { return Err("The ugoira has no frames".into()); }
        Ok(Media::Ugoira { zip, frames })
    }
}

/// Where each file of a zip lies. Ugoira zips store their frames without compression,
/// so nothing else is supported.
fn stored_entries(zip: &[u8]) -> Result<std::collections::HashMap<String, Range<usize>>, String> {
    let bad = || "The ugoira zip is damaged or incomplete".to_string();
    let u16_at = |at: usize| zip.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize).ok_or_else(bad);
    let u32_at = |at: usize| zip.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize).ok_or_else(bad);
    // The end record is last, followed only by a comment of at most 65535 bytes.
    let last = zip.len().checked_sub(22).ok_or_else(bad)?;
    let end = (last.saturating_sub(65_535)..=last).rev().find(|&at| zip[at..].starts_with(b"PK\x05\x06")).ok_or_else(bad)?;
    let (count, mut at) = (u16_at(end + 10)?, u32_at(end + 16)?);
    let mut out = std::collections::HashMap::new();
    for _ in 0..count {
        if !zip.get(at..).is_some_and(|z| z.starts_with(b"PK\x01\x02")) { return Err(bad()); }
        if u16_at(at + 10)? != 0 { return Err("The ugoira zip is compressed, which is not supported".into()); }
        let (size, name_len, extra, comment, local) = (u32_at(at + 20)?, u16_at(at + 28)?, u16_at(at + 30)?, u16_at(at + 32)?, u32_at(at + 42)?);
        let name = zip.get(at + 46..at + 46 + name_len).ok_or_else(bad)?;
        // The local header has its own name and extra lengths.
        let data = local + 30 + u16_at(local + 26)? + u16_at(local + 28)?;
        if zip.get(data..data + size).is_none() { return Err(bad()); }
        out.insert(String::from_utf8_lossy(name).into_owned(), data..data + size);
        at += 46 + name_len + extra + comment;
    }
    Ok(out)
}

#[derive(Clone, Copy)]
struct Info {
    /// 0 when the file does not say.
    duration: f64,
    fps: f64,
    audio: bool,
}

/// Reads what ffmpeg says about a file.
fn probe(media: &Media) -> Result<Info, String> {
    let path = match media {
        Media::Ugoira { frames, .. } => return Ok(Info { duration: frames.iter().map(|f| f.1).sum(), fps: 0.0, audio: false }),
        Media::Video { path, .. } => path,
    };
    let out = input(&mut ffmpeg(), path).output()
        .map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { NO_FFMPEG.into() } else { format!("Could not run ffmpeg: {e}") })?;
    let text = String::from_utf8_lossy(&out.stderr);
    let video = text.lines().find(|l| l.trim_start().starts_with("Stream #") && l.contains("Video:")).ok_or("This file has no video ffmpeg can read")?;
    let duration = text.split_once("Duration: ").and_then(|(_, t)| t.split(',').next())
        .and_then(|t| t.trim().split(':').try_fold(0.0_f64, |sum, part| part.parse::<f64>().ok().map(|n| sum * 60.0 + n))).unwrap_or(0.0);
    let fps = video.split(", ").find_map(|p| p.strip_suffix(" fps")?.parse::<f64>().ok()).unwrap_or(30.0).clamp(1.0, 60.0);
    let audio = text.lines().any(|l| l.trim_start().starts_with("Stream #") && l.contains("Audio:"));
    Ok(Info { duration, fps, audio })
}

/// A picture and the time it goes on screen, in seconds.
type Frame = (egui::ColorImage, f64);

/// What ffmpeg is asked for when playing: the pictures as a PPM stream, and the sound as raw samples.
fn picture_args(fps: f64) -> [String; 10] {
    let filter = format!("scale=w='min(iw,1920)':h='min(ih,1920)':force_original_aspect_ratio=decrease,fps={fps}");
    ["-map", "0:v:0", "-vf", &filter, "-pix_fmt", "rgb24", "-c:v", "ppm", "-f", "image2pipe"].map(String::from)
}

fn sound_args() -> [String; 8] {
    ["-map", "0:a:0", "-f", "s16le", "-ac", "2", "-ar", &RATE.to_string()].map(String::from)
}

/// Loads a video that has sound the way the player does: its details, a picture and some samples.
pub fn check_clip(path: &Path) -> Result<(), String> {
    let info = probe(&Media::file(path.to_path_buf()))?;
    let decode = |args: &[String]| -> Result<Vec<u8>, String> {
        let out = input(ffmpeg().args(["-v", "error"]), path).args(args).arg("-").output().map_err(|e| format!("Could not run ffmpeg: {e}"))?;
        if out.status.success() && !out.stdout.is_empty() { return Ok(out.stdout); }
        let said = String::from_utf8_lossy(&out.stderr);
        Err(said.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("ffmpeg gave nothing back").to_string())
    };
    let pictures = decode(&picture_args(info.fps)).map_err(|e| format!("Picture: {e}"))?;
    read_ppm(&mut pictures.as_slice()).ok_or("Picture: ffmpeg's output could not be read")?;
    if !info.audio { return Err("Sound: ffmpeg does not see it".into()); }
    decode(&sound_args()).map_err(|e| format!("Sound: {e}"))?;
    Ok(())
}

fn start_ffmpeg(path: &Path, from: f64, output: &[String]) -> Option<(Child, ChildStdout)> {
    let mut child = input(ffmpeg().args(["-v", "error", "-ss", &format!("{from:.3}")]), path).args(output).arg("-")
        .stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let out = child.stdout.take()?;
    Some((child, out))
}

/// One picture of ffmpeg's PPM stream: "P6", "width height", "255", then the pixels.
fn read_ppm(from: &mut impl BufRead) -> Option<egui::ColorImage> {
    let mut line = || { let mut s = String::new(); (from.read_line(&mut s).ok()? > 0).then_some(s) };
    if line()?.trim() != "P6" { return None; }
    let size = line()?;
    let mut size = size.split_whitespace().map(|n| n.parse::<usize>().ok());
    let (w, h) = (size.next()??, size.next()??);
    line()?;
    let mut rgb = vec![0; w.checked_mul(h)?.checked_mul(3).filter(|&n| n <= 100_000_000)?];
    from.read_exact(&mut rgb).ok()?;
    Some(egui::ColorImage::from_rgb([w, h], &rgb))
}

/// Decodes ahead of the screen on its own thread, a few pictures at most. Ends when the
/// receiver is dropped, or a video runs out; a ugoira goes round for ever.
fn decode_frames(media: Arc<Media>, info: Info, from: f64, tx: mpsc::SyncSender<Frame>, ctx: egui::Context) {
    std::thread::spawn(move || match &*media {
        Media::Ugoira { zip, frames } => {
            for round in 0u64.. {
                let mut at = round as f64 * info.duration;
                for (range, delay) in frames {
                    let (start, end) = (at, at + delay);
                    at = end;
                    if end <= from { continue; }
                    let Ok(img) = image::load_from_memory(&zip[range.clone()]) else { return };
                    let img = img.into_rgba8();
                    let size = [img.width() as usize, img.height() as usize];
                    if tx.send((egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw()), start)).is_err() { return; }
                    ctx.request_repaint();
                }
            }
        }
        Media::Video { path, .. } => {
            let Some((mut child, out)) = start_ffmpeg(path, from, &picture_args(info.fps)) else { return };
            let mut out = BufReader::with_capacity(1 << 20, out);
            let mut n = 0u64;
            while let Some(img) = read_ppm(&mut out) {
                if tx.send((img, from + n as f64 / info.fps)).is_err() { break; }
                n += 1;
                ctx.request_repaint();
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    });
}

/// The sound, as the audio device asks for it.
struct Pcm { rx: mpsc::Receiver<Vec<i16>>, chunk: Vec<i16>, at: usize, silent: bool, played: Arc<AtomicU64>, done: Arc<AtomicBool> }

impl Iterator for Pcm {
    type Item = i16;
    fn next(&mut self) -> Option<i16> {
        if self.at >= self.chunk.len() {
            self.at = 0;
            match self.rx.try_recv() {
                Ok(chunk) => (self.chunk, self.silent) = (chunk, false),
                // Never waits: a pair of silent samples, which do not move the clock.
                Err(mpsc::TryRecvError::Empty) => (self.chunk, self.silent) = (vec![0, 0], true),
                Err(mpsc::TryRecvError::Disconnected) => { self.done.store(true, Ordering::Relaxed); return None; }
            }
        }
        let sample = *self.chunk.get(self.at)?;
        self.at += 1;
        if !self.silent { self.played.fetch_add(1, Ordering::Relaxed); }
        Some(sample)
    }
}

impl rodio::Source for Pcm {
    fn current_frame_len(&self) -> Option<usize> { None }
    fn channels(&self) -> u16 { 2 }
    fn sample_rate(&self) -> u32 { RATE }
    fn total_duration(&self) -> Option<Duration> { None }
}

fn decode_sound(media: Arc<Media>, from: f64, tx: mpsc::SyncSender<Vec<i16>>) {
    std::thread::spawn(move || {
        let Media::Video { path, .. } = &*media else { return };
        let Some((mut child, mut out)) = start_ffmpeg(path, from, &sound_args()) else { return };
        let mut bytes = vec![0u8; 9600];
        loop {
            // Filled completely (except at the end), so a sample is never split.
            let mut got = 0;
            while got < bytes.len() {
                match out.read(&mut bytes[got..]) { Ok(0) | Err(_) => break, Ok(n) => got += n }
            }
            let chunk: Vec<i16> = bytes[..got - got % 4].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
            if chunk.is_empty() || tx.send(chunk).is_err() || got < bytes.len() { break; }
        }
        let _ = child.kill();
        let _ = child.wait();
    });
}

struct Sound { sink: rodio::Sink, played: Arc<AtomicU64>, done: Arc<AtomicBool> }

/// Playing from one position. Seeking and looping a video start a new one.
struct Run {
    frames: mpsc::Receiver<Frame>,
    next: Option<Frame>,
    /// No more pictures are coming.
    ran_out: bool,
    from: f64,
    /// The first picture has arrived, so the clock may move.
    started: bool,
    /// The clock without sound: its value when last stopped, and since when it has run.
    base: f64, since: Option<Instant>,
    sound: Option<Sound>,
}

impl Run {
    /// Seconds into the video. The sound leads while there is some.
    fn position(&self) -> f64 {
        match &self.sound {
            Some(s) => self.from + s.played.load(Ordering::Relaxed) as f64 / PER_SECOND,
            None => self.base + self.since.map_or(0.0, |t| t.elapsed().as_secs_f64()),
        }
    }

    fn pause(&mut self) {
        (self.base, self.since) = (self.position(), None);
        if let Some(s) = &self.sound { s.sink.pause(); }
    }

    fn resume(&mut self) {
        self.since = Some(Instant::now());
        if let Some(s) = &self.sound { s.sink.play(); }
    }

    fn take(&mut self) {
        if self.next.is_some() || self.ran_out { return; }
        match self.frames.try_recv() {
            Ok(f) => self.next = Some(f),
            Err(mpsc::TryRecvError::Disconnected) => self.ran_out = true,
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }
}

enum State {
    Loading(mpsc::Receiver<Result<(Arc<Media>, Info), String>>),
    Ready(Arc<Media>, Info),
    Failed(String),
}

pub struct Player {
    state: State,
    run: Option<Run>,
    texture: Option<egui::TextureHandle>,
    paused: bool,
    /// Where the seek bar is being dragged to.
    scrub: Option<f64>,
    output: Option<(rodio::OutputStream, rodio::OutputStreamHandle)>,
    progress: Arc<Progress>,
    /// Playing on a tile: never any sound.
    preview: bool,
    /// The Play/Pause media key, held by a viewer's player, while the app has the focus, until it is dropped.
    media_key: Option<media_key::Hold>,
}

/// A download nobody is waiting for any more is stopped.
impl Drop for Player { fn drop(&mut self) { self.progress.cancel.store(true, Ordering::Relaxed); } }

impl Player {
    /// `load` fetches the media away from the drawing thread.
    pub fn new(ctx: &egui::Context, load: impl FnOnce(&Progress) -> Result<Arc<Media>, String> + Send + 'static) -> Player {
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        let progress = Arc::new(Progress::default());
        let shared = progress.clone();
        std::thread::spawn(move || {
            let _ = tx.send(load(&shared).and_then(|m| probe(&m).map(|i| (m, i))));
            ctx.request_repaint();
        });
        Player { state: State::Loading(rx), run: None, texture: None, paused: false, scrub: None, output: None, progress, preview: false, media_key: None }
    }

    /// Turns a tile's preview into the viewer's player, keeping what is already downloaded.
    pub fn promote(&mut self, ctx: &egui::Context) {
        self.preview = false;
        self.start(ctx, 0.0);
    }

    fn start(&mut self, ctx: &egui::Context, from: f64) {
        // The old one goes first, so two sounds never overlap.
        self.run = None;
        let State::Ready(media, info) = &self.state else { return };
        let (tx, frames) = mpsc::sync_channel(3);
        decode_frames(media.clone(), *info, from, tx, ctx.clone());
        let mut sound = None;
        if info.audio && !self.preview {
            // Without a sound device the video still plays.
            if self.output.is_none() { self.output = rodio::OutputStream::try_default().ok(); }
            if let Some(sink) = self.output.as_ref().and_then(|o| rodio::Sink::try_new(&o.1).ok()) {
                let (tx, rx) = mpsc::sync_channel(8);
                decode_sound(media.clone(), from, tx);
                let (played, done) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicBool::new(false)));
                sink.pause();
                sink.set_volume(if MUTED_ALL.load(Ordering::Relaxed) { 0.0 } else { 1.0 });
                sink.append(Pcm { rx, chunk: vec![], at: 0, silent: false, played: played.clone(), done: done.clone() });
                sound = Some(Sound { sink, played, done });
            }
        }
        self.run = Some(Run { frames, next: None, ran_out: false, from, started: false, base: from, since: None, sound });
    }

    /// Moves playback along and returns the picture to show, once there is one.
    pub fn frame(&mut self, ctx: &egui::Context) -> Option<egui::load::SizedTexture> {
        if let State::Loading(rx) = &self.state {
            match rx.try_recv() {
                Ok(Ok((media, info))) => { self.state = State::Ready(media, info); self.start(ctx, 0.0); }
                Ok(Err(e)) => self.state = State::Failed(e),
                Err(mpsc::TryRecvError::Disconnected) => self.state = State::Failed("Could not load".into()),
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if matches!(self.state, State::Loading(_)) { ctx.request_repaint_after(Duration::from_millis(100)); }
        let mut restart = None;
        let mut failed = false;
        if let (State::Ready(media, info), Some(run)) = (&self.state, &mut self.run) {
            run.take();
            if !run.started && run.next.is_some() {
                run.started = true;
                if !self.paused { run.resume(); }
            }
            // Sound shorter than the picture: the ordinary clock takes over.
            if run.sound.as_ref().is_some_and(|s| s.done.load(Ordering::Relaxed)) {
                run.base = run.position();
                run.sound = None;
                run.since = (run.started && !self.paused).then(Instant::now);
            }
            let now = run.position();
            let mut show = None;
            // Pictures that are already late are skipped over.
            while run.next.as_ref().is_some_and(|f| f.1 <= now + 0.001) {
                show = run.next.take();
                run.take();
            }
            if let Some((img, _)) = show {
                match &mut self.texture {
                    Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                    None => self.texture = Some(ctx.load_texture("playback", img, egui::TextureOptions::LINEAR)),
                }
            }
            if run.ran_out && run.next.is_none() {
                if !run.started {
                    // Nothing after the point sought to; nothing at all means it cannot be decoded.
                    if run.from > 0.0 { restart = Some(0.0); } else { failed = true; }
                } else if !self.paused && (matches!(**media, Media::Ugoira { .. }) || info.duration == 0.0) {
                    // A ugoira only ends on a damaged frame.
                    if matches!(**media, Media::Ugoira { .. }) { failed = true; } else { restart = Some(0.0); }
                } else if !self.paused && now >= info.duration - 0.05 {
                    restart = Some(0.0);
                }
            }
            if !self.paused && !failed {
                let wait = run.next.as_ref().map_or(0.01, |f| (f.1 - now).clamp(0.001, 0.5));
                ctx.request_repaint_after(Duration::from_secs_f64(wait));
            }
        }
        if failed { (self.state, self.run) = (State::Failed("Could not decode this file".into()), None); }
        if let Some(t) = restart { self.start(ctx, t); ctx.request_repaint(); }
        self.texture.as_ref().map(egui::load::SizedTexture::from_handle)
    }

    fn toggle(&mut self) {
        self.paused = !self.paused;
        if let Some(run) = &mut self.run {
            if !run.started { return; }
            if self.paused { run.pause(); } else { run.resume(); }
        }
    }

    fn toggle_mute(&mut self) {
        let muted = !MUTED_ALL.load(Ordering::Relaxed);
        MUTED_ALL.store(muted, Ordering::Relaxed);
        if let Some(s) = self.run.as_ref().and_then(|r| r.sound.as_ref()) { s.sink.set_volume(if muted { 0.0 } else { 1.0 }); }
    }

    /// The bar over the bottom of the picture. `seen` is how visible it is and `on` whether
    /// it takes the mouse; the keys work either way.
    pub fn controls(&mut self, ui: &mut Ui, at: Rect, seen: f32, on: bool) {
        use egui_phosphor::regular as icon;
        let ctx = ui.ctx().clone();
        let (space, mute) = if ctx.wants_keyboard_input() { (false, false) } else {
            ctx.input_mut(|i| (i.consume_key(egui::Modifiers::NONE, egui::Key::Space), i.consume_key(egui::Modifiers::NONE, egui::Key::M)))
        };
        if space { self.toggle(); }
        if mute { self.toggle_mute(); }
        // Only a viewer calls this, so a tile's preview never takes the key. A video that failed has no use for it.
        if matches!(self.state, State::Failed(_)) {
            self.media_key = None;
        } else if self.media_key.get_or_insert_with(|| media_key::Hold::new(&ctx)).toggled() {
            self.toggle();
            ctx.request_repaint();
        }
        if seen <= 0.0 { return; }

        let mut painter = ui.painter().clone();
        painter.multiply_opacity(seen);
        // The whole bar takes clicks, so a near miss never reaches the picture behind it.
        if on { ui.interact(at, ui.id().with("player_bar"), Sense::click_and_drag()); }
        painter.rect_filled(at, at.height() / 2.0, Color32::from_black_alpha(215));
        let info = match &self.state {
            State::Ready(_, info) => *info,
            State::Loading(_) => {
                let text = self.progress.text();
                match self.progress.fraction() {
                    Some(f) => {
                        painter.text(at.center() - vec2(0.0, 6.0), Align2::CENTER_CENTER, text, FontId::proportional(13.0), Color32::WHITE);
                        bar(&painter, Rect::from_center_size(at.center() + vec2(0.0, 10.0), vec2(at.width() - 48.0, 4.0)), f);
                    }
                    None => { painter.text(at.center(), Align2::CENTER_CENTER, text, FontId::proportional(14.0), Color32::WHITE); }
                }
                return;
            }
            State::Failed(e) => {
                let mut job = egui::text::LayoutJob::simple_singleline(e.clone(), FontId::proportional(13.0), Color32::LIGHT_RED);
                job.wrap = egui::text::TextWrapping::truncate_at_width(at.width() - 24.0);
                let text = painter.layout_job(job);
                painter.galley(at.center() - text.size() / 2.0, text, Color32::LIGHT_RED);
                if on { ui.interact(at, ui.id().with("player_error"), Sense::hover()).on_hover_text(e.as_str()); }
                return;
            }
        };
        let button = |ui: &Ui, center: egui::Pos2, id: &str, glyph: &str, tip: &str| {
            let r = Rect::from_center_size(center, vec2(32.0, 32.0));
            let resp = on.then(|| ui.interact(r, ui.id().with(id), Sense::click()).on_hover_text(tip));
            if resp.as_ref().is_some_and(|r| r.hovered()) { painter.circle_filled(center, 16.0, Color32::from_white_alpha(30)); }
            painter.text(center, Align2::CENTER_CENTER, glyph, FontId::proportional(18.0), Color32::WHITE);
            resp.is_some_and(|r| r.clicked())
        };
        if button(ui, pos2(at.left() + 22.0, at.center().y), "player_play", if self.paused { icon::PLAY } else { icon::PAUSE }, "Play or pause (Space)") { self.toggle(); }
        let mut right = at.right() - 12.0;
        if info.audio {
            let glyph = if MUTED_ALL.load(Ordering::Relaxed) { icon::SPEAKER_SLASH } else { icon::SPEAKER_HIGH };
            if button(ui, pos2(at.right() - 22.0, at.center().y), "player_mute", glyph, "Mute (M)") { self.toggle_mute(); }
            right = at.right() - 42.0;
        }

        let position = self.run.as_ref().map_or(0.0, Run::position);
        let position = match &self.state {
            State::Ready(m, _) if matches!(**m, Media::Ugoira { .. }) => position % info.duration,
            _ if info.duration > 0.0 => position.min(info.duration),
            _ => position,
        };
        let shown = self.scrub.unwrap_or(position);
        let clock = |s: f64| format!("{}:{:02}", s as u64 / 60, s as u64 % 60);
        let text = painter.text(pos2(right, at.center().y), Align2::RIGHT_CENTER, format!("{} / {}", clock(shown), clock(info.duration)), FontId::proportional(12.0), Color32::WHITE);

        let track = Rect::from_min_max(pos2(at.left() + 46.0, at.top()), pos2(text.left() - 12.0, at.bottom()));
        let part = if info.duration > 0.0 { (shown / info.duration) as f32 } else { 0.0 };
        let line = Rect::from_center_size(track.center(), vec2(track.width(), 4.0));
        painter.rect_filled(line, 2.0, Color32::from_white_alpha(50));
        painter.rect_filled(Rect::from_min_size(line.min, vec2(line.width() * part.clamp(0.0, 1.0), 4.0)), 2.0, ACCENT);
        painter.circle_filled(pos2(line.left() + line.width() * part.clamp(0.0, 1.0), line.center().y), 6.0, Color32::WHITE);
        if on && info.duration > 0.0 && track.width() > 0.0 {
            let seek = ui.interact(track, ui.id().with("player_seek"), Sense::click_and_drag());
            // Seeks when let go, so dragging does not start a decoder for every position.
            if seek.is_pointer_button_down_on() {
                if let Some(p) = seek.interact_pointer_pos() {
                    self.scrub = Some(f64::from(((p.x - track.left()) / track.width()).clamp(0.0, 1.0)) * info.duration);
                }
            } else if let Some(to) = self.scrub.take() {
                self.start(&ctx, to.min((info.duration - 0.05).max(0.0)));
                ctx.request_repaint();
            }
        }
    }
}

/// The tile under the pointer and its silent player.
pub struct Preview { key: String, since: Instant, player: Option<Player>, live: bool }

/// Call for each moving tile on screen, after its picture is painted. Plays it over the picture
/// while the pointer rests there; true once it does, so the badge can be left out.
pub fn preview(slot: &mut Option<Preview>, allowed: bool, ui: &Ui, key: String, r: Rect, load: impl FnOnce(&Progress) -> Result<Arc<Media>, String> + Send + 'static) -> bool {
    if !allowed || !ui.rect_contains_pointer(r) { return false; }
    if !matches!(slot, Some(p) if p.key == key) { *slot = Some(Preview { key, since: Instant::now(), player: None, live: true }); }
    let Some(p) = slot else { return false };
    p.live = true;
    if p.player.is_none() {
        let wait = HOVER_DELAY.saturating_sub(p.since.elapsed());
        if !wait.is_zero() { ui.ctx().request_repaint_after(wait); return false; }
        let mut player = Player::new(ui.ctx(), load);
        player.preview = true;
        p.player = Some(player);
    }
    let Some(player) = &mut p.player else { return false };
    let painter = ui.painter().with_clip_rect(r.intersect(ui.clip_rect()));
    let Some(texture) = player.frame(ui.ctx()) else {
        if matches!(player.state, State::Loading(_)) {
            bar(&painter, Rect::from_min_max(pos2(r.left() + 12.0, r.bottom() - 12.0), pos2(r.right() - 12.0, r.bottom() - 7.0)), player.progress.fraction().unwrap_or(0.0));
        }
        return false;
    };
    // Fills the tile, cropping whichever side is too long.
    let (a, b) = (texture.size.x / texture.size.y.max(1.0), r.width() / r.height());
    let part = if a > b { vec2(b / a, 1.0) } else { vec2(1.0, a / b) };
    egui::Image::from_texture(texture).uv(Rect::from_center_size(pos2(0.5, 0.5), part)).rounding(10.0).paint_at(ui, r);
    true
}

/// Hands over the player of the tile being opened, if it has one.
pub fn take_preview(slot: &mut Option<Preview>, key: &str) -> Option<Player> {
    if !matches!(slot, Some(p) if p.key == key) { return None; }
    slot.take().and_then(|p| p.player)
}

/// Call at the end of each frame: a tile the pointer has left stops playing.
pub fn end_frame(slot: &mut Option<Preview>) {
    match slot {
        Some(p) if p.live => p.live = false,
        _ => *slot = None,
    }
}

/// Marks a tile that moves.
pub fn badge(ui: &Ui, r: Rect) {
    let painter = ui.painter().with_clip_rect(r.intersect(ui.clip_rect()));
    painter.circle_filled(r.center(), 24.0, Color32::from_black_alpha(140));
    painter.text(r.center(), Align2::CENTER_CENTER, egui_phosphor::regular::PLAY, FontId::proportional(22.0), Color32::WHITE);
}
