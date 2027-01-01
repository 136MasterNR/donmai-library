//! The Pixiv Browser tab. It looks and works like the Danbooru one, but searches Pixiv with
//! the Firefox login. Save finds the same artwork on Danbooru by its Pixiv ID and saves
//! it from there, exactly as the Danbooru tab does. An artwork Danbooru does not have is saved only
//! with the local tag model (see `local`).
use crate::domains::{self, Site};
use crate::*;
use crate::tagger;
use super::{api, local, reader, update};
use crate::view::{fill_uv, pack, real_aspect, stack_back, stack_front, tile_shadow, tile_strip, tile_uv, AHEAD};
use egui::{Key, Modifiers};
use serde_json::Value;
use std::{sync::Arc, time::{Duration, Instant}};
use std::sync::atomic::{AtomicU64, Ordering as Order};

const PER_PAGE_LIMIT: u32 = 1000;
/// Least bookmarks: label, then the count. Checked against each artwork's real bookmark count,
/// since the "<count>users入り" tags are missing from many works.
const LIKES: [(&str, u32); 9] = [("Any", 0), ("50+", 50), ("100+", 100), ("300+", 300), ("500+", 500), ("1000+", 1000), ("3000+", 3000), ("5000+", 5000), ("10000+", 10000)];
/// The sorts the site can do: label, then the site's name for it. Popular is for premium members only.
const SORTS: [(&str, &str); 3] = [("New", "date_d"), ("Old", "date"), ("Popular", "popular_d")];
pub const PIXIV_BLUE: Color32 = Color32::from_rgb(0, 150, 250);

/// Pixiv's icon, for the title bar, the save buttons and the tiles of pictures saved from it.
pub fn logo() -> egui::ImageSource<'static> { egui::include_image!("pixiv.png") }

/// Pixiv's colour and icon for a save button.
fn brand() -> chrome::Brand { chrome::Brand { colour: PIXIV_BLUE, icon: logo() } }

/// Artworks with any of these tags never appear, whatever is searched. Pixiv's own AI flag does not catch
/// every one.
const BLOCKED_TAGS: &[&str] = &["AIイラスト", "ai-assisted", "AI生成作品"];

/// An artwork's original file for the menus and the sharp tiles: found with the login, downloaded with the site as referrer.
fn original_source(id: u64, cookie: Arc<str>) -> menu::Source {
    menu::Source::Custom(Box::new(move || {
        let url = api::original_url(id, &cookie)?;
        api::image(&url, browser::MAX_FILE)
    }))
}

fn blocked(p: &Value) -> bool { tag_list(p).any(|t| BLOCKED_TAGS.iter().any(|b| t.eq_ignore_ascii_case(b))) }

pub struct Post {
    page: u32, id: u64, aspect: f32, uri: String, bytes: Arc<[u8]>, raw: Arc<Value>,
    /// The 1200 pixel picture, once it has arrived, with its own address so the first one can stay on screen meanwhile.
    hires: Option<(String, Arc<[u8]>)>,
    /// The artwork's second picture, for a work of several: the tile shows two as a stack of cards.
    second: Option<Second>,
}

/// The second picture of a multi-picture artwork, as the preview that the tile needs.
struct Second { uri: String, bytes: Arc<[u8]>, aspect: f32 }

impl Post {
    /// What to paint: the 1200 pixel picture once it is decoded, until then the first one.
    fn shown(&self, ctx: &egui::Context, size: egui::Vec2) -> (&str, &Arc<[u8]>) {
        if let Some((uri, bytes)) = &self.hires {
            if let Ok(egui::load::TexturePoll::Ready { .. }) = egui::Image::from_bytes(uri.clone(), bytes.clone()).load_for_size(ctx, size) { return (uri.as_str(), bytes); }
        }
        (self.uri.as_str(), &self.bytes)
    }
}

/// A 1200 pixel picture for an artwork on screen, from the search round that asked for it.
struct Hires { round: u64, id: u64, bytes: Vec<u8> }

/// Where the 1200 pixel pictures go, and how they know their search is over.
#[derive(Clone)]
struct Upgrade { tx: mpsc::Sender<Hires>, now: Arc<AtomicU64>, round: u64 }

/// Downloads the 1200 pixel masters a few at a time once a page's first pictures are all shown.
fn upgrade(jobs: Vec<(u64, String)>, up: Upgrade, ctx: egui::Context) {
    std::thread::spawn(move || {
        for batch in jobs.chunks(4) {
            let tasks: Vec<_> = batch.iter().cloned().map(|(id, url)| {
                let up = up.clone();
                std::thread::spawn(move || {
                    if up.now.load(Order::Relaxed) != up.round { return; }
                    let Ok(bytes) = api::image(&url, 8_000_000) else { return };
                    let readable = image::ImageReader::new(std::io::Cursor::new(&bytes)).with_guessed_format().ok().and_then(|r| r.into_dimensions().ok()).is_some();
                    if readable { let _ = up.tx.send(Hires { round: up.round, id, bytes }); }
                })
            }).collect();
            for t in tasks { let _ = t.join(); }
            ctx.request_repaint();
        }
    });
}

enum Saving {
    Busy(Arc<player::Progress>),
    /// Saved from this Danbooru post; the warning, if there is one.
    Done(Option<String>, u64),
    /// Danbooru has it, and it is already in the library.
    Have(u64),
    /// Danbooru does not have it, so nothing was saved.
    Missing(String),
    /// Saved as a local picture, since Danbooru does not have it; what to tell the user.
    Local(String),
    Failed(String),
}

/// The tag in a typed word, when it is written in something other than English.
fn foreign(word: &str) -> Option<&str> {
    let tag = word.trim_start_matches(['-', '~']);
    (!tag.is_ascii() && !api::is_artist_word(word)).then_some(tag)
}

/// Asks for a tag's English name in the background, unless it is known or already asked for.
fn look_up(c: &mut Complete, ctx: &egui::Context, tag: &str) {
    if c.english.contains_key(tag) || !c.asking.insert(tag.to_string()) { return; }
    let tx = c.en.get_or_insert_with(mpsc::channel).0.clone();
    let (tag, ctx) = (tag.to_string(), ctx.clone());
    std::thread::spawn(move || {
        // Danbooru's wiki first, else what Pixiv's suggestions call it.
        let name = api::english_name(&tag).ok().flatten().or_else(|| api::suggest(&tag).ok()?.into_iter()
            .find(|h| h.0 == tag && !h.1.is_empty() && h.1 != tag).map(|h| h.1));
        let _ = tx.send((tag, name));
        ctx.request_repaint();
    });
}

/// Small English names above the words of the search box that have one.
fn translations(ui: &Ui, out: &egui::text_edit::TextEditOutput, text: &str, english: &std::collections::HashMap<String, Option<String>>) {
    // Where each word starts and ends, counted in characters.
    let mut words: Vec<(usize, usize, &str)> = vec![];
    let mut at = 0;
    for part in text.split_inclusive(char::is_whitespace) {
        let word = part.trim_end();
        if !word.is_empty() { words.push((at, at + word.chars().count(), word)); }
        at += part.chars().count();
    }
    let x = |n: usize| out.galley_pos.x + out.galley.pos_from_ccursor(egui::text::CCursor::new(n)).min.x;
    let clip = out.text_clip_rect;
    for (k, &(start, end, word)) in words.iter().enumerate() {
        let Some(name) = foreign(word).and_then(|t| english.get(t)).and_then(|n| n.as_deref()) else { continue };
        let left = x(start).max(clip.left());
        if left >= clip.right() || x(end) <= clip.left() { continue; }
        // A long name is cut off before the next word's.
        let room = words.get(k + 1).map_or_else(|| (x(end) - left).max(90.0), |next| x(next.0) - left - 4.0);
        let mut job = egui::text::LayoutJob::simple_singleline(name.to_string(), FontId::proportional(10.5), MUTED);
        job.wrap = egui::text::TextWrapping::truncate_at_width(room.max(12.0));
        let name = ui.fonts(|f| f.layout_job(job));
        ui.painter().galley(pos2(left, out.galley_pos.y + 2.0 - name.size().y), name, MUTED);
    }
}

/// A suggested tag: name, translation, uses.
type Hint = (String, String, u64);

#[derive(Default)]
struct Complete {
    /// The word the suggestions are for, and when it was last changed.
    word: String, since: Option<std::time::Instant>,
    rx: Option<mpsc::Receiver<Result<(usize, Vec<Hint>), String>>>,
    hints: Vec<Hint>,
    /// How many of the typed words the suggestions replace.
    span: usize,
    picked: Option<usize>,
    cache: std::collections::HashMap<String, (usize, Vec<Hint>)>,
    /// Real tags seen so far (lower case), for colouring the search words.
    known: HashSet<String>,
    /// English names found for suggested tags that came without a translation (None: there is none).
    english: std::collections::HashMap<String, Option<String>>,
    asking: HashSet<String>,
    en: Option<(mpsc::Sender<(String, Option<String>)>, mpsc::Receiver<(String, Option<String>)>)>,
}

enum Msg { Count(usize), Note(String), Artist(u64, String), Post(Post), Failed(String) }

/// Where a page of artworks comes from.
enum Source {
    /// A tag search.
    Tags(String),
    /// The site's recommendations.
    Feed,
    /// Works related to one artwork.
    Similar(u64),
    /// One artwork, asked for by its ID.
    Work(u64),
    /// The works of one artist, with a tag to look for among them if one was typed.
    Artist { id: u64, tag: Option<String> },
}

/// The post open in the viewer; `full` delivers the original once downloaded.
pub struct Viewing { id: u64, uri: String, bytes: Arc<[u8]>, raw: Arc<Value>, reveal: viewer::Reveal, player: Option<player::Player>, reader: Option<reader::Reader>,
    /// English names of the tags, as they arrive.
    english: std::collections::HashMap<String, String>,
    names: mpsc::Receiver<(String, String)>,
}

#[derive(Default)]
enum Login {
    #[default]
    Idle,
    Checking(mpsc::Receiver<Result<String, String>>),
    Ready(Arc<str>),
    Missing(String),
}

#[derive(Default)]
pub struct Pixiv {
    pub view: Option<Viewing>,
    /// This is the Recommended tab, not the Browser.
    pub feed: bool,
    pub on: bool, tags: String, asked: String, page: u32, posts: Vec<Post>,
    /// A search asked for from elsewhere, waiting for the login to be found.
    pending: Option<String>,
    rx: Option<mpsc::Receiver<Msg>>, error: String,
    /// The "Start from page" box.
    start: u32,
    ended: bool,
    got: usize,
    loaded_at: f32,
    sort: usize,
    /// Position in LIKES.
    likes: usize,
    rated: usize,
    round: u64,
    login: Login,
    saving: std::collections::HashMap<u64, Saving>,
    /// Animations downloaded for this search.
    media: player::Cache,
    /// Manga pages and their thumbnails downloaded for this search.
    pages: player::Files,
    /// Full pictures downloaded for this search (the first one of each artwork).
    kept: full::Kept,
    /// Pixiv ID to the Danbooru post it was saved from.
    linked: std::collections::HashMap<u64, u64>,
    complete: Complete,
    /// The artist the current search is for, once found: user ID and name.
    artist: Option<(u64, String)>,
    /// Artists seen in the results so far (lower case name to user ID), for searching them by name.
    artists: std::collections::HashMap<String, u64>,
    done: Option<(mpsc::Sender<(u64, Saving)>, mpsc::Receiver<(u64, Saving)>)>,
    /// Hearts changed from here: the bookmark ID, or None once removed.
    hearts: std::collections::HashMap<u64, Option<String>>,
    /// Artworks whose Heart is on its way.
    hearting: HashSet<u64>,
    hearts_done: Option<(mpsc::Sender<(u64, Result<Option<String>, String>)>, mpsc::Receiver<(u64, Result<Option<String>, String>)>)>,
    /// Pixiv ID to its Danbooru post, or None when Danbooru does not have it. Not there: not asked yet.
    avail: std::collections::HashMap<u64, Option<u64>>,
    /// Pixiv IDs being looked up.
    asking: HashSet<u64>,
    lookups: Option<Lookups>,
    hires: Option<(mpsc::Sender<Hires>, mpsc::Receiver<Hires>)>,
    /// The current search round, for the workers to tell old jobs from new.
    now: Arc<AtomicU64>,
}

