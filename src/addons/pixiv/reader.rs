//! The manga reader: page turning in the Pixiv viewer, for artworks with more than one picture.
//! The first page is the viewer's own picture; this loads the others and draws the controls.
//! The controls themselves, and the page thumbnails, are shared with the Library's viewer (`crate::reader`).
use crate::*;
use crate::reader::{page_controls, page_keys, Thumbs};
use super::api;
use std::{collections::HashMap, sync::{Arc, Condvar, Mutex, atomic::{AtomicBool, AtomicUsize, Ordering}}, time::Duration};

/// Pages kept decoded after the open one. One behind it is kept too.
const AHEAD: usize = 2;
/// Page files downloaded at the same time.
const WORKERS: usize = 3;

enum Slot { Waiting, Loading, Done(Arc<[u8]>), Failed }

/// The files of the pages after the first (which is the viewer's own), all downloaded as soon as Pixiv lists them.
/// Only the files are held; a page is decoded when it is near the open one.
struct Files {
    urls: Vec<String>,
    /// This search's downloads, which outlast the viewer.
    kept: player::Files,
    /// How far each download has got.
    progress: Vec<player::Progress>,
    slots: Mutex<Vec<Slot>>,
    changed: Condvar,
    /// The open page, which is fetched first, then those after it.
    open: AtomicUsize,
    stop: AtomicBool,
}

impl Files {
    fn start(urls: Vec<String>, kept: player::Files, open: usize, ctx: &egui::Context) -> Arc<Self> {
        let files = Arc::new(Files {
            progress: urls.iter().map(|_| Default::default()).collect(),
            slots: Mutex::new((0..urls.len()).map(|_| Slot::Waiting).collect()),
            urls, kept, changed: Condvar::new(), open: AtomicUsize::new(open), stop: AtomicBool::new(false),
        });
        for _ in 0..WORKERS {
            let (files, ctx) = (files.clone(), ctx.clone());
            std::thread::spawn(move || files.work(&ctx));
        }
        files
    }

    /// Downloads one waiting page after another until the viewer lets go.
    fn work(&self, ctx: &egui::Context) {
        let Ok(mut slots) = self.slots.lock() else { return };
        while !self.stop.load(Ordering::Relaxed) {
            let open = self.open.load(Ordering::Relaxed).clamp(1, slots.len().max(1));
            let next = (open..slots.len()).chain((1..open.min(slots.len())).rev()).find(|&n| matches!(slots[n], Slot::Waiting));
            let Some(n) = next else {
                let Ok(woken) = self.changed.wait(slots) else { return };
                slots = woken;
                continue;
            };
            slots[n] = Slot::Loading;
            drop(slots);
            let got = player::file(&self.kept, &self.urls[n], || api::download(&self.urls[n], browser::MAX_FILE, &self.progress[n]));
            let Ok(held) = self.slots.lock() else { return };
            slots = held;
            slots[n] = match got { Ok(b) => Slot::Done(b), Err(_) => Slot::Failed };
            self.changed.notify_all();
            ctx.request_repaint();
        }
    }

    /// Page `n`'s file, once it is here. None if it failed, or nobody is waiting any more.
    fn wait(&self, n: usize, waiting: &player::Progress) -> Option<Arc<[u8]>> {
        let mut slots = self.slots.lock().ok()?;
        loop {
            if self.stop.load(Ordering::Relaxed) || waiting.cancelled() { return None; }
            match &slots[n] {
                Slot::Done(b) => return Some(b.clone()),
                Slot::Failed => return None,
                _ => {}
            }
            waiting.follow(&self.progress[n]);
            slots = self.changed.wait_timeout(slots, Duration::from_millis(50)).ok()?.0;
        }
    }

    /// Asks for a failed page again.
    fn retry(&self, n: usize) {
        let Ok(mut slots) = self.slots.lock() else { return };
        if matches!(slots.get(n), Some(Slot::Failed)) { slots[n] = Slot::Waiting; self.changed.notify_all(); }
    }

    fn close(&self) {
        // Under the lock, so that no worker goes to sleep having missed it.
        let _slots = self.slots.lock();
        self.stop.store(true, Ordering::Relaxed);
        for p in &self.progress { p.cancel(); }
        self.changed.notify_all();
    }
}

