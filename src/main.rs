#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod library;
mod extras;
mod style;
mod view;
mod chrome;
mod toast;
mod pixelgrid;
mod history;
mod reader;
mod recent;
mod settings;
mod sharp;
mod viewer;
mod perf;
mod thumbs;
mod browser;
mod phrase;
mod tagcache;
mod full;
mod menu;
mod addons;
mod artist_links;
mod deleted;
mod denoise;
mod player;
mod media_key;
mod ffmpeg_setup;
mod ffmpeg_samples;
mod ratelimit;
mod outside;
mod share;
mod work_links;
mod domains;
mod tagger;
mod translate;
#[cfg(any(addon_pixiv, addon_nhentai, addon_pawchive, addon_mangadex))]
mod tagger_card;
use eframe::egui::{self, pos2, vec2, Align2, Color32, FontId, Rect, RichText, Sense, Ui};
use library::*;
use std::{collections::HashSet, path::PathBuf, sync::mpsc};

const BG: Color32 = Color32::from_rgb(7, 7, 7);
const PANEL: Color32 = Color32::from_rgb(22, 22, 24);
const ACCENT: Color32 = Color32::from_rgb(97, 82, 223);
const MUTED: Color32 = Color32::from_rgb(130, 130, 136);
const SORTS: [&str; 4] = ["New", "Likes", "Date", "Size"];
/// The site's ratings, mildest first. A choice shows its own level and everything milder.
const RATINGS: [&str; 4] = ["General", "Sensitive", "Questionable", "Explicit"];

/// What right-clicking a rating button goes back to: Sensitive.
const DEFAULT_RATING: usize = 1;

/// Position in RATINGS. A missing or unknown rating counts as the strongest, so it is never shown by mistake.
fn level(rating: &str) -> usize {
    match rating.chars().next().map(|c| c.to_ascii_lowercase()) { Some('g') => 0, Some('s') => 1, Some('q') => 2, _ => 3 }
}

