//! Downloads the translator helper that GitHub Actions built, checks its attestation, and puts it in the
//! user's data folder. The check is done by GitHub's own `gh`, fetched at a fixed version and checksum.
use super::engine;
use super::logfile::{self, log};
use crate::player::{self, Progress, TempFile};
use eframe::egui;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// The repository whose releases are trusted: the one this app was built in by GitHub Actions, so that a
/// fork's app takes the fork's helper.
const REPO: &str = match option_env!("GITHUB_REPOSITORY") { Some(repo) => repo, None => "136MasterNR/donmai-library" };
/// For the helper's version, which names its release.
const MANIFEST: &str = include_str!("../../helper/Cargo.toml");
const ZIP: &str = "donmai-translator-windows-x64.zip";
const BUNDLE: &str = "donmai-translator-windows-x64.sigstore.json";
const GH: &str = "https://github.com/cli/cli/releases/download/v2.108.0/gh_2.108.0_windows_amd64.zip";
const GH_SHA256: &str = "fbf16c540c4c167fd0b55da15e52cd62ee47a36bdb54e3092583699eff301ef7";
/// The most downloaded of any one file.
const LIMIT: u64 = 2_000_000_000;

/// Apart from the app's folder, so that the helper's DLLs cannot replace the app's own. Its models go here too.
pub fn folder() -> Option<PathBuf> { Some(dirs::data_local_dir()?.join("donmai-library").join("translator")) }

#[derive(Clone, Default)]
pub enum State {
    #[default]
    Idle,
    Running { step: String, progress: Arc<Progress> },
    Failed(String),
}

static STATE: Mutex<State> = Mutex::new(State::Idle);
static INSTALLED: AtomicBool = AtomicBool::new(false);

fn lock() -> MutexGuard<'static, State> { STATE.lock().unwrap_or_else(PoisonError::into_inner) }

pub fn state() -> State { lock().clone() }

pub fn running() -> bool { matches!(*lock(), State::Running { .. }) }

/// True once after each successful install.
pub fn just_installed() -> bool { INSTALLED.swap(false, Ordering::Relaxed) }

pub fn start(ctx: &egui::Context) {
    let progress = Arc::new(Progress::default());
    {
        let mut state = lock();
        if matches!(*state, State::Running { .. }) { return; }
        *state = State::Running { step: "Starting".into(), progress: progress.clone() };
    }
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let result = std::panic::catch_unwind(|| install(&progress)).unwrap_or_else(|_| Err("The installer stopped unexpectedly".into()));
        *lock() = match result {
            Ok(()) => {
                log("translator installed");
                INSTALLED.store(true, Ordering::Relaxed);
                State::Idle
            }
            Err(why) => {
                log(format!("translator install failed: {why}"));
                if progress.cancelled() { State::Idle } else { State::Failed(why) }
            }
        };
        ctx.request_repaint();
    });
}

fn step(text: &str, progress: &Arc<Progress>) -> Result<(), String> {
    if progress.cancelled() { return Err("Cancelled".into()); }
    log(format!("install: {text}"));
    *lock() = State::Running { step: text.to_string(), progress: progress.clone() };
    Ok(())
}

/// A command that opens no console window.
fn command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    command
}

/// Runs to the end with its output in the log. Cancelling ends the whole process tree.
fn run(mut command_: Command, progress: &Progress) -> Result<(), String> {
    let name = command_.get_program().to_string_lossy().into_owned();
    let out = || logfile::open().map(Stdio::from).unwrap_or_else(|_| Stdio::null());
    let mut child = command_.stdin(Stdio::null()).stdout(out()).stderr(out()).spawn().map_err(|e| format!("Could not run {name}: {e}"))?;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => return Err(format!("{name} failed ({status}). See the translator log.")),
            Ok(None) => {}
            Err(e) => return Err(e.to_string()),
        }
        if progress.cancelled() {
            let _ = command("taskkill").args(["/T", "/F", "/PID", &child.id().to_string()]).status();
            let _ = child.wait();
            return Err("Cancelled".into());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn release_version() -> Result<&'static str, String> {
    MANIFEST.lines().find_map(|l| l.trim().strip_prefix("version = \"")?.strip_suffix('"')).ok_or_else(|| "The translator has no version".into())
}

fn fetch(url: &str, to: &Path, progress: &Progress) -> Result<(), String> {
    log(format!("install: downloading {url}"));
    let agent = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(30)).timeout_read(Duration::from_secs(120))
        .user_agent("donmai-library").build();
    let response = agent.get(url).call().map_err(|e| match e {
        ureq::Error::Status(404, _) => format!("Not published yet: {url}"),
        e => format!("Could not download {url}: {e}"),
    })?;
    let mut file = std::fs::File::create(to).map_err(|e| e.to_string())?;
    player::copy(response, &mut file, LIMIT, progress)?;
    Ok(())
}

