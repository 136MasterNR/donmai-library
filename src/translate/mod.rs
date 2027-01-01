//! Translation of Japanese text in still pictures, drawn over them in every viewer. A helper program that
//! the app runs does the work (`engine`), with Danbooru's notes behind it (`notes`). Files in the library are never changed: finished
//! pages are cached in its `translations` folder.
mod engine;
mod install;
mod logfile;
mod notes;

use super::*;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::{atomic::{AtomicBool, Ordering}, Arc};
use std::time::{Duration, Instant};
use engine::Settings;
use logfile::log;

/// Library pictures failing in a row before the background run gives up.
const GIVE_UP: u32 = 3;
/// How long the models stay loaded with nothing to do.
const IDLE: Duration = Duration::from_secs(180);
/// The levels, each with what it asks of the graphics card.
const LEVELS: [(&str, &str); 3] = [("fast", "Fast: a small translation model"), ("balanced", "Balanced: a larger model"), ("accurate", "Accurate: sees the page, needs the most memory")];
const LANGUAGES: [(&str, &str); 8] = [("en", "English"), ("zh-Hans", "Chinese (simplified)"), ("zh-Hant", "Chinese (traditional)"), ("ko", "Korean"), ("es", "Spanish"), ("fr", "French"), ("de", "German"), ("ru", "Russian")];

#[derive(Clone)]
pub enum Source { File(PathBuf), Bytes(Arc<[u8]>) }

/// A picture that can be translated.
#[derive(Clone)]
pub struct Pic {
    tag: String,
    source: Source,
    /// The Danbooru post, for its notes.
    post: Option<u64>,
}

impl Pic {
    pub fn file(path: PathBuf, post: Option<u64>) -> Self {
        Pic { tag: path.display().to_string(), source: Source::File(path), post }
    }

    /// Known by where its bytes are, which stays its own for as long as they are held here.
    pub fn bytes(bytes: Arc<[u8]>, post: Option<u64>) -> Self {
        Pic { tag: format!("mem:{:p}:{}", bytes.as_ptr(), bytes.len()), source: Source::Bytes(bytes), post }
    }

    fn read(&self) -> Result<Arc<[u8]>, String> {
        match &self.source {
            Source::File(p) => std::fs::read(p).map(Arc::from).map_err(|e| e.to_string()),
            Source::Bytes(b) => Ok(b.clone()),
        }
    }
}

enum Outcome {
    /// Not in the cache.
    Miss,
    Image(egui::ColorImage),
    /// Done, by a background job that shows nothing.
    Cached,
    NoJapanese,
    /// A GIF, taken as an animation and left alone.
    Skipped,
    Notes(Vec<notes::Note>, egui::Vec2),
    Failed { text: String, unavailable: bool },
}

enum State {
    Checking,
    Waiting,
    Working,
    Image { decoded: Option<egui::ColorImage>, texture: Option<egui::TextureHandle> },
    NoJapanese,
    Skipped,
    Notes(Vec<notes::Note>, egui::Vec2),
    Failed(String),
}

struct Entry { pic: Pic, state: State, force: bool }

struct Job { tag: String, cancel: Arc<AtomicBool>, background: bool }

/// A level's models being fetched.
struct Download { level: String, cancel: Arc<AtomicBool>, done: mpsc::Receiver<Result<(), String>> }

pub struct Translator {
    pub enabled: bool,
    /// Translate the rest of the library while nothing else is wanted.
    pub background: bool,
    settings: Settings,
    /// When the last job ended.
    used: Instant,
    /// The originals are shown for now.
    original: bool,
    entries: HashMap<String, Entry>,
    /// The picture the viewer drew in this frame.
    now: Option<Pic>,
    on_screen: Option<String>,
    /// The pages likely to be wanted next.
    ahead: Vec<Pic>,
    /// A video is playing, so no background work starts.
    video: bool,
    job: Option<Job>,
    send: mpsc::Sender<(String, bool, Outcome)>,
    receive: mpsc::Receiver<(String, bool, Outcome)>,
    backlog: VecDeque<Pic>,
    visited: HashSet<String>,
    /// The backlog is to be listed again.
    pub stale: bool,
    /// Why background work has stopped.
    paused: Option<String>,
    failures: u32,
    download: Option<Download>,
    /// The levels whose models were downloaded here; only these translate.
    downloaded: Vec<String>,
    /// The latest failure, for Settings.
    error: Option<String>,
}

