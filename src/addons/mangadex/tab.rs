//! The MangaDex Browser tab: the shared search bar, and a grid of title cards (cover in front, page 1 behind).
use crate::{*, menu::Source, view::{fill_uv, pack, real_aspect, stack_back, stack_front, tile_shadow, tile_strip, tile_uv, AHEAD}};
use egui::{Key, Modifiers, pos2, vec2};
use std::{collections::{HashMap, HashSet}, sync::{atomic::{AtomicBool, Ordering}, Arc}};
use serde_json::Value;
use super::{api::{self, Title}, auth, chapters::{self, Chapter}, logo, pictures::{Pictures, Want}, save::{Queue, State}, store, viewer::Viewing};

const PER_PAGE: u32 = 24;
const PAGE_LIMIT: u32 = 400;
const SORTS: [(&str, &str); 6] = [("Latest", "latestUploadedChapter"), ("Follows", "followedCount"), ("Rating", "rating"), ("Relevance", "relevance"), ("New", "createdAt"), ("Year", "year")];
const STATUS: [(&str, &str); 5] = [("Any status", ""), ("Ongoing", "ongoing"), ("Completed", "completed"), ("Hiatus", "hiatus"), ("Cancelled", "cancelled")];
const ORIGINAL: [(&str, &str); 4] = [("Any origin", ""), ("Japanese", "ja"), ("Korean", "ko"), ("Chinese", "zh")];
const DEMOGRAPHIC: [(&str, &str); 5] = [("Any audience", ""), ("Shounen", "shounen"), ("Shoujo", "shoujo"), ("Seinen", "seinen"), ("Josei", "josei")];

/// One success is enough for the app run; `auth::remember` carries it to later ones.
static SIGNED_IN: AtomicBool = AtomicBool::new(false);

pub fn brand() -> chrome::Brand { chrome::Brand { colour: super::ORANGE, icon: logo() } }

/// A tag or name as a search word.
fn word(name: &str) -> String { name.trim().to_lowercase().split_whitespace().collect::<Vec<_>>().join("_") }
pub fn term(name: &str) -> String { word(name) }
pub fn artist_term(name: &str) -> String { format!("artist:{}", word(name)) }
pub(super) fn menu_term(label: &str, name: &str) -> String { if label == "Artist" { artist_term(name) } else { word(name) } }

fn tint(group: &str) -> Color32 { chrome::tint(match group { "genre" => "copyright", "format" => "meta", "content" => "character", "artist" => "artist", _ => "general" }) }

pub fn save_label(state: Option<State>, saved: bool, save: &str) -> (String, bool) {
    use egui_phosphor::regular as icon;
    let text = |glyph: &str, word: &str| format!("{glyph}  {word}");
    match state {
        _ if saved => (text(icon::CHECK, "Saved"), false),
        Some(State::Queued) => (text(icon::CLOCK, "Queued"), false),
        Some(State::Busy(p)) => (text(icon::CIRCLE_NOTCH, &p.fraction().map_or_else(|| "Saving…".into(), |f| format!("{:.0}%", f * 100.0))), false),
        Some(State::Done) => (text(icon::CLOCK, "Queued"), false),
        Some(State::Missing) if !tagger::ready() => (text(icon::DOWNLOAD_SIMPLE, "Install Tagger"), true),
        Some(State::Failed(_)) => (text(icon::ARROW_CLOCKWISE, "Retry"), true),
        _ => (text(icon::DOWNLOAD_SIMPLE, save), true),
    }
}

/// The chapter a click opens: the one left off, else the first in the language.
fn resume(feed: &[Chapter], progress: &Value) -> Option<Chapter> {
    if let Some(c) = feed.iter().find(|c| progress["chapter"].as_str() == Some(c.id.as_str())) { return Some(c.clone()); }
    let slots = chapters::slots(feed.to_vec());
    let lang = chapters::language(&slots, progress["lang"].as_str().unwrap_or("en"), "");
    slots.iter().find_map(|s| s.pick(&lang, "", &|_| false)).cloned()
}

struct Post { page: u32, title: Title, aspect: f32, uri: String, bytes: Arc<[u8]> }

enum Msg { Count(usize), Post(Post), Failed(String) }

#[derive(Clone, Default)]
struct Filters { sort: usize, status: usize, original: usize, demographic: usize }

type TagList = Vec<(String, String, String)>;

fn tag_list() -> Result<TagList, String> {
    let v = api::get("manga/tag", &[])?;
    Ok(v["data"].as_array().ok_or("Unexpected tag list")?.iter().filter_map(|t| Some((word(t["attributes"]["name"]["en"].as_str()?), t["id"].as_str()?.to_string(), t["attributes"]["group"].as_str()?.to_string()))).collect())
}