fn thumb_file(kept: &player::Files, url: &str) -> Option<Vec<u8>> {
    player::file(kept, url, || api::image(url, 8_000_000)).ok().map(|b| b.to_vec())
}

/// Closing the viewer stops the downloads.
impl Drop for Reader { fn drop(&mut self) { if let Some(files) = &self.files { files.close(); } } }

pub struct Reader {
    id: u64,
    cookie: Arc<str>,
    count: usize,
    /// The open page, from 0.
    pub page: usize,
    /// Each page's original file and size, once Pixiv has listed them.
    pages: Vec<api::Page>,
    listing: Option<mpsc::Receiver<Result<Vec<api::Page>, String>>>,
    /// Every page's file.
    files: Option<Arc<Files>>,
    /// Pages after the first, being decoded or ready.
    loads: HashMap<usize, viewer::Reveal>,
    thumbs: Thumbs,
    /// This search's downloads.
    kept: player::Files,
}

impl Reader {
    /// None for an artwork with a single picture.
    pub fn new(ctx: &egui::Context, raw: &serde_json::Value, id: u64, cookie: Option<Arc<str>>, kept: player::Files) -> Option<Self> {
        let count = raw["pageCount"].as_u64().unwrap_or(1) as usize;
        let cookie = cookie.filter(|_| count > 1)?;
        let mut reader = Reader { id, cookie, count, page: 0, pages: vec![], listing: None, files: None, loads: Default::default(), thumbs: Default::default(), kept };
        reader.list(ctx);
        Some(reader)
    }

    fn list(&mut self, ctx: &egui::Context) {
        let (send, receive) = mpsc::channel();
        let (id, cookie, ctx) = (self.id, self.cookie.clone(), ctx.clone());
        std::thread::spawn(move || { let _ = send.send(api::pages(id, &cookie)); ctx.request_repaint(); });
        self.listing = Some(receive);
    }

    /// Takes in the page list. Returns what went wrong, once.
    pub fn poll(&mut self, ctx: &egui::Context) -> Option<String> {
        let answer = self.listing.as_ref()?.try_recv().ok()?;
        self.listing = None;
        match answer {
            Ok(pages) => {
                self.count = pages.len();
                self.files = Some(Files::start(pages.iter().map(|p| p.url.clone()).collect(), self.kept.clone(), self.page, ctx));
                self.pages = pages;
                None
            }
            Err(e) => Some(format!("Could not list the pages: {e}")),
        }
    }

    /// Goes to `page`, or as near as there is. Returns whether the page changed.
    pub fn turn(&mut self, ctx: &egui::Context, page: usize) -> bool {
        if self.pages.is_empty() {
            // The list failed: turning asks again.
            if self.listing.is_none() { self.list(ctx); }
            return false;
        }
        let page = page.min(self.pages.len() - 1);
        if page == self.page { return false; }
        self.page = page;
        if let Some(files) = &self.files {
            files.open.store(page, Ordering::Relaxed);
            files.retry(page);
        }
        // A page that failed is tried again when it is returned to.
        self.loads.retain(|&n, load| n + 1 >= page && n <= page + AHEAD && !(n == page && load.failed()));
        true
    }