impl Translator {
    pub fn new(cfg: &serde_json::Value) -> Self {
        let (send, receive) = mpsc::channel();
        let text = |name: &str, or: &str| cfg[name].as_str().unwrap_or(or).to_string();
        let settings = Settings { level: text("translate_level", "fast"), target: text("translate_to", "en"), sfx: cfg["translate_sfx"].as_bool().unwrap_or(false) };
        Translator { settings, used: Instant::now(), enabled: cfg["translate"].as_bool().unwrap_or(false), background: cfg["translate_library"].as_bool().unwrap_or(false),
            original: false, entries: Default::default(), now: None, on_screen: None, ahead: vec![], video: false, job: None, send, receive,
            backlog: Default::default(), visited: Default::default(), stale: true, paused: None, failures: 0, download: None, error: None,
            downloaded: cfg["translate_downloaded"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect() }
    }

    /// Called by a viewer's picture closure with the still picture it is about to draw.
    pub fn show(&mut self, pic: Pic) {
        if self.enabled { self.now = Some(pic); }
    }

    /// Called by a viewer with the pages after the open one.
    pub fn ahead(&mut self, pics: impl IntoIterator<Item = Pic>) {
        if self.enabled { self.ahead.extend(pics); }
    }

    /// Before a viewer draws its picture.
    pub fn begin(&mut self) { self.now = None; }

    /// After it: notes what is on screen and gives its translated page, if that is to be drawn instead.
    pub fn replace(&mut self, ctx: &egui::Context) -> Option<egui::load::SizedTexture> {
        // Nothing to translate in a viewer means a video, or a page still loading.
        self.video = self.now.is_none();
        let pic = self.now.take()?;
        let tag = pic.tag.clone();
        self.on_screen = Some(tag.clone());
        self.look_up(ctx, pic);
        let original = self.original;
        match &mut self.entries.get_mut(&tag)?.state {
            State::Image { decoded, texture } => {
                if let Some(img) = decoded.take() { *texture = Some(ctx.load_texture("translated", img, egui::TextureOptions::LINEAR)); }
                texture.as_ref().filter(|_| !original).map(egui::load::SizedTexture::from_handle)
            }
            _ => None,
        }
    }

    /// Draws Danbooru's notes over the picture at `at`. `flip` is the viewer's upside-down turn.
    pub fn draw_notes(&self, painter: &egui::Painter, at: Rect, flip: bool) {
        if self.original || !self.enabled { return; }
        let Some(State::Notes(notes, size)) = self.on_screen.as_ref().and_then(|t| self.entries.get(t)).map(|e| &e.state) else { return };
        let scale = at.width() / size.x.max(1.0);
        for note in notes {
            let (mut min, own) = (at.min + vec2(note.x, note.y) * scale, vec2(note.width, note.height) * scale);
            if flip { min = pos2(at.left() + at.right() - min.x - own.x, at.top() + at.bottom() - min.y - own.y); }
            let area = Rect::from_min_size(min, own);
            // The largest size that fits the box; a small box grows around its middle.
            let mut size = (own.y / 3.0).clamp(9.0, 22.0);
            let words = loop {
                let words = painter.layout(note.text.clone(), FontId::proportional(size), Color32::BLACK, (own.x - 4.0).max(70.0));
                if size <= 9.0 || words.size().y <= own.y { break words; }
                size -= 1.0;
            };
            let paper = Rect::from_center_size(area.center(), area.size().max(words.size() + vec2(6.0, 4.0)));
            painter.rect_filled(paper, 4.0, Color32::from_white_alpha(240));
            painter.galley(paper.center() - words.size() / 2.0, words, Color32::BLACK);
        }
    }

    /// The button over the viewer, and its key, T.
    pub fn controls(&mut self, ui: &mut Ui, stage: Rect, shown: bool) {
        if !self.enabled { return; }
        let Some(tag) = self.on_screen.clone() else { return };
        let key = !ui.ctx().wants_keyboard_input() && ui.input(|x| x.key_pressed(egui::Key::T) && x.modifiers.is_none());
        if key { self.original = !self.original; }
        if !shown { return; }
        let original = self.original;
        let Some(entry) = self.entries.get_mut(&tag) else { return };
        let (label, tip, retry) = match &entry.state {
            State::Checking | State::Skipped => return,
            State::Waiting | State::Working => ("Translating…".to_string(), String::new(), None),
            State::Image { .. } => ((if original { "Show translation" } else { "Show original" }).to_string(), "T".to_string(), None),
            State::Notes(..) => ((if original { "Show Danbooru notes" } else { "Danbooru notes · Show original" }).to_string(), "T".to_string(), Some("Try the model")),
            State::NoJapanese => ("No Japanese found".to_string(), String::new(), Some("Translate anyway")),
            State::Failed(e) => ("Not translated".to_string(), e.clone(), Some("Retry")),
        };
        let button = |text: &str| egui::Button::new(RichText::new(text).size(13.0).color(Color32::WHITE)).fill(Color32::from_black_alpha(200)).rounding(13.0);
        let width = 230.0;
        let at = Rect::from_center_size(pos2(stage.center().x, stage.top() + 56.0), vec2(width, 26.0));
        let main = ui.put(at, button(&label));
        let main = if tip.is_empty() { main } else { main.on_hover_text(tip) };
        if main.clicked() { self.original = !self.original; }
        if let Some(text) = retry {
            if ui.put(Rect::from_center_size(at.center() + vec2(0.0, 30.0), vec2(140.0, 24.0)), button(text)).clicked() {
                // Only a page already found to hold no Japanese is forced.
                entry.force |= matches!(entry.state, State::NoJapanese);
                entry.state = State::Waiting;
                ui.ctx().request_repaint();
            }
        }
    }

    fn look_up(&mut self, ctx: &egui::Context, pic: Pic) {
        if self.entries.contains_key(&pic.tag) { return; }
        let (send, ctx, work) = (self.send.clone(), ctx.clone(), pic.clone());
        let limit = ctx.input(|x| x.max_texture_side) as u32;
        let settings = self.settings.clone();
        self.entries.insert(pic.tag.clone(), Entry { pic, state: State::Checking, force: false });
        std::thread::spawn(move || {
            let outcome = match (work.read(), CACHE.lock().ok().and_then(|c| c.clone())) {
                (Ok(bytes), Some(dir)) => cached(&dir, &key(&bytes, &settings), &bytes, false, limit),
                _ => Outcome::Miss,
            };
            let _ = send.send((work.tag, false, outcome));
            ctx.request_repaint();
        });
    }

    fn download(&mut self, ctx: &egui::Context, level: &str) {
        let cancel = Arc::new(AtomicBool::new(false));
        let (send, done) = mpsc::channel();
        self.download = Some(Download { level: level.to_string(), cancel: cancel.clone(), done });
        self.error = None;
        let (level, ctx) = (level.to_string(), ctx.clone());
        log(format!("model download asked for: {level}"));
        std::thread::spawn(move || {
            let _ = send.send(engine::download(&level, &cancel).map_err(|e| e.text));
            ctx.request_repaint();
        });
    }

    /// Takes in a download that ended.
    fn downloads(&mut self, ctx: &egui::Context) {
        let Some(download) = &self.download else { return };
        let result = match download.done.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return ctx.request_repaint_after(Duration::from_millis(500)),
            Err(mpsc::TryRecvError::Disconnected) => Err("The download ended unexpectedly".to_string()),
        };
        let Some(download) = self.download.take() else { return };
        self.used = Instant::now();
        match result {
            Ok(()) => {
                log(format!("models ready: {}", download.level));
                if !self.downloaded.contains(&download.level) { self.downloaded.push(download.level); }
                if let Err(e) = save_config(serde_json::json!({ "translate_downloaded": self.downloaded })) { log(format!("could not save the settings: {e}")); }
                // Pages that failed for want of the models are tried again.
                self.entries.clear();
                self.visited.clear();
                (self.stale, self.paused, self.failures) = (true, None, 0);
            }
            Err(why) => {
                log(format!("model download for {} failed: {why}", download.level));
                if !download.cancel.load(Ordering::Relaxed) { self.error = Some(why); }
            }
        }
    }