/// Danbooru lookups for the artworks on screen, done by a few workers off the interface thread.
/// Jobs are (Pixiv ID, search round); answers are (Pixiv ID, answer), where the answer is None
/// for a job from an earlier search, which is skipped.
struct Lookups { jobs: mpsc::Sender<(u64, u64)>, results: mpsc::Receiver<(u64, Option<Result<Option<u64>, String>>)> }

fn start_lookups(ctx: &egui::Context, now: Arc<AtomicU64>) -> Lookups {
    let (jobs, queue) = mpsc::channel::<(u64, u64)>();
    let (send, results) = mpsc::channel();
    let queue = Arc::new(std::sync::Mutex::new(queue));
    // Three workers with a pause after each lookup keep to the site's rate limit.
    for _ in 0..3 {
        let (queue, send, now, ctx) = (queue.clone(), send.clone(), now.clone(), ctx.clone());
        std::thread::spawn(move || loop {
            let job = match queue.lock() { Ok(q) => q.recv(), Err(_) => break };
            let Ok((id, round)) = job else { break };
            let answer = if round == now.load(Order::Relaxed) { Some(api::danbooru_id(id)) } else { None };
            let failed = matches!(answer, Some(Err(_)));
            if send.send((id, answer)).is_err() { break; }
            ctx.request_repaint();
            std::thread::sleep(Duration::from_millis(if failed { 2000 } else { 150 }));
        });
    }
    Lookups { jobs, results }
}

/// Pixiv marks R-18 and R-18G works; both count as the strongest rating.
fn rating_level(p: &Value) -> usize { if p["xRestrict"].as_u64().unwrap_or(0) == 0 { 0 } else { 3 } }

/// The artist of an artwork from a search result: user ID and name.
fn artist_of(p: &Value) -> Option<(u64, String)> {
    let id = p["userId"].as_str().and_then(|s| s.parse().ok()).or(p["userId"].as_u64())?;
    let name = p["userName"].as_str().filter(|n| !n.is_empty())?;
    Some((id, name.to_string()))
}

/// The search text for an artist's works. The ID is what Pixiv knows an artist by; names can be shared or changed.
fn artist_query(id: u64) -> String { format!("artist:{id}") }

/// Looks up the English names of an artwork's tags, off the interface thread: Pixiv's own translations, and for
/// the tags it has none for, what Danbooru's wiki calls them. It stops when the viewer is closed.
fn tag_names(ctx: &egui::Context, id: u64, raw: &Value, cookie: Option<Arc<str>>) -> mpsc::Receiver<(String, String)> {
    let (tx, rx) = mpsc::channel();
    let tags: Vec<String> = tag_list(raw).filter(|t| !t.is_ascii()).map(String::from).collect();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        if tags.is_empty() { return; }
        let mut known = HashSet::new();
        // A failure here only leaves it all to Danbooru.
        for (tag, name) in cookie.and_then(|c| api::tag_translations(id, &c).ok()).unwrap_or_default() {
            if !tags.contains(&tag) { continue; }
            known.insert(tag.clone());
            if tx.send((tag, name)).is_err() { return; }
            ctx.request_repaint();
        }
        for tag in tags.into_iter().filter(|t| !known.contains(t)) {
            let Some(name) = api::english_name(&tag).ok().flatten() else { continue };
            if tx.send((tag, name)).is_err() { return; }
            ctx.request_repaint();
        }
    });
    rx
}

/// illustType 2 is an animation (ugoira).
fn is_ugoira(p: &Value) -> bool { p["illustType"].as_u64() == Some(2) }

/// The animation of an artwork, from this search's cache or fetched away from the drawing thread.
fn load_ugoira(cache: &player::Cache, id: u64, cookie: Option<Arc<str>>, small: bool, progress: &player::Progress) -> Result<Arc<player::Media>, String> {
    // A tile also makes do with the large one, if the viewer has fetched it.
    if small { if let Some(m) = player::cached(cache, &format!("large:{id}")) { return Ok(m); } }
    let key = format!("{}:{id}", if small { "small" } else { "large" });
    player::keep(cache, key, || fetch_ugoira(id, cookie, small, progress))
}

fn fetch_ugoira(id: u64, cookie: Option<Arc<str>>, small: bool, progress: &player::Progress) -> Result<player::Media, String> {
    let cookie = cookie.ok_or(api::LOGIN_HINT)?;
    let (url, frames) = api::ugoira(id, small, &cookie)?;
    player::Media::ugoira(api::download(&url, 300_000_000, progress)?, &frames)
}

fn tag_list(p: &Value) -> impl Iterator<Item = &str> { p["tags"].as_array().into_iter().flatten().filter_map(|t| t.as_str()) }

fn fetch(cookie: &str, source: &Source, fresh: bool, page: u32, sort: usize, max: usize, likes: u32, up: &Upgrade, tx: &mpsc::Sender<Msg>, ctx: &egui::Context) -> Result<(), String> {
    let posts = match source {
        Source::Feed => api::discovery(max < 3, cookie)?,
        Source::Work(id) => if page == 1 { api::work(*id, cookie)? } else { vec![] },
        Source::Similar(id) => api::similar(*id, page, cookie)?,
        Source::Tags(query) => api::search(query, page, SORTS[sort].1, max < 3, cookie)?,
        // Works can be listed new or old; the site has no popularity order for them.
        Source::Artist { id, tag } => api::artist_works(*id, tag.as_deref(), page, SORTS[sort].1 == "date", fresh, cookie)?,
    };
    if tx.send(Msg::Count(posts.len())).is_err() { return Ok(()); }
    // An artwork asked for by itself says why it is not shown, instead of only "No results".
    if let (Source::Work(id), Some(p)) = (source, posts.first()) {
        let why = if rating_level(p) > max { Some("it is R-18, above your rating limit") }
            else if p["aiType"].as_u64() == Some(2) || blocked(p) { Some("it is AI-generated") }
            else { None };
        if let Some(why) = why { let _ = tx.send(Msg::Note(format!("Pixiv #{id} is hidden: {why}"))); }
    }
    let wanted: Vec<(u64, String, Value)> = posts.into_iter().filter(|p| rating_level(p) <= max && p["aiType"].as_u64() != Some(2) && !blocked(p)).filter_map(|p| {
        let id = p["id"].as_str()?.parse::<u64>().ok()?;
        let thumb = p["url"].as_str()?.to_string();
        Some((id, thumb, p))
    }).collect();
    let mut sent = HashSet::new();
    // Downloaded a few at a time, and handed over in order.
    for batch in wanted.chunks(10) {
        let jobs: Vec<_> = batch.iter().cloned().map(|(id, thumb, mut p)| { let cookie = cookie.to_string(); std::thread::spawn(move || {
            if likes > 0 {
                // Too few bookmarks: skipped before anything is downloaded. If Pixiv will not say, it stays.
                match api::bookmark_count(id, &cookie) { Ok(n) if n < u64::from(likes) => return None, Ok(n) => p["bookmarkCount"] = n.into(), Err(_) => {} }
            }
            // The larger preview, else the thumbnail the search gave.
            let (bytes, from) = api::preview_url(&thumb).and_then(|u| api::image(&u, 8_000_000).ok().filter(|b| !b.is_empty()).map(|b| (b, u)))
                .or_else(|| api::image(&thumb, 8_000_000).ok().filter(|b| !b.is_empty()).map(|b| (b, thumb.clone())))?;
            let ext = from.rsplit_once('.').map_or("jpg", |x| x.1).to_string();
            let aspect = p["width"].as_f64().unwrap_or(1.0).max(1.0) / p["height"].as_f64().unwrap_or(1.0).max(1.0);
            // The shape of what was downloaded: the thumbnail fallback is a square crop.
            let aspect = real_aspect(&bytes, aspect as f32);
            // A work of several pictures (not an animation) also gets its second one, for the stack on the tile.
            // Without it the tile is the plain first picture.
            let several = p["pageCount"].as_u64().unwrap_or(1) > 1 && !is_ugoira(&p);
            let second = several.then(|| api::preview_page(&thumb, 1).and_then(|u| api::image(&u, 8_000_000).ok().filter(|b| !b.is_empty()))).flatten().map(|b| {
                let aspect = real_aspect(&b, 1.0);
                Second { uri: format!("bytes://pixiv/{id}-p1.jpg"), bytes: b.into(), aspect }
            });
            Some(Post { page, id, aspect, uri: format!("bytes://pixiv/{id}.{ext}"), bytes: bytes.into(), raw: Arc::new(p), hires: None, second })
        }) }).collect();
        for job in jobs {
            let Some(post) = job.join().ok().flatten() else { continue };
            let id = post.id;
            if tx.send(Msg::Post(post)).is_err() { return Ok(()); }
            sent.insert(id);
            ctx.request_repaint();
        }
        // Say so, instead of leaving a short or empty page.
        if let Some(message) = api::LIMIT.active() { return Err(message); }
    }
    // The sharper pictures come after every first picture of the page is in.
    let jobs: Vec<(u64, String)> = wanted.iter().filter(|w| sent.contains(&w.0)).filter_map(|(id, thumb, _)| Some((*id, api::master_url(thumb)?))).collect();
    upgrade(jobs, up.clone(), ctx.clone());
    Ok(())
}

/// A heart with no box around it, exactly filling `r`: a white outline, filled red once the artwork is
/// bookmarked, a spinner while sending. A shadow keeps it visible on light pictures.
fn heart_button(ui: &mut Ui, r: Rect, hearted: bool, sending: bool, enabled: bool) -> egui::Response {
    use egui_phosphor::regular as icon;
    let resp = ui.interact(r, ui.id().with(("heart", r.min.x as i32, r.min.y as i32)), Sense::click());
    let side = r.height() * if enabled && resp.hovered() { 0.92 } else { 0.82 };
    let shadow = Color32::from_black_alpha(150);
    if hearted && !sending {
        // Two round tops and a point below.
        let (c, k) = (r.center(), side / 2.0);
        let paint = |shift: egui::Vec2, color: Color32| {
            let at = |x: f32, y: f32| c + vec2(x, y) * k + shift;
            for x in [-0.44, 0.44] { ui.painter().circle_filled(at(x, -0.28), 0.52 * k, color); }
            ui.painter().add(egui::Shape::convex_polygon(vec![at(-0.83, 0.03), at(0.0, -0.48), at(0.83, 0.03), at(0.0, 0.84)], color, egui::Stroke::NONE));
        };
        paint(vec2(0.0, 2.0), shadow);
        paint(egui::Vec2::ZERO, Color32::from_rgb(255, 64, 96));
    } else {
        let glyph = if sending { icon::CIRCLE_NOTCH } else { icon::HEART };
        for (shift, color) in [(vec2(1.5, 1.5), shadow), (vec2(-1.0, 0.0), shadow), (egui::Vec2::ZERO, Color32::WHITE)] {
            ui.painter().text(r.center() + shift, Align2::CENTER_CENTER, glyph, FontId::proportional(side), color);
        }
    }
    if enabled { resp.on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp }
}

/// The whole Save: find the Danbooru post, then save it the way the Danbooru tab does.
fn save(pixiv_id: u64, raw: &Value, known_missing: bool, inbox: &std::path::Path, have: &HashSet<u64>, cookie: Option<Arc<str>>, kept: &full::Kept, progress: &player::Progress) -> Saving {
    // An artwork already found not to be on Danbooru is not looked up again.
    let found = if known_missing { Ok(None) } else { api::danbooru_post(pixiv_id) };
    let (post, page) = match found {
        Ok(Some(p)) => p,
        Ok(None) => return save_local(pixiv_id, raw, inbox, have, cookie, kept, progress),
        Err(e) => return Saving::Failed(format!("Could not look it up on Danbooru: {e}")),
    };
    let Some(dan) = post["id"].as_u64() else { return Saving::Failed("Danbooru's answer had no post ID".into()) };
    if have.contains(&dan) { return Saving::Have(dan); }
    // An animation is a zip of frames on Pixiv, which the library cannot show: Danbooru's video is used.
    // Where Danbooru offers no video of it, one is made from Pixiv's frames.
    let moving = matches!(post["file_ext"].as_str(), Some("zip" | "mp4" | "webm"));
    let own = if moving && (browser::moving(&post).is_some() || !is_ugoira(raw)) { None } else if moving {
        match animation(pixiv_id, cookie.clone(), progress) { Ok((video, _)) => Some((video, "mp4".to_string())), Err(e) => return Saving::Failed(format!("Could not save the animation: {e}")) }
    } else {
        match original(pixiv_id, page, cookie.clone(), kept, progress) { Ok(f) => Some(f), Err(e) => return Saving::Failed(format!("Could not get the picture from Pixiv: {e}")) }
    };
    // A work of several pictures: the one Danbooru's post is of takes the tags, and the rest are saved with it.
    let rest = if own.is_some() && !moving {
        match other_pages(pixiv_id, raw, page, &cookie, progress) { Ok(r) => r, Err(e) => return Saving::Failed(format!("Could not get the other pictures from Pixiv: {e}")) }
    } else { vec![] };
    // The links of the artist on Pixiv join those Danbooru lists.
    let (account, unread) = api::account(&user_of(raw), cookie.as_deref().unwrap_or(""));
    let from = if own.is_some() { "pixiv" } else { "danbooru" };
    let mut post = post;
    post["saved_from"] = format!("https://www.{}/artworks/{pixiv_id}", domains::get(Site::Pixiv)).into();
    post["pixiv_id"] = pixiv_id.into();
    match browser::download_linked(&post, inbox, progress, from, own, rest, Some(&account)) {
        Ok(w) => Saving::Done(w.or_else(|| unread.map(|e| format!("Saved #{dan}, but {e}"))), dan),
        Err(e) => Saving::Failed(e),
    }
}