    /// Starts the open page and its neighbours, the open one first.
    pub fn preload(&mut self, ctx: &egui::Context) {
        let Some(files) = self.files.clone() else { return };
        // The thumbnails beside the open page too, so that turning finds them there.
        for n in self.page.saturating_sub(1)..=self.page + 2 { self.thumbnail(ctx, n); }
        let around = (self.page..=self.page + AHEAD).chain(self.page.checked_sub(1));
        for n in around {
            // The first page is the viewer's own.
            if n == 0 || n >= self.pages.len() || self.loads.contains_key(&n) { continue; }
            let (send, full) = mpsc::channel();
            let progress = Arc::new(player::Progress::default());
            self.loads.insert(n, viewer::Reveal::new(progress.clone(), full, false));
            let (files, ctx) = (files.clone(), ctx.clone());
            let limit = ctx.input(|x| x.max_texture_side) as u32;
            std::thread::spawn(move || {
                let Some(bytes) = files.wait(n, &progress) else { drop(send); ctx.request_repaint(); return };
                let Ok(mut img) = image::load_from_memory(&bytes) else { drop(send); ctx.request_repaint(); return };
                if img.width() > limit || img.height() > limit { img = img.resize(limit, limit, image::imageops::FilterType::Triangle); }
                let rgba = img.into_rgba8();
                let size = [rgba.width() as usize, rgba.height() as usize];
                let _ = send.send(egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()));
                ctx.request_repaint();
            });
        }
    }

    /// The size of the open page, when it is not the first.
    pub fn size(&self) -> Option<egui::Vec2> {
        self.pages.get(self.page).filter(|_| self.page > 0).map(|p| vec2(p.width.max(1) as f32, p.height.max(1) as f32))
    }

    /// The open page's picture, once it is here.
    pub fn picture(&mut self, ctx: &egui::Context) -> Option<egui::load::SizedTexture> {
        self.loads.get_mut(&self.page)?.step(ctx, true).0
    }

    /// Says how a page after the first is coming along, while there is no picture to show.
    pub fn waiting(&mut self, ui: &Ui, stage: Rect) {
        let Some(load) = self.loads.get_mut(&self.page) else { return };
        let (picture, fraction) = load.step(ui.ctx(), true);
        if picture.is_some() { return; }
        let text = match fraction {
            Some(f) => format!("Loading page {}… {:.0}%", self.page + 1, f * 100.0),
            None => "This page could not be loaded. Turn away and back to retry.".to_string(),
        };
        ui.painter().text(stage.center(), Align2::CENTER_CENTER, text, FontId::proportional(16.0), Color32::WHITE);
    }

    /// A page's original file, if it is here.
    pub fn bytes(&self, n: usize) -> Option<Arc<[u8]>> {
        match self.files.as_ref()?.slots.lock().ok()?.get(n)? { Slot::Done(b) => Some(b.clone()), _ => None }
    }

    /// The open page's original file, for copying: the one already here, else fetched.
    pub fn source(&self) -> Option<menu::Source> {
        let have = self.files.as_ref().and_then(|f| match f.slots.lock().ok()?.get(self.page)? { Slot::Done(b) => Some(b.clone()), _ => None });
        if let Some(bytes) = have { return Some(menu::Source::Bytes(bytes)); }
        let url = self.pages.get(self.page)?.url.clone();
        Some(menu::Source::Custom(Box::new(move || api::image(&url, browser::MAX_FILE))))
    }

    /// The open page, counted from 0, and how many there are.
    pub fn position(&self) -> (usize, usize) { (self.page, self.count) }

    /// The page asked for with the keyboard. Read right to left, the left arrow goes on.
    pub fn keys(&self, ctx: &egui::Context, right_to_left: bool) -> Option<usize> { page_keys(ctx, self.page, self.count, right_to_left) }

    /// Page `n`'s thumbnail, asked for if need be.
    fn thumbnail(&mut self, ctx: &egui::Context, n: usize) {
        let Some(url) = self.pages.get(n).map(|p| p.small.clone()).filter(|u| !u.is_empty()) else { return };
        let kept = self.kept.clone();
        self.thumbs.get(ctx, n, move || thumb_file(&kept, &url));
    }

    /// The progress bar and page thumbnails, from `page_controls`. Returns the page asked for.
    pub fn controls(&mut self, ui: &mut Ui, stage: Rect, lift: f32, seen: f32, on: bool, right_to_left: &mut bool) -> Option<usize> {
        let (pages, thumbs, kept) = (&self.pages, &mut self.thumbs, &self.kept);
        page_controls(ui, stage, lift, seen, on, self.page, self.count, right_to_left, &mut |ctx, n| {
            // Nothing until Pixiv has listed the pages.
            let url = pages.get(n).map(|p| p.small.clone()).filter(|u| !u.is_empty())?;
            let kept = kept.clone();
            thumbs.get(ctx, n, move || thumb_file(&kept, &url))
        })
    }
}