fn search(words: &str, f: &Filters, max_rating: usize, page: u32) -> Result<Vec<Title>, String> {
    if let Some(id) = words.strip_prefix("id:") {
        return Ok(if page == 1 { vec![api::title(id.trim())?] } else { vec![] });
    }
    // Asked here and not taken from the tab, which may not have the list yet.
    let tags = tag_list()?;
    let mut q: Vec<(String, String)> = api::INCLUDES.iter().chain(&api::ratings(max_rating)).map(|(k, v)| (k.to_string(), v.to_string())).collect();
    let mut add = |k: &str, v: &str| q.push((k.to_string(), v.to_string()));
    let mut text = vec![];
    for w in words.split_whitespace() {
        if let Some(name) = w.strip_prefix("artist:") {
            let spaced = name.replace('_', " ");
            let found = api::get("author", &[("name", spaced.as_str()), ("limit", "10")])?;
            let list = found["data"].as_array().cloned().unwrap_or_default();
            let best = list.iter().find(|a| a["attributes"]["name"].as_str().map(word).as_deref() == Some(name)).or_else(|| list.first());
            let Some(id) = best.and_then(|a| a["id"].as_str()) else { return Ok(vec![]) };
            add("authorOrArtist", id);
        } else {
            let (key, bare) = w.strip_prefix('-').map_or(("includedTags[]", w), |b| ("excludedTags[]", b));
            match tags.iter().find(|t| t.0 == bare.to_lowercase()) {
                Some(t) => add(key, &t.1),
                None => text.push(w),
            }
        }
    }
    let text = text.join(" ");
    if !text.is_empty() { add("title", &text); }
    if !STATUS[f.status].1.is_empty() { add("status[]", STATUS[f.status].1); }
    if !ORIGINAL[f.original].1.is_empty() { add("originalLanguage[]", ORIGINAL[f.original].1); }
    if !DEMOGRAPHIC[f.demographic].1.is_empty() { add("publicationDemographic[]", DEMOGRAPHIC[f.demographic].1); }
    add(&format!("order[{}]", SORTS[f.sort].1), "desc");
    add("hasAvailableChapters", "true");
    add("limit", &PER_PAGE.to_string());
    add("offset", &((page - 1) * PER_PAGE).to_string());
    let q: Vec<(&str, &str)> = q.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let v = api::get("manga", &q)?;
    Ok(v["data"].as_array().ok_or("Unexpected search answer")?.iter().filter_map(api::parse_title).collect())
}

fn fetch(titles: Vec<Title>, page: u32, tx: &mpsc::Sender<Msg>, ctx: &egui::Context) {
    if tx.send(Msg::Count(titles.len())).is_err() { return; }
    for batch in titles.chunks(4) {
        let jobs: Vec<_> = batch.iter().cloned().map(|title| std::thread::spawn(move || {
            let bytes = api::file(&api::cover_url(&title.id, &title.cover, Some(512)).ok()?).ok()?;
            let aspect = real_aspect(&bytes, 0.7);
            Some(Post { page, uri: format!("bytes://mangadex/cover-{}.jpg", title.id), bytes: bytes.into(), aspect, title })
        })).collect();
        for job in jobs {
            if let Ok(Some(post)) = job.join() {
                if tx.send(Msg::Post(post)).is_err() { return; }
                ctx.request_repaint();
            }
        }
    }
}

#[derive(Default)]
pub struct Mangadex {
    pub on: bool,
    pub view: Option<Viewing>,
    pub asked: String,
    pub round: u64,
    pub queue: Queue,
    pub pictures: Pictures,
    pub(super) shelf: Option<super::shelf::Shelf>,
    words: String,
    posts: Vec<Post>,
    rx: Option<mpsc::Receiver<Msg>>,
    error: String,
    page: u32,
    start: u32,
    got: usize,
    ended: bool,
    loaded_at: f32,
    filters: Filters,
    tags: TagList,
    tags_rx: Option<mpsc::Receiver<Result<TagList, String>>>,
    picked: Option<usize>,
    signing: Option<mpsc::Receiver<Result<(), String>>>,
    sign_error: String,
    /// When the sign-in is next looked for, in the frame's time.
    sign_next: f64,
    /// Whether the remembered sign-in has been looked up.
    recalled: bool,
    /// Progress and saved chapters per title, so that tiles do not read the database every frame.
    known: HashMap<String, (Value, HashSet<String>)>,
    /// A chapter has reached the inbox and waits for a scan; then for the scan to end.
    waiting: bool,
    scanning: bool,
}

impl App {
    pub fn open_mangadex(&mut self, ctx: &egui::Context) {
        self.leave_addon_tabs();
        (self.mangadex.on, self.browser.on, self.settings) = (true, false, false);
        if self.mangadex.asked.is_empty() { chrome::focus_when_drawn(ctx, egui::Id::new("mangadex_search")); }
    }

