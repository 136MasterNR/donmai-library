//! Starts, feeds and ends the translator helper (`helper/`), which runs every model on this computer.
//! There is one, kept between pages so that its models stay loaded, and ended to free their memory.
use super::logfile::{self, log};
use serde_json::json;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// The longest one page may take. The first one also downloads the models.
const LONGEST: Duration = Duration::from_secs(3 * 3600);

/// How the translator is to work.
#[derive(Clone, PartialEq)]
pub struct Settings {
    /// fast, balanced or accurate.
    pub level: String,
    /// A BCP 47 tag.
    pub target: String,
    /// Translate sound effects.
    pub sfx: bool,
}

pub struct Error {
    pub text: String,
    /// The translator cannot be used at all, as opposed to failing on this picture.
    pub unavailable: bool,
}

impl Error {
    fn page(text: impl Into<String>) -> Self { Error { text: text.into(), unavailable: false } }
    fn away(text: impl Into<String>) -> Self { Error { text: text.into(), unavailable: true } }
}

/// Apart from its pipes, so that it can be ended while a job is waiting on them.
static CHILD: Mutex<Option<Child>> = Mutex::new(None);
static PIPES: Mutex<Option<(ChildStdin, mpsc::Receiver<String>)>> = Mutex::new(None);

/// What the helper is fetching now, for Settings.
static PROGRESS: Mutex<Option<String>> = Mutex::new(None);

pub fn progress() -> Option<String> { PROGRESS.lock().unwrap_or_else(PoisonError::into_inner).clone() }

fn set_progress(text: Option<String>) { *PROGRESS.lock().unwrap_or_else(PoisonError::into_inner) = text; }

/// Takes in one file's download state. Only its start and end are logged.
fn transfer(state: &serde_json::Value, seen: &mut std::collections::HashSet<u64>) {
    let (id, name) = (state["id"].as_u64().unwrap_or(0), state["name"].as_str().unwrap_or("a file"));
    let (done, total) = (state["completed"].as_u64().unwrap_or(0), state["total"].as_u64().unwrap_or(0));
    if seen.insert(id) { log(format!("download started: {name}")); }
    if let Some(why) = state["failed"].as_str() {
        log(format!("download failed: {name}: {why}"));
    } else if state["finished"].as_bool() == Some(true) {
        log(format!("download finished: {name} ({done} bytes)"));
    }
    let amount = if total > 0 { format!("{}%", done.saturating_mul(100) / total) } else { format!("{} MB", done / 1_000_000) };
    set_progress(Some(format!("{name}: {amount}")));
}

pub fn running() -> bool { CHILD.lock().unwrap_or_else(PoisonError::into_inner).is_some() }

/// Ends the helper, which frees its memory. A job waiting on it fails.
pub fn stop() {
    if let Some(mut child) = CHILD.lock().unwrap_or_else(PoisonError::into_inner).take() {
        log("ending the helper");
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Takes in a helper that closed its output by itself. Its exit status tells a crash or a missing DLL.
fn closed() {
    let Some(mut child) = CHILD.lock().unwrap_or_else(PoisonError::into_inner).take() else { return log("the helper was ended") };
    // Its pipe can close a moment before the process is gone.
    for _ in 0..40 {
        if let Ok(Some(status)) = child.try_wait() { return log(format!("the helper closed: {status}")); }
        std::thread::sleep(Duration::from_millis(50));
    }
    log("the helper closed its output but kept running");
    let _ = child.kill();
    let _ = child.wait();
}

/// Where the helper is looked for: where it was told, where the app installed it, then beside the app.
pub fn path() -> Option<PathBuf> {
    let name = format!("donmai-translator{}", std::env::consts::EXE_SUFFIX);
    std::env::var_os("DONMAI_TRANSLATOR").map(PathBuf::from)
        .or_else(|| super::install::folder().map(|f| f.join(&name)).filter(|p| p.is_file()))
        .or_else(|| Some(std::env::current_exe().ok()?.with_file_name(&name)))
}

/// Why the helper cannot be run at all, if it cannot.
pub fn missing() -> Option<String> {
    match path() {
        Some(path) if path.is_file() => None,
        Some(path) => Some(format!("The translator is not installed (looked for {})", path.display())),
        None => Some("The translator program could not be located".into()),
    }
}

fn start() -> Result<(ChildStdin, mpsc::Receiver<String>), Error> {
    if let Some(why) = missing() { return Err(Error::away(why)); }
    let program = path().ok_or_else(|| Error::away("The translator program could not be located"))?;
    stop();
    logfile::rotate();
    log(format!("starting {}", program.display()));
    // The helper's own messages go into the same file.
    let errors = logfile::open().map(Stdio::from).unwrap_or_else(|_| Stdio::null());
    let mut command = Command::new(program);
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(errors);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = command.spawn().map_err(|e| Error::away(format!("The translator could not start: {e}")))?;
    let (Some(input), Some(output)) = (child.stdin.take(), child.stdout.take()) else { return Err(Error::away("The translator could not start")) };
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(output);
        let mut line = Vec::new();
        // Read as bytes: a library's own message need not be UTF-8.
        while reader.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
            let text = String::from_utf8_lossy(&line);
            match text.trim().strip_prefix("donmai:") {
                Some(answer) => if send.send(answer.to_string()).is_err() { break; },
                None if !text.trim().is_empty() => log(format!("helper: {}", text.trim())),
                None => {}
            }
            line.clear();
        }
    });
    *CHILD.lock().unwrap_or_else(PoisonError::into_inner) = Some(child);
    Ok((input, receive))
}