    fn start(&mut self, ctx: &egui::Context, pic: Pic, force: bool, background: bool) {
        let Some(dir) = CACHE.lock().ok().and_then(|c| c.clone()) else { return };
        let cancel = Arc::new(AtomicBool::new(false));
        self.job = Some(Job { tag: pic.tag.clone(), cancel: cancel.clone(), background });
        let (send, ctx) = (self.send.clone(), ctx.clone());
        let limit = ctx.input(|x| x.max_texture_side) as u32;
        let settings = self.settings.clone();
        let ready = self.downloaded.contains(&settings.level);
        std::thread::spawn(move || {
            let _t = perf::time(format!("translate (background) {}", pic.tag));
            let outcome = work(&pic, &dir, &settings, ready, force, background, limit, &cancel);
            let _ = send.send((pic.tag, true, outcome));
            ctx.request_repaint();
        });
    }

    /// Once a frame, after the viewers: takes in results, drops what is no longer near, starts what is next.
    pub fn pump(&mut self, ctx: &egui::Context, lib: &Path) {
        if let Ok(mut c) = CACHE.lock() { *c = Some(lib.join("translations")); }
        let ahead = std::mem::take(&mut self.ahead);
        self.downloads(ctx);
        if install::just_installed() {
            // A new helper keeps its models in its own folder, so they are to be downloaded for it.
            self.downloaded.clear();
            if let Err(e) = save_config(serde_json::json!({ "translate_downloaded": self.downloaded })) { log(format!("could not save the settings: {e}")); }
            self.entries.clear();
            self.visited.clear();
            (self.stale, self.paused, self.failures, self.error) = (true, None, 0, None);
        }
        while let Ok((tag, job, outcome)) = self.receive.try_recv() {
            let background = job && self.job.as_ref().is_some_and(|j| j.background);
            if job { (self.job, self.used) = (None, Instant::now()); }
            if let Outcome::Failed { text, .. } = &outcome {
                log(format!("not translated: {tag}: {text}"));
                self.error = Some(text.clone());
            }
            if background {
                match &outcome {
                    Outcome::Failed { text, unavailable } => {
                        self.failures += 1;
                        if *unavailable || self.failures >= GIVE_UP { self.paused = Some(text.clone()); }
                    }
                    _ => self.failures = 0,
                }
            }
            let Some(entry) = self.entries.get_mut(&tag) else { continue };
            // A late lookup must not undo what a job has since found.
            if !job && !matches!(entry.state, State::Checking) { continue; }
            entry.state = match outcome {
                Outcome::Miss | Outcome::Cached => State::Waiting,
                Outcome::Image(img) => State::Image { decoded: Some(img), texture: None },
                Outcome::NoJapanese => State::NoJapanese,
                Outcome::Skipped => State::Skipped,
                Outcome::Notes(notes, size) => State::Notes(notes, size),
                Outcome::Failed { text, .. } => State::Failed(text),
            };
        }
        if !self.enabled {
            self.stop();
            if self.job.is_none() && self.download.is_none() { engine::stop(); }
            self.entries.clear();
            self.on_screen = None;
            return;
        }
        for pic in &ahead { self.look_up(ctx, pic.clone()); }
        // Textures are only held for what is near. Failures are remembered, so they are not retried by themselves.
        let on_screen = self.on_screen.take();
        let working = self.job.as_ref().map(|j| j.tag.clone());
        let near = |tag: &String| Some(tag) == on_screen.as_ref() || Some(tag) == working.as_ref() || ahead.iter().any(|p| &p.tag == tag);
        let failed = |s: &State| matches!(s, State::Failed(_) | State::Notes(..));
        // Their bytes are held too, so only so many.
        let room = self.entries.values().filter(|e| failed(&e.state)).count() <= 40;
        self.entries.retain(|tag, e| near(tag) || (room && failed(&e.state)));
        // A download has the helper to itself.
        if self.job.is_some() || self.download.is_some() { return; }
        // The picture on screen first, then the pages after it, then the library.
        let next = on_screen.iter().chain(ahead.iter().map(|p| &p.tag)).find(|t| self.entries.get(*t).is_some_and(|e| matches!(e.state, State::Waiting))).cloned();
        if let Some(entry) = next.and_then(|tag| self.entries.get_mut(&tag)) {
            entry.state = State::Working;
            let (pic, force) = (entry.pic.clone(), entry.force);
            self.start(ctx, pic, force, false);
        } else if self.background && self.paused.is_none() && !self.video {
            if let Some(pic) = self.backlog.pop_front() {
                self.visited.insert(pic.tag.clone());
                self.start(ctx, pic, false, true);
            }
        }
        // Nothing was started: free the models' memory for a video, or after a while with nothing to do.
        if self.job.is_none() && engine::running() {
            if self.used.elapsed() >= IDLE { engine::stop(); } else { ctx.request_repaint_after(IDLE - self.used.elapsed().min(IDLE)); }
        }
    }

