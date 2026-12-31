//! The "Video (ffmpeg)" card on the Settings page: which ffmpeg is used, whether it can really load each
//! kind of video the app accepts, and on Windows, installing it beside the app.
use super::*;
use crate::ffmpeg_samples::CLIPS;
use base64::Engine;
use sha2::{Digest, Sha256};
use std::{io::Read, path::{Path, PathBuf}, sync::{Arc, Mutex}, time::Duration};

/// The build installed: gyan.dev's "essentials", which has libx264 (for saving animations) and dav1d (AV1).
const URL: &str = "https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip";
/// The most downloaded; the zip is a little over 100 MB.
const LIMIT: u64 = 500_000_000;

struct Found {
    /// The first line of `ffmpeg -version`, and where the program is.
    version: String,
    place: String,
    /// One for each of `CLIPS`, in order.
    clips: Vec<Result<(), String>>,
    thumbnail: bool,
    animation: Result<(), String>,
}

#[derive(Default)]
struct State {
    checking: bool,
    /// The last check: an error when no ffmpeg could be run.
    last: Option<Arc<Result<Found, String>>>,
    installing: Option<Arc<player::Progress>>,
    install_error: Option<String>,
}

static STATE: Mutex<State> = Mutex::new(State { checking: false, last: None, installing: None, install_error: None });

fn state() -> std::sync::MutexGuard<'static, State> { STATE.lock().unwrap_or_else(|e| e.into_inner()) }

/// Runs the check away from the drawing thread.
fn check(ctx: &egui::Context) {
    {
        let mut s = state();
        if s.checking { return; }
        s.checking = true;
    }
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        // A panic must not leave the card checking for ever.
        let found = std::panic::catch_unwind(examine).unwrap_or_else(|_| Err("The check stopped unexpectedly".into()));
        let mut s = state();
        (s.checking, s.last) = (false, Some(Arc::new(found)));
        drop(s);
        ctx.request_repaint();
    });
}

/// The ffmpeg the player would run, for showing.
fn place() -> String {
    if let Some(p) = player::beside_app().filter(|p| p.is_file()) { return format!("{} (beside the app)", p.display()); }
    let on_path = std::env::var_os("PATH").and_then(|all| std::env::split_paths(&all).map(|d| d.join(player::FFMPEG_NAME)).find(|p| p.is_file()));
    on_path.map_or_else(|| "On PATH".into(), |p| format!("{} (on PATH)", p.display()))
}

/// The first line of `-version`, if the program runs.
fn version(program: &Path) -> Result<String, String> {
    let out = player::command(program).arg("-version").output().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => "ffmpeg was not found beside the app or on PATH.".to_string(),
        _ => format!("Could not run ffmpeg: {e}"),
    })?;
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().next().filter(|l| out.status.success() && l.starts_with("ffmpeg version"));
    let line = line.ok_or("The program found does not run as ffmpeg.")?;
    Ok(line.split(" Copyright").next().unwrap_or(line).to_string())
}

fn examine() -> Result<Found, String> {
    let program = player::beside_app().filter(|p| p.is_file()).unwrap_or_else(|| player::FFMPEG_NAME.into());
    let version = version(&program)?;
    let mut thumbnail = false;
    let clips = CLIPS.iter().enumerate().map(|(n, &(ext, _, data))| -> Result<(), String> {
        let bytes = base64::engine::general_purpose::STANDARD.decode(data).map_err(|e| e.to_string())?;
        let temp = player::TempFile::new(ext);
        std::fs::write(temp.path(), bytes).map_err(|e| format!("Could not write a test file: {e}"))?;
        let loaded = player::check_clip(temp.path());
        // Tiles need a JPEG made of a video, which the first clip stands for.
        if n == 0 { thumbnail = player::still(temp.path()).is_some(); }
        loaded
    }).collect();
    Ok(Found { version, place: place(), clips, thumbnail, animation: animation() })
}

