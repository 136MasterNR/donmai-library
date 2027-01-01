//! Translation of Japanese text in still pictures, drawn over them in every viewer. A helper program that
//! the app runs does the work (`engine`), with Danbooru's notes behind it (`notes`). Files in the library are never changed: finished
//! pages are cached in its `translations` folder.
mod engine;
mod install;
mod logfile;
mod models;
mod notes;

use super::*;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::{atomic::{AtomicBool, Ordering}, Arc};
use std::time::{Duration, Instant};
use egui_phosphor::regular as icon;
use engine::Settings;
use logfile::log;

/// Library pictures failing in a row before the background run gives up.
const GIVE_UP: u32 = 3;
/// The most pictures a viewer keeps results for in memory. Older ones come back from the cache on disk.
const KEPT: usize = 40;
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
    /// Has Japanese text, and is not translated yet.
    Detected,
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
    /// Looking in the cache.
    Checking,
    /// Not yet looked at for Japanese text.
    Undetected,
    Detecting,
    /// Looking for text failed. It is not tried again until the viewer is opened again.
    Undetectable,
    /// Has Japanese text, ready to be translated.
    Waiting,
    Working,
    Image { decoded: Option<egui::ColorImage>, texture: Option<egui::TextureHandle> },
    NoJapanese,
    Skipped,
    Notes(Vec<notes::Note>, egui::Vec2),
    Failed(String),
}

struct Entry { pic: Pic, state: State }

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
    /// Translate was pressed in the open viewer: its pictures are translated as they come, until it closes.
    on: bool,
    /// The pictures this viewer has shown, the latest last. Their results stay in memory.
    recent: VecDeque<String>,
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
    /// The level whose Uninstall was clicked once.
    removing: Option<&'static str>,
    /// The latest failure, for Settings.
    error: Option<String>,
}