    /// Stops the job under way.
    pub fn stop(&mut self) {
        if let Some(job) = &self.job { job.cancel.store(true, Ordering::Relaxed); }
    }
}

/// The button that downloads and saves the helper, with its progress.
fn install_row(ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    match install::state() {
        install::State::Running { step, progress } => {
            ui.horizontal(|ui| {
                ui.spinner();
                if ui.button("Cancel").clicked() { progress.cancel(); }
                ui.label(step);
                ui.label(RichText::new(progress.text()).color(MUTED));
            });
            ctx.request_repaint_after(Duration::from_millis(250));
        }
        state => {
            if let install::State::Failed(why) = state { ui.add(egui::Label::new(RichText::new(why).color(Color32::LIGHT_RED).size(12.0)).wrap()); }
            let label = if engine::missing().is_none() { "Reinstall translator" } else { "Install translator" };
            if ui.add_enabled(cfg!(windows), egui::Button::new(label)).on_hover_text("Downloads the translator from GitHub and confirms its attestation.").clicked() { install::start(&ctx); }
        }
    }
}

/// Where finished pages are kept; set from the library folder each frame.
static CACHE: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

/// The file and the settings it was translated with, so that a changed setting does not show an old result.
fn key(bytes: &[u8], settings: &Settings) -> String {
    let settings = format!("{:x}", md5::compute(format!("{}|{}|{}", settings.level, settings.target, settings.sfx)));
    format!("{:x}-{}", md5::compute(bytes), &settings[..8])
}