fn sha256(path: &Path) -> Result<String, String> {
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let (mut hash, mut chunk) = (Sha256::new(), vec![0; 1 << 16]);
    loop {
        match file.read(&mut chunk).map_err(|e| e.to_string())? { 0 => break, n => hash.update(&chunk[..n]) }
    }
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn open_zip(path: &Path) -> Result<zip::ZipArchive<std::fs::File>, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    zip::ZipArchive::new(file).map_err(|e| format!("A download could not be opened: {e}"))
}

fn unpack(archive: &mut zip::ZipArchive<std::fs::File>, name: &str, to: &Path) -> Result<(), String> {
    let mut entry = archive.by_name(name).map_err(|e| format!("{name}: {e}"))?;
    let mut out = std::fs::File::create(to).map_err(|e| e.to_string())?;
    std::io::copy(&mut entry, &mut out).map_err(|e| format!("Could not unpack {name}: {e}"))?;
    Ok(())
}

/// Removes its folder when dropped.
struct Work(PathBuf);
impl Drop for Work { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }

fn install(progress: &Arc<Progress>) -> Result<(), String> {
    if !cfg!(all(windows, target_arch = "x86_64")) { return Err("Installing the translator works on 64-bit Windows only".into()); }
    logfile::rotate();
    let io = |e: std::io::Error| e.to_string();
    let target = folder().ok_or("There is no local data folder")?;
    let work = Work(target.with_file_name("translator-download"));
    let _ = std::fs::remove_dir_all(&work.0);
    let made = work.0.join("files");
    std::fs::create_dir_all(&made).map_err(io)?;
    let release = format!("https://github.com/{REPO}/releases/download/translator-{}", release_version()?);
    let (archive, bundle) = (work.0.join(ZIP), work.0.join(BUNDLE));

    step("Downloading the translator", progress)?;
    fetch(&format!("{release}/{ZIP}"), &archive, progress)?;
    fetch(&format!("{release}/{BUNDLE}"), &bundle, progress)?;

    step("Downloading the checker", progress)?;
    let (gh_zip, gh) = (TempFile::new("zip"), work.0.join("gh.exe"));
    fetch(GH, gh_zip.path(), progress)?;
    if sha256(gh_zip.path())? != GH_SHA256 { return Err("GitHub's checker does not match its checksum".into()); }
    unpack(&mut open_zip(gh_zip.path())?, "bin/gh.exe", &gh)?;

    step("Checking the attestation", progress)?;
    let mut verify = command(&gh);
    verify.args(["attestation", "verify"]).arg(&archive).arg("--bundle").arg(&bundle)
        .args(["--repo", REPO, "--signer-workflow", &format!("{REPO}/.github/workflows/translator.yml"), "--source-ref", "refs/heads/main", "--deny-self-hosted-runners"]);
    run(verify, progress).map_err(|e| format!("The download was not installed, as its attestation could not be confirmed. {e}"))?;

    step("Unpacking", progress)?;
    let mut zip = open_zip(&archive)?;
    let names: Vec<String> = zip.file_names().map(String::from).collect();
    for name in &names {
        // The release is a flat list of files.
        if name.contains(['/', '\\', ':']) { return Err(format!("Unexpected file in the download: {name}")); }
        unpack(&mut zip, name, &made.join(name))?;
    }

    step("Saving the translator", progress)?;
    engine::stop();
    std::fs::create_dir_all(&target).map_err(io)?;
    let program = format!("donmai-translator{}", std::env::consts::EXE_SUFFIX);
    let mut files: Vec<PathBuf> = std::fs::read_dir(&made).map_err(io)?.flatten().map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("dll"))).collect();
    // The program last: its being there is what says the translator is installed.
    files.push(made.join(&program));
    for file in files {
        let Some(name) = file.file_name() else { continue };
        let to = target.join(name);
        // A file in use cannot be written over on Windows, but it can be renamed.
        if to.is_file() {
            let old = to.with_extension("old");
            let _ = std::fs::remove_file(&old);
            std::fs::rename(&to, &old).map_err(|e| format!("{} could not be replaced: {e}", to.display()))?;
        }
        std::fs::copy(&file, &to).map_err(|e| format!("{} could not be saved: {e}", to.display()))?;
    }
    Ok(())
}
