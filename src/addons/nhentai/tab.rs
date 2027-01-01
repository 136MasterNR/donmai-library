//! The nhentai Browser tab. It looks and works like the Pixiv one. Save looks for the first page on Danbooru by its
//! MD5 and saves with that post's details; a gallery Danbooru does not have is saved with the local tag model.
use crate::*;
use crate::view::{fill_uv, pack, real_aspect, stack_back, stack_front, tile_shadow, tile_strip, tile_uv, AHEAD};
use egui::{Key, Modifiers};
use serde_json::Value;
use std::{collections::HashMap, sync::Arc, time::{Duration, Instant}};
use super::{api, local, logo};

const PAGE_LIMIT: u32 = 1000;
const LIKES: [u32; 7] = [0, 50, 100, 500, 1000, 5000, 10000];
const SORTS: [(&str, &str); 5] = [("New", "date"), ("Popular", "popular"), ("Today", "popular-today"), ("Week", "popular-week"), ("Month", "popular-month")];
/// Added to every search.
const EXCLUDED: &str = "-tag:\"ai generated\"";
const GREY: Color32 = Color32::from_rgb(58, 58, 64);

fn brand() -> chrome::Brand { chrome::Brand { colour: GREY, icon: logo() } }

/// Seconds since 1970 as "YYYY-MM-DDTHH:MM:SSZ".
pub fn date(secs: u64) -> String {
    if secs == 0 { return String::new(); }
    let z = (secs / 86_400) as i64 + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (day, month) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let year = yoe + era * 400 + i64::from(month <= 2);
    let t = secs % 86_400;
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z", t / 3600, t / 60 % 60, t % 60)
}

/// An image field: a path, or an object with one.
fn path_of(v: &Value) -> Option<&str> { v.as_str().or_else(|| v["path"].as_str()) }

fn tags(raw: &Value) -> impl Iterator<Item = (&str, &str)> {
    raw["tags"].as_array().into_iter().flatten().filter_map(|t| Some((t["type"].as_str()?, t["name"].as_str()?)))
}

fn blocked(raw: &Value) -> bool { tags(raw).any(|(_, n)| n.eq_ignore_ascii_case("ai generated")) }

/// The search word for one tag.
pub(super) fn term(kind: &str, name: &str) -> String {
    let value = if name.contains(' ') { format!("\"{name}\"") } else { name.to_string() };
    match kind { "tag" if !name.contains(' ') => value, _ => format!("{kind}:{value}") }
}

/// The words of a search, each with the space after it. Quoted words stay together, as in tag:"big breasts".
fn words_of(text: &str) -> Vec<(&str, &str)> {
    let (mut out, mut start, mut end, mut quoted) = (vec![], 0, None, false);
    for (i, c) in text.char_indices() {
        if c.is_whitespace() && !quoted { end.get_or_insert(i); continue; }
        if let Some(e) = end.take() {
            out.push((&text[start..e], &text[e..i]));
            start = i;
        }
        if c == '"' { quoted = !quoted; }
    }
    let e = end.unwrap_or(text.len());
    out.push((&text[start..e], &text[e..]));
    out
}

/// The kind of tag a written word is, to mark it: None for a filter, and for a word still being typed.
fn marked(word: &str, finished: bool, known: &HashMap<String, String>) -> Option<String> {
    let bare = word.trim_start_matches('-');
    if bare.is_empty() || bare.matches('"').count() % 2 != 0 { return None; }
    if let Some((kind, value)) = bare.split_once(':') {
        let tag = ["tag", "artist", "parody", "character", "group", "language", "category"].contains(&kind);
        return (tag && !value.trim_matches('"').is_empty()).then(|| kind.to_string());
    }
    let name = bare.trim_matches('"').to_lowercase();
    known.get(&name).cloned().or_else(|| finished.then(|| "tag".to_string()))
}

fn title(raw: &Value, id: u64) -> String {
    raw["title"]["pretty"].as_str().or(raw["title"]["english"].as_str()).or(raw["english_title"].as_str()).or(raw["japanese_title"].as_str()).filter(|t| !t.is_empty()).map_or_else(|| format!("#{id}"), String::from)
}

fn page_list(raw: &Value) -> &[Value] { raw["pages"].as_array().map_or(&[], Vec::as_slice) }

/// Whether these are a gallery's details, not only its entry in a list.
fn detailed(raw: &Value) -> bool { raw["pages"].is_array() }

fn page_count(raw: &Value) -> usize { raw["num_pages"].as_u64().map_or(page_list(raw).len(), |n| n as usize) }

/// The details, asked for only if `raw` is not them already.
fn details_of(id: u64, raw: &Arc<Value>) -> Result<Arc<Value>, String> {
    if detailed(raw) { Ok(raw.clone()) } else { api::gallery(id).map(Arc::new) }
}

fn uri(id: u64, part: &str, path: &str) -> String { format!("bytes://nhentai/{id}-{part}.{}", path.rsplit_once('.').map_or("jpg", |x| x.1)) }

pub struct Post { page: u32, id: u64, aspect: f32, uri: String, bytes: Arc<[u8]>, raw: Arc<Value>, second: Option<Second> }

/// The second page of a gallery of several, as the tiny page thumbnail: enough for the card behind the tile's first.
struct Second { uri: String, bytes: Arc<[u8]>, aspect: f32 }

/// Where the second page's thumbnail may be. Details name it. A list entry does not, but it lies beside the cover's
/// thumbnail as `2t`, usually with the same extension; the other extensions are tried after that one.
fn second_paths(raw: &Value, cover: &str) -> Vec<String> {
    if detailed(raw) { return page_list(raw).get(1).and_then(|p| p["thumbnail"].as_str()).map(String::from).into_iter().collect(); }
    let Some((folder, ext)) = cover.rsplit_once('/').and_then(|(folder, name)| Some((folder, name.strip_prefix("thumb.")?))) else { return vec![] };
    let mut kinds = vec![ext];
    kinds.extend(["webp", "jpg", "png"].into_iter().filter(|k| *k != ext));
    kinds.into_iter().map(|k| format!("{folder}/2t.{k}")).collect()
}

/// None for a single page, and when no thumbnail can be had: the tile is then plain.
fn load_second(id: u64, raw: &Value, cover: &str) -> Option<Second> {
    // A list entry may not say how many pages there are.
    if raw["num_pages"].as_u64() == Some(1) { return None; }
    second_paths(raw, cover).into_iter().find_map(|path| {
        let bytes = api::file(&path, true).ok().filter(|b| !b.is_empty())?;
        let aspect = real_aspect(&bytes, 0.7);
        Some(Second { uri: uri(id, "p1", &path), bytes: bytes.into(), aspect })
    })
}

/// A tile from a list entry. Only its small thumbnail is fetched; the cover and the pages are far larger.
/// The details are asked for only when the entry has no thumbnail, or when `check` wants its tags.
fn load_post(page: u32, card: Value, check: bool) -> Result<Option<Post>, String> {
    let Some(id) = api::id_of(&card) else { return Ok(None) };
    let raw = if check || path_of(&card["thumbnail"]).is_none() { api::gallery(id)? } else { card };
    if blocked(&raw) { return Ok(None); }
    let Some(path) = path_of(&raw["thumbnail"]).or_else(|| path_of(&raw["cover"])) else { return Ok(None) };
    let bytes = api::file(path, true)?;
    let aspect = real_aspect(&bytes, 0.7);
    let second = load_second(id, &raw, path);
    Ok(Some(Post { page, id, aspect, uri: uri(id, "thumb", path), bytes: bytes.into(), raw: Arc::new(raw), second }))
}