/// Makes a two-frame video the way a Pixiv animation is saved.
fn animation() -> Result<(), String> {
    let (mut data, mut frames) = (std::io::Cursor::new(Vec::new()), vec![]);
    for shade in [0u8, 255] {
        let start = data.get_ref().len();
        data.set_position(start as u64);
        image::RgbImage::from_pixel(32, 32, image::Rgb([shade; 3])).write_to(&mut data, image::ImageFormat::Png).map_err(|e| e.to_string())?;
        frames.push((start..data.get_ref().len(), 0.1));
    }
    player::ugoira_video(&player::Media::Ugoira { zip: data.into_inner(), frames }).map(|_| ())
}

fn install(ctx: &egui::Context) {
    let progress = Arc::new(player::Progress::default());
    {
        let mut s = state();
        if s.installing.is_some() { return; }
        (s.installing, s.install_error) = (Some(progress.clone()), None);
    }
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let done = std::panic::catch_unwind(|| fetch(&progress)).unwrap_or_else(|_| Err("The installer stopped unexpectedly".into()));
        let installed = done.is_ok();
        let mut s = state();
        s.installing = None;
        s.install_error = done.err().filter(|_| !progress.cancelled());
        if installed { s.last = None; }
        drop(s);
        ctx.request_repaint();
    });
}

/// Removes its file when dropped, so that a failed install leaves nothing behind.
struct Leftover(PathBuf);
impl Drop for Leftover { fn drop(&mut self) { let _ = std::fs::remove_file(&self.0); } }

/// Downloads the build, checks it against the published SHA-256, and puts its ffmpeg.exe beside the app.
fn fetch(progress: &player::Progress) -> Result<(), String> {
    let target = player::beside_app().ok_or("The app's own folder could not be found")?;
    let (new, old) = (Leftover(target.with_file_name("ffmpeg-new.exe")), target.with_file_name("ffmpeg-old.exe"));
    // Before the long download, so that a folder that cannot be written to is told at once.
    std::fs::File::create(&new.0).map_err(|e| format!("The app's folder cannot be written to: {e}"))?;

    let agent = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(30)).timeout_read(Duration::from_secs(120))
        .user_agent("donmai-library/0.1").build();
    let get = |url: &str| agent.get(url).call().map_err(|e| format!("Could not download ffmpeg: {e}"));
    let published = get(&format!("{URL}.sha256"))?.into_string().map_err(|e| e.to_string())?;
    let published = published.split_whitespace().next().filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or("The download's checksum could not be read")?.to_ascii_lowercase();

    let download = player::TempFile::new("zip");
    let mut file = std::fs::File::create(download.path()).map_err(|e| e.to_string())?;
    player::copy(get(URL)?, &mut file, LIMIT, progress)?;
    drop(file);

    let mut file = std::fs::File::open(download.path()).map_err(|e| e.to_string())?;
    let (mut hash, mut chunk) = (Sha256::new(), vec![0; 1 << 16]);
    loop {
        match file.read(&mut chunk).map_err(|e| e.to_string())? { 0 => break, n => hash.update(&chunk[..n]) }
    }
    let got: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if got != published { return Err("The download does not match its checksum. Try again.".into()); }

    let file = std::fs::File::open(download.path()).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("The download could not be opened: {e}"))?;
    let name = archive.file_names().find(|n| n.ends_with("/bin/ffmpeg.exe")).map(String::from)
        .ok_or("The download has no ffmpeg.exe in it")?;
    let mut entry = archive.by_name(&name).map_err(|e| e.to_string())?;
    let mut out = std::fs::File::create(&new.0).map_err(|e| e.to_string())?;
    std::io::copy(&mut entry, &mut out).map_err(|e| format!("Could not unpack ffmpeg: {e}"))?;
    drop(out);
    version(&new.0)?;
    if progress.cancelled() { return Err("Cancelled".into()); }

    // A running program cannot be written over on Windows, but it can be renamed.
    let _ = std::fs::remove_file(&old);
    let had = target.is_file();
    if had { std::fs::rename(&target, &old).map_err(|e| format!("The old ffmpeg could not be replaced: {e}"))?; }
    if let Err(e) = std::fs::rename(&new.0, &target) {
        if had { let _ = std::fs::rename(&old, &target); }
        return Err(format!("ffmpeg could not be put in place: {e}"));
    }
    let _ = std::fs::remove_file(&old);
    Ok(())
}