fn decode(png: &[u8], limit: u32) -> Outcome {
    let Ok(mut img) = image::load_from_memory(png) else { return Outcome::Failed { text: "The translated page could not be read".into(), unavailable: false } };
    if img.width() > limit || img.height() > limit { img = img.resize(limit, limit, image::imageops::FilterType::Triangle); }
    let rgba = img.into_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Outcome::Image(egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()))
}

fn cached(dir: &Path, key: &str, bytes: &[u8], background: bool, limit: u32) -> Outcome {
    // GIFs are taken as animations, and left alone.
    if matches!(image::guess_format(bytes), Ok(image::ImageFormat::Gif)) { return Outcome::Skipped; }
    let page = dir.join(format!("{key}.png"));
    if page.is_file() {
        if background { return Outcome::Cached; }
        if let Ok(png) = std::fs::read(page) { return decode(&png, limit); }
    }
    if dir.join(format!("{key}.none")).is_file() { return Outcome::NoJapanese; }
    Outcome::Miss
}

fn keep(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let part = dir.join(format!("{name}.part"));
    std::fs::write(&part, bytes)?;
    std::fs::rename(part, dir.join(name))
}

fn work(pic: &Pic, dir: &Path, settings: &Settings, ready: bool, force: bool, background: bool, limit: u32, cancel: &AtomicBool) -> Outcome {
    let failed = |text: String| Outcome::Failed { text, unavailable: false };
    let bytes = match pic.read() { Ok(b) => b, Err(e) => return failed(e) };
    let key = key(&bytes, settings);
    match cached(dir, &key, &bytes, background, limit) {
        Outcome::Miss => {}
        Outcome::NoJapanese if force => {}
        found => return found,
    }
    let translated = if ready {
        engine::translate(&bytes, settings, force, cancel)
    } else {
        Err(engine::Error { text: "Download this level's model in Settings, under Manga translator".into(), unavailable: true })
    };
    match translated {
        Ok(Some(png)) => {
            if let Err(e) = keep(dir, &format!("{key}.png"), &png) { return failed(e.to_string()); }
            if background { Outcome::Cached } else { decode(&png, limit) }
        }
        Ok(None) => {
            if let Err(e) = keep(dir, &format!("{key}.none"), b"") { log(format!("could not cache {key}.none: {e}")); }
            Outcome::NoJapanese
        }
        Err(e) => {
            // Notes are only for a picture someone is looking at, and are not cached, as people edit them.
            if let Some(post) = pic.post.filter(|_| !background && !cancel.load(Ordering::Relaxed)) {
                let size = image::ImageReader::new(std::io::Cursor::new(&bytes[..])).with_guessed_format().ok().and_then(|r| r.into_dimensions().ok());
                match (size, notes::fetch(post)) {
                    (Some((w, h)), Ok(notes)) if !notes.is_empty() => {
                        // The notes hide the failure on screen, so it is logged here.
                        log(format!("showing Danbooru notes for post {post} instead: {}", e.text));
                        return Outcome::Notes(notes, vec2(w as f32, h as f32));
                    }
                    (_, Err(why)) => log(format!("no Danbooru notes for post {post}: {why}")),
                    _ => {}
                }
            }
            Outcome::Failed { text: e.text, unavailable: e.unavailable }
        }
    }
}