    pub fn clear_mangadex(&mut self) {
        let m = &mut self.mangadex;
        m.posts.clear();
        m.words.clear();
        m.asked.clear();
        m.error.clear();
        (m.rx, m.page, m.start, m.ended) = (None, 0, 1, false);
    }

    pub fn mangadex_search_again(&mut self, ctx: &egui::Context, words: String) {
        self.mangadex.words = format!("{words} ");
        self.search_mangadex(ctx, words, 1);
    }

    fn search_mangadex(&mut self, ctx: &egui::Context, words: String, page: u32) {
        if words.trim().is_empty() || self.search_link(ctx, &words) { return; }
        let m = &mut self.mangadex;
        m.posts.clear();
        let page = page.clamp(1, PAGE_LIMIT);
        (m.asked, m.start, m.ended, m.loaded_at, m.round) = (words, page, false, -1.0, m.round + 1);
        self.load_mangadex_page(ctx, page);
    }

    fn load_mangadex_page(&mut self, ctx: &egui::Context, page: u32) {
        let (tx, rx) = mpsc::channel();
        let m = &mut self.mangadex;
        (m.page, m.rx, m.got) = (page, Some(rx), 0);
        m.error.clear();
        let (words, filters, rating, ctx) = (m.asked.clone(), m.filters.clone(), self.max_rating, ctx.clone());
        std::thread::spawn(move || {
            match search(&words, &filters, rating, page) {
                Ok(titles) => fetch(titles, page, &tx, &ctx),
                Err(e) => { let _ = tx.send(Msg::Failed(e)); }
            }
            drop(tx);
            ctx.request_repaint();
        });
    }