fn forget(ctx: &egui::Context, p: &Post) {
    ctx.forget_image(&p.uri);
    if let Some(s) = &p.second { ctx.forget_image(&s.uri); }
}

enum Msg { Count(usize), Post(Post), Failed(String) }

fn fetch(words: &str, sort: &str, likes: u32, page: u32, tx: &mpsc::Sender<Msg>, ctx: &egui::Context) -> Result<(), String> {
    // Related works are few and no search leaves the excluded tag out of them, so their tags are looked at.
    let check = words.starts_with("similar:");
    // A gallery number: that gallery alone.
    let cards = if let Some(id) = crate::share::post_id(words, crate::share::NHENTAI_DIGITS) {
        if page == 1 { vec![api::gallery(id)?] } else { vec![] }
    } else { match words.strip_prefix("similar:").and_then(|n| n.trim().parse().ok()) {
        // Related works come as one page.
        Some(id) => if page == 1 { api::related(id)? } else { vec![] },
        None => {
            let likes = if likes > 0 { format!(" favorites:>={likes}") } else { String::new() };
            api::search(&format!("{words} {EXCLUDED}{likes}"), sort, page)?
        }
    } };
    if tx.send(Msg::Count(cards.len())).is_err() { return Ok(()); }
    // A few at a time, handed over in order.
    for batch in cards.chunks(4) {
        let jobs: Vec<_> = batch.iter().cloned().map(|card| std::thread::spawn(move || load_post(page, card, check))).collect();
        for job in jobs {
            if let Ok(Ok(Some(post))) = job.join() {
                if tx.send(Msg::Post(post)).is_err() { return Ok(()); }
                ctx.request_repaint();
            }
        }
        if let Some(message) = api::busy() { return Err(message); }
    }
    Ok(())
}

#[derive(Clone)]
enum Saving {
    Busy(Arc<player::Progress>),
    Done(Option<String>, u64),
    Have(u64),
    /// Danbooru does not have it and there is no tag model.
    Missing(String),
    Local(String),
    Failed(String),
}

/// The Danbooru post with exactly this picture.
fn danbooru_post(picture: &[u8]) -> Result<Option<Value>, String> {
    let md5 = format!("md5:{:x}", md5::compute(picture));
    Ok(browser::api("posts.json", &[("tags", md5.as_str())])?.as_array().and_then(|a| a.first()).cloned())
}

fn save(id: u64, raw: &Value, inbox: &std::path::Path, have: &HashSet<u64>, progress: &player::Progress) -> Saving {
    if blocked(raw) { return Saving::Failed("This gallery is excluded".into()); }
    let paths: Vec<&str> = page_list(raw).iter().filter_map(|p| p["path"].as_str()).collect();
    if paths.is_empty() || paths.len() < page_count(raw) { return Saving::Failed("The server did not list every page".into()); }
    let total = paths.len();
    // The first page tells whether Danbooru has the gallery, before the rest is fetched.
    let mut pages = match api::download(&paths[..1], &[], total, progress) { Ok(p) => p, Err(e) => return Saving::Failed(e) };
    let found = match danbooru_post(&pages[0].0) {
        Ok(f) => f,
        Err(e) => return Saving::Failed(format!("Could not look it up on Danbooru: {e}")),
    };
    let dan = match found.as_ref().map(|p| p["id"].as_u64()) {
        Some(None) => return Saving::Failed("Danbooru's answer had no post ID".into()),
        Some(Some(dan)) if have.contains(&dan) => return Saving::Have(dan),
        Some(dan) => dan,
        None if !tagger::ready() => return Saving::Missing(format!("nhentai #{id} is not on Danbooru, and saving it needs the tag model (Settings, Tag model)")),
        None => None,
    };
    match api::download(&paths[1..], &pages, total, progress) { Ok(rest) => pages.extend(rest), Err(e) => return Saving::Failed(e) }
    if let (Some(post), Some(dan)) = (found.as_ref(), dan) {
        let first = pages.remove(0);
        let mut post = post.clone();
        post["saved_from"] = format!("{}/g/{id}", api::site()).into();
        return match browser::download_from(&post, inbox, progress, "nhentai", Some(first), pages) { Ok(w) => Saving::Done(w, dan), Err(e) => Saving::Failed(e) };
    }
    match local::save(id, raw, pages, inbox) { Ok(note) => Saving::Local(note), Err(e) => Saving::Failed(e) }
}

type Hint = (String, String, u64);
type Detail = (u64, Result<Arc<Value>, String>);

#[derive(Default)]
struct Complete {
    word: String, since: Option<Instant>,
    rx: Option<mpsc::Receiver<Result<(usize, Vec<Hint>), String>>>,
    hints: Vec<Hint>,
    span: usize,
    picked: Option<usize>,
    cache: HashMap<String, (usize, Vec<Hint>)>,
    /// The kind of each tag that has been suggested, for its colour in the search bar.
    known: HashMap<String, String>,
}

/// Suggestions for the longest end of the typed words that has any.
fn suggest_phrase(word: &str) -> Result<(usize, Vec<Hint>), String> {
    let words: Vec<&str> = word.split('_').collect();
    // Each length is a request of its own, so no more than three words are tried.
    for k in (1..=words.len().min(3)).rev() {
        let hits = api::suggest(&words[words.len() - k..].join(" "))?;
        if !hits.is_empty() { return Ok((k, hits)); }
    }
    Ok((0, vec![]))
}

/// A page of the open gallery. It is decoded and made a texture here, ahead of being turned to, so that turning
/// to it shows it at once.
struct Page {
    rx: mpsc::Receiver<Result<(egui::ColorImage, Arc<[u8]>), String>>,
    ready: Option<(egui::TextureHandle, Arc<[u8]>)>,
    failed: bool,
}

/// The gallery open in the viewer and the pages fetched for it.
pub struct Viewing {
    id: u64, raw: Arc<Value>, uri: String, bytes: Arc<[u8]>, page: usize,
    /// The page on screen: the one left, until the open one is ready.
    shown: usize,
    pages: HashMap<usize, Page>,
    thumbs: reader::Thumbs,
    /// This search's downloads, which outlast the viewer.
    files: player::Files,
}

fn decode(bytes: Arc<[u8]>, limit: u32) -> Result<(egui::ColorImage, Arc<[u8]>), String> {
    let mut img = image::load_from_memory(&bytes).map_err(|e| format!("The page is not a picture: {e}"))?;
    if img.width() > limit || img.height() > limit { img = img.resize(limit, limit, image::imageops::FilterType::Triangle); }
    let rgba = img.into_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Ok((egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()), bytes))
}

impl Viewing {
    /// Takes in the pages that have arrived, and asks for the open one and the next.
    fn fetch(&mut self, ctx: &egui::Context) -> Result<(), String> {
        let list = page_list(&self.raw);
        let (open, shown) = (self.page, self.shown);
        self.pages.retain(|&n, _| n == shown || n.abs_diff(open) <= 2);
        for n in [open, open + 1] {
            let Some(path) = list.get(n).and_then(|p| p["path"].as_str()) else { continue };
            self.pages.entry(n).or_insert_with(|| {
                let (tx, rx) = mpsc::channel();
                let (path, ctx, files) = (path.to_string(), ctx.clone(), self.files.clone());
                let limit = ctx.input(|x| x.max_texture_side) as u32;
                std::thread::spawn(move || { let _ = tx.send(player::file(&files, &path, || api::file(&path, false)).and_then(|b| decode(b, limit))); ctx.request_repaint(); });
                Page { rx, ready: None, failed: false }
            });
        }
        let mut problem = Ok(());
        for (&n, page) in &mut self.pages {
            match page.rx.try_recv() {
                Ok(Ok((img, bytes))) => page.ready = Some((ctx.load_texture(format!("nhentai-{}-{n}", self.id), img, egui::TextureOptions::LINEAR), bytes)),
                Ok(Err(e)) => { page.failed = true; if n == open { problem = Err(e); } }
                Err(_) => {}
            }
        }
        if self.pages.get(&open).is_some_and(|p| p.ready.is_some()) { self.shown = open; }
        problem
    }