/// A Danbooru post's ID; the library's own numbers for other sites start at 2^40.
pub fn danbooru(id: u64) -> Option<u64> { (id < 1 << 40).then_some(id) }

impl App {
    /// End of the frame: lists the library when background work wants it, and runs the queue.
    pub fn translate_end_frame(&mut self, ctx: &egui::Context) {
        // A video playing, on a tile or in a viewer, holds background work back. An online viewer reports
        // its own through what it draws.
        let playing = self.player.is_some() || self.preview.is_some();
        let viewing = self.open.is_some() || self.browser.view.is_some() || self.addon_viewing();
        let t = &mut self.translator;
        if t.enabled && t.background && t.stale {
            t.stale = false;
            let mut backlog = VecDeque::new();
            for item in &self.items {
                if player::is_video(item.s("file")) { continue; }
                let first = (image_path(&self.lib, item), danbooru(item.id));
                let rest = item.pages().into_iter().map(|p| (self.lib.join("images").join(p), None));
                for (path, post) in std::iter::once(first).chain(rest) {
                    let pic = Pic::file(path, post);
                    if !t.visited.contains(&pic.tag) { backlog.push_back(pic); }
                }
            }
            t.backlog = backlog;
        }
        t.video = playing || (t.video && viewing);
        if playing && t.job.is_none() && t.download.is_none() { engine::stop(); }
        t.pump(ctx, &self.lib);
    }