struct App {
    inbox: PathBuf, lib: PathBuf,
    items: Vec<Item>, shown: Vec<usize>,
    search: String, sort: usize, settings: bool, settings_section: settings::Section, work_links: std::collections::HashMap<(&'static str, u64), work_links::Lookup>,
    open: Option<Item>, zoom: f32, pan: egui::Vec2, flip: bool, origin: Option<Rect>, opened: Option<f64>, side_open: bool, new_folder: String, tags_buf: String, confirm: bool,
    job: Option<mpsc::Receiver<String>>,
    /// A message to show; `toast` takes it each frame.
    status: String,
    toasts: toast::Toasts,
    /// Pictures waiting for the tag model, while the popup that says so is open; 0 closes it.
    untagged: usize,
    loaded: HashSet<String>, visible: HashSet<String>,
    prefs: extras::Prefs, folders: Vec<view::Folder>, folder: Option<String>, typing: bool, known: std::collections::HashMap<String, &'static str>,
    layout: (usize, Vec<[usize; 5]>),
    frames: u8, place: Option<[f32; 2]>, reveal: bool, shot: Option<egui::TextureHandle>, shot_asked: Option<f64>, logs: settings::Logs, seen: Inbox, checked: std::time::Instant, history: history::History,
    originals: Vec<viewer::Original>, tapped: Option<f64>,
    /// A click on the open picture hides everything around it; `bare_side` remembers if the sidebar was out.
    bare: bool, bare_side: bool,
    /// Hidden by a click on the picture: only another click brings them back.
    ui_locked: bool,
    /// The Library viewer's open page of a work of several pictures: the item's ID and the page from 0.
    lib_page: (u64, usize),
    /// The page on screen, which stays behind `lib_page` until that one is decoded.
    lib_drawn: usize,
    /// The page thumbnails of that work, with its ID.
    lib_thumbs: (u64, reader::Thumbs),
    /// The open library video, by its file.
    player: Option<(PathBuf, player::Player)>,
    /// The tile playing under the pointer.
    preview: Option<player::Preview>,
    /// How far down the viewer's preview is lit while the full picture downloads, for this frame.
    lit: Option<f32>,
    denoise: denoise::Denoise,
    translator: translate::Translator,
    /// The "Install Tagger" button is turned off in Settings.
    #[cfg(any(addon_pixiv, addon_nhentai, addon_pawchive, addon_mangadex))]
    hide_install: bool,
    /// When "Install Tagger" was pressed, while its Settings card is flashing.
    #[cfg(any(addon_pixiv, addon_nhentai, addon_pawchive, addon_mangadex))]
    flash_tagger: Option<f64>,
    recent: recent::Recent,
    /// Which add-ons are on, and their panel in the title bar.
    addons: addons::Manager,
    /// Where the Pixiv login comes from (a position in `pixiv::api::BROWSERS`), and the session copied from Chrome.
    #[cfg(addon_pixiv)]
    pixiv_browser: usize,
    #[cfg(addon_pixiv)]
    chrome_session: String,
    /// Chrome's User-Agent, pasted to go with that session.
    #[cfg(addon_pixiv)]
    chrome_agent: String,
    /// Pixiv's CSRF token, pasted for when the app cannot read it.
    #[cfg(addon_pixiv)]
    pixiv_token: String,
    /// The manga reader turns pages right to left.
    reader_rtl: bool,
    /// How wide the page-turning areas at the sides of a manga page are.
    reader_edge: f32,
    /// Size of the mosaic tiles; 1 is the normal size.
    tile_scale: f32,
    sharp: sharp::Sharp,
    perf: perf::Perf,
    max_rating: usize,
    /// Images the rating limit keeps out, only to tell which folders it has emptied.
    over_rating: Vec<Item>,
    /// Marked as deleted; removed at the next start.
    doomed: HashSet<u64>,
    /// Reports how a copy to the clipboard went.
    copying: Option<std::sync::mpsc::Receiver<String>>,
    browser: browser::Browser,
    #[cfg(addon_pixiv)]
    pixiv: addons::pixiv::Pixiv,
    /// The library's pictures by Pixiv artwork, for completing partly saved manga.
    #[cfg(addon_pixiv)]
    pixiv_works: addons::pixiv::Works,
    /// The Pixiv domain, as typed.
    #[cfg(addon_pixiv)]
    pixiv_domain: String,
    /// The Pixiv tab that is not shown (Recommended or Browser).
    #[cfg(addon_pixiv)]
    pixiv_other: addons::pixiv::Pixiv,
    #[cfg(addon_nhentai)]
    nhentai: addons::nhentai::Nhentai,
    /// The nhentai server's address.
    #[cfg(addon_nhentai)]
    nhentai_url: String,
    #[cfg(addon_mangadex)]
    mangadex: addons::mangadex::Mangadex,
    /// The MangaDex domain, as typed.
    #[cfg(addon_mangadex)]
    mangadex_domain: String,
    /// Where the MangaDex sign-in is read from (a position in its `BROWSERS`).
    #[cfg(addon_mangadex)]
    mangadex_browser: usize,
    #[cfg(addon_pawchive)]
    pawchive: addons::pawchive::Pawchive,
    /// Where Pawchive's cookies come from (a position in its `BROWSERS`), the Cookie header and User-Agent copied
    /// from Chrome, and the domain that header was copied from.
    #[cfg(addon_pawchive)]
    pawchive_browser: usize,
    #[cfg(addon_pawchive)]
    pawchive_session: String,
    #[cfg(addon_pawchive)]
    pawchive_agent: String,
    #[cfg(addon_pawchive)]
    pawchive_session_domain: String,
    /// The domain Pawchive is reached at, as typed.
    #[cfg(addon_pawchive)]
    pawchive_domain: String,
    /// The Fanbox domain, as typed, for fetching Fanbox's own files.
    #[cfg(addon_pawchive)]
    fanbox_domain: String,
    /// Tags that only hidden images have.
    hidden: HashSet<String>,
}

type Inbox = HashSet<(PathBuf, Option<std::time::SystemTime>)>;

fn snapshot(dir: &std::path::Path) -> Inbox {
    std::fs::read_dir(dir).into_iter().flatten().flatten()
        .map(|e| (e.path(), e.metadata().and_then(|m| m.modified()).ok())).collect()
}

fn config() -> PathBuf { dirs::config_dir().unwrap_or_default().join("donmai-library.json") }

/// Paints an image cropped to fill `r`.
/// Adds these keys to the config file, keeping the others.
fn save_config(new: serde_json::Value) -> std::io::Result<()> {
    let mut all: serde_json::Value = std::fs::read(config()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_else(|| serde_json::json!({}));
    if let (Some(a), Some(n)) = (all.as_object_mut(), new.as_object()) { a.extend(n.clone()); }
    std::fs::write(config(), all.to_string())
}

fn cover(ui: &Ui, path: PathBuf, i: &Item, r: Rect) { cover_zoomed(ui, path, i, r, 1.0, None) }

/// `tiles` draws it as a mosaic tile, anti-aliased.
fn cover_zoomed(ui: &Ui, path: PathBuf, i: &Item, r: Rect, zoom: f32, tiles: Option<&denoise::Denoise>) {
    ui.painter().rect_filled(r, 10.0, PANEL);
    if !path.exists() { return; }
    let uv = view::tile_uv(i.n("width").max(1) as f32 / i.n("height").max(1) as f32, r, zoom);
    let image = egui::Image::from_uri(format!("file://{}", path.display()));
    match tiles {
        Some(tiles) => tiles.tile(ui, image, uv, r),
        None => image.uv(uv).rounding(10.0).paint_at(ui, r),
    }
}

fn link(ui: &mut Ui, url: &str) {
    if url.starts_with("http://") || url.starts_with("https://") { ui.hyperlink(url); } else { ui.label(url); }
}

impl App {
    fn new(cc: &eframe::CreationContext) -> Self {
        egui_extras::install_image_loaders(&cc.egui_ctx);
        // Added after, so it is asked first.
        cc.egui_ctx.add_image_loader(std::sync::Arc::new(thumbs::Thumbs::default()));
        style::theme(&cc.egui_ctx);
        pixelgrid::install(&cc.egui_ctx);
        let cfg: serde_json::Value = std::fs::read(config()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        domains::load(&cfg);
        let path = |k: &str, d: PathBuf| cfg[k].as_str().map(PathBuf::from).unwrap_or(d);
        let mut app = App {
            translator: translate::Translator::new(&cfg),
            inbox: path("inbox", dirs::download_dir().unwrap_or_default().join("donmai-library/inbox")),
            lib: path("library", dirs::picture_dir().unwrap_or_default().join("donmai-library")),
            items: vec![], shown: vec![], search: String::new(), sort: 0, settings: false, settings_section: Default::default(), work_links: Default::default(),
            bare: false, bare_side: false, ui_locked: false, lib_page: (0, 0), lib_drawn: 0, lib_thumbs: (0, Default::default()), open: None, zoom: 1.0, pan: Default::default(), flip: false, origin: None, opened: None, side_open: false, new_folder: String::new(), tags_buf: String::new(), confirm: false,
            job: None, status: String::new(), toasts: Default::default(), untagged: 0, loaded: Default::default(), visible: Default::default(),
            prefs: Default::default(), folders: vec![], folder: None, typing: false, known: Default::default(), layout: Default::default(), frames: 0, place: None, reveal: false, shot: None, shot_asked: None, logs: settings::Logs::load(), seen: Default::default(), checked: std::time::Instant::now(), history: Default::default(), originals: vec![], tapped: None, player: None, preview: None, lit: None, perf: Default::default(),
            denoise: denoise::Denoise::new(cfg["denoise"].as_bool().unwrap_or(false), cfg["sharp_pixels"].as_bool().unwrap_or(true), cfg["anti_aliasing"].as_bool().unwrap_or(true)),
            #[cfg(any(addon_pixiv, addon_nhentai, addon_pawchive, addon_mangadex))]
            hide_install: cfg["hide_install_tagger"].as_bool().unwrap_or(false),
            #[cfg(any(addon_pixiv, addon_nhentai, addon_pawchive, addon_mangadex))]
            flash_tagger: None,
            recent: recent::Recent::load(&cfg),
            addons: addons::Manager::load(&cfg),
            #[cfg(addon_pixiv)]
            pixiv_browser: cfg["pixiv_browser"].as_u64().map_or(0, |n| n.min(2) as usize),
            #[cfg(addon_pixiv)]
            chrome_session: cfg["pixiv_chrome_session"].as_str().unwrap_or_default().to_string(),
            #[cfg(addon_pixiv)]
            pixiv_token: cfg["pixiv_csrf_token"].as_str().unwrap_or_default().to_string(),
            #[cfg(addon_pixiv)]
            chrome_agent: cfg["pixiv_chrome_agent"].as_str().unwrap_or_default().to_string(),
            reader_rtl: cfg["reader_right_to_left"].as_bool().unwrap_or(false),
            reader_edge: cfg["reader_edge_width"].as_f64().map_or(reader::EDGE_WIDTH, |w| (w as f32).clamp(*reader::EDGE_WIDTHS.start(), *reader::EDGE_WIDTHS.end())),
            tile_scale: cfg["tile_scale"].as_f64().map_or(1.0, |s| (s as f32).clamp(view::SCALES.0, view::SCALES.1)),
            sharp: Default::default(),
            max_rating: cfg["max_rating"].as_u64().map_or(3, |n| n.min(3) as usize), hidden: Default::default(), over_rating: vec![], doomed: Default::default(), copying: None, browser: Default::default(),
            #[cfg(addon_pixiv)]
            pixiv: Default::default(),
            #[cfg(addon_pixiv)]
            pixiv_works: Default::default(),
            #[cfg(addon_pixiv)]
            pixiv_domain: cfg["pixiv_domain"].as_str().unwrap_or_default().to_string(),
            #[cfg(addon_pixiv)]
            pixiv_other: Default::default(),
            #[cfg(addon_nhentai)]
            nhentai: Default::default(),
            #[cfg(addon_nhentai)]
            nhentai_url: cfg["nhentai_url"].as_str().unwrap_or_default().to_string(),
            #[cfg(addon_mangadex)]
            mangadex: Default::default(),
            #[cfg(addon_mangadex)]
            mangadex_domain: cfg["mangadex_domain"].as_str().unwrap_or_default().to_string(),
            #[cfg(addon_mangadex)]
            mangadex_browser: cfg["mangadex_browser"].as_u64().unwrap_or(0).min(2) as usize,
            #[cfg(addon_pawchive)]
            pawchive: Default::default(),
            #[cfg(addon_pawchive)]
            pawchive_browser: cfg["pawchive_browser"].as_u64().map_or(0, |n| n.min(2) as usize),
            #[cfg(addon_pawchive)]
            pawchive_session: cfg["pawchive_session"].as_str().unwrap_or_default().to_string(),
            #[cfg(addon_pawchive)]
            pawchive_agent: cfg["pawchive_agent"].as_str().unwrap_or_default().to_string(),
            #[cfg(addon_pawchive)]
            pawchive_session_domain: cfg["pawchive_session_domain"].as_str().unwrap_or_default().to_string(),
            #[cfg(addon_pawchive)]
            pawchive_domain: cfg["pawchive_domain"].as_str().unwrap_or_default().to_string(),
            #[cfg(addon_pawchive)]
            fanbox_domain: cfg["fanbox_domain"].as_str().unwrap_or_default().to_string(),
        };
        app.start_addons(&cc.egui_ctx);
        app.purge_deleted();
        app.scan(&cc.egui_ctx, false);
        app
    }

    fn scan(&mut self, ctx: &egui::Context, rebuild: bool) {
        if self.job.is_some() { return; }
        self.seen = snapshot(&self.inbox);
        let (tx, rx) = mpsc::channel();
        let (inbox, lib, ctx) = (self.inbox.clone(), self.lib.clone(), ctx.clone());
        std::thread::spawn(move || { let timer = perf::time("inbox import (background)"); let report = scan(&inbox, &lib, rebuild); drop(timer); let _ = tx.send(report); ctx.request_repaint(); });
        self.job = Some(rx);
    }

    /// Imports by itself when something new appears in the inbox.
    fn watch(&mut self, ctx: &egui::Context) {
        let every = std::time::Duration::from_secs(2);
        ctx.request_repaint_after(every);
        if self.job.is_some() || self.checked.elapsed() < every { return; }
        self.checked = std::time::Instant::now();
        let now = snapshot(&self.inbox);
        // Only additions count, so files that were skipped are not retried forever.
        let added = !now.is_subset(&self.seen);
        if added && now.iter().any(|(p, _)| p.extension().is_some_and(|e| e == "json")) { self.scan(ctx, false); }
    }

    /// Rewrites library-index.json. Not while a scan is changing the database.
    pub fn sync_index(&mut self) {
        if self.job.is_some() { return; }
        // "YYYY-MM-DDTHH:MM:SSZ", taken before the files are looked at.
        let now = settings::stamp().replace(" UTC", "Z").replacen(' ', "T", 1);
        if let Err(e) = write_index(&self.inbox, &self.lib, &now) { self.status = format!("Sync index not updated: {e}"); }
    }

    pub fn reload(&mut self) {
        let _t = perf::time("library reload");
        match open(&self.lib).and_then(|db| load(&db)) {
            Ok(v) => {
                // Hidden images are dropped here, so grids, folders, tags, counts and search never see them.
                let (shown, hidden): (Vec<Item>, Vec<Item>) = v.into_iter().partition(|i| level(i.s("rating")) <= self.max_rating);
                self.items = shown;
                // Every tag in the library and its category, for highlighting.
                self.known.clear();
                for i in &self.items {
                    for t in i.meta["user"]["tags"].as_array().into_iter().flatten().filter_map(|v| v.as_str()) { self.known.insert(t.to_lowercase(), "meta"); }
                    for c in CATS { for t in i.tags(c) { self.known.insert(t.to_lowercase(), c); } }
                }
                self.hidden.clear();
                for i in &hidden {
                    let own = i.meta["user"]["tags"].as_array().into_iter().flatten().filter_map(|v| v.as_str());
                    for t in own.chain(CATS.iter().flat_map(|c| i.tags(c))) {
                        let t = t.to_lowercase();
                        if !self.known.contains_key(&t) { self.hidden.insert(t); }
                    }
                }
                self.over_rating = hidden;
                #[cfg(addon_pixiv)]
                { self.pixiv_works = addons::pixiv::Works::new(self.items.iter().chain(&self.over_rating)); }
                self.doomed = deleted::marked(&self.lib);
            }
            Err(e) => self.status = e.to_string(),
        }
        self.translator.stale = true;
        match extras::Prefs::load(&self.lib) { Ok(p) => self.prefs = p, Err(e) => { self.prefs = Default::default(); self.status = e.to_string(); } }
        if self.open.as_ref().is_some_and(|o| !self.items.iter().any(|i| i.id == o.id)) { self.open = None; }
        self.filter();
        self.refolder();
        // An open image may have been re-saved: take the new details, keep the edits.
        if let Some(o) = &mut self.open {
            if let Some(new) = self.items.iter().find(|i| i.id == o.id) {
                let user = o.meta["user"].clone();
                o.meta = new.meta.clone();
                o.meta["user"] = user;
            }
        }
    }

    /// Whether any word of a tag or saved search belongs only to hidden images.
    fn is_hidden(&self, query: &str) -> bool {
        query.split_whitespace().any(|t| self.hidden.contains(&t.trim_start_matches('-').to_lowercase()))
    }

    fn set_rating(&mut self, level: usize) {
        self.max_rating = level;
        if let Err(e) = save_config(serde_json::json!({ "max_rating": level })) { self.status = e.to_string(); }
        // The search, open folder and back/forward history could still name hidden tags.
        self.search.clear();
        self.folder = None;
        self.reload();
        self.forget_history();
    }

    fn filter(&mut self) {
        // Words that spell a tag together ("spice and wolf") count as that tag.
        let typed = phrase::merge(&self.search.to_lowercase(), &mut |t| self.known.contains_key(t));
        let mut terms: Vec<String> = typed.split_whitespace().map(String::from).collect();
        // An open folder limits everything; the search looks inside it.
        if let Some(f) = &self.folder { terms.extend(f.split_whitespace().map(String::from)); }
        let items = &self.items;
        self.shown = (0..items.len()).filter(|&n| {
            let i = &items[n];
            extras::matches(i, &terms, &self.known)
        }).collect();
        self.layout.0 = 0;
        let s = self.sort;
        self.shown.sort_by(|&a, &b| {
            let (a, b) = (&items[a], &items[b]);
            match s {
                0 => seconds(b.s("saved_at")).cmp(&seconds(a.s("saved_at"))),
                1 => b.likes().cmp(&a.likes()),
                2 => seconds(b.s("posted_at")).cmp(&seconds(a.s("posted_at"))),
                _ => b.n("file_size").cmp(&a.n("file_size")),
            }
        });
    }

    fn unfinished(&self) -> bool {
        !self.search.ends_with(char::is_whitespace)
            && self.search.split_whitespace().last().is_some_and(|w| !self.known.contains_key(&w.trim_start_matches('-').to_lowercase()))
    }

    fn show(&mut self, i: Item) {
        (self.flip, self.origin, self.opened, self.tapped) = (false, None, None, None);
        self.tags_buf = i.meta["user"]["tags"].as_array().into_iter().flatten().filter_map(|v| v.as_str()).filter(|t| !t.starts_with("folder:")).collect::<Vec<_>>().join(" ");
        (self.open, self.zoom, self.pan, self.confirm) = (Some(i), 1.0, Default::default(), false);
        (self.lib_page.1, self.lib_drawn) = (0, 0);
    }

    /// Warns that pictures cannot be imported without the tag model. It can be installed from here, as the
    /// Settings card belongs to the add-ons.
    fn tagger_popup(&mut self, ctx: &egui::Context) {
        if self.untagged == 0 { return; }
        egui::Area::new(egui::Id::new("tagger_popup")).anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0)).order(egui::Order::Foreground).show(ctx, |ui| {
            egui::Frame::popup(ui.style()).rounding(12.0).inner_margin(18.0).show(ui, |ui| {
                ui.set_width(380.0);
                ui.label(RichText::new("Tagger not installed").strong().size(16.0));
                ui.label(format!("Cannot import {} picture(s) that Danbooru does not have: the tag model is not installed. They stay in the inbox.", self.untagged));
                let fetch = tagger::fetch_state();
                if let tagger::Fetch::Failed(e) = &fetch { ui.label(RichText::new(e).color(Color32::LIGHT_RED)); }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if let tagger::Fetch::Busy(progress) = &fetch {
                        ui.spinner();
                        ui.label(progress.fraction().map_or_else(|| "Downloading…".to_string(), |f| format!("Downloading… {:.0}%", f * 100.0)));
                        if ui.button("Cancel").clicked() { progress.cancel(); }
                        ctx.request_repaint_after(std::time::Duration::from_millis(200));
                    } else if tagger::ready() {
                        if ui.add_enabled(self.job.is_none(), egui::Button::new("Import now")).clicked() {
                            self.untagged = 0;
                            self.scan(ctx, false);
                        }
                    } else if ui.button("Download the model").clicked() {
                        tagger::start_download(ctx);
                    }
                    if ui.button("Close").clicked() { self.untagged = 0; }
                });
            });
        });
    }

    fn top_tags(&self, cat: &str, n: usize) -> Vec<(String, usize)> {
        let mut m = std::collections::HashMap::new();
        for &k in &self.shown { for t in self.items[k].tags(cat) { *m.entry(t).or_insert(0) += 1; } }
        let mut v: Vec<_> = m.into_iter().map(|(t, c)| (t.to_string(), c)).collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        v.truncate(n);
        v
    }

    fn toggle(&mut self, t: &str) {
        let mut v: Vec<&str> = self.search.split_whitespace().collect();
        if v.contains(&t) { v.retain(|x| *x != t) } else { v.push(t) }
        self.search = v.iter().map(|t| format!("{t} ")).collect();
        self.filter();
    }

}