/// The card's contents.
pub fn settings(ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    ui.label("Videos are played, and saved animations are made, with ffmpeg.");
    let (checking, last, installing, error) = {
        let s = state();
        (s.checking, s.last.clone(), s.installing.clone(), s.install_error.clone())
    };
    // The first look at the page, and after an install.
    if last.is_none() && !checking && installing.is_none() { check(&ctx); }

    match last.as_deref() {
        _ if checking || last.is_none() && installing.is_none() => {
            ui.horizontal(|ui| { ui.spinner(); ui.label("Loading test videos…"); });
        }
        Some(Ok(found)) => report(ui, found),
        Some(Err(e)) => { ui.label(RichText::new(e).color(Color32::LIGHT_RED)); }
        None => {}
    }

    if let Some(progress) = &installing {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(progress.text());
            if ui.button("Cancel").clicked() { progress.cancel(); }
        });
        ctx.request_repaint_after(Duration::from_millis(200));
    } else {
        ui.horizontal(|ui| {
            if cfg!(windows) {
                let here = player::beside_app().is_some_and(|p| p.is_file());
                let label = if here { "Download again" } else { "Install ffmpeg" };
                if ui.add_enabled(!checking, egui::Button::new(label))
                    .on_hover_text("About 110 MB from gyan.dev. ffmpeg.exe is put beside this app, and is used before one on PATH.")
                    .clicked() { install(&ctx); }
            }
            if ui.add_enabled(!checking, egui::Button::new("Check again")).clicked() { check(&ctx); }
        });
        if !cfg!(windows) {
            let how = if cfg!(target_os = "macos") { "Install it with Homebrew: brew install ffmpeg" } else { "Install it with your system's package manager." };
            ui.label(RichText::new(how).color(MUTED));
        }
    }
    if let Some(e) = error { ui.label(RichText::new(e).color(Color32::LIGHT_RED)); }
}

fn report(ui: &mut Ui, found: &Found) {
    let good = Color32::from_rgb(110, 210, 130);
    let failed = found.clips.iter().filter(|c| c.is_err()).count() + usize::from(!found.thumbnail) + usize::from(found.animation.is_err());
    let (text, colour) = match failed {
        0 => ("Every video type loads.".to_string(), good),
        n => (format!("{n} of {} checks failed. Point at a red entry to see why.", found.clips.len() + 2), Color32::LIGHT_RED),
    };
    ui.label(RichText::new(text).strong().color(colour));

    let entry = |ui: &mut Ui, name: &str, result: Result<(), &str>| {
        let (mark, colour) = match result {
            Ok(()) => (egui_phosphor::regular::CHECK, good),
            Err(_) => (egui_phosphor::regular::X, Color32::LIGHT_RED),
        };
        let shown = ui.label(RichText::new(format!("{mark} {name}")).color(colour));
        if let Err(e) = result { shown.on_hover_text(e); }
    };
    egui::Grid::new("ffmpeg_checks").num_columns(2).spacing(vec2(18.0, 6.0)).show(ui, |ui| {
        // A row for each file type.
        let mut at = 0;
        while at < CLIPS.len() {
            let ext = CLIPS[at].0;
            let count = CLIPS[at..].iter().take_while(|c| c.0 == ext).count();
            ui.label(RichText::new(format!(".{ext}")).monospace());
            ui.horizontal_wrapped(|ui| {
                for (clip, result) in CLIPS[at..at + count].iter().zip(&found.clips[at..]) {
                    entry(ui, clip.1, result.as_ref().map(|_| ()).map_err(String::as_str));
                }
            });
            ui.end_row();
            at += count;
        }
        ui.label("Also");
        ui.horizontal_wrapped(|ui| {
            entry(ui, "Tile thumbnails", if found.thumbnail { Ok(()) } else { Err("No picture could be made from a video") });
            entry(ui, "Saving animations", found.animation.as_ref().map(|_| ()).map_err(String::as_str));
        });
        ui.end_row();
    });
    ui.add(egui::Label::new(RichText::new(format!("{}\n{}", found.version, found.place)).color(MUTED)).wrap());
}