    fn ready(&self, n: usize) -> Option<&(egui::TextureHandle, Arc<[u8]>)> { self.pages.get(&n)?.ready.as_ref() }
}

#[derive(Default)]
pub struct Nhentai {
    pub view: Option<Viewing>,
    pub on: bool, tags: String, asked: String, page: u32, posts: Vec<Post>,
    rx: Option<mpsc::Receiver<Msg>>, error: String,
    start: u32,
    ended: bool,
    got: usize,
    loaded_at: f32,
    sort: usize,
    likes: usize,
    round: u64,
    /// Pages and page thumbnails downloaded for this search.
    files: player::Files,
    complete: Complete,
    saving: HashMap<u64, Saving>,
    done: Option<(mpsc::Sender<(u64, Saving)>, mpsc::Receiver<(u64, Saving)>)>,
    /// Galleries' details, fetched when something needs them.
    details: Option<(mpsc::Sender<Detail>, mpsc::Receiver<Detail>)>,
    asking: HashSet<u64>,
    /// Not asked for again until the gallery is opened or a new search is made.
    no_details: HashSet<u64>,
    /// Gallery ID to the Danbooru post that has its first page, for those found when opened.
    found: HashMap<u64, u64>,
    looked: HashSet<u64>,
    lookups: Option<(mpsc::Sender<(u64, u64)>, mpsc::Receiver<(u64, u64)>)>,
    /// Gallery ID to the Danbooru post it was saved from, kept in the config file.
    linked: Option<HashMap<u64, u64>>,
}

impl Nhentai {
    pub fn searched(&self) -> &str { &self.asked }

    pub fn round(&self) -> u64 { self.round }

    pub fn opened_post(&self) -> Option<u64> { self.view.as_ref().map(|v| v.id) }