    /// The translator's card in Settings.
    pub fn translate_settings(&mut self, ui: &mut Ui) {
        use crate::settings::toggle_row;
        let t = &mut self.translator;
        let mut changed = toggle_row(ui, "Translate Japanese pictures", "Automatic. T in the viewer shows the original.", &mut t.enabled);
        ui.separator();
        let background = &mut t.background;
        let enabled = t.enabled;
        let toggled = ui.add_enabled_ui(enabled, |ui| toggle_row(ui, "Translate the library in the background", "Keeps the GPU busy.", background)).inner;
        if toggled { (t.stale, t.paused, t.failures) = (true, None, 0); t.visited.clear(); if !t.background { t.backlog.clear(); if t.job.as_ref().is_some_and(|j| j.background) { t.stop(); } } }
        changed |= toggled;
        ui.separator();
        let before = t.settings.clone();
        ui.add_enabled_ui(enabled, |ui| {
            let name = |list: &[(&str, &'static str)], id: &str| list.iter().find(|(k, _)| *k == id).map_or("Other", |(_, v)| *v);
            egui::ComboBox::from_label("Accuracy").selected_text(name(&LEVELS, &t.settings.level)).width(280.0).show_ui(ui, |ui| {
                for (id, label) in LEVELS { ui.selectable_value(&mut t.settings.level, id.to_string(), label); }
            });
            egui::ComboBox::from_label("Translate into").selected_text(name(&LANGUAGES, &t.settings.target)).width(200.0).show_ui(ui, |ui| {
                for (id, label) in LANGUAGES { ui.selectable_value(&mut t.settings.target, id.to_string(), label); }
            });
            ui.checkbox(&mut t.settings.sfx, "Translate sound effects");
        });
        if t.settings != before {
            // Everything shown was made the old way. The job under way still finishes under its old key.
            t.entries.clear();
            t.visited.clear();
            (t.stale, t.paused, t.failures) = (true, None, 0);
            changed = true;
        }
        ui.separator();
        install_row(ui);
        ui.separator();
        ui.label("Models");
        let mut wanted = None;
        for (id, label) in LEVELS {
            let have = t.downloaded.iter().any(|l| l == id);
            ui.horizontal(|ui| {
                let button = egui::Button::new(if have { "Download again" } else { "Download" });
                if ui.add_enabled(t.download.is_none() && engine::missing().is_none() && !install::running(), button).clicked() { wanted = Some(id); }
                ui.label(if have { format!("{label} · downloaded") } else { label.to_string() });
            });
        }
        if let Some(id) = wanted { t.download(ui.ctx(), id); }
        if let Some(download) = &t.download {
            ui.horizontal(|ui| {
                ui.spinner();
                if ui.button("Cancel").clicked() { download.cancel.store(true, Ordering::Relaxed); }
                let now = engine::progress().unwrap_or_else(|| "Preparing…".into());
                ui.label(RichText::new(format!("{}: {now}", download.level)).color(MUTED));
            });
        }
        if let Some(why) = engine::missing().or_else(|| t.error.clone()) {
            ui.add(egui::Label::new(RichText::new(why).color(Color32::LIGHT_RED).size(12.0)).wrap());
        }
        if ui.add_enabled(logfile::path().is_file(), egui::Button::new("Open translator log")).clicked() {
            let opener = if cfg!(windows) { "explorer" } else if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
            if let Err(e) = std::process::Command::new(opener).arg(logfile::path()).spawn() { self.status = e.to_string(); }
        }
        ui.add(egui::Label::new(RichText::new("Every model runs on this computer's GPU; pictures are never sent anywhere. Download a level's models before using it; they take several gigabytes. Fonts may still be fetched with the first page. If translation fails, Danbooru posts show their notes.").color(MUTED).size(12.0)).wrap());
        if t.enabled && t.background {
            let status = match &t.paused {
                Some(why) => format!("Stopped: {why}"),
                None => format!("{} left", t.backlog.len()),
            };
            ui.horizontal(|ui| {
                if t.paused.is_some() {
                    if ui.button("Resume").clicked() { (t.paused, t.failures, t.stale) = (None, 0, true); }
                } else if ui.button("Stop").clicked() {
                    t.stop();
                    t.paused = Some("by you".into());
                }
                ui.label(RichText::new(status).color(MUTED));
            });
        }
        if changed {
            if let Err(e) = save_config(serde_json::json!({ "translate": t.enabled, "translate_library": t.background,
                "translate_level": t.settings.level, "translate_to": t.settings.target, "translate_sfx": t.settings.sfx })) { self.status = e.to_string(); }
        }
    }
}