/// An artwork Danbooru does not have. It is saved only when the tag model is here, and with only the tags Danbooru has.
fn save_local(pixiv_id: u64, raw: &Value, inbox: &std::path::Path, have: &HashSet<u64>, cookie: Option<Arc<str>>, kept: &full::Kept, progress: &player::Progress) -> Saving {
    if !tagger::ready() { return Saving::Missing(format!("Pixiv #{pixiv_id} is not on Danbooru, and saving it needs the tag model (Settings, Tag model)")); }
    if have.contains(&local_id(pixiv_id)) { return Saving::Local(format!("Pixiv #{pixiv_id} is already in your library")); }
    let (account, unread) = api::account(&user_of(raw), cookie.as_deref().unwrap_or(""));
    let note = |mut n: String| { if let Some(e) = &unread { n = format!("{n}; {e}"); } n };
    if is_ugoira(raw) {
        let (video, frames) = match animation(pixiv_id, cookie, progress) { Ok(a) => a, Err(e) => return Saving::Failed(format!("Could not save the animation: {e}")) };
        return match local::save(pixiv_id, raw, inbox, (video, "mp4".into()), vec![], frames, account) { Ok(n) => Saving::Local(note(n)), Err(e) => Saving::Failed(e) };
    }
    let file = match original(pixiv_id, 0, cookie.clone(), kept, progress) { Ok(f) => f, Err(e) => return Saving::Failed(format!("Could not get the picture from Pixiv: {e}")) };
    // The first picture takes the tags; the rest are saved beside it.
    let rest = match other_pages(pixiv_id, raw, 0, &cookie, progress) { Ok(r) => r, Err(e) => return Saving::Failed(format!("Could not get the other pictures from Pixiv: {e}")) };
    match local::save(pixiv_id, raw, inbox, file, rest, vec![], account) { Ok(n) => Saving::Local(note(n)), Err(e) => Saving::Failed(e) }
}

/// The Pixiv user ID of an artwork's artist; empty when it is not given.
fn user_of(raw: &Value) -> String {
    raw["userId"].as_str().map(String::from).or_else(|| raw["userId"].as_u64().map(|n| n.to_string())).unwrap_or_default()
}

/// An ugoira as a video, and the frames of it that the tag model sees.
fn animation(id: u64, cookie: Option<Arc<str>>, progress: &player::Progress) -> Result<(Vec<u8>, Vec<Vec<u8>>), String> {
    let media = fetch_ugoira(id, cookie, false, progress)?;
    let player::Media::Ugoira { zip, frames } = &media else { return Err("Pixiv gave no ugoira".into()) };
    let seen = tagger::quarters(frames.len()).into_iter().map(|n| zip[frames[n].0.clone()].to_vec()).collect();
    Ok((player::ugoira_video(&media)?, seen))
}

/// The originals of every picture of a work of several except `skip` (counted from 0), in order, and their extensions.
/// Nothing for a work of one picture or an animation.
fn other_pages(id: u64, raw: &Value, skip: usize, cookie: &Option<Arc<str>>, progress: &player::Progress) -> Result<Vec<(Vec<u8>, String)>, String> {
    if raw["pageCount"].as_u64().unwrap_or(1) < 2 || is_ugoira(raw) { return Ok(vec![]); }
    let cookie = cookie.as_ref().ok_or(api::LOGIN_HINT)?;
    let mut out = vec![];
    for (n, page) in api::pages(id, cookie)?.into_iter().enumerate() {
        if n == skip { continue; }
        let ext = page.url.rsplit_once('.').ok_or("The file has no extension")?.1.to_string();
        out.push((api::download(&page.url, browser::MAX_FILE + 1, progress)?, ext));
    }
    Ok(out)
}

/// Downloads an artwork's first original, for `full::Kept`.
fn original_file(id: u64, cookie: Option<Arc<str>>) -> full::Download {
    Box::new(move |progress| {
        let url = api::original_url(id, &cookie.ok_or(api::LOGIN_HINT)?)?;
        // Scrolled past while Pixiv was being asked.
        if progress.cancelled() { return Err("Cancelled".into()); }
        api::download(&url, browser::MAX_FILE + 1, progress)
    })
}

/// Pixiv's original of one page, and its extension. The viewer's copy is used if it has one.
fn original(id: u64, page: usize, cookie: Option<Arc<str>>, kept: &full::Kept, progress: &player::Progress) -> Result<(Vec<u8>, String), String> {
    let cookie = cookie.ok_or(api::LOGIN_HINT)?;
    let url = api::page_url(id, page, &cookie)?;
    let ext = url.rsplit_once('.').ok_or("The file has no extension")?.1.to_string();
    // The first picture may be here or on its way. If that fails, the download below says why.
    let shared = (page == 0).then(|| kept.wait(id, progress, original_file(id, Some(cookie.clone())))).flatten();
    let bytes = match shared {
        Some(b) => b.to_vec(),
        None => api::download(&url, browser::MAX_FILE + 1, progress)?,
    };
    Ok((bytes, ext))
}

/// The user ID and name for what was typed after `artist:`. Artists already known from this search or from
/// the results on screen need no question to the site.
fn resolve_artist(artist: &api::Artist, have: Option<&(u64, String)>, names: &std::collections::HashMap<String, u64>, cookie: &str) -> Result<(u64, String), String> {
    match artist {
        api::Artist::Id(id) => match have.filter(|h| h.0 == *id) {
            Some(h) => Ok(h.clone()),
            None => api::artist_name(*id, cookie).map(|n| (*id, n)),
        },
        api::Artist::Name(name) => {
            let lower = name.to_lowercase();
            if let Some(h) = have.filter(|h| h.1.to_lowercase() == lower) { return Ok(h.clone()); }
            if let Some(id) = names.get(&lower) { return Ok((*id, name.clone())); }
            api::find_artist(name, cookie)
        }
    }
}

impl Pixiv {
    /// What the results on screen were searched for; empty before a search.
    pub fn searched(&self) -> &str { &self.asked }

    pub fn round(&self) -> u64 { self.round }

    pub fn opened_post(&self) -> Option<u64> { self.view.as_ref().map(|v| v.id) }

    /// Fetching ahead waits while a page of results is still coming in, and while Pixiv asks for a pause.
    pub fn end_frame(&mut self, ctx: &egui::Context) { self.kept.end_frame(ctx, self.rx.is_some() || api::LIMIT.active().is_some()); }
}

impl App {
    /// Back to waiting for a query.
    pub fn clear_pixiv(&mut self, ctx: &egui::Context) {
        let b = &mut self.pixiv;
        for p in b.posts.drain(..) {
            ctx.forget_image(&p.uri);
            if let Some((u, _)) = &p.hires { ctx.forget_image(u); }
        }
        b.tags.clear();
        b.pending = None;
        b.media = Default::default();
        b.pages = Default::default();
        b.asked.clear();
        b.kept.leave();
        b.kept = Default::default();
        b.artist = None;
        b.error.clear();
        (b.rx, b.page, b.start, b.ended) = (None, 0, 1, false);
    }

    /// Runs an earlier search again, as typed.
    pub fn search_again(&mut self, ctx: &egui::Context, words: String) {
        self.pixiv.tags = format!("{words} ");
        self.search_pixiv(ctx, words, 1);
    }

    /// Opens the Browser tab and searches, once the login is found.
    pub fn browse_pixiv(&mut self, ctx: &egui::Context, words: String) {
        self.open_pixiv(ctx, false);
        self.pixiv.view = None;
        // Library series and character tags arrive in English. Resolve the matching Japanese
        // Pixiv tag before putting the query in the search field; the normal autocomplete
        // path only runs while typing and would otherwise leave the English phrase there.
        let by_id = crate::share::post_id(&words, crate::share::PIXIV_DIGITS).is_some();
        // Artist searches are not tags.
        let words = if by_id || api::parse_artist(&words).is_some() { words } else { api::japanese_tag(&words).unwrap_or(words) };
        if self.cookie().is_some() {
            self.search_again(ctx, words);
        } else {
            self.pixiv.tags = format!("{words} ");
            self.pixiv.pending = Some(words);
        }
    }

    /// The two Pixiv tabs each keep their own results; the one shown is `pixiv`, the other `pixiv_other`.
    fn switch_pixiv(&mut self, feed: bool) {
        if self.pixiv.feed == feed { return; }
        std::mem::swap(&mut self.pixiv, &mut self.pixiv_other);
        (self.pixiv.feed, self.pixiv.on) = (feed, true);
        // A login already found serves both.
        if let Login::Ready(c) = &self.pixiv_other.login { self.pixiv.login = Login::Ready(c.clone()); }
    }

    pub fn open_pixiv(&mut self, ctx: &egui::Context, feed: bool) {
        // Another add-on's tab may be on show.
        self.leave_addon_tabs();
        self.switch_pixiv(feed);
        (self.pixiv.on, self.browser.on, self.settings) = (true, false, false);
        if !matches!(self.pixiv.login, Login::Ready(_) | Login::Checking(_)) { self.check_login(ctx); }
        if !feed && self.pixiv.asked.is_empty() { chrome::focus_when_drawn(ctx, egui::Id::new("pixiv_search")); }
    }

    /// Looks for a Pixiv login, off the interface thread.
    fn check_login(&mut self, ctx: &egui::Context) {
        if domains::get(Site::Pixiv).is_empty() { return; }
        let (tx, rx) = mpsc::channel();
        self.pixiv.login = Login::Checking(rx);
        let ctx = ctx.clone();
        let (browser, chrome) = (self.pixiv_browser, self.chrome_session.clone());
        std::thread::spawn(move || { let _ = tx.send(api::session(browser, &chrome)); ctx.request_repaint(); });
    }

    /// Forgets the login in use, so that the tab looks again. For when its setting changes.
    pub fn reset_pixiv_login(&mut self) { (self.pixiv.login, self.pixiv_other.login) = (Login::Idle, Login::Idle); }

    /// Queues the Danbooru lookup for an artwork, unless it is known or already being asked.
    fn ask_danbooru(&mut self, ctx: &egui::Context, id: u64) {
        let b = &mut self.pixiv;
        if b.avail.contains_key(&id) || !b.asking.insert(id) { return; }
        let (now, round) = (b.now.clone(), b.round);
        let l = b.lookups.get_or_insert_with(|| start_lookups(ctx, now));
        let _ = l.jobs.send((id, round));
    }

    /// Danbooru was asked and does not have it, so there is nothing to save.
    fn pixiv_missing(&self, id: u64) -> bool { self.pixiv_dan(id).is_none() && self.pixiv.avail.get(&id) == Some(&None) }

    /// The Danbooru post an artwork is known to be, from saving it or from the lookup.
    fn pixiv_dan(&self, id: u64) -> Option<u64> {
        self.pixiv.linked.get(&id).copied().or(self.pixiv.avail.get(&id).copied().flatten())
    }

    /// Whether a Danbooru post is in the library, including when its Danbooru rating is above the rating limit.
    /// The Pixiv tab filters by Pixiv's own flag, so a saved artwork can be hidden from `items` by its Danbooru rating.
    fn pixiv_in_library(&self, dan: u64) -> bool {
        self.items.iter().chain(&self.over_rating).any(|i| i.id == dan)
    }

    fn cookie(&self) -> Option<Arc<str>> { if let Login::Ready(c) = &self.pixiv.login { Some(c.clone()) } else { None } }