    fn linked(&mut self) -> &mut HashMap<u64, u64> {
        self.linked.get_or_insert_with(|| {
            let cfg: Value = std::fs::read(config()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
            cfg["nhentai_linked"].as_object().into_iter().flatten().filter_map(|(k, v)| Some((k.parse().ok()?, v.as_u64()?))).collect()
        })
    }
}

impl App {
    /// Fetches a gallery's details, once.
    fn want_nhentai_details(&mut self, ctx: &egui::Context, id: u64) {
        if self.nhentai.no_details.contains(&id) || !self.nhentai.asking.insert(id) { return; }
        let tx = self.nhentai.details.get_or_insert_with(mpsc::channel).0.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send((id, api::gallery(id).map(Arc::new)));
            ctx.request_repaint();
        });
    }

    pub fn open_nhentai(&mut self, ctx: &egui::Context) {
        self.leave_addon_tabs();
        (self.nhentai.on, self.browser.on, self.settings) = (true, false, false);
        if self.nhentai.asked.is_empty() { chrome::focus_when_drawn(ctx, egui::Id::new("nhentai_search")); }
    }

    pub fn clear_nhentai(&mut self, ctx: &egui::Context) {
        let b = &mut self.nhentai;
        for p in b.posts.drain(..) { forget(ctx, &p); }
        b.tags.clear();
        b.asked.clear();
        b.files = Default::default();
        b.error.clear();
        (b.rx, b.page, b.start, b.ended) = (None, 0, 1, false);
    }

    pub fn nhentai_search_again(&mut self, ctx: &egui::Context, words: String) {
        self.nhentai.tags = format!("{words} ");
        self.search_nhentai(ctx, words, 1);
    }

    fn search_nhentai(&mut self, ctx: &egui::Context, words: String, page: u32) {
        if words.trim().is_empty() || self.search_link(ctx, &words) { return; }
        for p in self.nhentai.posts.drain(..) { forget(ctx, &p); }
        self.nhentai.no_details.clear();
        self.nhentai.looked.clear();
        let b = &mut self.nhentai;
        let page = page.clamp(1, PAGE_LIMIT);
        if b.asked != words { b.files = Default::default(); }
        (b.asked, b.start, b.ended, b.loaded_at, b.round) = (words, page, false, -1.0, b.round + 1);
        self.load_nhentai_page(ctx, page);
    }

    fn load_nhentai_page(&mut self, ctx: &egui::Context, page: u32) {
        // Galleries have no rating, so they are all Explicit.
        if self.max_rating < 3 { return; }
        let (tx, rx) = mpsc::channel();
        let b = &mut self.nhentai;
        (b.page, b.rx, b.got) = (page, Some(rx), 0);
        b.error.clear();
        let (words, sort, likes, ctx) = (b.asked.clone(), SORTS[b.sort].1, LIKES[b.likes], ctx.clone());
        std::thread::spawn(move || {
            if let Err(e) = fetch(&words, sort, likes, page, &tx, &ctx) { let _ = tx.send(Msg::Failed(e)); }
            drop(tx);
            ctx.request_repaint();
        });
    }

    /// Whether the gallery is known to be on Danbooru. Until then Save carries the nhentai's icon: only the first
    /// page itself can tell, and tiles do not fetch it.
    fn nhentai_on_danbooru(&self, id: u64) -> bool {
        self.nhentai.linked.as_ref().is_some_and(|l| l.contains_key(&id)) || self.nhentai.found.contains_key(&id)
            || matches!(self.nhentai.saving.get(&id), Some(Saving::Done(..) | Saving::Have(_)))
    }

    /// Looks an opened gallery's first page up on Danbooru, once. A failed lookup only leaves the icon as it is.
    fn look_up_nhentai(&mut self, ctx: &egui::Context, id: u64, first: Arc<[u8]>) {
        if self.nhentai_on_danbooru(id) || !self.nhentai.looked.insert(id) { return; }
        let tx = self.nhentai.lookups.get_or_insert_with(mpsc::channel).0.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            if let Ok(Some(dan)) = danbooru_post(&first).map(|p| p.and_then(|p| p["id"].as_u64())) {
                let _ = tx.send((id, dan));
                ctx.request_repaint();
            }
        });
    }

    fn nhentai_in_library(&self, id: u64) -> bool { self.items.iter().chain(&self.over_rating).any(|i| i.id == id) }

    fn nhentai_needs_tagger(&self, id: u64) -> bool { matches!(self.nhentai.saving.get(&id), Some(Saving::Missing(_))) && !tagger::ready() }

    fn nhentai_save_shown(&self, id: u64) -> bool { !self.nhentai_needs_tagger(id) || !self.hide_install }

    /// Save button label, tooltip and whether it can be pressed.
    fn nhentai_save_state(&mut self, id: u64) -> (String, String, bool) {
        use egui_phosphor::regular as icon;
        let text = |glyph: &str, word: &str| format!("{glyph}  {word}");
        let dan = self.nhentai.linked().get(&id).copied().or(self.nhentai.found.get(&id).copied());
        if dan.is_some_and(|d| self.nhentai_in_library(d)) || self.nhentai_in_library(nhentai_id(id)) {
            return (text(icon::CHECK, "Saved"), "In your library".into(), false);
        }
        if self.nhentai_needs_tagger(id) {
            return (text(icon::DOWNLOAD_SIMPLE, "Install Tagger"), "Danbooru does not have this gallery, and saving it needs the tag model. Opens Settings.".into(), true);
        }
        match self.nhentai.saving.get(&id) {
            Some(Saving::Busy(p)) => (text(icon::CIRCLE_NOTCH, &p.fraction().map_or_else(|| "Saving…".to_string(), |f| format!("{:.0}%", f * 100.0))), "Downloading from the nhentai".into(), false),
            Some(Saving::Done(..) | Saving::Local(_)) => (text(icon::CLOCK, "Queued"), "Waiting for the import".into(), false),
            Some(Saving::Have(_)) => (text(icon::CHECK, "Saved"), "In your library".into(), false),
            Some(Saving::Failed(e)) => (text(icon::ARROW_CLOCKWISE, "Retry"), e.clone(), true),
            _ => (text(icon::DOWNLOAD_SIMPLE, "Save"), "Save the gallery, with details from Danbooru when it has the picture".into(), true),
        }
    }

    fn save_nhentai(&mut self, ctx: &egui::Context, id: u64, raw: Arc<Value>) {
        if self.nhentai_needs_tagger(id) {
            (self.settings, self.browser.on, self.nhentai.on) = (true, false, false); self.settings_section = crate::settings::Section::Addon("nhentai");
            self.flash_tagger = Some(ctx.input(|i| i.time));
            ctx.request_repaint();
            return;
        }
        let tx = self.nhentai.done.get_or_insert_with(mpsc::channel).0.clone();
        let progress = Arc::new(player::Progress::default());
        self.nhentai.saving.insert(id, Saving::Busy(progress.clone()));
        let have: HashSet<u64> = self.items.iter().chain(&self.over_rating).map(|i| i.id).collect();
        let (inbox, ctx) = (self.inbox.clone(), ctx.clone());
        let details = self.nhentai.details.get_or_insert_with(mpsc::channel).0.clone();
        std::thread::spawn(move || {
            let state = match details_of(id, &raw) {
                Ok(raw) => { let _ = details.send((id, Ok(raw.clone()))); save(id, &raw, &inbox, &have, &progress) }
                Err(e) => Saving::Failed(e),
            };
            let _ = tx.send((id, state));
            ctx.request_repaint();
        });
    }

    fn copy_nhentai(&mut self, ctx: &egui::Context, id: u64, raw: &Arc<Value>) {
        let raw = raw.clone();
        self.copy_image(ctx, menu::Source::Custom(Box::new(move || {
            let raw = details_of(id, &raw)?;
            let path = page_list(&raw).first().and_then(|p| p["path"].as_str()).ok_or("The gallery has no pages")?;
            api::file(path, false)
        })));
    }

    /// The search bar. Returns the page to search from, if a search was asked for.
    fn nhentai_bar(&mut self, ui: &mut Ui, rating: &mut usize) -> Option<(String, u32)> {
        use egui_phosphor::regular as icon;
        let id = egui::Id::new("nhentai_search");
        let c = &mut self.nhentai.complete;
        if let Some(answer) = c.rx.as_ref().and_then(|r| r.try_recv().ok()) {
            c.rx = None;
            match answer {
                Ok((span, found)) => {
                    c.cache.insert(c.word.clone(), (span, found.clone()));
                    c.known.extend(found.iter().map(|(kind, name, _)| (name.to_lowercase(), kind.clone())));
                    (c.hints, c.span, c.picked) = (found, span, None);
                }
                Err(e) => self.status = format!("Tag suggestions failed: {e}"),
            }
        }
        let (mut take, mut go) = (None, None);
        if ui.memory(|m| m.has_focus(id)) && !c.hints.is_empty() {
            let n = c.hints.len().min(5);
            ui.input_mut(|i| {
                if i.consume_key(Modifiers::NONE, Key::ArrowDown) { c.picked = Some(c.picked.map_or(0, |k| (k + 1) % n)); }
                if i.consume_key(Modifiers::NONE, Key::ArrowUp) { c.picked = Some(c.picked.map_or(n - 1, |k| (k + n - 1) % n)); }
                if i.consume_key(Modifiers::NONE, Key::Tab) { take = Some(c.picked.unwrap_or(0)); }
                if c.picked.is_some() && i.consume_key(Modifiers::NONE, Key::Enter) { take = c.picked; }
            });
        }
        let (mut search, mut clear) = (false, false);
        let paste = ui.input(|i| i.events.iter().find_map(|e| if let egui::Event::Paste(t) = e { Some(t.clone()) } else { None })).filter(|t| !t.trim().is_empty());
        let focused = ui.memory(|m| m.has_focus(id));
        let loose_paste = paste.clone().filter(|_| !focused && !ui.ctx().wants_keyboard_input() && self.nhentai.view.is_none());
        let pasted = paste.is_some() && focused;

        ui.add_space(14.0);
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            let width = ui.available_width() - 8.0;
            let bar = egui::Frame::none()
                .fill(Color32::from_rgba_unmultiplied(10, 10, 14, 225))
                .stroke(egui::Stroke::new(1.0_f32, Color32::from_white_alpha(22)))
                .rounding(14.0)
                .inner_margin(egui::Margin::symmetric(16.0, 8.0))
                .show(ui, |ui| ui.allocate_ui_with_layout(vec2(width - 32.0, 36.0), egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.set_min_width(width - 32.0);
                    ui.spacing_mut().interact_size.y = 36.0;
                    let flat = |glyph: &str| egui::Button::new(RichText::new(glyph).size(19.0)).frame(false).min_size(vec2(36.0, 36.0));
                    view::tile_scale(ui, &mut self.tile_scale);
                    ui.separator();
                    let before = self.nhentai.start;
                    let r = ui.add(egui::DragValue::new(&mut self.nhentai.start).range(1..=PAGE_LIMIT).prefix("Page ")).on_hover_text("Start from page");
                    let dragged = view::page_drag(ui, &r, &mut self.nhentai.start, before, PAGE_LIMIT);
                    if dragged || (r.lost_focus() && ui.input(|x| x.key_pressed(Key::Enter))) { go = Some((self.nhentai.asked.clone(), self.nhentai.start)); }
                    ui.separator();
                    ui.scope(|ui| {
                        ui.visuals_mut().widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
                        let sorter = egui::ComboBox::from_id_salt("nhentai_sort")
                            .selected_text(format!("{}  {}", icon::SORT_DESCENDING, SORTS[self.nhentai.sort].0))
                            .show_ui(ui, |ui| for (n, s) in SORTS.iter().enumerate() {
                                if ui.selectable_value(&mut self.nhentai.sort, n, s.0).clicked() { search = true; }
                            }).response;
                        if view::reset_click(ui, &sorter) && self.nhentai.sort != 0 { self.nhentai.sort = 0; search = true; }
                        ui.separator();
                        let likes = |n: u32| if n == 0 { "Any likes".to_string() } else { format!("{n}+") };
                        let liker = egui::ComboBox::from_id_salt("nhentai_likes")
                            .selected_text(format!("{}  {}", icon::HEART, likes(LIKES[self.nhentai.likes])))
                            .show_ui(ui, |ui| for (n, l) in LIKES.iter().enumerate() {
                                if ui.selectable_value(&mut self.nhentai.likes, n, likes(*l)).clicked() { search = true; }
                            })
                            .response.on_hover_text("Least likes (favorites)");
                        if view::reset_click(ui, &liker) && self.nhentai.likes != 0 { self.nhentai.likes = 0; search = true; }
                        ui.separator();
                        let rater = egui::ComboBox::from_id_salt("nhentai_rating")
                            .selected_text(format!("{}  {}", icon::EYE, RATINGS[*rating]))
                            .show_ui(ui, |ui| for (n, s) in RATINGS.iter().enumerate() { ui.selectable_value(rating, n, format!("Up to {s}")); })
                            .response.on_hover_text("Highest rating to show. Right-click for Sensitive");
                        if view::reset_click(ui, &rater) { *rating = crate::DEFAULT_RATING; }
                    });
                    ui.separator();
                    if (!self.nhentai.tags.is_empty() || !self.nhentai.asked.is_empty()) && ui.add(flat(icon::X)).on_hover_text("Clear search (or right-click the bar)").clicked() {
                        clear = true;
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.label(RichText::new(icon::MAGNIFYING_GLASS).size(22.0));
                        let c = &self.nhentai.complete;
                        let typed = ui.fonts(|f| f.layout_no_wrap(self.nhentai.tags.clone(), FontId::proportional(18.0), Color32::WHITE).size().x);
                        let room = if c.hints.is_empty() { ui.available_width() } else { (typed + 14.0).min(ui.available_width() * 0.6) };
                        let known = &c.known;
                        let mut layouter = |ui: &Ui, text: &str, _wrap: f32| {
                            let mut job = egui::text::LayoutJob::default();
                            for (word, space) in words_of(text) {
                                let plain = egui::TextFormat { font_id: FontId::proportional(18.0), color: ui.visuals().text_color(), ..Default::default() };
                                let mut f = plain.clone();
                                if let Some(kind) = marked(word, !space.is_empty(), known) {
                                    let tint = chrome::tint(if kind == "parody" { "copyright" } else { &kind });
                                    (f.color, f.background) = (Color32::WHITE, tint.gamma_multiply(0.5));
                                    if word.starts_with('-') { f.strikethrough = egui::Stroke::new(1.5_f32, f.color); }
                                }
                                job.append(word, 0.0, f);
                                job.append(space, 0.0, plain);
                            }
                            job.first_row_min_height = ui.fonts(|fonts| fonts.row_height(&FontId::proportional(18.0)));
                            ui.fonts(|fonts| fonts.layout_job(job))
                        };
                        chrome::search_caret(ui, id);
                        let r = ui.add(egui::TextEdit::singleline(&mut self.nhentai.tags).id(id).lock_focus(true).frame(false)
                            .font(FontId::proportional(18.0)).hint_text("Search nhentai tags, or artist:name").desired_width(room).min_size(vec2(room, 36.0))
                            .vertical_align(egui::Align::Center).layouter(&mut layouter));
                        if take.is_none() && r.lost_focus() && ui.input(|x| x.key_pressed(Key::Enter)) {
                            search = true;
                            if !self.nhentai.tags.trim().is_empty() && !self.nhentai.tags.ends_with(' ') { self.nhentai.tags.push(' '); }
                        }
                        if !c.hints.is_empty() { chrome::suggestion_divider(ui); }
                        ui.spacing_mut().item_spacing.x = 4.0;
                        for (k, (kind, name, count)) in c.hints.iter().take(5).enumerate() {
                            if k > 0 && ui.available_width() < 170.0 { break; }
                            let next = k == c.picked.unwrap_or(0);
                            let tint = chrome::tint(if kind == "parody" { "copyright" } else { kind });
                            if chrome::suggestion(ui, name, tint, next).on_hover_text(format!("{kind}, {count} uses")).clicked() { take = Some(k); }
                            if next { ui.label(RichText::new("Tab").size(11.0).color(MUTED)); ui.add_space(8.0); }
                        }
                    });
                }));
            chrome::search_outline(ui, bar.response.rect, id);
            clear |= ui.rect_contains_pointer(bar.response.rect) && !view::over_reset_button(ui.ctx()) && ui.input(|i| i.pointer.secondary_clicked());
        });
        ui.add_space(6.0);
        if clear {
            self.clear_nhentai(ui.ctx());
            ui.memory_mut(|m| m.request_focus(id));
        }
        if let Some(text) = loose_paste {
            self.nhentai.tags = format!("{} ", phrase::tidy(&text));
            ui.memory_mut(|m| m.request_focus(id));
            search = true;
        } else if pasted {
            self.nhentai.tags = format!("{} ", phrase::tidy(&self.nhentai.tags));
            search = true;
        }

        let c = &mut self.nhentai.complete;
        if let Some((kind, name, _)) = take.and_then(|k| c.hints.get(k)) {
            self.nhentai.tags = phrase::replace_tail(&self.nhentai.tags, c.span, &term(kind, name));
            search = true;
            ui.memory_mut(|m| m.request_focus(id));
            if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), id) {
                let end = egui::text::CCursor::new(self.nhentai.tags.chars().count());
                state.cursor.set_char_range(Some(egui::text::CCursorRange::one(end)));
                state.store(ui.ctx(), id);
            }
        }
        let word = if self.nhentai.tags.ends_with(' ') { String::new() } else { phrase::trailing(&self.nhentai.tags).join("_") };
        let c = &mut self.nhentai.complete;
        if word != c.word {
            (c.word, c.since, c.rx, c.picked) = (word, Some(Instant::now()), None, None);
            c.hints.clear();
            if let Some((span, known)) = c.cache.get(&c.word) { (c.hints, c.span, c.since) = (known.clone(), *span, None); }
        }
        if let Some(since) = c.since.filter(|_| !c.word.is_empty()) {
            let wait = Duration::from_millis(600).saturating_sub(since.elapsed());
            if wait.is_zero() {
                let (tx, rx) = mpsc::channel();
                let (word, ctx) = (c.word.clone(), ui.ctx().clone());
                (c.rx, c.since) = (Some(rx), None);
                std::thread::spawn(move || { let _ = tx.send(suggest_phrase(&word)); ctx.request_repaint(); });
            } else {
                ui.ctx().request_repaint_after(wait);
            }
        }
        if search {
            if self.nhentai.tags.trim().is_empty() {
                self.status = "Type a tag to search".into();
                ui.memory_mut(|m| m.request_focus(id));
            } else {
                go = Some((self.nhentai.tags.trim().to_string(), 1));
            }
        }
        go
    }

    fn view_nhentai(&mut self, ctx: &egui::Context, n: usize, from: Rect) {
        let id = self.nhentai.posts[n].id;
        self.nhentai.no_details.remove(&id);
        if !detailed(&self.nhentai.posts[n].raw) { self.want_nhentai_details(ctx, id); }
        let p = &self.nhentai.posts[n];
        self.nhentai.view = Some(Viewing { id: p.id, raw: p.raw.clone(), uri: p.uri.clone(), bytes: p.bytes.clone(), page: 0, shown: 0, pages: Default::default(), thumbs: Default::default(), files: self.nhentai.files.clone() });
        (self.flip, self.origin, self.opened, self.tapped) = (false, Some(from), None, None);
        (self.zoom, self.pan) = (1.0, Default::default());
        ctx.request_repaint();
    }

    /// Opens a gallery of the current results again, for Back and Forward.
    pub fn reopen_nhentai(&mut self, ctx: &egui::Context, id: u64) {
        let Some(n) = self.nhentai.posts.iter().position(|p| p.id == id) else { return };
        self.view_nhentai(ctx, n, Rect::NOTHING);
        self.origin = None;
    }

    /// The Library's viewer for a gallery, with the page reader.
    pub fn nhentai_overlay(&mut self, ctx: &egui::Context) {
        use egui_phosphor::regular as icon;
        let Some(mut v) = self.nhentai.view.take() else { return };
        let esc = ctx.input(|x| x.key_pressed(Key::Escape));
        let changed = self.zoom > 1.0 || self.pan != egui::Vec2::ZERO || self.flip;
        if esc && changed { if self.zoom > 1.0 { self.unbare(); } (self.zoom, self.pan, self.flip) = (1.0, Default::default(), false); }
        let (mut close, mut search, mut save) = (esc && !changed, None, false);
        let now = ctx.input(|x| x.time);
        let t = ((now - *self.opened.get_or_insert(now)) / 0.28).clamp(0.0, 1.0) as f32;
        let t = 1.0 - (1.0 - t).powi(3);
        if t < 1.0 { ctx.request_repaint(); }
        let all = ctx.screen_rect();
        let slide = ctx.animate_bool_with_time(egui::Id::new("side"), self.side_open, 0.22) * 340.0;
        let edge = all.right() - slide;
        let stage = Rect::from_min_max(all.min, pos2(edge, all.bottom()));
        let count = page_count(&v.raw).max(1);
        let mut turn = if count > 1 { reader::page_keys(ctx, v.page, count, self.reader_rtl).filter(|&n| n < count && n != v.page) } else { None };
        if let Err(e) = v.fetch(ctx) { self.status = e; }
        if let Some((_, first)) = v.ready(0) { self.look_up_nhentai(ctx, v.id, first.clone()); }
        // The shape of the page on screen, which stays until the open one is ready.
        let size = page_list(&v.raw).get(v.shown).map_or(vec2(7.0, 10.0), |p| vec2(p["width"].as_f64().unwrap_or(7.0).max(1.0) as f32, p["height"].as_f64().unwrap_or(10.0).max(1.0) as f32));

        egui::Area::new(egui::Id::new("nhentai_viewer")).order(egui::Order::Middle).fixed_pos(all.min).show(ctx, |ui| {
            ui.set_clip_rect(all);
            ui.allocate_rect(all, Sense::click_and_drag());
            if let Some(shot) = &self.shot {
                let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                ui.painter().image(shot.id(), all, uv, Color32::from_white_alpha((255.0 * t) as u8));
            }
            ui.painter().rect_filled(all, 0.0, Color32::from_black_alpha((if self.shot.is_some() { 80.0 } else { 225.0 } * t) as u8));
            self.viewer(ui, size, stage, t, &mut close, |app, ui, at| {
                let mut load = |uri: &str, bytes: &Arc<[u8]>| {
                    app.visible.insert(uri.to_string());
                    match egui::Image::from_bytes(uri.to_string(), bytes.clone()).load_for_size(ui.ctx(), at.size()) {
                        Ok(egui::load::TexturePoll::Ready { texture }) => Some(texture),
                        _ => None,
                    }
                };
                if let Some((_, bytes)) = v.ready(v.shown) { app.translator.show(crate::translate::Pic::bytes(bytes.clone(), None)); }
                app.translator.ahead(v.ready(v.shown + 1).map(|(_, bytes)| crate::translate::Pic::bytes(bytes.clone(), None)));
                // The cover stands in for the first page until it has arrived.
                v.ready(v.shown).filter(|_| t >= 1.0).map(|(texture, _)| egui::load::SizedTexture::from_handle(texture))
                    .or_else(|| if v.shown == 0 { load(&v.uri, &v.bytes) } else { None })
            });
            turn = self.edge_arrows(ui, size, stage, t, v.page, count, &mut close).or(turn);
            if v.page != v.shown {
                let text = if v.pages.get(&v.page).is_some_and(|p| p.failed) { "This page could not be loaded. Turn away and back to retry.".to_string() }
                    else { format!("Loading page {}…", v.page + 1) };
                let painter = ui.painter();
                let words = painter.layout_no_wrap(text, FontId::proportional(16.0), Color32::WHITE);
                let at = Rect::from_center_size(stage.center(), words.size());
                painter.rect_filled(at.expand(10.0), 8.0, Color32::from_black_alpha(190));
                painter.galley(at.min, words, Color32::WHITE);
            }

            let (seen, on) = self.side_handle(ui, all, edge);
            if count > 1 {
                let before = self.reader_rtl;
                let list = page_list(&v.raw);
                let (thumbs, files) = (&mut v.thumbs, &v.files);
                turn = reader::page_controls(ui, stage, 80.0, seen, on, v.page, count, &mut self.reader_rtl, &mut |ctx, n| {
                    let path = list.get(n)?["thumbnail"].as_str()?.to_string();
                    let files = files.clone();
                    thumbs.get(ctx, n, move || player::file(&files, &path, || api::file(&path, true)).ok().map(|b| b.to_vec()))
                }).or(turn);
                if self.reader_rtl != before {
                    if let Err(e) = save_config(serde_json::json!({ "reader_right_to_left": self.reader_rtl })) { self.status = e.to_string(); }
                }
            }

            if self.share_button(ui, stage, seen, on) { self.share_link(ui.ctx(), crate::share::Link::Nhentai(v.id)); }

            // The page on screen; the first is fetched if it has not arrived.
            if self.copy_button(ui, stage, seen, on, true) {
                match v.ready(v.shown) {
                    Some((_, bytes)) => self.copy_image(ui.ctx(), menu::Source::Bytes(bytes.clone())),
                    None => self.copy_nhentai(ui.ctx(), v.id, &v.raw),
                }
            }

            let (label, tip, ready) = self.nhentai_save_state(v.id);
            let shown = self.nhentai_save_shown(v.id);
            let key = !ui.ctx().wants_keyboard_input() && ui.input(|i| i.key_pressed(Key::S) && i.modifiers.is_none());
            if shown && ready && key { save = true; }
            if seen > 0.0 && shown {
                let at = Rect::from_center_size(pos2(stage.center().x, stage.bottom() - 44.0 + 90.0 * (1.0 - seen)), vec2(180.0, 46.0));
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(at));
                child.multiply_opacity(seen);
                let local = !self.nhentai_on_danbooru(v.id);
                if chrome::site_button(&mut child, at.size(), 18.0, &label, ready, ready && on, local.then(brand)).on_hover_text(format!("{tip} (S)")).clicked() { save = true; }
            }

            if slide > 1.0 {
                let panel = Rect::from_min_size(pos2(edge, all.top()), vec2(340.0, all.height()));
                ui.painter().rect_filled(panel, 0.0, Color32::from_rgba_unmultiplied(12, 12, 18, 215));
                let mut side = ui.new_child(egui::UiBuilder::new().max_rect(panel.shrink(16.0))).tap_clip(panel);
                let ui = &mut side;
                if ui.button(format!("{}  Back", icon::ARROW_LEFT)).clicked() { close = true; }
                ui.add(egui::Label::new(RichText::new(title(&v.raw, v.id)).font(style::title_font(20.0))).truncate());
                ui.label(RichText::new(format!("{count} pages  ·  #{}", v.id)).color(MUTED));
                ui.separator();
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    if ui.button(format!("{}  Find similar", icon::IMAGES)).clicked() { search = Some(format!("similar:{}", v.id)); }
                    for (kind, heading) in [("artist", "Artist"), ("parody", "Parody"), ("character", "Character"), ("group", "Group"), ("tag", "Tag"), ("language", "Language"), ("category", "Category")] {
                        let names: Vec<&str> = tags(&v.raw).filter(|t| t.0 == kind).map(|t| t.1).collect();
                        if names.is_empty() { continue; }
                        ui.label(RichText::new(heading).size(12.0).color(MUTED));
                        ui.horizontal_wrapped(|ui| for name in names {
                            let tint = chrome::tint(if kind == "parody" { "copyright" } else { kind });
                            if chrome::chip(ui, name, tint, false).clicked() { search = Some(term(kind, name)); }
                        });
                    }
                    ui.separator();
                    if let Some(n) = v.raw["num_favorites"].as_u64() { ui.label(RichText::new(format!("{n} favorites")).color(MUTED)); }
                    if let Some(secs) = v.raw["upload_date"].as_u64() { ui.label(RichText::new(format!("Posted {}", date(secs))).color(MUTED)); }
                    if self.nhentai.asking.contains(&v.id) { ui.spinner(); }
                    link(ui, &format!("{}/g/{}", api::site(), v.id));
                });
            }
        });

        if let Some(page) = turn {
            v.page = page;
            // A page that failed is tried again when it is returned to.
            v.pages.retain(|&n, p| n != page || !p.failed);
            self.new_page();
            ctx.request_repaint();
        }
        if save {
            close |= self.nhentai_needs_tagger(v.id);
            self.save_nhentai(ctx, v.id, v.raw.clone());
        }
        if let Some(q) = search { self.nhentai_search_again(ctx, q); return; }
        if !close { self.nhentai.view = Some(v); }
    }

    /// Takes in what the workers have sent.
    fn poll_nhentai(&mut self) {
        while let Some(rx) = &self.nhentai.rx {
            match rx.try_recv() {
                Ok(Msg::Count(n)) => self.nhentai.got = n,
                Ok(Msg::Post(p)) => if !self.nhentai.posts.iter().any(|x| x.id == p.id) {
                    self.recent.add_nhentai(&self.nhentai.asked);
                    // Galleries have no rating, so they are all Explicit.
                    self.recent.pictures.keep("nh", &self.nhentai.asked, &p.bytes, 3);
                    self.nhentai.posts.push(p);
                },
                Ok(Msg::Failed(e)) => self.nhentai.error = e,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.nhentai.rx = None;
                    if self.nhentai.error.is_empty() { self.nhentai.ended = self.nhentai.got == 0; }
                }
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
        while let Some((id, answer)) = self.nhentai.details.as_ref().and_then(|d| d.1.try_recv().ok()) {
            self.nhentai.asking.remove(&id);
            match answer {
                Ok(raw) => {
                    if let Some(p) = self.nhentai.posts.iter_mut().find(|p| p.id == id) { p.raw = raw.clone(); }
                    if let Some(v) = self.nhentai.view.as_mut().filter(|v| v.id == id) { v.raw = raw; }
                }
                Err(e) => {
                    self.nhentai.no_details.insert(id);
                    self.status = format!("Could not load nhentai #{id}: {e}");
                }
            }
        }
        while let Some((id, dan)) = self.nhentai.lookups.as_ref().and_then(|d| d.1.try_recv().ok()) {
            self.nhentai.found.insert(id, dan);
        }
        while let Some((id, state)) = self.nhentai.done.as_ref().and_then(|d| d.1.try_recv().ok()) {
            match &state {
                Saving::Done(_, dan) | Saving::Have(dan) => {
                    self.nhentai.linked().insert(id, *dan);
                    let saved: serde_json::Map<String, Value> = self.nhentai.linked().iter().map(|(k, v)| (k.to_string(), (*v).into())).collect();
                    if let Err(e) = save_config(serde_json::json!({ "nhentai_linked": saved })) { self.status = e.to_string(); }
                    match &state {
                        Saving::Done(Some(w), _) => self.status = w.clone(),
                        Saving::Have(_) => self.status = format!("nhentai #{id} is already in your library (Danbooru #{dan})"),
                        _ => {}
                    }
                }
                Saving::Missing(e) => self.status = format!("{e}."),
                Saving::Local(note) => self.status = format!("{note}."),
                Saving::Failed(e) => self.status = format!("Could not save nhentai #{id}: {e}"),
                Saving::Busy(_) => {}
            }
            self.nhentai.saving.insert(id, state);
        }
    }

    pub fn nhentai_page(&mut self, ctx: &egui::Context) {
        if api::site().is_empty() {
            if crate::settings::no_domain(ctx) { (self.settings, self.browser.on, self.nhentai.on) = (true, false, false); self.settings_section = crate::settings::Section::Addon("nhentai"); }
            return;
        }
        self.poll_nhentai();
        egui::CentralPanel::default().show(ctx, |ui| {
            let (mut rating, mut open, mut wanted, mut copy) = (self.max_rating, None, None, None);
            let (mut by_search, mut more): (Option<String>, bool) = (None, false);
            // "Find artist", which searches on another site's tab.
            let sites = self.active_addons();
            let mut elsewhere = None;
            let mut need = None;
            let (mut recent_did, mut empty) = (recent::Chosen::default(), None);
            let mut go = self.nhentai_bar(ui, &mut rating);

            // Whose works these are, while an artist is searched.
            if let Some(name) = self.nhentai.asked.strip_prefix("artist:").map(|n| n.trim_matches('"').to_string()) {
                ui.horizontal(|ui| {
                    ui.add_space(12.0);
                    ui.label(RichText::new(egui_phosphor::regular::USER_CIRCLE).size(22.0).color(chrome::tint("artist")));
                    ui.label(RichText::new(&name).size(20.0).strong());
                });
                ui.add_space(4.0);
            }

            let out = egui::ScrollArea::vertical().id_salt(("nhentai", self.nhentai.round)).auto_shrink(false).show(ui, |ui| {
                if self.max_rating < 3 {
                    ui.add_space(60.0);
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new("nhentai galleries are unrated, so they show only when the rating limit is Explicit.").size(18.0));
                        if ui.button("Settings").clicked() { (self.settings, self.browser.on, self.nhentai.on) = (true, false, false); self.settings_section = crate::settings::Section::Addon("nhentai"); }
                    });
                    return;
                }
                if self.nhentai.asked.is_empty() && self.nhentai.tags.trim().is_empty() && self.nhentai.posts.is_empty() {
                    recent_did = recent::list(ui, "nh", &self.recent.nhentai, &|_| None, &self.recent.pictures, self.max_rating);
                    if recent_did.run.is_some() { by_search = recent_did.run.take(); }
                }
                let width = ui.available_width() - 16.0;
                let screen = ui.clip_rect();
                let near = screen.expand2(vec2(0.0, AHEAD));
                let mut from = 0;
                while from < self.nhentai.posts.len() {
                    let page = self.nhentai.posts[from].page;
                    let count = self.nhentai.posts[from..].iter().take_while(|p| p.page == page).count();
                    ui.vertical_centered(|ui| ui.label(RichText::new(format!("- Page {page} -")).color(MUTED)));
                    let tiles = pack((from..from + count).map(|n| (n, self.nhentai.posts[n].aspect)).collect(), width, self.tile_scale);
                    let total = tiles.last().map_or(0, |t| t[2] + t[4]);
                    let o = ui.cursor().min;
                    ui.allocate_space(vec2(width, total as f32));
                    for [n, x, y, w, h] in tiles {
                        let r = Rect::from_min_size(o + vec2(x as f32, y as f32), vec2(w as f32, h as f32));
                        if !near.intersects(r) { continue; }
                        let (id, raw) = (self.nhentai.posts[n].id, self.nhentai.posts[n].raw.clone());
                        let (label, tip, ready) = self.nhentai_save_state(id);
                        let p = &self.nhentai.posts[n];
                        self.visible.insert(p.uri.clone());
                        if let Some(s) = &p.second { self.visible.insert(s.uri.clone()); }
                        if !screen.intersects(r) {
                            let _ = egui::Image::from_bytes(p.uri.clone(), p.bytes.clone()).load_for_size(ui.ctx(), r.size());
                            if let Some(s) = &p.second { let _ = egui::Image::from_bytes(s.uri.clone(), s.bytes.clone()).load_for_size(ui.ctx(), r.size()); }
                            continue;
                        }
                        let hover = ui.ctx().animate_bool(ui.id().with(("nhentai_post", id)), ui.rect_contains_pointer(r));
                        tile_shadow(ui, r, hover);
                        let tile = ui.interact(r, ui.id().with(("nhentai_open", id)), Sense::click());
                        if tile.clicked() { open = Some((n, r)); }
                        tile.context_menu(|ui| {
                            menu::roomy(ui, 190.0);
                            if !detailed(&raw) {
                                need = Some(id);
                                if !self.nhentai.no_details.contains(&id) { ui.label(RichText::new("Loading tags…").color(MUTED)); }
                            }
                            let of = |kind: &str| tags(&raw).filter(|t| t.0 == kind).map(|t| (t.1.to_string(), term(t.0, t.1))).collect::<Vec<_>>();
                            let groups = [("Artist", of("artist")), ("Parody", of("parody")), ("Character", of("character")), ("Tag", of("tag"))];
                            if let Some(q) = menu::browse_menu(ui, "Browse nhentai", Some(super::logo()), &groups) { by_search = Some(q); }
                            // Written as Danbooru tags are.
                            let artists: Vec<(String, String)> = tags(&raw).filter(|t| t.0 == "artist")
                                .map(|t| (t.1.to_string(), t.1.to_lowercase().split_whitespace().collect::<Vec<_>>().join("_"))).collect();
                            if let Some(found) = menu::find_artist_menus(ui, &sites, &artists) { elsewhere = Some(found); }
                            if self.nhentai_save_shown(id) && ui.add_enabled(ready, egui::Button::new(&label)).on_hover_text(&tip).on_disabled_hover_text(&tip).clicked() {
                                wanted = Some((id, raw.clone()));
                                ui.close_menu();
                            }
                            if ui.button(format!("{}  Find similar", egui_phosphor::regular::IMAGES)).clicked() { by_search = Some(format!("similar:{id}")); ui.close_menu(); }
                            crate::share::copy_link_entry(ui, &format!("{}/g/{id}", api::site()));
                            if ui.button(format!("{}  Copy image", egui_phosphor::regular::COPY)).clicked() { copy = Some((id, raw.clone())); ui.close_menu(); }
                        });
                        // A gallery of several pages is two cards, as in the Pixiv browser.
                        let front = p.second.as_ref().map_or(r, |s| stack_back(ui, r, egui::Image::from_bytes(s.uri.clone(), s.bytes.clone()), fill_uv(s.aspect, r.width() / r.height()), &self.denoise));
                        let uv = tile_uv(p.aspect, front, 1.0 + 0.05 * hover);
                        ui.painter().rect_filled(front, 10.0, PANEL);
                        let image = egui::Image::from_bytes(p.uri.clone(), p.bytes.clone());
                        if p.uri.ends_with(".gif") { image.uv(uv).rounding(10.0).paint_at(ui, front); } else { self.denoise.tile(ui, image, uv, front); }
                        // The page count goes on the card behind; 0 when the list did not give it.
                        if p.second.is_some() { stack_front(ui, front, pos2(r.right() - front.width() + 8.0, r.top() + 8.0), page_count(&raw) as u64); }
                        let pages = match page_count(&raw) { 0 => String::new(), 1 => "1 page".into(), n => format!("{n} pages") };
                        tile_strip(ui, front, hover, title(&raw, id), None, &pages);

                        let size = vec2(if self.nhentai_needs_tagger(id) { 136.0 } else { 92.0 }, 32.0);
                        let at = Rect::from_min_size(r.right_top() + vec2(-size.x - 8.0, 8.0), size);
                        let local = !self.nhentai_on_danbooru(id);
                        if self.nhentai_save_shown(id) && chrome::site_button(&mut ui.new_child(egui::UiBuilder::new().max_rect(at)), size, 14.0, &label, ready, ready, local.then(brand)).on_hover_text(tip).clicked() {
                            wanted = Some((id, raw.clone()));
                        }
                    }
                    ui.add_space(12.0);
                    from += count;
                }

                let b = &self.nhentai;
                if b.asked.is_empty() {
                    ui.add_space((screen.height() * 0.3).max(40.0));
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new(egui_phosphor::regular::MAGNIFYING_GLASS).size(64.0).color(ACCENT));
                        ui.label(RichText::new("Waiting for a search").size(28.0).strong());
                        ui.label(RichText::new("Type a tag above and press Enter").size(16.0).color(MUTED));
                    });
                } else if !b.error.is_empty() {
                    ui.colored_label(Color32::LIGHT_RED, format!("Could not load page {}: {}.", b.page, b.error));
                    if ui.button("Retry").clicked() { more = true; }
                } else if b.rx.is_some() {
                    ui.spinner();
                } else if b.ended {
                    if b.posts.is_empty() {
                        let heading = format!("No results for “{}”", b.asked.trim());
                        empty = recent::nothing(ui, egui_phosphor::regular::MAGNIFYING_GLASS, &heading, "Check the spelling or use fewer tags.", &["Edit search", "Clear search"]);
                    } else {
                        ui.label("No more galleries.");
                    }
                } else if ui.button("Load more").clicked() {
                    more = true;
                }
            });

            let b = &self.nhentai;
            let at = out.state.offset.y;
            let bottom = at + out.inner_rect.height() >= out.content_size.y - 200.0;
            if !b.asked.is_empty() && bottom && at > b.loaded_at + 1.0 && b.rx.is_none() && b.error.is_empty() && !b.ended && b.page < PAGE_LIMIT { more = true; }

            if let Some(q) = recent_did.forget { self.recent.forget_nhentai(&q); }
            if recent_did.clear { self.recent.clear_nhentai(); }
            if let Some(button) = empty {
                if button == 1 { self.clear_nhentai(ui.ctx()); }
                ui.memory_mut(|m| m.request_focus(egui::Id::new("nhentai_search")));
            }
            if more && self.nhentai.rx.is_none() {
                let page = self.nhentai.page + u32::from(self.nhentai.error.is_empty());
                self.nhentai.loaded_at = out.state.offset.y;
                self.load_nhentai_page(ui.ctx(), page);
            }
            if let Some((n, from)) = open { self.view_nhentai(ui.ctx(), n, from); }
            if let Some((id, raw)) = wanted { self.save_nhentai(ui.ctx(), id, raw); }
            if let Some((id, raw)) = copy { self.copy_nhentai(ui.ctx(), id, &raw); }
            if let Some(id) = need { self.want_nhentai_details(ui.ctx(), id); }
            if rating != self.max_rating {
                self.set_rating(rating);
                go = Some((self.nhentai.asked.clone(), self.nhentai.start));
            }
            if let Some(q) = by_search {
                self.nhentai.tags = format!("{q} ");
                go = Some((q, 1));
            }
            if let Some((words, page)) = go { self.search_nhentai(ui.ctx(), words, page); }
            if let Some((site, query)) = elsewhere { self.browse_on(ui.ctx(), Some(site), query); }
        });
    }
}