    fn poll_mangadex(&mut self) {
        while let Some(rx) = &self.mangadex.rx {
            match rx.try_recv() {
                Ok(Msg::Count(n)) => self.mangadex.got = n,
                Ok(Msg::Post(p)) => if !self.mangadex.posts.iter().any(|x| x.title.id == p.title.id) {
                    self.recent.add_mangadex(&self.mangadex.asked);
                    let level = ["safe", "suggestive", "erotica"].iter().position(|r| *r == p.title.rating).unwrap_or(3);
                    self.recent.pictures.keep("md", &self.mangadex.asked, &p.bytes, level);
                    self.mangadex.posts.push(p);
                },
                Ok(Msg::Failed(e)) => self.mangadex.error = e,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.mangadex.rx = None;
                    if self.mangadex.error.is_empty() { self.mangadex.ended = self.mangadex.got < PER_PAGE as usize; }
                }
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
        if let Some(answer) = self.mangadex.tags_rx.as_ref().and_then(|r| r.try_recv().ok()) {
            self.mangadex.tags_rx = None;
            match answer {
                Ok(tags) => self.mangadex.tags = tags,
                Err(e) => self.status = format!("MangaDex tags could not be loaded: {e}"),
            }
        }
    }

    /// Imports what the save queue has finished, and refreshes the saved marks afterwards.
    pub fn mangadex_end_frame(&mut self, ctx: &egui::Context) {
        if self.mangadex.queue.arrived.swap(false, Ordering::Relaxed) { self.mangadex.waiting = true; }
        if self.mangadex.waiting && self.job.is_none() {
            (self.mangadex.waiting, self.mangadex.scanning) = (false, true);
            self.scan(ctx, false);
        } else if self.mangadex.scanning && self.job.is_none() {
            self.mangadex.scanning = false;
            self.mangadex.known.clear();
            self.mangadex.shelf = None;
            if let Ok(mut s) = self.mangadex.queue.states.lock() { s.retain(|_, v| !matches!(v, State::Done)); }
            if let Some(v) = &mut self.mangadex.view { v.saved = store::chapters(&self.lib, &v.title.id).iter().filter_map(|c| c["id"].as_str().map(String::from)).collect(); }
        }
        // Read again once a viewer closes or the tab is come back to: progress may have moved.
        if self.mangadex.view.is_some() || !self.mangadex.on { self.mangadex.known.clear(); }
        if self.open.is_none() { self.mangadex.shelf = None; }
    }

    fn view_mangadex(&mut self, ctx: &egui::Context, title: Title, cover: Option<(String, Arc<[u8]>)>, from: Rect) {
        self.mangadex.view = Some(Viewing::new(ctx, &self.lib, title, cover));
        (self.flip, self.origin, self.opened, self.tapped) = (false, Some(from), None, None);
        (self.zoom, self.pan) = (1.0, Default::default());
        ctx.request_repaint();
    }

    pub fn reopen_mangadex(&mut self, ctx: &egui::Context, post: u64) {
        let Some(p) = self.mangadex.posts.iter().find(|p| store::item_id(&p.title.id) == post) else { return };
        let (title, cover) = (p.title.clone(), Some((p.uri.clone(), p.bytes.clone())));
        self.view_mangadex(ctx, title, cover, Rect::NOTHING);
        self.origin = None;
    }

    /// The sign-in page, until a browser session has passed the site's check.
    fn mangadex_sign_in(&mut self, ctx: &egui::Context) {
        let m = &mut self.mangadex;
        if let Some(answer) = m.signing.as_ref().and_then(|r| r.try_recv().ok()) {
            m.signing = None;
            match answer { Ok(()) => { SIGNED_IN.store(true, Ordering::Relaxed); if let Err(e) = auth::remember() { self.status = e.to_string(); } ctx.request_repaint(); } Err(e) => (m.sign_error, m.sign_next) = (e, ctx.input(|i| i.time) + 3.0) }
        }
        let mut try_now = m.signing.is_none() && ctx.input(|i| i.time) >= m.sign_next && !SIGNED_IN.load(Ordering::Relaxed);
        // Looked for again by itself, so that reloading the site is enough.
        ctx.request_repaint_after(std::time::Duration::from_secs(1));
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add_space((ui.available_height() * 0.3).max(40.0));
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(egui_phosphor::regular::SIGN_IN).size(64.0).color(MUTED));
                ui.label(RichText::new("Sign in on MangaDex").size(28.0).strong());
                ui.label(RichText::new(if m.sign_error.is_empty() { "Sign in on the site in your browser." } else { &m.sign_error }).size(16.0).color(MUTED));
                ui.add_space(8.0);
                if m.signing.is_some() { ui.spinner(); }
                if ui.button("Open MangaDex").clicked() { ui.ctx().open_url(egui::OpenUrl::new_tab(api::site())); }
                if ui.add_enabled(m.signing.is_none(), egui::Button::new("Retry")).clicked() { try_now = true; }
            });
        });
        if try_now {
            let browser = self.mangadex_browser;
            let (tx, rx) = mpsc::channel();
            let ctx = ctx.clone();
            std::thread::spawn(move || { let _ = tx.send(auth::sign_in(browser)); ctx.request_repaint(); });
            m.signing = Some(rx);
        }
    }

    /// The search bar. Returns the search asked for, and the page to start from.
    fn mangadex_bar(&mut self, ui: &mut Ui, rating: &mut usize) -> Option<(String, u32)> {
        use egui_phosphor::regular as icon;
        let id = egui::Id::new("mangadex_search");
        let m = &mut self.mangadex;
        let last = if m.words.ends_with(' ') { String::new() } else { m.words.split_whitespace().last().unwrap_or("").to_string() };
        let typing = last.to_lowercase();
        let bare = typing.trim_start_matches('-');
        let minus = if typing.starts_with('-') { "-" } else { "" };
        let hints: Vec<(String, String)> = if bare.is_empty() || bare.contains(':') { vec![] } else {
            m.tags.iter().filter(|t| t.0.starts_with(bare) && t.0 != bare).take(5).map(|t| (t.0.clone(), t.2.clone())).collect()
        };
        if m.picked.is_some_and(|k| k >= hints.len()) { m.picked = None; }
        let (mut take, mut go, mut search, mut clear) = (None, None, false, false);
        if ui.memory(|x| x.has_focus(id)) && !hints.is_empty() {
            let n = hints.len();
            ui.input_mut(|i| {
                if i.consume_key(Modifiers::NONE, Key::ArrowDown) { m.picked = Some(m.picked.map_or(0, |k| (k + 1) % n)); }
                if i.consume_key(Modifiers::NONE, Key::ArrowUp) { m.picked = Some(m.picked.map_or(n - 1, |k| (k + n - 1) % n)); }
                if i.consume_key(Modifiers::NONE, Key::Tab) { take = Some(m.picked.unwrap_or(0)); }
                if m.picked.is_some() && i.consume_key(Modifiers::NONE, Key::Enter) { take = m.picked; }
            });
        }
        let focused = ui.memory(|x| x.has_focus(id));
        let paste = ui.input(|i| i.events.iter().find_map(|e| if let egui::Event::Paste(t) = e { Some(t.clone()) } else { None })).filter(|t| !t.trim().is_empty());
        let loose = paste.clone().filter(|_| !focused && !ui.ctx().wants_keyboard_input() && self.mangadex.view.is_none());

        ui.add_space(14.0);
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            let width = ui.available_width() - 8.0;
            let bar = egui::Frame::none().fill(Color32::from_rgba_unmultiplied(10, 10, 14, 225)).stroke(egui::Stroke::new(1.0_f32, Color32::from_white_alpha(22)))
                .rounding(14.0).inner_margin(egui::Margin::symmetric(16.0, 8.0))
                .show(ui, |ui| ui.allocate_ui_with_layout(vec2(width - 32.0, 36.0), egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.set_min_width(width - 32.0);
                    ui.spacing_mut().interact_size.y = 36.0;
                    view::tile_scale(ui, &mut self.tile_scale);
                    ui.separator();
                    let before = self.mangadex.start;
                    let r = ui.add(egui::DragValue::new(&mut self.mangadex.start).range(1..=PAGE_LIMIT).prefix("Page ")).on_hover_text("Start from page");
                    let dragged = view::page_drag(ui, &r, &mut self.mangadex.start, before, PAGE_LIMIT);
                    if dragged || (r.lost_focus() && ui.input(|x| x.key_pressed(Key::Enter))) { go = Some((self.mangadex.asked.clone(), self.mangadex.start)); }
                    ui.separator();
                    ui.scope(|ui| {
                        ui.visuals_mut().widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
                        let f = &mut self.mangadex.filters;
                        let mut combo = |ui: &mut Ui, salt: &str, glyph: &str, choices: &[(&str, &str)], at: &mut usize| {
                            let r = egui::ComboBox::from_id_salt(salt).selected_text(format!("{glyph}  {}", choices[*at].0))
                                .show_ui(ui, |ui| for (n, c) in choices.iter().enumerate() { if ui.selectable_value(at, n, c.0).clicked() { search = true; } }).response;
                            if view::reset_click(ui, &r) && *at != 0 { *at = 0; search = true; }
                        };
                        combo(ui, "mangadex_sort", icon::SORT_DESCENDING, &SORTS, &mut f.sort);
                        combo(ui, "mangadex_demographic", icon::USERS, &DEMOGRAPHIC, &mut f.demographic);
                        combo(ui, "mangadex_original", icon::TRANSLATE, &ORIGINAL, &mut f.original);
                        combo(ui, "mangadex_status", icon::BOOK_OPEN, &STATUS, &mut f.status);
                        let rater = egui::ComboBox::from_id_salt("mangadex_rating").selected_text(format!("{}  {}", icon::EYE, RATINGS[*rating]))
                            .show_ui(ui, |ui| for (n, s) in RATINGS.iter().enumerate() { ui.selectable_value(rating, n, format!("Up to {s}")); })
                            .response.on_hover_text("Highest rating to show. Right-click for Sensitive");
                        if view::reset_click(ui, &rater) { *rating = crate::DEFAULT_RATING; }
                    });
                    ui.separator();
                    if (!self.mangadex.words.is_empty() || !self.mangadex.asked.is_empty()) && ui.add(egui::Button::new(RichText::new(icon::X).size(19.0)).frame(false).min_size(vec2(36.0, 36.0))).on_hover_text("Clear search (or right-click the bar)").clicked() { clear = true; }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.label(RichText::new(icon::MAGNIFYING_GLASS).size(22.0));
                        let m = &mut self.mangadex;
                        let typed = ui.fonts(|f| f.layout_no_wrap(m.words.clone(), FontId::proportional(18.0), Color32::WHITE).size().x);
                        let room = if hints.is_empty() { ui.available_width() } else { (typed + 14.0).min(ui.available_width() * 0.6) };
                        let tags = &m.tags;
                        let mut layouter = |ui: &Ui, text: &str, _wrap: f32| {
                            let mut job = egui::text::LayoutJob::default();
                            for piece in text.split_inclusive(' ') {
                                let w = piece.trim_end();
                                let plain = egui::TextFormat { font_id: FontId::proportional(18.0), color: ui.visuals().text_color(), ..Default::default() };
                                let mut f = plain.clone();
                                let bare = w.trim_start_matches('-').to_lowercase();
                                let group = if bare.starts_with("artist:") { Some("artist") } else { tags.iter().find(|t| t.0 == bare).map(|t| t.2.as_str()) };
                                if let Some(g) = group {
                                    (f.color, f.background) = (Color32::WHITE, tint(g).gamma_multiply(0.5));
                                    if w.starts_with('-') { f.strikethrough = egui::Stroke::new(1.5_f32, f.color); }
                                }
                                job.append(w, 0.0, f);
                                job.append(&piece[w.len()..], 0.0, plain);
                            }
                            job.first_row_min_height = ui.fonts(|fonts| fonts.row_height(&FontId::proportional(18.0)));
                            ui.fonts(|fonts| fonts.layout_job(job))
                        };
                        chrome::search_caret(ui, id);
                        let r = ui.add(egui::TextEdit::singleline(&mut m.words).id(id).lock_focus(true).frame(false).font(FontId::proportional(18.0))
                            .hint_text("Search titles, tags, or artist:name (-tag excludes)").desired_width(room).min_size(vec2(room, 36.0))
                            .vertical_align(egui::Align::Center).layouter(&mut layouter));
                        if take.is_none() && r.lost_focus() && ui.input(|x| x.key_pressed(Key::Enter)) { search = true; }
                        if !hints.is_empty() { chrome::suggestion_divider(ui); }
                        ui.spacing_mut().item_spacing.x = 4.0;
                        for (k, (name, group)) in hints.iter().enumerate() {
                            if k > 0 && ui.available_width() < 170.0 { break; }
                            let next = k == m.picked.unwrap_or(0);
                            if chrome::suggestion(ui, name, tint(group), next).on_hover_text(group.as_str()).clicked() { take = Some(k); }
                        }
                    });
                }));
            chrome::search_outline(ui, bar.response.rect, id);
            clear |= ui.rect_contains_pointer(bar.response.rect) && !view::over_reset_button(ui.ctx()) && ui.input(|i| i.pointer.secondary_clicked());
        });
        ui.add_space(6.0);
        if clear { self.clear_mangadex(); ui.memory_mut(|x| x.request_focus(id)); }
        let m = &mut self.mangadex;
        if let Some(text) = loose { m.words = format!("{} ", text.trim()); search = true; }
        else if paste.is_some() && focused { search = true; }
        if let Some((name, _)) = take.and_then(|k| hints.get(k)) {
            let keep = m.words.len() - last.len();
            m.words.truncate(keep);
            m.words.push_str(&format!("{minus}{name} "));
            m.picked = None;
            search = true;
            ui.memory_mut(|x| x.request_focus(id));
            if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), id) {
                state.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(m.words.chars().count()))));
                state.store(ui.ctx(), id);
            }
        }
        if search && !m.words.trim().is_empty() { go = Some((m.words.trim().to_string(), 1)); }
        go
    }

    pub fn mangadex_page(&mut self, ctx: &egui::Context) {
        if api::site().is_empty() {
            if crate::settings::no_domain(ctx) { (self.settings, self.browser.on, self.mangadex.on) = (true, false, false); self.settings_section = crate::settings::Section::Addon("mangadex"); }
            return;
        }
        if !self.mangadex.recalled {
            self.mangadex.recalled = true;
            if auth::remembered() { SIGNED_IN.store(true, Ordering::Relaxed); }
        }
        if !SIGNED_IN.load(Ordering::Relaxed) { self.mangadex_sign_in(ctx); return; }
        if self.mangadex.tags.is_empty() && self.mangadex.tags_rx.is_none() && self.mangadex.round == 0 {
            let (tx, rx) = mpsc::channel();
            let c = ctx.clone();
            std::thread::spawn(move || { let _ = tx.send(tag_list()); c.request_repaint(); });
            self.mangadex.tags_rx = Some(rx);
        }
        self.poll_mangadex();
        egui::CentralPanel::default().show(ctx, |ui| {
            let (mut rating, mut open, mut wanted, mut copy) = (self.max_rating, None, None, None);
            let (mut by_search, mut more): (Option<String>, bool) = (None, false);
            let (sites, mut elsewhere) = (self.active_addons(), None);
            let (mut recent_did, mut empty) = (recent::Chosen::default(), None);
            let mut go = self.mangadex_bar(ui, &mut rating);
            if let Some(name) = self.mangadex.asked.strip_prefix("artist:") {
                ui.horizontal(|ui| {
                    ui.add_space(12.0);
                    ui.label(RichText::new(egui_phosphor::regular::USER_CIRCLE).size(22.0).color(chrome::tint("artist")));
                    ui.label(RichText::new(name.replace('_', " ")).size(20.0).strong());
                });
            }
            let out = egui::ScrollArea::vertical().id_salt(("mangadex", self.mangadex.round)).auto_shrink(false).show(ui, |ui| {
                if self.mangadex.asked.is_empty() && self.mangadex.words.trim().is_empty() && self.mangadex.posts.is_empty() {
                    recent_did = recent::list(ui, "md", &self.recent.mangadex, &|_| None, &self.recent.pictures, self.max_rating);
                    if recent_did.run.is_some() { by_search = recent_did.run.take(); }
                }
                let width = ui.available_width() - 16.0;
                let screen = ui.clip_rect();
                let near = screen.expand2(vec2(0.0, AHEAD));
                let mut from = 0;
                while from < self.mangadex.posts.len() {
                    let page = self.mangadex.posts[from].page;
                    let count = self.mangadex.posts[from..].iter().take_while(|p| p.page == page).count();
                    ui.vertical_centered(|ui| ui.label(RichText::new(format!("- Page {page} -")).color(MUTED)));
                    let tiles = pack((from..from + count).map(|n| (n, self.mangadex.posts[n].aspect)).collect(), width, self.tile_scale);
                    let total = tiles.last().map_or(0, |t| t[2] + t[4]);
                    let o = ui.cursor().min;
                    ui.allocate_space(vec2(width, total as f32));
                    for [n, x, y, w, h] in tiles {
                        let r = Rect::from_min_size(o + vec2(x as f32, y as f32), vec2(w as f32, h as f32));
                        if !near.intersects(r) { continue; }
                        let p = &self.mangadex.posts[n];
                        let (title, uri, bytes, aspect) = (p.title.clone(), p.uri.clone(), p.bytes.clone(), p.aspect);
                        self.visible.insert(uri.clone());
                        if !screen.intersects(r) {
                            let _ = egui::Image::from_bytes(uri, bytes).load_for_size(ui.ctx(), r.size());
                            continue;
                        }
                        let back = self.mangadex.pictures.get(ui.ctx(), Want::Back(title.id.clone()));
                        let feed = back.as_ref().and_then(|g| g.feed.clone());
                        let (progress, saved) = self.mangadex.known.entry(title.id.clone()).or_insert_with(|| (store::progress(&self.lib, &title.id),
                            store::chapters(&self.lib, &title.id).iter().filter_map(|c| c["id"].as_str().map(String::from)).collect())).clone();
                        let chapter = feed.as_ref().and_then(|f| resume(f, &progress));
                        let is_saved = chapter.as_ref().is_some_and(|c| saved.contains(&c.id));
                        let state = chapter.as_ref().and_then(|c| self.mangadex.queue.state(&c.id));
                        let (label, ready) = save_label(state, is_saved, "Save Ch.");
                        let ready = ready && chapter.is_some();
                        let (total, seen) = (feed.as_ref().map(|f| chapters::slots(f.to_vec()).len()), progress["count"].as_u64().unwrap_or(0) as usize);

                        let hover = ui.ctx().animate_bool(ui.id().with(("mangadex_post", &title.id)), ui.rect_contains_pointer(r));
                        tile_shadow(ui, r, hover);
                        let tile = ui.interact(r, ui.id().with(("mangadex_open", &title.id)), Sense::click());
                        if tile.clicked() { open = Some((title.clone(), Some((uri.clone(), bytes.clone())), r)); }
                        tile.context_menu(|ui| {
                            menu::roomy(ui, 190.0);
                            let of = |group: &str| title.tags.iter().filter(|t| t.1 == group).map(|t| (t.0.clone(), word(&t.0))).collect::<Vec<_>>();
                            let groups = [("Artist", title.authors.iter().map(|a| (a.clone(), artist_term(a))).collect()), ("Genre", of("genre")), ("Theme", of("theme")), ("Format", of("format"))];
                            if let Some(q) = menu::browse_menu(ui, "Browse MangaDex", Some(logo()), &groups) { by_search = Some(q); }
                            let artists: Vec<(String, String)> = title.authors.iter().map(|a| (a.clone(), word(a))).collect();
                            if let Some(found) = menu::find_artist_menus(ui, &sites, &artists) { elsewhere = Some(found); }
                            if ui.add_enabled(ready, egui::Button::new(&label)).clicked() { wanted = chapter.clone().map(|c| (title.clone(), c)); ui.close_menu(); }
                            crate::share::copy_link_entry(ui, &format!("{}/title/{}", api::site(), title.id));
                            if ui.button(format!("{}  Copy image", egui_phosphor::regular::COPY)).clicked() { copy = Some(bytes.clone()); ui.close_menu(); }
                        });

                        // Always two cards: page 1 of the first chapter behind the cover.
                        let second = back.as_ref().and_then(|g| g.picture.clone());
                        let front = match &second {
                            Some(b) => {
                                let second_uri = format!("bytes://mangadex/back-{}.jpg", title.id);
                                self.visible.insert(second_uri.clone());
                                stack_back(ui, r, egui::Image::from_bytes(second_uri, b.clone()), fill_uv(real_aspect(b, 0.7), r.width() / r.height()), &self.denoise)
                            }
                            None => {
                                let step = (r.width().min(r.height()) * 0.07).clamp(8.0, 20.0);
                                let size = r.size() * ((r.width() - step) / r.width());
                                let blank = Rect::from_min_size(pos2(r.right() - size.x, r.top()), size);
                                ui.painter().rect_filled(blank, 10.0, PANEL);
                                ui.painter().rect_stroke(blank, 10.0, egui::Stroke::new(1.0_f32, Color32::from_white_alpha(40)));
                                Rect::from_min_size(pos2(r.left(), r.bottom() - size.y), size)
                            }
                        };
                        ui.painter().rect_filled(front, 10.0, PANEL);
                        self.denoise.tile(ui, egui::Image::from_bytes(uri.clone(), bytes.clone()), tile_uv(aspect, front, 1.0 + 0.05 * hover), front);
                        stack_front(ui, front, pos2(r.left(), r.top()), 0);
                        let count = match total {
                            None => String::new(),
                            Some(0) => "nothing to read".into(),
                            Some(t) => format!("{}{}/{t}", if seen > 0 && t > seen { "● " } else { "" }, saved.len()),
                        };
                        tile_strip(ui, front, hover, title.name.clone(), None, &count);
                        let done = progress["done"].as_array().map_or(0, Vec::len);
                        if let Some(t) = total.filter(|&t| t > 0 && done > 0) {
                            let line = Rect::from_min_size(pos2(front.left() + 8.0, front.bottom() - 4.0), vec2((front.width() - 16.0) * (done as f32 / t as f32).min(1.0), 3.0));
                            ui.painter().rect_filled(line, 1.5, reader::READER_BLUE);
                        }
                        let size = vec2(if label.ends_with("Tagger") { 136.0 } else { 100.0 }, 32.0);
                        let at = Rect::from_min_size(front.right_top() + vec2(-size.x - 8.0, 8.0), size);
                        if chrome::site_button(&mut ui.new_child(egui::UiBuilder::new().max_rect(at)), size, 14.0, &label, ready, ready, Some(brand()))
                            .on_hover_text("Save the chapter a click would open").clicked() { wanted = chapter.map(|c| (title.clone(), c)); }
                    }
                    ui.add_space(12.0);
                    from += count;
                }
                let m = &self.mangadex;
                if m.asked.is_empty() {
                    if self.recent.mangadex.is_empty() {
                        ui.add_space((screen.height() * 0.3).max(40.0));
                        ui.vertical_centered(|ui| {
                            ui.label(RichText::new(egui_phosphor::regular::MAGNIFYING_GLASS).size(64.0).color(ACCENT));
                            ui.label(RichText::new("Waiting for a search").size(28.0).strong());
                            ui.label(RichText::new("Type a title or tag above and press Enter").size(16.0).color(MUTED));
                        });
                    }
                } else if !m.error.is_empty() {
                    ui.colored_label(Color32::LIGHT_RED, format!("MangaDex: could not load page {}: {}.", m.page, m.error));
                    if ui.button("Retry").clicked() { more = true; }
                } else if m.rx.is_some() {
                    ui.spinner();
                } else if m.ended {
                    if m.posts.is_empty() {
                        let heading = format!("No results for “{}”", m.asked.trim());
                        empty = recent::nothing(ui, egui_phosphor::regular::MAGNIFYING_GLASS, &heading, "Check the spelling or use fewer tags.", &["Edit search", "Clear search"]);
                    } else { ui.label("No more titles."); }
                } else if ui.button("Load more").clicked() {
                    more = true;
                }
            });
            let m = &self.mangadex;
            let at = out.state.offset.y;
            if !m.asked.is_empty() && at + out.inner_rect.height() >= out.content_size.y - 200.0 && at > m.loaded_at + 1.0 && m.rx.is_none() && m.error.is_empty() && !m.ended && m.page < PAGE_LIMIT { more = true; }
            if let Some(q) = recent_did.forget { self.recent.forget_mangadex(&q); }
            if recent_did.clear { self.recent.clear_mangadex(); }
            if let Some(button) = empty {
                if button == 1 { self.clear_mangadex(); }
                ui.memory_mut(|x| x.request_focus(egui::Id::new("mangadex_search")));
            }
            if more && self.mangadex.rx.is_none() {
                let page = self.mangadex.page + u32::from(self.mangadex.error.is_empty());
                self.mangadex.loaded_at = at;
                self.load_mangadex_page(ui.ctx(), page);
            }
            if let Some((title, cover, from)) = open { self.view_mangadex(ui.ctx(), title, cover, from); }
            if let Some((title, c)) = wanted { self.mangadex_save(ui.ctx(), &title, &c); }
            if let Some(bytes) = copy { self.copy_image(ui.ctx(), Source::Bytes(bytes)); }
            if rating != self.max_rating {
                self.set_rating(rating);
                go = Some((self.mangadex.asked.clone(), self.mangadex.start));
            }
            if let Some(q) = by_search {
                self.mangadex.words = format!("{q} ");
                go = Some((q, 1));
            }
            if let Some((words, page)) = go { self.search_mangadex(ui.ctx(), words, page); }
            if let Some((site, query)) = elsewhere { self.browse_on(ui.ctx(), Some(site), query); }
        });
    }
}