    fn search_pixiv(&mut self, ctx: &egui::Context, tags: String, page: u32) {
        if tags.trim().is_empty() || self.search_link(ctx, &tags) { return; }
        self.pixiv.pending = None;
        if self.cookie().is_none() { self.status = api::LOGIN_HINT.into(); return; }
        for p in self.pixiv.posts.drain(..) {
            ctx.forget_image(&p.uri);
            if let Some((u, _)) = &p.hires { ctx.forget_image(u); }
        }
        let b = &mut self.pixiv;
        if b.asked != tags {
            b.media = Default::default();
            b.pages = Default::default();
            b.kept.leave();
            b.kept = Default::default();
        }
        b.rated = self.max_rating;
        let page = page.clamp(1, PER_PAGE_LIMIT);
        (b.asked, b.start, b.ended, b.loaded_at, b.round, b.artist) = (tags, page, false, -1.0, b.round + 1, None);
        b.now.store(b.round, Order::Relaxed);
        self.load_pixiv_page(ctx, page);
    }

    fn load_pixiv_page(&mut self, ctx: &egui::Context, page: u32) {
        let Some(cookie) = self.cookie() else { return };
        let (tx, rx) = mpsc::channel();
        let b = &mut self.pixiv;
        (b.page, b.rx, b.got) = (page, Some(rx), 0);
        b.error.clear();
        let (words, sort, max, ctx) = (b.asked.clone(), b.sort, self.max_rating, ctx.clone());
        // A post asked for by number is shown however few likes it has.
        let likes = if crate::share::post_id(&b.asked, crate::share::PIXIV_DIGITS).is_some() { 0 } else { LIKES[b.likes].1 };
        let first = page == b.start;
        let feed = b.feed;
        let (have, names) = (b.artist.clone(), b.artists.clone());
        let up = Upgrade { tx: b.hires.get_or_insert_with(mpsc::channel).0.clone(), now: b.now.clone(), round: b.round };
        std::thread::spawn(move || {
            let source = match api::parse_artist(&words) {
                _ if feed => Source::Feed,
                _ if crate::share::post_id(&words, crate::share::PIXIV_DIGITS).is_some() => Source::Work(crate::share::post_id(&words, crate::share::PIXIV_DIGITS).unwrap_or_default()),
                _ if api::parse_similar(&words).is_some() => Source::Similar(api::parse_similar(&words).unwrap_or_default()),
                // `artist:` searches the works of that artist; anything else typed with it is a tag among them.
                Some((artist, rest)) => match resolve_artist(&artist, have.as_ref(), &names, &cookie) {
                    Ok(found) => {
                        if have.as_ref() != Some(&found) { let _ = tx.send(Msg::Artist(found.0, found.1.clone())); }
                        Source::Artist { id: found.0, tag: Some(rest).filter(|r| !r.is_empty()) }
                    }
                    Err(e) => { let _ = tx.send(Msg::Failed(e)); drop(tx); ctx.request_repaint(); return; }
                },
                None => {
                    // English tags are searched together with their Japanese equivalents.
                    let query = api::bilingual(&words);
                    if first && query != words { let _ = tx.send(Msg::Note(format!("Searched for {query}"))); }
                    Source::Tags(query)
                }
            };
            if let Err(e) = fetch(&cookie, &source, first, page, sort, max, likes, &up, &tx, &ctx) { let _ = tx.send(Msg::Failed(e)); }
            drop(tx);
            ctx.request_repaint();
        });
    }

    fn save_pixiv(&mut self, ctx: &egui::Context, id: u64) {
        // "Install Tagger": nothing to save yet, so Settings opens at the tag model.
        if self.pixiv_needs_tagger(id) {
            (self.settings, self.browser.on, self.pixiv.on) = (true, false, false); self.settings_section = crate::settings::Section::Addon("pixiv");
            self.flash_tagger = Some(ctx.input(|i| i.time));
            ctx.request_repaint();
            return;
        }
        let Some(raw) = self.pixiv.posts.iter().find(|p| p.id == id).map(|p| p.raw.clone()) else { self.status = format!("Pixiv #{id} is no longer in the results, so it was not saved"); return };
        if let Some(target) = self.pixiv_partial(id) { return self.update_pixiv(ctx, id, target); }
        let known_missing = self.pixiv_missing(id);
        let tx = self.pixiv.done.get_or_insert_with(mpsc::channel).0.clone();
        let progress = Arc::new(player::Progress::default());
        self.pixiv.saving.insert(id, Saving::Busy(progress.clone()));
        let have: HashSet<u64> = self.items.iter().chain(&self.over_rating).map(|i| i.id).collect();
        let (inbox, ctx) = (self.inbox.clone(), ctx.clone());
        let (cookie, kept) = (self.cookie(), self.pixiv.kept.clone());
        std::thread::spawn(move || {
            let _ = tx.send((id, save(id, &raw, known_missing, &inbox, &have, cookie, &kept, &progress)));
            ctx.request_repaint();
        });
    }

    /// The artwork's bookmark ID when it is Hearted: as changed here, else as the results said.
    fn pixiv_heart(&self, id: u64, raw: &Value) -> Option<String> {
        match self.pixiv.hearts.get(&id) {
            Some(changed) => changed.clone(),
            None => raw["bookmarkData"]["id"].as_str().map(String::from),
        }
    }

    /// Hearts the artwork, or removes its Heart.
    fn heart_pixiv(&mut self, ctx: &egui::Context, id: u64, raw: &Value) {
        let Some(cookie) = self.cookie() else { self.status = api::LOGIN_HINT.into(); return };
        let had = self.pixiv_heart(id, raw);
        if !self.pixiv.hearting.insert(id) { return; }
        let tx = self.pixiv.hearts_done.get_or_insert_with(mpsc::channel).0.clone();
        let (ctx, token) = (ctx.clone(), self.pixiv_token.clone());
        std::thread::spawn(move || {
            let result = match had {
                Some(bookmark) => api::unheart(id, &bookmark, &cookie, &token).map(|_| None),
                None => api::heart(id, &cookie, &token).map(Some),
            };
            let _ = tx.send((id, result));
            ctx.request_repaint();
        });
    }

    /// Heart button label, tooltip and whether it can be pressed.
    fn pixiv_heart_state(&self, id: u64, raw: &Value) -> (RichText, &'static str, bool) {
        let heart = egui_phosphor::regular::HEART;
        if self.pixiv.hearting.contains(&id) { return (RichText::new(format!("{heart}  …")), "Sending to Pixiv", false); }
        match self.pixiv_heart(id, raw) {
            None => (RichText::new(format!("{heart}  Heart")), "Bookmark on Pixiv (public)", true),
            Some(b) => (RichText::new(format!("{heart}  Hearted")).color(Color32::from_rgb(255, 64, 96)),
                if b.is_empty() { "Bookmarked on Pixiv" } else { "Remove the bookmark on Pixiv" }, !b.is_empty()),
        }
    }

    /// The library's pictures of an artwork in the results.
    fn pixiv_saved_pages(&self, id: u64) -> Vec<u64> {
        self.pixiv_works.of(id, [self.pixiv_dan(id), Some(local_id(id))], &self.doomed)
    }

    /// For a manga that is only partly in the library: the saved picture to complete.
    fn pixiv_partial(&self, id: u64) -> Option<u64> {
        let p = self.pixiv.posts.iter().find(|p| p.id == id)?;
        let count = p.raw["pageCount"].as_u64().unwrap_or(1) as usize;
        if count < 2 || is_ugoira(&p.raw) { return None; }
        self.pixiv_works.partial(&self.pixiv_saved_pages(id), count)
    }

    /// Whether the whole artwork is in the library, going by what the saved records say they came from.
    /// The Danbooru post looked up for a manga is often of another page than the one saved.
    fn pixiv_complete(&self, id: u64) -> bool {
        let Some(p) = self.pixiv.posts.iter().find(|p| p.id == id) else { return false };
        let count = p.raw["pageCount"].as_u64().unwrap_or(1) as usize;
        self.pixiv_works.complete(id, &self.pixiv_saved_pages(id), count, &self.doomed)
    }

    /// Downloads the rest of a partly saved manga and merges it into `target`.
    fn update_pixiv(&mut self, ctx: &egui::Context, id: u64, target: u64) {
        let Some(cookie) = self.cookie() else { self.status = api::LOGIN_HINT.into(); return };
        let ids = self.pixiv_saved_pages(id);
        let others: Vec<Item> = self.items.iter().chain(&self.over_rating).filter(|i| ids.contains(&i.id)).cloned().collect();
        let Some(item) = others.iter().find(|i| i.id == target).cloned() else { return };
        let tx = self.pixiv.done.get_or_insert_with(mpsc::channel).0.clone();
        let progress = Arc::new(player::Progress::default());
        self.pixiv.saving.insert(id, Saving::Busy(progress.clone()));
        let (lib, inbox, ctx) = (self.lib.clone(), self.inbox.clone(), ctx.clone());
        std::thread::spawn(move || {
            let state = match update::run(id, item, others, &lib, &inbox, &cookie, &progress) { Ok(note) => Saving::Local(note), Err(e) => Saving::Failed(e) };
            let _ = tx.send((id, state));
            ctx.request_repaint();
        });
    }

    /// Danbooru does not have it and there is no tag model, so "Install Tagger" stands where Save would.
    fn pixiv_needs_tagger(&self, id: u64) -> bool {
        // Completing a manga needs no tags.
        self.pixiv_missing(id) && !tagger::ready() && !self.pixiv_in_library(local_id(id)) && self.pixiv_partial(id).is_none() && !self.pixiv_complete(id)
            && matches!(self.pixiv.saving.get(&id), None | Some(Saving::Missing(_)))
    }

    /// Whether the Save button takes Pixiv's colours and icon: the artwork cannot come from Danbooru.
    fn pixiv_only(&self, id: u64) -> bool {
        self.pixiv_missing(id) || (self.pixiv_dan(id).is_none() && self.pixiv_in_library(local_id(id)))
    }

    /// Whether the Save button is drawn. "Install Tagger" can be turned off.
    fn pixiv_save_shown(&self, id: u64) -> bool {
        !self.pixiv_needs_tagger(id) || !self.hide_install
    }

    /// Save button label, tooltip and whether it can be pressed.
    fn pixiv_save_state(&self, id: u64) -> (String, String, bool) {
        use egui_phosphor::regular as icon;
        let text = |glyph: &str, word: &str| format!("{glyph}  {word}");
        // Partly saved manga come first: the checks below would call them saved.
        if self.pixiv_partial(id).is_some() {
            return match self.pixiv.saving.get(&id) {
                Some(Saving::Busy(p)) => (text(icon::CIRCLE_NOTCH, &p.fraction().map_or_else(|| "Saving…".to_string(), |f| format!("{:.0}%", f * 100.0))), "Downloading the pages from Pixiv".into(), false),
                Some(Saving::Local(_)) => (text(icon::CLOCK, "Queued"), "Waiting for the import".into(), false),
                Some(Saving::Failed(e)) => (text(icon::ARROW_CLOCKWISE, "Retry"), e.clone(), true),
                _ => (text(icon::ARROWS_CLOCKWISE, "Update"), "Only part of this manga is saved: download the rest and merge it into one manga post".into(), true),
            };
        }
        if self.pixiv_complete(id) { return (text(icon::CHECK, "Saved"), "In your library".into(), false); }
        let dan = self.pixiv_dan(id);
        if let Some(d) = dan.filter(|&d| self.pixiv_in_library(d)) {
            let hidden = !self.items.iter().any(|i| i.id == d);
            return (text(icon::CHECK, "Saved"), if hidden { "In your library, but hidden by the rating limit" } else { "In your library" }.into(), false);
        }
        if self.pixiv_in_library(local_id(id)) { return (text(icon::CHECK, "Saved"), "In your library, without a Danbooru post".into(), false); }
        if self.pixiv_needs_tagger(id) {
            return (text(icon::DOWNLOAD_SIMPLE, "Install Tagger"), "Danbooru does not have this artwork, and saving it needs the tag model. Opens Settings.".into(), true);
        }
        if self.pixiv_missing(id) && !self.pixiv.saving.contains_key(&id) {
            return (text(icon::DOWNLOAD_SIMPLE, "Save"), "Danbooru does not have this artwork: it is saved with tags from the local model".into(), true);
        }
        match self.pixiv.saving.get(&id) {
            Some(Saving::Busy(p)) => (text(icon::CIRCLE_NOTCH, &p.fraction().map_or_else(|| "Saving…".to_string(), |f| format!("{:.0}%", f * 100.0))), "Finding it on Danbooru and downloading from Pixiv".into(), false),
            Some(Saving::Done(..)) => (text(icon::CLOCK, "Queued"), "Waiting for the import".into(), false),
            Some(Saving::Local(_)) => (text(icon::CLOCK, "Queued"), "Waiting for the import".into(), false),
            Some(Saving::Have(_)) => (text(icon::CHECK, "Saved"), "In your library".into(), false),
            Some(Saving::Missing(e)) => (text(icon::PROHIBIT, "Not found"), e.clone(), true),
            Some(Saving::Failed(e)) => (text(icon::ARROW_CLOCKWISE, "Retry"), e.clone(), true),
            None => (text(icon::DOWNLOAD_SIMPLE, "Save"), "Save the picture from Pixiv, with details from Danbooru".into(), true),
        }
    }