impl Translator {
    pub fn new(cfg: &serde_json::Value) -> Self {
        let (send, receive) = mpsc::channel();
        let text = |name: &str, or: &str| cfg[name].as_str().unwrap_or(or).to_string();
        let settings = Settings { level: text("translate_level", "fast"), target: text("translate_to", "en"), sfx: cfg["translate_sfx"].as_bool().unwrap_or(false) };
        Translator { settings, used: Instant::now(), enabled: cfg["translate"].as_bool().unwrap_or(false), background: cfg["translate_library"].as_bool().unwrap_or(false),
            on: false, recent: Default::default(), entries: Default::default(), now: None, on_screen: None, ahead: vec![], video: false, job: None, send, receive,
            backlog: Default::default(), visited: Default::default(), stale: true, paused: None, failures: 0, download: None, removing: None, error: None,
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
        self.recent.retain(|t| *t != tag);
        self.recent.push_back(tag.clone());
        if self.recent.len() > KEPT { self.recent.pop_front(); }
        let on = self.on;
        match &mut self.entries.get_mut(&tag)?.state {
            State::Image { decoded, texture } => {
                if let Some(img) = decoded.take() { *texture = Some(ctx.load_texture("translated", img, egui::TextureOptions::LINEAR)); }
                texture.as_ref().filter(|_| on).map(egui::load::SizedTexture::from_handle)
            }
            _ => None,
        }
    }

    /// Draws Danbooru's notes over the picture at `at`. `flip` is the viewer's upside-down turn.
    pub fn draw_notes(&self, painter: &egui::Painter, at: Rect, flip: bool) {
        if !self.on || !self.enabled { return; }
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

    /// The button at the top of the viewer, and its key, T. It is there only for a picture that Japanese text
    /// was found in, or that has been translated.
    pub fn controls(&mut self, ui: &mut Ui, stage: Rect, shown: bool) {
        if !self.enabled { return; }
        let Some(tag) = self.on_screen.clone() else { return };
        let ready = self.downloaded.contains(&self.settings.level) && engine::missing().is_none();
        let on = self.on;
        let Some(entry) = self.entries.get_mut(&tag) else { return };
        let (label, tip) = match &entry.state {
            State::Checking | State::Undetected | State::Detecting | State::Undetectable | State::NoJapanese | State::Skipped => return,
            State::Image { .. } | State::Notes(..) => (if on { "Show original" } else { "Translate" }, String::new()),
            _ if !ready => return,
            _ if !on => ("Translate", String::new()),
            State::Waiting | State::Working => ("Translating…", "Click to stop".to_string()),
            State::Failed(why) => ("Retry", why.clone()),
        };
        let key = !ui.ctx().wants_keyboard_input() && ui.input(|x| x.key_pressed(egui::Key::T) && x.modifiers.is_none());
        let clicked = shown && {
            // Top centre, the size of the Save button.
            let at = Rect::from_center_size(pos2(stage.center().x, stage.top() + 44.0), vec2(180.0, 46.0));
            let text = RichText::new(format!("{}  {label}", icon::TRANSLATE)).size(18.0).strong().color(Color32::BLACK);
            let button = egui::Button::new(text).fill(Color32::WHITE).stroke(egui::Stroke::new(1.5_f32, Color32::BLACK)).rounding(23.0);
            let button = ui.put(at, button);
            let button = if tip.is_empty() { button } else { button.on_hover_text(tip) };
            button.clicked()
        };
        if !(key || clicked) { return; }
        match entry.state {
            State::Failed(_) if on => entry.state = State::Waiting,
            _ => {
                self.on = !on;
                // Pressing Translate on a picture that failed earlier tries it again.
                if self.on && matches!(entry.state, State::Failed(_)) { entry.state = State::Waiting; }
            }
        }
        ui.ctx().request_repaint();
    }

    fn look_up(&mut self, ctx: &egui::Context, pic: Pic) {
        if self.entries.contains_key(&pic.tag) { return; }
        let (send, ctx, work) = (self.send.clone(), ctx.clone(), pic.clone());
        let limit = ctx.input(|x| x.max_texture_side) as u32;
        let settings = self.settings.clone();
        self.entries.insert(pic.tag.clone(), Entry { pic, state: State::Checking });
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

    fn uninstall(&mut self, level: &str) {
        self.error = models::uninstall(level).err();
        if let Some(why) = &self.error { log(why); }
        // Even a partly removed model is not to be used.
        self.downloaded.retain(|l| l != level);
        if let Err(e) = save_config(serde_json::json!({ "translate_downloaded": self.downloaded })) { log(format!("could not save the settings: {e}")); }
        self.entries.clear();
        self.visited.clear();
        (self.stale, self.paused, self.failures) = (true, None, 0);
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

    /// `detect` only looks for Japanese text, without translating.
    fn start(&mut self, ctx: &egui::Context, pic: Pic, detect: bool, background: bool) {
        let Some(dir) = CACHE.lock().ok().and_then(|c| c.clone()) else { return };
        let cancel = Arc::new(AtomicBool::new(false));
        self.job = Some(Job { tag: pic.tag.clone(), cancel: cancel.clone(), background });
        let (send, ctx) = (self.send.clone(), ctx.clone());
        let limit = ctx.input(|x| x.max_texture_side) as u32;
        let settings = self.settings.clone();
        let ready = self.downloaded.contains(&settings.level);
        std::thread::spawn(move || {
            let _t = perf::time(format!("{} (background) {}", if detect { "detect text" } else { "translate" }, pic.tag));
            let outcome = if detect { look_for_text(&pic, &dir, &settings, limit, &cancel) } else { work(&pic, &dir, &settings, ready, background, limit, &cancel) };
            let _ = send.send((pic.tag, true, outcome));
            ctx.request_repaint();
        });
    }

    /// Once a frame, after the viewers: takes in results, drops what is no longer near, starts what is next.
    pub fn pump(&mut self, ctx: &egui::Context, lib: &Path, viewing: bool) {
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
                Outcome::Miss => State::Undetected,
                Outcome::Detected | Outcome::Cached => State::Waiting,
                Outcome::Image(img) => State::Image { decoded: Some(img), texture: None },
                Outcome::NoJapanese => State::NoJapanese,
                Outcome::Skipped => State::Skipped,
                Outcome::Notes(notes, size) => State::Notes(notes, size),
                Outcome::Failed { text, .. } => match entry.state {
                    State::Detecting => State::Undetectable,
                    State::Working => State::Failed(text),
                    // A background job failing says nothing about whether there is text here.
                    _ => continue,
                },
            };
        }
        // A closed viewer forgets its pictures, and the next one starts with the originals.
        if !viewing {
            self.on = false;
            self.entries.clear();
            self.recent.clear();
            self.on_screen = None;
        }
        if !self.enabled {
            self.stop();
            if self.job.is_none() && self.download.is_none() { engine::stop(); }
            self.entries.clear();
            self.on_screen = None;
            return;
        }
        if self.on { for pic in &ahead { self.look_up(ctx, pic.clone()); } }
        // What the viewer has shown stays, and failures with it, so they are not retried by themselves.
        let on_screen = self.on_screen.take();
        let working = self.job.as_ref().map(|j| j.tag.clone());
        let near = |tag: &String| Some(tag) == on_screen.as_ref() || Some(tag) == working.as_ref() || ahead.iter().any(|p| &p.tag == tag);
        let recent = &self.recent;
        self.entries.retain(|tag, _| near(tag) || recent.contains(tag));
        // A download has the helper to itself.
        if self.job.is_some() || self.download.is_some() { return; }
        // The picture on screen first, then the pages after it, then the library. Text is looked for as soon as
        // a picture is shown, as that decides whether it gets the button; translating waits for the button.
        let ready = self.downloaded.contains(&self.settings.level) && engine::missing().is_none();
        let on = self.on;
        let wanted = |e: &Entry| match e.state { State::Undetected => ready, State::Waiting => on, _ => false };
        let next = on_screen.iter().chain(ahead.iter().map(|p| &p.tag)).find(|t| self.entries.get(*t).is_some_and(wanted)).cloned();
        if let Some(entry) = next.and_then(|tag| self.entries.get_mut(&tag)) {
            let detect = matches!(entry.state, State::Undetected);
            entry.state = if detect { State::Detecting } else { State::Working };
            let pic = entry.pic.clone();
            self.start(ctx, pic, detect, false);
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
    if dir.join(format!("{key}.text")).is_file() { return Outcome::Detected; }
    Outcome::Miss
}

fn keep(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let part = dir.join(format!("{name}.part"));
    std::fs::write(&part, bytes)?;
    std::fs::rename(part, dir.join(name))
}

/// Finds out whether a picture has Japanese text, and remembers the answer.
fn look_for_text(pic: &Pic, dir: &Path, settings: &Settings, limit: u32, cancel: &AtomicBool) -> Outcome {
    let failed = |text: String, unavailable: bool| Outcome::Failed { text, unavailable };
    let bytes = match pic.read() { Ok(b) => b, Err(e) => return failed(e, false) };
    let key = key(&bytes, settings);
    match cached(dir, &key, &bytes, false, limit) {
        Outcome::Miss => {}
        found => return found,
    }
    match engine::detect(&bytes, settings, cancel) {
        Ok(found) => {
            let name = format!("{key}.{}", if found { "text" } else { "none" });
            if let Err(e) = keep(dir, &name, b"") { log(format!("could not cache {name}: {e}")); }
            if found { Outcome::Detected } else { Outcome::NoJapanese }
        }
        Err(e) => failed(e.text, e.unavailable),
    }
}

fn work(pic: &Pic, dir: &Path, settings: &Settings, ready: bool, background: bool, limit: u32, cancel: &AtomicBool) -> Outcome {
    let failed = |text: String| Outcome::Failed { text, unavailable: false };
    let bytes = match pic.read() { Ok(b) => b, Err(e) => return failed(e) };
    let key = key(&bytes, settings);
    match cached(dir, &key, &bytes, background, limit) {
        Outcome::Miss | Outcome::Detected => {}
        found => return found,
    }
    let translated = if ready {
        engine::translate(&bytes, settings, cancel)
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
                // A work may mix videos and pictures. A Danbooru post's notes belong to its first picture.
                let mut post = danbooru(item.id);
                let first = image_path(&self.lib, item);
                let rest = item.pages().into_iter().map(|p| self.lib.join("images").join(p));
                for path in std::iter::once(first).chain(rest) {
                    if player::is_video(&path.to_string_lossy()) { continue; }
                    let post = post.take();
                    let pic = Pic::file(path, post);
                    if !t.visited.contains(&pic.tag) { backlog.push_back(pic); }
                }
            }
            t.backlog = backlog;
        }
        t.video = playing || (t.video && viewing);
        if playing && t.job.is_none() && t.download.is_none() { engine::stop(); }
        t.pump(ctx, &self.lib, viewing);
    }

    /// The translator's card in Settings.
    pub fn translate_settings(&mut self, ui: &mut Ui) {
        use crate::settings::toggle_row;
        let t = &mut self.translator;
        let mut changed = toggle_row(ui, "Translate Japanese pictures", "Pictures with Japanese text get a Translate button in the viewer. T does the same.", &mut t.enabled);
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
        let (mut wanted, mut unwanted) = (None, None);
        // The helper's files cannot be removed from under a job.
        let idle = t.job.is_none() && t.download.is_none() && !install::running();
        for (id, label) in LEVELS {
            let have = t.downloaded.iter().any(|l| l == id);
            ui.horizontal(|ui| {
                let button = egui::Button::new(if have { "Download again" } else { "Download" });
                if ui.add_enabled(t.download.is_none() && engine::missing().is_none() && !install::running(), button).clicked() { wanted = Some(id); }
                if models::present(id) {
                    let sure = t.removing == Some(id);
                    let button = egui::Button::new(if sure { "Confirm uninstall" } else { "Uninstall" });
                    if ui.add_enabled(idle, button).on_hover_text("Removes this level's model. Shared models go with the last one.").clicked() {
                        if sure { unwanted = Some(id); } else { t.removing = Some(id); }
                    }
                }
                ui.label(if have { format!("{label} · downloaded") } else { label.to_string() });
            });
        }
        if let Some(id) = wanted { t.removing = None; t.download(ui.ctx(), id); }
        if let Some(id) = unwanted { t.removing = None; t.uninstall(id); }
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