/// Files for the helper to read and write, removed when done with.
struct Scratch(PathBuf);

impl Drop for Scratch { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }

/// The finished page as PNG, or None for a page with no Japanese.
pub fn translate(bytes: &[u8], settings: &Settings, cancel: &AtomicBool) -> Result<Option<Vec<u8>>, Error> {
    let (answer, dir) = page(bytes, settings, false, cancel)?;
    if answer["translated"].as_bool() != Some(true) { return Ok(None); }
    std::fs::read(dir.0.join("out.png")).map(Some).map_err(|e| Error::page(e.to_string()))
}

/// Whether the page has Japanese text. Nothing is translated.
pub fn detect(bytes: &[u8], settings: &Settings, cancel: &AtomicBool) -> Result<bool, Error> {
    let (answer, _dir) = page(bytes, settings, true, cancel)?;
    answer["japanese"].as_bool().ok_or_else(|| Error::page("The translator did not say whether there is text"))
}

/// Runs one job on a picture. Its files last as long as the returned folder.
fn page(bytes: &[u8], settings: &Settings, detect: bool, cancel: &AtomicBool) -> Result<(serde_json::Value, Scratch), Error> {
    use image::ImageFormat as F;
    static NUMBER: AtomicU64 = AtomicU64::new(0);
    let dir = Scratch(std::env::temp_dir().join(format!("donmai-translate-{}-{}", std::process::id(), NUMBER.fetch_add(1, Ordering::Relaxed))));
    let local = |e: std::io::Error| Error::page(e.to_string());
    std::fs::create_dir_all(&dir.0).map_err(local)?;
    let extension = match image::guess_format(bytes) { Ok(F::Png) => Some("png"), Ok(F::Jpeg) => Some("jpg"), Ok(F::WebP) => Some("webp"), _ => None };
    let input = dir.0.join(format!("in.{}", extension.unwrap_or("png")));
    match extension {
        Some(_) => std::fs::write(&input, bytes).map_err(local)?,
        None => image::load_from_memory(bytes).and_then(|i| i.save(&input)).map_err(|e| Error::page(e.to_string()))?,
    }
    let output = dir.0.join("out.png");
    let job = json!({ "input": input, "output": output, "level": settings.level, "target": settings.target, "sfx": settings.sfx, "detect": detect });

    let answer = ask(&job, cancel)?;
    Ok((answer, dir))
}

/// Fetches every model `level` needs, and loads each once to see that it works.
pub fn download(level: &str, cancel: &AtomicBool) -> Result<(), Error> {
    ask(&json!({ "download": level }), cancel).map(|_| ())
}

/// Sends the helper one job, and waits for a successful answer to it.
fn ask(job: &serde_json::Value, cancel: &AtomicBool) -> Result<serde_json::Value, Error> {
    let result = exchange(job, cancel);
    set_progress(None);
    match &result {
        Ok(answer) => log(format!("answer: {answer}")),
        Err(e) => log(format!("job failed: {}", e.text)),
    }
    result
}

fn exchange(job: &serde_json::Value, cancel: &AtomicBool) -> Result<serde_json::Value, Error> {
    let mut pipes = PIPES.lock().unwrap_or_else(PoisonError::into_inner);
    // It may have been cancelled while another job held the pipes.
    if cancel.load(Ordering::Relaxed) { return Err(Error::page("Stopped")); }
    if !running() { *pipes = None; }
    if pipes.is_none() { *pipes = Some(start()?); }
    let Some((stdin, answers)) = pipes.as_mut() else { return Err(Error::away("The translator could not start")) };
    log(format!("job: {job}"));
    if let Err(e) = writeln!(stdin, "{job}").and_then(|_| stdin.flush()) {
        log(format!("could not write to the helper: {e}"));
        closed();
        return Err(Error::away("The translator stopped"));
    }
    let started = Instant::now();
    let mut seen = Default::default();
    loop {
        match answers.recv_timeout(Duration::from_millis(250)) {
            Ok(line) => {
                let answer: serde_json::Value = serde_json::from_str(&line).map_err(|e| Error::page(format!("Unreadable answer ({e}): {line}")))?;
                if answer["progress"].is_object() {
                    transfer(&answer["progress"], &mut seen);
                } else if answer["ok"].as_bool() == Some(true) {
                    return Ok(answer);
                } else {
                    let why = answer["error"].as_str().unwrap_or("The translator failed");
                    // A helper from before text detection still asks for `force`.
                    if why.contains("missing field `force`") { return Err(Error::away("The translator is out of date. Reinstall it in Settings.")); }
                    return Err(Error::page(why));
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) if !cancel.load(Ordering::Relaxed) && started.elapsed() < LONGEST => {}
            Err(mpsc::RecvTimeoutError::Timeout) => {
                stop();
                return Err(Error::page(if cancel.load(Ordering::Relaxed) { "Stopped" } else { "The translator took too long" }));
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                // The next job sees that nothing runs, and starts afresh.
                closed();
                return Err(Error::page("The translator closed unexpectedly. See the translator log."));
            }
        }
    }
}