    /// The same bar as the Danbooru tab's: coloured tags and suggestions beside the text.
    /// Returns the page to search from, if a search was asked for.
    fn pixiv_bar(&mut self, ui: &mut Ui, rating: &mut usize) -> Option<(String, u32)> {
        use egui_phosphor::regular as icon;
        let id = egui::Id::new("pixiv_search");
        let c = &mut self.pixiv.complete;
        if let Some(answer) = c.rx.as_ref().and_then(|r| r.try_recv().ok()) {
            c.rx = None;
            match answer {
                Ok((span, found)) => {
                    for h in &found { c.known.insert(h.0.to_lowercase()); }
                    tagcache::put("pix:phrase", &c.word, serde_json::json!((span, &found)));
                    c.cache.insert(c.word.clone(), (span, found.clone()));
                    (c.hints, c.span, c.picked) = (found, span, None);
                }
                // Not remembered, so typing the word again asks again.
                Err(e) => self.status = format!("Tag suggestions failed: {e}"),
            }
        }
        // English names for the suggestions that came without a translation, looked up a few at a time.
        let c = &mut self.pixiv.complete;
        let mut answered = false;
        while let Some((tag, name)) = c.en.as_ref().and_then(|e| e.1.try_recv().ok()) {
            c.asking.remove(&tag);
            c.english.insert(tag, name);
            answered = true;
        }
        // A name can arrive after its search was already put in the recent list.
        if answered { self.recent.remember(&c.english); }
        for (tag, translation, _) in c.hints.iter().take(5) {
            if !translation.is_empty() || tag.is_ascii() || c.english.contains_key(tag) || !c.asking.insert(tag.clone()) { continue; }
            let tx = c.en.get_or_insert_with(mpsc::channel).0.clone();
            let (tag, ctx) = (tag.clone(), ui.ctx().clone());
            std::thread::spawn(move || {
                let name = api::english_name(&tag).ok().flatten();
                let _ = tx.send((tag, name));
                ctx.request_repaint();
            });
        }
        // Pixiv's own translations are remembered for the words in the box.
        for (tag, translation, _) in &c.hints {
            if !translation.is_empty() && translation != tag { c.english.insert(tag.clone(), Some(translation.clone())); }
        }
        // Other finished words that are not in English are looked up. One still being typed is left alone.
        let typing = ui.memory(|m| m.has_focus(id)) && !self.pixiv.tags.ends_with(char::is_whitespace);
        let mut words: Vec<&str> = self.pixiv.tags.split_whitespace().collect();
        if typing { words.pop(); }
        for tag in words.into_iter().filter_map(foreign) {
            look_up(c, ui.ctx(), tag);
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
        // Pasted text is searched at once: with the box focused it replaces nothing by itself, and with
        // nothing focused it fills the box. Looked at as the event arrives, not guessed from the text afterwards.
        let paste = ui.input(|i| i.events.iter().find_map(|e| if let egui::Event::Paste(t) = e { Some(t.clone()) } else { None })).filter(|t| !t.trim().is_empty());
        let focused = ui.memory(|m| m.has_focus(id));
        let loose_paste = paste.clone().filter(|_| !focused && !ui.ctx().wants_keyboard_input() && self.pixiv.view.is_none());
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
                    let before = self.pixiv.start;
                    let r = ui.add(egui::DragValue::new(&mut self.pixiv.start).range(1..=PER_PAGE_LIMIT).prefix("Page "))
                        .on_hover_text("Start from page");
                    let dragged = view::page_drag(ui, &r, &mut self.pixiv.start, before, PER_PAGE_LIMIT);
                    if dragged || (r.lost_focus() && ui.input(|x| x.key_pressed(Key::Enter))) { go = Some((self.pixiv.asked.clone(), self.pixiv.start)); }
                    ui.separator();
                    ui.scope(|ui| {
                        ui.visuals_mut().widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
                        let sorter = egui::ComboBox::from_id_salt("pixiv_sort")
                            .selected_text(format!("{}  {}", icon::SORT_DESCENDING, SORTS[self.pixiv.sort].0))
                            .show_ui(ui, |ui| for (n, s) in SORTS.iter().enumerate() {
                                if ui.selectable_value(&mut self.pixiv.sort, n, s.0).clicked() { search = true; }
                            }).response;
                        if view::reset_click(ui, &sorter) && self.pixiv.sort != 0 { self.pixiv.sort = 0; search = true; }
                        ui.separator();
                        let liker = egui::ComboBox::from_id_salt("pixiv_likes")
                            .selected_text(format!("{}  {}", icon::HEART, LIKES[self.pixiv.likes].0))
                            .show_ui(ui, |ui| for (n, l) in LIKES.iter().enumerate() {
                                let text = if l.1 == 0 { "Any likes".to_string() } else { format!("At least {} likes", l.0.trim_end_matches('+')) };
                                if ui.selectable_value(&mut self.pixiv.likes, n, text).clicked() { search = true; }
                            })
                            .response.on_hover_text("Least likes (bookmarks), checked on each artwork. Pages can come up short.");
                        if view::reset_click(ui, &liker) && self.pixiv.likes != 0 { self.pixiv.likes = 0; search = true; }
                        ui.separator();
                        let rater = egui::ComboBox::from_id_salt("pixiv_rating")
                            .selected_text(format!("{}  {}", icon::EYE, RATINGS[*rating]))
                            .show_ui(ui, |ui| for (n, s) in RATINGS.iter().enumerate() { ui.selectable_value(rating, n, format!("Up to {s}")); })
                            .response.on_hover_text("Highest rating to show. Right-click for Sensitive");
                        if view::reset_click(ui, &rater) { *rating = crate::DEFAULT_RATING; }
                    });
                    ui.separator();
                    if (!self.pixiv.tags.is_empty() || !self.pixiv.asked.is_empty())
                        && ui.add(flat(icon::X)).on_hover_text("Clear search (or right-click the bar)").clicked() {
                        clear = true;
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.label(RichText::new(icon::MAGNIFYING_GLASS).size(22.0));
                        let c = &self.pixiv.complete;
                        let typed = ui.fonts(|f| f.layout_no_wrap(self.pixiv.tags.clone(), FontId::proportional(18.0), Color32::WHITE).size().x);
                        let room = if c.hints.is_empty() { ui.available_width() } else { (typed + 14.0).min(ui.available_width() * 0.6) };
                        let known = &c.known;
                        let mut layouter = |ui: &Ui, text: &str, _wrap: f32| {
                            let mut job = egui::text::LayoutJob::default();
                            for part in text.split_inclusive(char::is_whitespace) {
                                let word = part.trim_end();
                                let plain = egui::TextFormat { font_id: FontId::proportional(18.0), color: ui.visuals().text_color(), ..Default::default() };
                                let mut f = plain.clone();
                                if api::is_artist_word(word) {
                                    // An artist search, in the artist colour.
                                    (f.color, f.background) = (Color32::WHITE, chrome::tint("artist").gamma_multiply(0.5));
                                } else if known.contains(&word.trim_start_matches('-').to_lowercase()) {
                                    let tint = chrome::tint("general");
                                    (f.color, f.background) = (Color32::WHITE, tint.gamma_multiply(0.5));
                                    if word.starts_with('-') { f.strikethrough = egui::Stroke::new(1.5_f32, f.color); }
                                }
                                job.append(word, 0.0, f);
                                job.append(&part[word.len()..], 0.0, plain);
                            }
                            job.first_row_min_height = ui.fonts(|fonts| fonts.row_height(&FontId::proportional(18.0)));
                            ui.fonts(|fonts| fonts.layout_job(job))
                        };
                        chrome::search_caret(ui, id);
                        let out = egui::TextEdit::singleline(&mut self.pixiv.tags).id(id).lock_focus(true).frame(false)
                            .font(FontId::proportional(18.0)).hint_text("Search Pixiv tags, or artist:name / artist:ID").desired_width(room).min_size(vec2(room, 36.0))
                            .vertical_align(egui::Align::Center).layouter(&mut layouter).show(ui);
                        translations(ui, &out, &self.pixiv.tags, &c.english);
                        let r = out.response;
                        if take.is_none() && r.lost_focus() && ui.input(|x| x.key_pressed(Key::Enter)) {
                            search = true;
                            // Enter finishes the last word, so it is not offered as a suggestion again.
                            if !self.pixiv.tags.trim().is_empty() && !self.pixiv.tags.ends_with(' ') { self.pixiv.tags.push(' '); }
                        }
                        if !c.hints.is_empty() { chrome::suggestion_divider(ui); }
                        ui.spacing_mut().item_spacing.x = 4.0;
                        for (k, (tag, translation, count)) in c.hints.iter().take(5).enumerate() {
                            if k > 0 && ui.available_width() < 170.0 { break; }
                            let next = k == c.picked.unwrap_or(0);
                            // The English version goes on top: Pixiv's translation, else the one Danbooru knows.
                            let english = if !translation.is_empty() && translation != tag { translation.as_str() }
                                else { c.english.get(tag).and_then(|e| e.as_deref()).unwrap_or("") };
                            let word = chrome::suggestion_stacked(ui, english, tag, chrome::tint("general"), next);
                            if word.on_hover_text(format!("{count} uses")).clicked() { take = Some(k); }
                            if next { ui.label(RichText::new("Tab").size(11.0).color(MUTED)); ui.add_space(8.0); }
                        }
                    });
                }));
            chrome::search_outline(ui, bar.response.rect, id);
            clear |= ui.rect_contains_pointer(bar.response.rect) && !view::over_reset_button(ui.ctx()) && ui.input(|i| i.pointer.secondary_clicked());
        });
        ui.add_space(6.0);
        if clear {
            self.clear_pixiv(ui.ctx());
            ui.memory_mut(|m| m.request_focus(id));
        }

        if let Some(text) = loose_paste {
            self.pixiv.tags = format!("{} ", phrase::tidy(&api::normalize_paste(&text)));
            ui.memory_mut(|m| m.request_focus(id));
            search = true;
        } else if pasted {
            self.pixiv.tags = format!("{} ", phrase::tidy(&api::normalize_paste(&self.pixiv.tags)));
            search = true;
        }

        // A taken suggestion replaces the word being typed, and is searched straight away.
        let c = &mut self.pixiv.complete;
        if let Some(tag) = take.and_then(|k| c.hints.get(k)).map(|h| h.0.clone()) {
            self.pixiv.tags = phrase::replace_tail(&self.pixiv.tags, c.span, &tag);
            search = true;
            ui.memory_mut(|m| m.request_focus(id));
            if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), id) {
                let end = egui::text::CCursor::new(self.pixiv.tags.chars().count());
                state.cursor.set_char_range(Some(egui::text::CCursorRange::one(end)));
                state.store(ui.ctx(), id);
            }
        }

        // The words being typed that could together be one tag, such as "spice and wolf".
        let word = if self.pixiv.tags.ends_with(' ') { String::new() } else { phrase::trailing(&self.pixiv.tags).join("_") };
        let c = &mut self.pixiv.complete;
        if word != c.word {
            (c.word, c.since, c.rx, c.picked) = (word, Some(Instant::now()), None, None);
            c.hints.clear();
            if let Some((span, known)) = c.cache.get(&c.word) { (c.hints, c.span, c.since) = (known.clone(), *span, None); }
            else if let Some(kept) = tagcache::get("pix:phrase", &c.word).and_then(|v| serde_json::from_value::<(usize, Vec<Hint>)>(v).ok()) {
                // Remembered from an earlier run.
                (c.hints, c.span, c.since) = (kept.1.clone(), kept.0, None);
                c.cache.insert(c.word.clone(), kept);
            } else if let Some((span, near)) = phrase::preview(&c.cache, &c.word, |h, w| {
                let fits = |s: &str| s.to_lowercase().replace(' ', "_").starts_with(w);
                fits(&h.0) || fits(&h.1)
            }) {
                // From a shorter start of the word, until the site answers.
                (c.hints, c.span) = (near, span);
            }
        }
        // Wait for a short pause in typing before asking the site.
        if let Some(since) = c.since.filter(|_| !c.word.is_empty()) {
            let wait = Duration::from_millis(200).saturating_sub(since.elapsed());
            if wait.is_zero() {
                let (tx, rx) = mpsc::channel();
                let (words, ctx): (Vec<String>, _) = (c.word.split('_').map(String::from).collect(), ui.ctx().clone());
                (c.rx, c.since) = (Some(rx), None);
                std::thread::spawn(move || { let _ = tx.send(api::suggest_phrase(&words)); ctx.request_repaint(); });
            } else {
                ui.ctx().request_repaint_after(wait);
            }
        }

        if search {
            if self.pixiv.tags.trim().is_empty() {
                self.status = "Type a tag to search".into();
                ui.memory_mut(|m| m.request_focus(id));
            } else {
                go = Some((self.pixiv.tags.trim().to_string(), 1));
            }
        }
        go
    }

    /// How far the video of an animation being saved has downloaded.
    /// The Recommended tab's header: one bar shaped like the Browser's search bar, with the title on the
    /// left and the tile size, rating limit and refresh on the right.
    fn feed_bar(&mut self, ui: &mut Ui, rating: &mut usize) -> Option<(String, u32)> {
        use egui_phosphor::regular as icon;
        let mut go = None;
        let loading = self.pixiv.rx.is_some();
        let count = self.pixiv.posts.len();
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            let width = ui.available_width() - 8.0;
            egui::Frame::none()
                .fill(Color32::from_rgba_unmultiplied(10, 10, 14, 225))
                .stroke(egui::Stroke::new(1.0_f32, Color32::from_white_alpha(22)))
                .rounding(14.0)
                .inner_margin(egui::Margin::symmetric(16.0, 8.0))
                .show(ui, |ui| ui.allocate_ui_with_layout(vec2(width - 32.0, 36.0), egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.set_min_width(width - 32.0);
                    ui.spacing_mut().interact_size.y = 36.0;
                    view::tile_scale(ui, &mut self.tile_scale);
                    ui.separator();
                    ui.scope(|ui| {
                        ui.visuals_mut().widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
                        let rater = egui::ComboBox::from_id_salt("pixiv_feed_rating")
                            .selected_text(format!("{}  {}", icon::EYE, RATINGS[*rating]))
                            .show_ui(ui, |ui| for (n, s) in RATINGS.iter().enumerate() { ui.selectable_value(rating, n, format!("Up to {s}")); })
                            .response.on_hover_text("Highest rating to show. Right-click for Sensitive");
                        if view::reset_click(ui, &rater) { *rating = crate::DEFAULT_RATING; }
                    });
                    ui.separator();
                    let refresh = egui::Button::new(format!("{}  Refresh", icon::ARROW_CLOCKWISE)).frame(false).min_size(vec2(96.0, 36.0));
                    if ui.add_enabled(!loading, refresh).on_hover_text("Get new recommendations").clicked() { go = Some((api::FEED.to_string(), 1)); }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.label(RichText::new(icon::SPARKLE).size(22.0).color(PIXIV_BLUE));
                        ui.label(RichText::new("Recommended for you").size(18.0).strong());
                        ui.add_space(6.0);
                        if loading { ui.add(egui::Spinner::new().size(16.0).color(PIXIV_BLUE)); }
                        else if count > 0 { ui.label(RichText::new(format!("{count} artworks")).color(MUTED)); }
                    });
                }));
        });
        ui.add_space(6.0);
        go
    }

    fn saving_ugoira(&self, id: u64, raw: &Value) -> Option<f32> {
        match self.pixiv.saving.get(&id) { Some(Saving::Busy(p)) if is_ugoira(raw) => Some(p.fraction().unwrap_or(0.0)), _ => None }
    }

    /// Opens an artwork in the viewer, growing out of its tile.
    fn view_pixiv(&mut self, ctx: &egui::Context, n: usize, from: Rect) {
        let p = &self.pixiv.posts[n];
        let (send, full) = mpsc::channel();
        let progress = Arc::new(player::Progress::default());
        let shared = progress.clone();
        let (id, cookie) = (p.id, self.cookie());
        let limit = ctx.input(|x| x.max_texture_side) as u32;
        let repaint = ctx.clone();
        let moving = is_ugoira(&p.raw);
        let cache = self.pixiv.media.clone();
        let player = moving.then(|| { let cookie = cookie.clone(); player::Player::new(ctx, move |progress| load_ugoira(&cache, id, cookie, false, progress)) });
        let kept = self.pixiv.kept.clone();
        if !moving && kept.get(id).is_some() { progress.complete(); }
        std::thread::spawn(move || {
            // An animation shows its own frames instead.
            if moving { return; }
            // Failed downloads fail to decode, and the preview stays.
            // Already here, on its way from the tile, or fetched now.
            let Some(bytes) = kept.wait(id, &shared, original_file(id, cookie)) else { return };
            let Ok(mut img) = image::load_from_memory(&bytes) else { kept.forget(id); return };
            if img.width() > limit || img.height() > limit { img = img.resize(limit, limit, image::imageops::FilterType::Triangle); }
            let rgba = img.into_rgba8();
            let size = [rgba.width() as usize, rgba.height() as usize];
            let _ = send.send(egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()));
            repaint.request_repaint();
        });
        let (uri, bytes) = p.shown(ctx, vec2(1.0, 1.0));
        let reader = if moving { None } else { reader::Reader::new(ctx, &p.raw, p.id, self.cookie(), self.pixiv.pages.clone()) };
        let names = tag_names(ctx, p.id, &p.raw, self.cookie());
        self.pixiv.view = Some(Viewing { id: p.id, uri: uri.to_string(), bytes: bytes.clone(), raw: p.raw.clone(), reveal: viewer::Reveal::new(progress, full, moving), player, reader, english: Default::default(), names });
        (self.flip, self.origin, self.opened, self.tapped) = (false, Some(from), None, None);
        (self.zoom, self.pan) = (1.0, Default::default());
    }

    /// Opens an artwork of the current results again, for Back and Forward.
    pub fn reopen_pixiv(&mut self, ctx: &egui::Context, id: u64) {
        let Some(n) = self.pixiv.posts.iter().position(|p| p.id == id) else { return };
        self.view_pixiv(ctx, n, Rect::NOTHING);
        self.origin = None;
    }

    /// The Library's viewer for a Pixiv artwork: Save takes the place of editing and delete.
    pub fn pixiv_overlay(&mut self, ctx: &egui::Context) {
        use egui_phosphor::regular as icon;
        let Some(mut v) = self.pixiv.view.take() else { return };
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
        let first = vec2(v.raw["width"].as_f64().unwrap_or(1.0).max(1.0) as f32, v.raw["height"].as_f64().unwrap_or(1.0).max(1.0) as f32);
        // Manga pages: the keyboard turns them before the picture is drawn.
        let mut turn = None;
        if let Some(reader) = &mut v.reader {
            if let Some(e) = reader.poll(ctx) { self.status = e; }
            turn = reader.keys(ctx, self.reader_rtl);
            if t >= 1.0 { reader.preload(ctx); }
        }
        let size = v.reader.as_ref().and_then(|r| r.size()).unwrap_or(first);
        while let Ok((tag, name)) = v.names.try_recv() { v.english.insert(tag, name); }

        egui::Area::new(egui::Id::new("pixiv_viewer")).order(egui::Order::Middle).fixed_pos(all.min).show(ctx, |ui| {
            ui.set_clip_rect(all);
            ui.allocate_rect(all, Sense::click_and_drag());
            if let Some(shot) = &self.shot {
                let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                ui.painter().image(shot.id(), all, uv, Color32::from_white_alpha((255.0 * t) as u8));
            }
            ui.painter().rect_filled(all, 0.0, Color32::from_black_alpha((if self.shot.is_some() { 80.0 } else { 225.0 } * t) as u8));
            self.viewer(ui, size, stage, t, &mut close, |app, ui, at| {
                if let Some(frame) = v.player.as_mut().and_then(|p| p.frame(ui.ctx())) { return Some(frame); }
                if let Some(reader) = v.reader.as_mut().filter(|r| r.page > 0) {
                    let page = reader.position().0;
                    if let Some(bytes) = reader.bytes(page) { app.translator.show(crate::translate::Pic::bytes(bytes, None)); }
                    app.translator.ahead(reader.bytes(page + 1).map(|b| crate::translate::Pic::bytes(b, None)));
                    return reader.picture(ui.ctx());
                }
                if let Some(bytes) = app.pixiv.kept.get(v.id) { app.translator.show(crate::translate::Pic::bytes(bytes, None)); }
                let (full, lit) = v.reveal.step(ui.ctx(), t >= 1.0);
                if full.is_some() { return full; }
                app.lit = lit;
                app.visible.insert(v.uri.clone());
                match egui::Image::from_bytes(v.uri.clone(), v.bytes.clone()).load_for_size(ui.ctx(), at.size()) {
                    Ok(egui::load::TexturePoll::Ready { texture }) => Some(texture),
                    _ => None,
                }
            });

            let (page, count) = v.reader.as_ref().map_or((0, 1), |r| r.position());
            turn = self.edge_arrows(ui, size, stage, t, page, count, &mut close).or(turn);

            let (seen, on) = self.side_handle(ui, all, edge);

            if self.share_button(ui, stage, seen, on) { self.share_link(ui.ctx(), crate::share::Link::Pixiv(v.id)); }

            if let Some(player) = &mut v.player {
                // Above the Save button.
                let at = Rect::from_center_size(pos2(stage.center().x, stage.bottom() - 100.0), vec2(440.0_f32.min(stage.width() - 60.0), 40.0));
                player.controls(ui, at, seen, on);
            }

            if let Some(reader) = &mut v.reader {
                reader.waiting(ui, stage);
                let before = self.reader_rtl;
                // Above the Save button.
                turn = reader.controls(ui, stage, 80.0, seen, on, &mut self.reader_rtl).or(turn);
                if self.reader_rtl != before {
                    if let Err(e) = save_config(serde_json::json!({ "reader_right_to_left": self.reader_rtl })) { self.status = e.to_string(); }
                }
            }

            // The page on screen, in its original size. An animation has no still picture to copy.
            if self.copy_button(ui, stage, seen, on, v.player.is_none()) {
                let source = match v.reader.as_ref().filter(|r| r.page > 0) {
                    Some(reader) => reader.source(),
                    None => self.pixiv.kept.get(v.id).map(menu::Source::Bytes).or_else(|| self.cookie().map(|c| original_source(v.id, c))),
                };
                match source {
                    Some(source) => self.copy_image(ui.ctx(), source),
                    None => self.status = api::LOGIN_HINT.into(),
                }
            }

            let (label, tip, ready) = self.pixiv_save_state(v.id);
            let key = !ui.ctx().wants_keyboard_input() && ui.input(|i| i.key_pressed(Key::S) && i.modifiers.is_none());
            let shown = self.pixiv_save_shown(v.id);
            if shown && ready && key { save = true; }
            if seen > 0.0 && shown {
                let at = Rect::from_center_size(pos2(stage.center().x, stage.bottom() - 44.0 + 90.0 * (1.0 - seen)), vec2(180.0, 46.0));
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(at));
                child.multiply_opacity(seen);
                if chrome::site_button(&mut child, at.size(), 18.0, &label, ready, ready && on, self.pixiv_only(v.id).then(brand)).on_hover_text(format!("{tip} (S)")).clicked() { save = true; }
                if let Some(f) = self.saving_ugoira(v.id, &v.raw) {
                    player::bar(child.painter(), Rect::from_min_max(pos2(at.left() + 20.0, at.bottom() - 8.0), pos2(at.right() - 20.0, at.bottom() - 4.0)), f);
                    child.ctx().request_repaint_after(Duration::from_millis(100));
                }
            }

            if seen > 0.0 {
                let (_, tip, ready) = self.pixiv_heart_state(v.id, &v.raw);
                let (hearted, sending) = (self.pixiv_heart(v.id, &v.raw).is_some(), self.pixiv.hearting.contains(&v.id));
                let at = Rect::from_center_size(pos2(stage.center().x + 121.0, stage.bottom() - 44.0 + 90.0 * (1.0 - seen)), vec2(46.0, 46.0));
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(at));
                child.multiply_opacity(seen);
                if heart_button(&mut child, at, hearted, sending, ready && on).on_hover_text(tip).clicked() && ready && on { self.heart_pixiv(ui.ctx(), v.id, &v.raw); }
            }

            if slide > 1.0 {
                let panel = Rect::from_min_size(pos2(edge, all.top()), vec2(340.0, all.height()));
                ui.painter().rect_filled(panel, 0.0, Color32::from_rgba_unmultiplied(12, 12, 18, 215));
                let mut side = ui.new_child(egui::UiBuilder::new().max_rect(panel.shrink(16.0))).tap_clip(panel);
                let ui = &mut side;
                ui.horizontal(|ui| {
                    if ui.button(format!("{}  Back", icon::ARROW_LEFT)).clicked() { close = true; }
                });
                ui.add(egui::Label::new(RichText::new(v.raw["title"].as_str().filter(|t| !t.is_empty()).map_or_else(|| format!("#{}", v.id), String::from)).font(style::title_font(20.0))).truncate());
                ui.label(RichText::new(format!("{} × {}  ·  #{}", size.x, size.y, v.id)).color(MUTED));
                ui.separator();
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    // The artist is metadata of its own: searched by user ID, which tags cannot do.
                    if ui.button(format!("{}  Find similar", icon::IMAGES)).on_hover_text("Artworks Pixiv relates to this one").clicked() { search = Some(api::similar_word(v.id)); }
                    ui.add_space(4.0);
                    self.work_links_section(ui, ("pixiv", v.id), || crate::work_links::Work::Pixiv { id: v.id, artist: artist_of(&v.raw) });
                    if let Some((uid, name)) = artist_of(&v.raw) {
                        ui.label(RichText::new("Artist").size(12.0).color(MUTED));
                        ui.horizontal_wrapped(|ui| {
                            if chrome::chip(ui, &format!("{}  {name}", icon::USER_CIRCLE), chrome::tint("artist"), false).on_hover_text("All works by this artist").clicked() { search = Some(artist_query(uid)); }
                            ui.hyperlink_to("Profile", format!("https://www.{}/users/{uid}", domains::get(Site::Pixiv)));
                        });
                        ui.add_space(4.0);
                    }
                    ui.horizontal_wrapped(|ui| {
                        for t in tag_list(&v.raw) {
                            let english = v.english.get(t).map_or("", String::as_str);
                            if chrome::chip_translated(ui, english, t, chrome::tint("general")).clicked() { search = Some(t.to_string()); }
                        }
                    });
                    ui.separator();
                    if let Some(n) = v.raw["bookmarkCount"].as_u64() { ui.label(RichText::new(format!("{n} bookmarks")).color(MUTED)); }
                    ui.label(RichText::new(format!("Posted {}", v.raw["createDate"].as_str().unwrap_or(""))).color(MUTED));
                });
            }
        });

        if let (Some(reader), Some(page)) = (&mut v.reader, turn) {
            // A new page starts upright, at the same zoom.
            if reader.turn(ctx, page) { self.new_page(); }
            ctx.request_repaint();
        }
        if save {
            // Settings must not open underneath the viewer.
            close |= self.pixiv_needs_tagger(v.id);
            self.save_pixiv(ctx, v.id);
        }
        if let Some(tag) = search {
            self.switch_pixiv(false);
            self.pixiv.tags = format!("{tag} ");
            self.search_pixiv(ctx, tag, 1);
            return;
        }
        if !close { self.pixiv.view = Some(v); }
    }

    /// What replaces the grid while there is no usable Pixiv login.
    fn pixiv_login_notice(&mut self, ui: &mut Ui) -> bool {
        let ctx = ui.ctx().clone();
        let (mut recheck, mut settings) = (false, false);
        let (glyph, headline, detail): (&str, String, Option<String>) = match &self.pixiv.login {
            Login::Ready(_) => return false,
            Login::Idle | Login::Checking(_) => (egui_phosphor::regular::CIRCLE_NOTCH, "Looking for your Pixiv login…".into(), None),
            Login::Missing(m) => (egui_phosphor::regular::USER_CIRCLE, "Log in to Pixiv".into(), Some(m.clone())),
        };
        ui.add_space((ui.clip_rect().height() * 0.3).max(40.0));
        ui.vertical_centered(|ui| {
            ui.label(RichText::new(glyph).size(64.0).color(PIXIV_BLUE));
            ui.label(RichText::new(headline).size(28.0).strong());
            if let Some(d) = detail {
                ui.label(RichText::new(d).size(16.0).color(MUTED));
                ui.add_space(8.0);
                if ui.button("Check again").clicked() { recheck = true; }
                if ui.button("Login settings").clicked() { settings = true; }
            }
        });
        if recheck { self.check_login(&ctx); }
        if settings { (self.settings, self.browser.on, self.pixiv.on) = (true, false, false); self.settings_section = crate::settings::Section::Addon("pixiv"); }
        true
    }

    pub fn pixiv_page(&mut self, ctx: &egui::Context) {
        if domains::get(Site::Pixiv).is_empty() {
            if crate::settings::no_domain(ctx) { (self.settings, self.browser.on, self.pixiv.on) = (true, false, false); self.settings_section = crate::settings::Section::Addon("pixiv"); }
            return;
        }
        if matches!(self.pixiv.login, Login::Idle) { self.check_login(ctx); }
        if let Login::Checking(rx) = &self.pixiv.login {
            if let Ok(answer) = rx.try_recv() {
                self.pixiv.login = match answer { Ok(c) => Login::Ready(c.into()), Err(e) => Login::Missing(e) };
            }
        }
        if !self.pixiv.feed && !matches!(self.pixiv.login, Login::Checking(_) | Login::Idle) {
            // Without a login, `search_again` says how to get one and leaves the words in the box.
            if let Some(words) = self.pixiv.pending.take() { self.search_again(ctx, words); }
        }
        // The rating was changed elsewhere, such as in the Library: ask again before showing anything.
        if self.pixiv.feed && self.pixiv.asked.is_empty() && self.cookie().is_some() {
            self.search_pixiv(ctx, api::FEED.into(), 1);
        }
        if !self.pixiv.asked.is_empty() && self.pixiv.rated != self.max_rating {
            self.search_pixiv(ctx, self.pixiv.asked.clone(), self.pixiv.start);
        }
        let mut ask = vec![];
        while let Some(rx) = &self.pixiv.rx {
            match rx.try_recv() {
                Ok(Msg::Count(n)) => self.pixiv.got = n,
                Ok(Msg::Note(note)) => self.status = note,
                Ok(Msg::Artist(id, name)) => { self.pixiv.artists.insert(name.to_lowercase(), id); self.pixiv.artist = Some((id, name)); }
                // New uploads push artworks onto the next page, so some come twice.
                Ok(Msg::Post(p)) => if !self.pixiv.posts.iter().any(|x| x.id == p.id) {
                    // Only a search that found something is worth keeping.
                    if !self.pixiv.feed {
                        self.recent.add(true, &self.pixiv.asked);
                        self.recent.remember(&self.pixiv.complete.english);
                        self.recent.pictures.keep("pix", &self.pixiv.asked, &p.bytes, rating_level(&p.raw));
                    }
                    for t in tag_list(&p.raw) { self.pixiv.complete.known.insert(t.to_lowercase()); }
                    // Remembered so the artist can be searched by name.
                    if let Some((uid, name)) = artist_of(&p.raw) { self.pixiv.artists.insert(name.to_lowercase(), uid); }
                    ask.push(p.id);
                    self.pixiv.posts.push(p);
                },
                Ok(Msg::Failed(e)) => self.pixiv.error = e,
                Err(mpsc::TryRecvError::Disconnected) => {
                    let b = &mut self.pixiv;
                    b.rx = None;
                    if b.error.is_empty() { b.ended = b.got == 0; }
                }
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
        for id in ask { self.ask_danbooru(ctx, id); }
        while let Some(h) = self.pixiv.hires.as_ref().and_then(|d| d.1.try_recv().ok()) {
            if h.round != self.pixiv.round { continue; }
            let Some(p) = self.pixiv.posts.iter_mut().find(|p| p.id == h.id) else { continue };
            // The tile keeps its shape unless the first picture was a crop, so nothing moves for a sharper one.
            let shape = real_aspect(&h.bytes, p.aspect);
            if (shape / p.aspect - 1.0).abs() > 0.02 { p.aspect = shape; }
            p.hires = Some((format!("bytes://pixiv/{}-1200.jpg", h.id), h.bytes.into()));
        }
        while let Some((id, answer)) = self.pixiv.lookups.as_ref().and_then(|l| l.results.try_recv().ok()) {
            self.pixiv.asking.remove(&id);
            // A failed or stale lookup leaves it unknown; it is asked again when the artwork next shows up.
            if let Some(Ok(found)) = answer { self.pixiv.avail.insert(id, found); }
        }
        while let Some((id, state)) = self.pixiv.done.as_ref().and_then(|d| d.1.try_recv().ok()) {
            match &state {
                Saving::Done(warning, dan) => {
                    self.pixiv.linked.insert(id, *dan);
                    self.pixiv.avail.insert(id, Some(*dan));
                    if let Some(w) = warning { self.status = w.clone(); }
                }
                Saving::Have(dan) => {
                    self.pixiv.linked.insert(id, *dan);
                    self.pixiv.avail.insert(id, Some(*dan));
                    self.status = format!("Pixiv #{id} is already in your library (Danbooru #{dan})");
                }
                Saving::Missing(e) => { self.pixiv.avail.insert(id, None); self.status = format!("{e}."); }
                // Not a Danbooru post, so it is not linked to one.
                Saving::Local(note) => self.status = format!("{note}."),
                Saving::Failed(e) => self.status = format!("Could not save Pixiv #{id}: {e}"),
                Saving::Busy(_) => {}
            }
            self.pixiv.saving.insert(id, state);
        }
        while let Some((id, result)) = self.pixiv.hearts_done.as_ref().and_then(|d| d.1.try_recv().ok()) {
            self.pixiv.hearting.remove(&id);
            match result {
                Ok(bookmark) => { self.pixiv.hearts.insert(id, bookmark); }
                Err(e) => self.status = format!("Could not change the Heart on Pixiv #{id}: {e}"),
            }
        }
        egui::CentralPanel::default().show(ctx, |ui| {
            let (mut rating, mut wanted) = (self.max_rating, None);
            let mut open = None;
            let mut copy = None;
            let mut hearted = None;
            let mut by_search: Option<String> = None;
            // "Find artist", which searches on another site's tab.
            let sites = self.active_addons();
            let mut elsewhere = None;
            let mut more = false;
            let (mut recent_did, mut empty) = (recent::Chosen::default(), None);
            let mut go = if self.pixiv.feed { self.feed_bar(ui, &mut rating) } else { self.pixiv_bar(ui, &mut rating) };

            // Who the works belong to, while an artist is searched.
            if let Some((uid, name)) = self.pixiv.artist.clone().filter(|_| api::parse_artist(&self.pixiv.asked).is_some()) {
                ui.horizontal(|ui| {
                    ui.add_space(12.0);
                    ui.label(RichText::new(egui_phosphor::regular::USER_CIRCLE).size(22.0).color(chrome::tint("artist")));
                    ui.label(RichText::new(name).size(20.0).strong());
                    ui.label(RichText::new(format!("#{uid}")).color(MUTED));
                    ui.hyperlink_to("Open on Pixiv", format!("https://www.{}/users/{uid}", domains::get(Site::Pixiv)));
                });
                ui.add_space(4.0);
            }

            let out = egui::ScrollArea::vertical().id_salt(("pixiv", self.pixiv.feed, self.pixiv.round)).auto_shrink(false).show(ui, |ui| {
                if self.pixiv_login_notice(ui) { return; }
                // Offered while the box is empty and nothing is shown.
                if self.pixiv.asked.is_empty() && self.pixiv.tags.trim().is_empty() && self.pixiv.posts.is_empty() {
                    let c = &mut self.pixiv.complete;
                    let saved = &self.recent.pixiv_english;
                    // A few at a time: each answer repaints, which asks for the next ones.
                    for tag in self.recent.pixiv.iter().flat_map(|q| q.split_whitespace()).filter_map(foreign).filter(|t| !saved.contains_key(*t)) {
                        if c.asking.len() >= 4 { break; }
                        look_up(c, ui.ctx(), tag);
                    }
                    recent_did = recent::list(ui, "pix", &self.recent.pixiv, &|word| foreign(word)
                        .and_then(|t| saved.get(t).cloned().or_else(|| c.english.get(t).cloned().flatten())), &self.recent.pictures, self.max_rating);
                    if recent_did.run.is_some() { by_search = recent_did.run.take(); }
                }
                let width = ui.available_width() - 16.0;
                let screen = ui.clip_rect();
                let near = screen.expand2(vec2(0.0, AHEAD));
                let mut from = 0;
                // Each page is laid out on its own, so earlier tiles never move.
                while from < self.pixiv.posts.len() {
                    let page = self.pixiv.posts[from].page;
                    let count = self.pixiv.posts[from..].iter().take_while(|p| p.page == page).count();
                    ui.vertical_centered(|ui| ui.label(RichText::new(format!("- Page {page} -")).color(MUTED)));
                    let shapes = (from..from + count).map(|n| (n, self.pixiv.posts[n].aspect)).collect();
                    let tiles = pack(shapes, width, self.tile_scale);
                    let total = tiles.last().map_or(0, |t| t[2] + t[4]);
                    let o = ui.cursor().min;
                    ui.allocate_space(vec2(width, total as f32));
                    for [n, x, y, w, h] in tiles {
                        let r = Rect::from_min_size(o + vec2(x as f32, y as f32), vec2(w as f32, h as f32));
                        if !near.intersects(r) { continue; }
                        let p = &self.pixiv.posts[n];
                        self.visible.insert(p.uri.clone());
                        if let Some((u, _)) = &p.hires { self.visible.insert(u.clone()); }
                        if let Some(s) = &p.second { self.visible.insert(s.uri.clone()); }
                        if !screen.intersects(r) {
                            // Decoded (in the background) before it is scrolled to.
                            let _ = p.shown(ui.ctx(), r.size());
                            let _ = egui::Image::from_bytes(p.uri.clone(), p.bytes.clone()).load_for_size(ui.ctx(), r.size());
                            if let Some(s) = &p.second { let _ = egui::Image::from_bytes(s.uri.clone(), s.bytes.clone()).load_for_size(ui.ctx(), r.size()); }
                            continue;
                        }
                        // On screen: the original is fetched ahead.
                        if !is_ugoira(&p.raw) {
                            if let Some(cookie) = self.cookie() { self.pixiv.kept.want(p.id, || original_file(p.id, Some(cookie))); }
                        }
                        let p = &self.pixiv.posts[n];
                        let hover = ui.ctx().animate_bool(ui.id().with(("pixiv_post", p.id)), ui.rect_contains_pointer(r));
                        tile_shadow(ui, r, hover);
                        let tile = ui.interact(r, ui.id().with(("pixiv_open", p.id)), Sense::click());
                        if tile.clicked() { open = Some((n, r)); }
                        let (label, tip, ready) = self.pixiv_save_state(p.id);
                        tile.context_menu(|ui| {
                            menu::roomy(ui, 190.0);
                            // The artist is searched by user ID; the tags are Pixiv's, with no kinds.
                            let groups: Vec<(&str, Vec<(String, String)>)> = vec![
                                ("Artist", artist_of(&p.raw).map(|(uid, name)| (name, artist_query(uid))).into_iter().collect()),
                                ("Tag", tag_list(&p.raw).map(|t| (t.to_string(), t.to_string())).collect()),
                            ];
                            if let Some(q) = menu::browse_menu(ui, "Browse Pixiv", Some(logo()), &groups) { by_search = Some(q); }
                            let artists: Vec<(String, String)> = artist_of(&p.raw).map(|(uid, name)| (name, format!("pixiv#{uid}"))).into_iter().collect();
                            if let Some(found) = menu::find_artist_menus(ui, &sites, &artists) { elsewhere = Some(found); }
                            if self.pixiv_save_shown(p.id) && ui.add_enabled(ready, egui::Button::new(&label)).on_hover_text(&tip).on_disabled_hover_text(&tip).clicked() {
                                wanted = Some(p.id);
                                ui.close_menu();
                            }
                            // The original file, not the preview on the tile.
                            if ui.button(format!("{}  Find similar", egui_phosphor::regular::IMAGES)).clicked() {
                                by_search = Some(api::similar_word(p.id));
                                ui.close_menu();
                            }
                            let (heart, _, can) = self.pixiv_heart_state(p.id, &p.raw);
                            if ui.add_enabled(can, egui::Button::new(heart)).clicked() {
                                hearted = Some((p.id, p.raw.clone()));
                                ui.close_menu();
                            }
                            crate::share::copy_link_entry(ui, &format!("https://www.{}/artworks/{}", domains::get(Site::Pixiv), p.id));
                            if ui.button(format!("{}  Copy image", egui_phosphor::regular::COPY)).clicked() {
                                copy = Some(p.id);
                                ui.close_menu();
                            }

                        });
                        // A work of several pictures is two cards: the second peeks out up and to the right of the first.
                        let stack = p.second.as_ref().filter(|_| !is_ugoira(&p.raw));
                        // Where the first picture goes: the whole tile, or the lower left card of the stack.
                        let front = stack.map_or(r, |s| stack_back(ui, r, egui::Image::from_bytes(s.uri.clone(), s.bytes.clone()), fill_uv(s.aspect, r.width() / r.height()), &self.denoise));
                        ui.painter().rect_filled(front, 10.0, PANEL);
                        let uv = tile_uv(p.aspect, front, 1.0 + 0.05 * hover);
                        let (uri, bytes) = p.shown(ui.ctx(), front.size());
                        self.denoise.tile(ui, egui::Image::from_bytes(uri.to_string(), bytes.clone()), uv, front);
                        if stack.is_some() {
                            // How many pictures there are, on the card behind.
                            let at = pos2(r.right() - front.width() + 8.0, r.top() + 8.0);
                            stack_front(ui, front, at, p.raw["pageCount"].as_u64().unwrap_or(2));
                        }
                        // Larger than the 1200 pixel copy: made from the original. An animation has none.
                        let full = p.raw["width"].as_f64().unwrap_or(0.0).max(p.raw["height"].as_f64().unwrap_or(0.0)) as f32;
                        if let Some(side) = crate::sharp::wanted(ui.ctx(), r, full.min(1200.0), full).filter(|_| !is_ugoira(&p.raw) && stack.is_none()) {
                            if let Some(cookie) = self.cookie() {
                                let id = p.id;
                                // Made from the file being fetched ahead, once it is here, rather than downloading it again.
                                let have = self.pixiv.kept.get(id);
                                if have.is_some() || self.pixiv.kept.failed(id) {
                                    let source = || match have { Some(b) => menu::Source::Bytes(b), None => original_source(id, cookie) };
                                    if let Some(sharp) = self.sharp.get(ui.ctx(), &format!("pixiv/{id}"), side, source) {
                                        self.denoise.tile(ui, egui::Image::from_texture(sharp), tile_uv(p.aspect, r, 1.0 + 0.05 * hover), r);
                                    }
                                }
                            }
                        }
                        let title = p.raw["title"].as_str().filter(|t| !t.is_empty()).map_or_else(|| format!("#{}", p.id), String::from);
                        tile_strip(ui, r, hover, title, None, p.raw["createDate"].as_str().unwrap_or(""));

                        if is_ugoira(&p.raw) {
                            let (id, cookie) = (p.id, self.cookie());
                            let idle = self.pixiv.view.is_none() && self.open.is_none();
                            // The small zip: a tile does not need more.
                            let cache = self.pixiv.media.clone();
                            let load = move |progress: &player::Progress| load_ugoira(&cache, id, cookie, true, progress);
                            if !player::preview(&mut self.preview, idle, ui, format!("pix:{id}"), r, load) { player::badge(ui, r); }
                        }

                        // Wider for "Install Tagger".
                        let size = vec2(if self.pixiv_needs_tagger(p.id) { 136.0 } else { 92.0 }, 32.0);
                        // Top corner, clear of the title strip.
                        let at = Rect::from_min_size(r.right_top() + vec2(-size.x - 8.0, 8.0), size);
                        // In a child of its own: placing it directly would move where the next page is drawn.
                        if self.pixiv_save_shown(p.id) && chrome::site_button(&mut ui.new_child(egui::UiBuilder::new().max_rect(at)), size, 14.0, &label, ready, ready, self.pixiv_only(p.id).then(brand)).on_hover_text(tip).clicked() {
                            wanted = Some(p.id);
                        }
                        // The Heart sits left of Save, or in the corner when there is no Save button.
                        let right = if self.pixiv_save_shown(p.id) { at.left() - 6.0 } else { at.right() };
                        let spot = Rect::from_min_size(pos2(right - 32.0, at.top()), vec2(32.0, 32.0));
                        let (_, tip, can) = self.pixiv_heart_state(p.id, &p.raw);
                        let (on, sending) = (self.pixiv_heart(p.id, &p.raw).is_some(), self.pixiv.hearting.contains(&p.id));
                        if heart_button(ui, spot, on, sending, can).on_hover_text(tip).clicked() && can {
                            hearted = Some((p.id, p.raw.clone()));
                        }
                        if let Some(f) = self.saving_ugoira(p.id, &p.raw) {
                            player::bar(ui.painter(), Rect::from_min_size(at.left_bottom() + vec2(0.0, 4.0), vec2(at.width(), 5.0)), f);
                            ui.ctx().request_repaint_after(Duration::from_millis(100));
                        }
                    }
                    ui.add_space(12.0);
                    from += count;
                }

                let b = &self.pixiv;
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
                        let detail = if self.max_rating < 3 { "Check the spelling or use fewer tags. The rating limit may also be hiding matches." } else { "Check the spelling or use fewer tags." };
                        let title = format!("No results for “{}”", b.asked.trim());
                        empty = recent::nothing(ui, egui_phosphor::regular::MAGNIFYING_GLASS, &title, detail, &["Edit search", "Clear search"]);
                    } else {
                        ui.label("No more artworks.");
                    }
                } else if b.page >= PER_PAGE_LIMIT {
                    ui.label(format!("Page {PER_PAGE_LIMIT} is the limit. Narrow the search to see more."));
                } else if ui.button("Load more").clicked() {
                    more = true;
                }
            });

            // Load by itself only when the reader has scrolled further and reached the bottom.
            let b = &self.pixiv;
            let at = out.state.offset.y;
            let bottom = at + out.inner_rect.height() >= out.content_size.y - 200.0;
            if !b.asked.is_empty() && bottom && at > b.loaded_at + 1.0 && b.rx.is_none() && b.error.is_empty() && !b.ended && b.page < PER_PAGE_LIMIT {
                more = true;
            }

            if let Some(q) = recent_did.forget { self.recent.forget(true, &q); }
            if recent_did.clear { self.recent.clear(true); }
            if let Some(button) = empty {
                if button == 1 {
                    let b = &mut self.pixiv;
                    b.tags.clear();
                    b.asked.clear();
                    b.artist = None;
                    b.ended = false;
                }
                ui.memory_mut(|m| m.request_focus(egui::Id::new("pixiv_search")));
            }
            if more {
                let page = self.pixiv.page + u32::from(self.pixiv.error.is_empty());
                self.pixiv.loaded_at = out.state.offset.y;
                self.load_pixiv_page(ui.ctx(), page);
            }
            if let Some((n, from)) = open { self.view_pixiv(ui.ctx(), n, from); }
            if let Some(id) = wanted { self.save_pixiv(ui.ctx(), id); }
            if let Some((id, raw)) = hearted { self.heart_pixiv(ui.ctx(), id, &raw); }
            if let Some(id) = copy {
                match self.cookie() {
                    Some(cookie) => self.copy_image(ui.ctx(), original_source(id, cookie)),
                    None => self.status = api::LOGIN_HINT.into(),
                }
            }
            if rating != self.max_rating {
                self.set_rating(rating);
                go = Some((self.pixiv.asked.clone(), self.pixiv.start));
            }
            if let Some(q) = by_search {
                self.switch_pixiv(false);
                self.pixiv.tags = format!("{q} ");
                go = Some((q, 1));
            }
            if let Some((tags, page)) = go { self.search_pixiv(ui.ctx(), tags, page); }
            if let Some((site, query)) = elsewhere { self.browse_on(ui.ctx(), Some(site), query); }
        });
    }
}