trait Clip { fn tap_clip(self, r: Rect) -> Self; }
impl Clip for Ui { fn tap_clip(mut self, r: Rect) -> Self { self.shrink_clip_rect(r); self } }

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.perf.begin(frame.info().cpu_usage);
        if let Some(s) = self.job.as_ref().and_then(|r| r.try_recv().ok()) {
            self.job = None;
            self.record(&s);
            self.untagged = outside::waiting();
            self.reload();
            if !s.starts_with("Scan failed") { self.sync_index(); }
        }
        if let Some(s) = self.copying.as_ref().and_then(|r| r.try_recv().ok()) {
            self.copying = None;
            self.status = s;
        }
        style::follow_wheel_setting(ctx);
        self.watch(ctx);
        self.perf.mark("inbox check");
        self.window(ctx);
        self.backdrop(ctx);
        self.perf.mark("backdrop");
        // Before the pages, so that their search boxes do not take a pasted link as words.
        self.paste_link(ctx);
        self.title_bar(ctx);
        self.tagger_popup(ctx);
        self.perf.mark("window controls");
        if self.addon_tab_on() && self.open.is_none() {
            self.addon_page(ctx);
            self.perf.mark("add-on tab");
        } else if self.browser.on && self.open.is_none() {
            self.browser_page(ctx);
            self.perf.mark("browser tab");
        } else if self.settings && self.open.is_none() {
            self.settings_page(ctx);
            self.perf.mark("settings page");
        } else {
            self.browse(ctx);
            self.perf.mark("library grid and panels");
        }
        if self.open.is_none() && self.browser.view.is_none() && !self.addon_viewing() {
            (self.shot, self.shot_asked) = (None, None);
            self.originals.clear();
            self.player = None;
        } else {
            let ready = self.blur_behind(ctx);
            self.perf.mark("preview background blur");
            if ready {
                self.overlay(ctx);
                self.browser_overlay(ctx);
                self.addon_overlay(ctx);
            }
            self.perf.mark("preview");
        }
        self.navigate(ctx);
        player::end_frame(&mut self.preview);
        // Free textures that scrolled out of view.
        for uri in self.loaded.difference(&self.visible) { ctx.forget_image(uri); }
        self.loaded = std::mem::take(&mut self.visible);
        self.sharp.end_frame();
        // Every tab, shown or not, so that leaving one stops what it was fetching ahead.
        self.browser.end_frame(ctx);
        self.addon_end_frame(ctx);
        self.translate_end_frame(ctx);
        self.perf.mark("navigation and cleanup");
        // Last, so that a message set anywhere in this frame shows at once.
        self.toast(ctx);
        self.perf_end(ctx);
    }
}

fn main() -> eframe::Result {
    // The release build has no console of its own, so keep a record of any crash.
    std::panic::set_hook(Box::new(|p| {
        let report = format!("{p}\n\n{}", std::backtrace::Backtrace::force_capture());
        eprintln!("{report}");
        let _ = std::fs::write("crash.log", report);
    }));
    // Without this eframe puts its own icon on the window, which is what the taskbar shows.
    let icon = image::load_from_memory(include_bytes!("../assets/icon.ico")).expect("window icon").into_rgba8();
    let (width, height) = icon.dimensions();
    let icon = egui::IconData { rgba: icon.into_raw(), width, height };
    let o = eframe::NativeOptions { viewport: egui::ViewportBuilder::default().with_icon(icon).with_inner_size([1400.0, 880.0]).with_min_inner_size([980.0, 620.0]).with_decorations(false), ..Default::default() };
    eframe::run_native("Donmai library", o, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}
