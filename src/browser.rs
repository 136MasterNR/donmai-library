//! The Browser tab: searches Danbooru through its JSON API. Save downloads a post into
//! the inbox, where the usual import picks it up.
use super::*;
use super::view::{pack, real_aspect, tile_shadow, tile_strip, tile_uv, AHEAD};
use base64::{engine::general_purpose::STANDARD, Engine};
use egui::{Key, Modifiers};
use serde_json::{json, Value};
use std::{collections::HashMap, io::Read, path::Path, sync::Arc, time::{Duration, Instant}};

const SITE: &str = "https://danbooru.donmai.us";
const PER_PAGE: &str = "40";
/// The highest page number a Basic account may ask for.
const PAGE_LIMIT: u32 = 1000;
/// The sorts the site can do: label, then the search term.
const SITE_SORTS: [(&str, &str); 3] = [("New", ""), ("Likes", "order:favcount"), ("Size", "order:filesize")];
/// Predicted tags below this confidence (0 to 100) are left out.
const AI_SCORE: u64 = 70;
pub const MAX_FILE: u64 = 100_000_000;
/// Posts with any of these tags never appear in the Browser. Empty the list to allow AI images again.
/// Filtered here rather than in the search, so it costs none of the site's tag limit.
const BLOCKED_TAGS: &[&str] = &["ai-generated", "ai-assisted"];

fn blocked(p: &Value) -> bool {
    words(p, "tag_string").any(|t| BLOCKED_TAGS.contains(&t))
}

pub struct Post { page: u32, id: u64, aspect: f32, uri: String, bytes: Arc<[u8]>, raw: Arc<Value> }

enum Saving { Busy(Arc<player::Progress>), Done(Option<String>), Failed(String) }

#[derive(Default)]
struct Complete {
    /// The word the suggestions are for, and when it was last changed.
    word: String, since: Option<Instant>,
    rx: Option<mpsc::Receiver<Result<(usize, Vec<(String, u64, u64)>), String>>>,
    /// Tag, category number, post count.
    hints: Vec<(String, u64, u64)>,
    /// How many of the typed words the suggestions replace.
    span: usize,
    picked: Option<usize>,
    /// When the box was last edited, while that edit may still start a search.
    pending: Option<Instant>,
    cache: HashMap<String, (usize, Vec<(String, u64, u64)>)>,
}

enum Msg { Note(String), Resolved(String), Count(usize), Post(Post), Failed(String) }

/// The post open in the viewer; `full` delivers the original once downloaded.
pub struct Viewing { id: u64, uri: String, bytes: Arc<[u8]>, raw: Arc<Value>, reveal: viewer::Reveal, player: Option<player::Player> }

#[derive(Default)]
pub struct Browser {
    pub view: Option<Viewing>,
    pub on: bool, tags: String, asked: String, page: u32, posts: Vec<Post>,
    rx: Option<mpsc::Receiver<Msg>>, error: String,
    /// The typed words still need turning into real tags.
    resolve: bool,
    /// The "Start from page" box.
    start: u32,
    /// The site has no more posts.
    ended: bool,
    /// How many posts the current page had on the site.
    got: usize,
    /// Scroll position when the last page was asked for; the next needs a scroll past it.
    loaded_at: f32,
    sort: usize,
    /// Tag categories seen so far, for colouring the search words.
    cats: HashMap<String, &'static str>,
    /// The rating limit the current results were asked with.
    rated: usize,
    /// Changes with every new search, so the view starts at the top again.
    round: u64,
    complete: Complete,
    saving: HashMap<u64, Saving>,
    /// Videos downloaded for this search. Kept until the search changes.
    media: player::Cache,
    /// Full pictures downloaded for this search.
    kept: full::Kept,
    done: Option<(mpsc::Sender<(u64, Saving)>, mpsc::Receiver<(u64, Saving)>)>,
}

/// Pictures\donmai-library\donmai-library.secret.json, never in the source folder.
fn secret_path() -> PathBuf { dirs::picture_dir().unwrap_or_default().join("donmai-library").join("donmai-library.secret.json") }

/// The Authorization header, or None to browse anonymously when there is no file.
fn auth() -> Result<Option<String>, String> {
    let bytes = match std::fs::read(secret_path()) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("Could not read the secret file: {e}")),
    };
    // The parse error is not shown, so nothing from the file ends up on screen.
    let v: Value = serde_json::from_slice(&bytes).map_err(|_| "The secret file is not valid JSON".to_string())?;
    match (v["login"].as_str(), v["api_key"].as_str()) {
        (Some(l), Some(k)) if !l.is_empty() && !k.is_empty() => Ok(Some(format!("Basic {}", STANDARD.encode(format!("{l}:{k}"))))),
        _ => Err("The secret file needs both \"login\" and \"api_key\"".into()),
    }
}

pub fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout(Duration::from_secs(120)).user_agent("donmai-library/0.1").build()
}

/// A GET on the site's API, signed in when there is a secret file.
static LIMIT: super::ratelimit::Limit = super::ratelimit::Limit::new("Danbooru");

pub fn api(path: &str, query: &[(&str, &str)]) -> Result<Value, String> {
    let mut request = agent().get(&format!("{SITE}/{path}")).timeout(Duration::from_secs(20));
    for (k, v) in query { request = request.query(k, v); }
    if let Some(a) = auth()? { request = request.set("Authorization", &a); }
    let body = LIMIT.run(|| request.call())?.into_reader();
    serde_json::from_reader(body).map_err(|e| e.to_string())
}

fn words<'a>(p: &'a Value, key: &str) -> impl Iterator<Item = &'a str> {
    p[key].as_str().unwrap_or("").split_whitespace()
}

/// "-explicit" and the like, written the way the site understands.
fn site_term(word: &str) -> String {
    match word.strip_prefix('-').and_then(|x| RATINGS.iter().find(|r| r.eq_ignore_ascii_case(x))) {
        Some(r) => format!("-rating:{}", r[..1].to_lowercase()),
        None => word.to_string(),
    }
}

/// Words that count toward the tag limit; ratings are free, a sort is not.
fn tag_count(tags: &str, sort: usize) -> usize {
    tags.split_whitespace().filter(|w| !site_term(w).trim_start_matches('-').starts_with("rating:")).count() + usize::from(sort != 0)
}

/// The rating filter as a search term, which does not count toward the tag limit.
fn rating_term(max: usize) -> &'static str {
    ["rating:g", "rating:g,s", "-rating:e", ""][max.min(3)]
}

/// A variant's address by its type name.
fn variant<'a>(p: &'a Value, kind: &str) -> Option<&'a str> {
    p["media_asset"]["variants"].as_array()?.iter().find(|v| v["type"] == kind)?["url"].as_str()
}

/// The playable file of a moving post: its address and extension. An ugoira's original is a
/// zip of frames, so the site's video sample of it is used.
pub fn moving(p: &Value) -> Option<(&str, &str)> {
    let (url, ext) = match p["file_ext"].as_str()? {
        ext @ ("mp4" | "webm") => (p["file_url"].as_str()?, ext),
        "zip" => {
            // Not every post lists its video in the same place.
            let video = |u: &&str| player::is_video(u);
            let url = variant(p, "sample").filter(video)
                .or_else(|| p["large_file_url"].as_str().filter(video))
                .or_else(|| p["media_asset"]["variants"].as_array()?.iter().filter_map(|v| v["url"].as_str()).find(video))?;
            (url, url.rsplit_once('.')?.1)
        }
        _ => return None,
    };
    player::is_video(url).then_some((url, ext))
}

/// Downloads a post's own file, for `full::Kept`. Image hosts get no Authorization header.
fn original_file(url: Option<String>) -> full::Download {
    Box::new(move |progress| {
        let response = agent().get(&url.ok_or("There is no file to download")?).call().map_err(|e| e.to_string())?;
        let mut bytes = vec![];
        player::copy(response, &mut bytes, MAX_FILE + 1, progress)?;
        Ok(bytes)
    })
}

/// The picture for a tile. The 720x720 one, but small images get no such variant: they show their
/// own file (it is under 720 pixels anyway) rather than the 180x180 preview, which looks blurry.
fn tile_url(p: &Value) -> Option<&str> {
    let side = p["image_width"].as_u64().unwrap_or(u64::MAX).max(p["image_height"].as_u64().unwrap_or(u64::MAX));
    let original = p["media_asset"]["variants"].as_array().and_then(|v| v.iter()
        .find(|v| v["type"] == "original" && matches!(v["file_ext"].as_str(), Some("jpg" | "jpeg" | "png" | "webp"))))
        .and_then(|v| v["url"].as_str());
    variant(p, "720x720")
        .or(if side <= 720 { original } else { None })
        // The sample of an ugoira is a video, not a picture.
        .or_else(|| variant(p, "sample").filter(|u| !player::is_video(u)))
        .or_else(|| variant(p, "360x360"))
        .or_else(|| p["preview_file_url"].as_str())
}

fn fetch(tags: &str, page: u32, max: usize, tx: &mpsc::Sender<Msg>, ctx: &egui::Context) -> Result<(), String> {
    let posts = api("posts.json", &[("tags", format!("{tags} {}", rating_term(max)).trim()), ("page", &page.to_string()), ("limit", PER_PAGE)])?;
    let agent = agent();
    let posts = posts.as_array().ok_or("Unexpected answer from the site")?;
    if tx.send(Msg::Count(posts.len())).is_err() { return Ok(()); }
    let titles = commentary_titles(posts).unwrap_or_else(|e| {
        let _ = tx.send(Msg::Note(format!("Titles could not be loaded: {e}")));
        HashMap::new()
    });
    for p in posts {
        let rating = p["rating"].as_str().unwrap_or("");
        if level(rating) > max || blocked(p) { continue; }
        let Some(id) = p["id"].as_u64() else { continue };
        // Some posts come without any picture for this account.
        let Some(url) = tile_url(p) else { continue };
        // Image hosts get no Authorization header.
        let mut bytes = vec![];
        let got = agent.get(url).call().ok().is_some_and(|r| r.into_reader().take(8_000_000).read_to_end(&mut bytes).is_ok());
        if !got { continue; }
        let ext = url.rsplit_once('.').map_or("jpg", |x| x.1);
        let aspect = p["image_width"].as_f64().unwrap_or(1.0).max(1.0) / p["image_height"].as_f64().unwrap_or(1.0).max(1.0);
        // The shape of the picture that was downloaded, which is not always the original's.
        let aspect = real_aspect(&bytes, aspect as f32);
        let post = Post { page, id, aspect, uri: format!("bytes://danbooru/{id}.{ext}"), bytes: bytes.into(), raw: {
            let mut raw = p.clone();
            if let Some(t) = titles.get(&id) { raw["commentary_title"] = json!(t); }
            Arc::new(raw)
        } };
        // A newer search has replaced this one.
        if tx.send(Msg::Post(post)).is_err() { break; }
        ctx.request_repaint();
    }
    Ok(())
}

/// The artist's own titles, by post ID, for a whole page in one request.
fn commentary_titles(posts: &[Value]) -> Result<HashMap<u64, String>, String> {
    let ids: Vec<String> = posts.iter().filter_map(|p| p["id"].as_u64()).map(|id| id.to_string()).collect();
    if ids.is_empty() { return Ok(HashMap::new()); }
    let found = api("artist_commentaries.json", &[("search[post_id]", &ids.join(",")), ("limit", "200")])?;
    Ok(found.as_array().ok_or("Unexpected answer from the site")?.iter()
        .filter_map(|c| {
            let title = c["original_title"].as_str()?.trim();
            if title.is_empty() { return None; }
            Some((c["post_id"].as_u64()?, title.to_string()))
        }).collect())
}

/// The artist's title, else who or what is in the picture, else the post number.
fn post_title(p: &Value, id: u64) -> String {
    if let Some(t) = p["commentary_title"].as_str() { return t.to_string(); }
    words(p, "tag_string_character").next().or_else(|| words(p, "tag_string_copyright").next())
        .map_or_else(|| format!("#{id}"), |t| t.replace('_', " "))
}

pub fn category(n: u64) -> &'static str {
    match n { 1 => "artist", 3 => "copyright", 4 => "character", 5 => "meta", _ => "general" }
}

/// Predicted tags for a picture, as (name, category, confidence).
fn ai_tags(asset: u64) -> Result<Vec<(String, &'static str, u64)>, String> {
    let found = api("ai_tags.json", &[
        ("search[media_asset_id]", &asset.to_string()),
        ("search[score]", &format!(">={AI_SCORE}")),
        ("only", "media_asset_id,score,tag[name,category]"),
        ("limit", "200"),
    ])?;
    Ok(found.as_array().ok_or("Unexpected answer from ai_tags")?.iter()
        // Checked again here, so another picture's tags can never be mixed in.
        .filter(|t| t["media_asset_id"].as_u64() == Some(asset))
        .filter_map(|t| {
            let score = t["score"].as_u64().filter(|&s| s >= AI_SCORE)?;
            let name = t["tag"]["name"].as_str().filter(|n| !n.starts_with("rating:"))?;
            Some((name.to_string(), category(t["tag"]["category"].as_u64().unwrap_or(0)), score))
        }).collect())
}

/// Writes the original file and its metadata into the inbox. Returns a warning, if any.
/// `own` is a picture already fetched from elsewhere and its extension; without it the site's file is used.
/// `pages` are the other pictures of a work of several, saved beside the first, which carries all the tags.
pub fn download(p: &Value, inbox: &Path, progress: &player::Progress, own: Option<(Vec<u8>, String)>, pages: Vec<(Vec<u8>, String)>) -> Result<Option<String>, String> {
    // A picture handed over was fetched by the Pixiv tab.
    let from = if own.is_some() { "pixiv" } else { "danbooru" };
    download_from(p, inbox, progress, from, own, pages)
}

/// `download`, naming the tab the picture was downloaded in.
pub fn download_from(p: &Value, inbox: &Path, progress: &player::Progress, from: &str, own: Option<(Vec<u8>, String)>, pages: Vec<(Vec<u8>, String)>) -> Result<Option<String>, String> {
    download_linked(p, inbox, progress, from, own, pages, None)
}

/// `download_from`, adding the links of the account the picture came from to its artist.
pub fn download_linked(p: &Value, inbox: &Path, progress: &player::Progress, from: &str, own: Option<(Vec<u8>, String)>, pages: Vec<(Vec<u8>, String)>, account: Option<&artist_links::Account>) -> Result<Option<String>, String> {
    let id = p["id"].as_u64().ok_or("The post has no ID")?;
    // Where to fetch from, unless the picture is already here.
    let (url, ext, sample) = match &own {
        // A video handed over was made from an ugoira's frames, so the site's MD5 is not for it.
        Some((_, ext)) => (None, ext.to_lowercase(), player::is_video(&format!(".{ext}"))),
        // An ugoira is saved as its video sample; the site's MD5 is for the zip, not for that.
        None if p["file_ext"].as_str() == Some("zip") => {
            let (url, ext) = moving(p).ok_or("This ugoira has no video version to save")?;
            (Some(url), ext.to_lowercase(), true)
        }
        None => (Some(p["file_url"].as_str().ok_or("This account cannot download the file")?), p["file_ext"].as_str().unwrap_or("").to_lowercase(), false),
    };
    if !matches!(ext.as_str(), "jpg" | "jpeg" | "png" | "gif" | "webp" | "mp4" | "webm") { return Err(format!("The library cannot show .{ext} files")); }

    let (mut ai, warning) = match p["media_asset"]["id"].as_u64().ok_or_else(|| "no media asset".to_string()).and_then(ai_tags) {
        Ok(t) => (t, None),
        Err(e) => (vec![], Some(format!("Saved #{id} without AI tags: {e}"))),
    };
    let rating = p["rating"].as_str().unwrap_or("");

    let (bytes, size) = match own {
        // A video's size is taken from the post.
        Some((bytes, _)) if sample => (bytes, None),
        Some((bytes, _)) => {
            // The size is that of this file, which may not be the one the site has.
            let size = image::ImageReader::new(std::io::Cursor::new(&bytes)).with_guessed_format().ok().and_then(|r| r.into_dimensions().ok())
                .ok_or("The downloaded file is not a picture")?;
            (bytes, Some(size))
        }
        None => {
            let mut bytes = vec![];
            let response = agent().get(url.ok_or("There is no file to download")?).call().map_err(|e| e.to_string())?;
            player::copy(response, &mut bytes, MAX_FILE + 1, progress)?;
            (bytes, None)
        }
    };
    if bytes.len() as u64 > MAX_FILE { return Err("The file is too large".into()); }
    let md5 = format!("{:x}", md5::compute(&bytes));
    let differs = !sample && p["md5"].as_str().is_some_and(|m| !m.eq_ignore_ascii_case(&md5));
    if differs && size.is_none() { return Err("The download was damaged".into()); }
    let warning = if differs { Some(format!("Saved #{id}, but the {} file differs from the one Danbooru's tags describe", match from { "pixiv" => "Pixiv", "x" => "X", "pawchive" => "Pawchive", _ => "nhentai" })) } else { warning };
    let (width, height) = match size { Some((w, h)) => (json!(w), json!(h)), None => (p["image_width"].clone(), p["image_height"].clone()) };

    let mut tags = serde_json::Map::new();
    let have: HashSet<&str> = words(p, "tag_string").collect();
    ai.retain(|t| !have.contains(t.0.as_str()));
    for c in CATS {
        let mut list: Vec<&str> = words(p, &format!("tag_string_{c}")).collect();
        list.extend(ai.iter().filter(|t| t.1 == c).map(|t| t.0.as_str()));
        tags.insert(c.into(), json!(list));
    }
    let (artists, unlinked) = artist_links::records(words(p, "tag_string_artist"), account);
    let warning = warning.or_else(|| unlinked.map(|e| format!("Saved #{id}, but {e}")));
    let file = format!("{id}.{ext}");
    let (page_files, page_meta) = extra_pages(id, pages)?;
    let mut meta = json!({
        "schema": 3, "post_id": id, "file": file, "md5": md5, "title": p["commentary_title"].as_str().unwrap_or(""),
        "rating": rating, "width": width, "height": height, "file_size": bytes.len(),
        "score": p["score"], "fav_count": p["fav_count"], "source": p["source"], "uploader_id": p["uploader_id"],
        "posted_at": p["created_at"], "saved_at": settings::stamp().replace(" UTC", "Z").replacen(' ', "T", 1),
        "tags": tags, "artists": artists, "downloaded_from": from,
        // Which of the tags above were predicted, and how confidently.
        "ai_tags": ai.iter().map(|t| json!({ "name": t.0, "category": t.1, "score": t.2 })).collect::<Vec<_>>(),
        "user": {},
    });
    // Where it was saved from, when that is not Danbooru itself.
    if let Some(from) = p["saved_from"].as_str() { meta["saved_from"] = json!(from); }
    // Which Pixiv artwork it is, for completing a manga later: `source` does not always say.
    if let Some(artwork) = p["pixiv_id"].as_u64() { meta["pixiv_id"] = json!(artwork); }
    if !page_files.is_empty() {
        if let (Some(m), Some(x)) = (meta.as_object_mut(), page_meta.as_object()) { m.extend(x.clone()); }
    }

    let write = || -> std::io::Result<()> {
        std::fs::create_dir_all(inbox)?;
        // The other pictures first: the first one and the record are what the import waits for.
        write_pages(inbox, &page_files)?;
        std::fs::write(inbox.join(&file), &bytes)?;
        // The JSON appears last and all at once, so the import never sees half a pair.
        let tmp = inbox.join(format!("{id}.json.tmp"));
        std::fs::write(&tmp, serde_json::to_vec_pretty(&meta)?)?;
        std::fs::rename(tmp, inbox.join(format!("{id}.json")))
    };
    write().map_err(|e| format!("Could not write to the inbox: {e}"))?;
    Ok(warning)
}

/// Suggestions for the longest end of the typed words that has any, with how many words that is.
fn suggest_phrase(words: &[String]) -> Result<(usize, Vec<(String, u64, u64)>), String> {
    for k in (1..=words.len()).rev() {
        let hits = suggest(&words[words.len() - k..].join("_"))?;
        if !hits.is_empty() { return Ok((k, hits)); }
    }
    Ok((0, vec![]))
}

/// The tag with exactly this name or alias, as the site names it.
fn exact_tag(name: &str) -> Option<String> {
    if let Some(known) = tagcache::get("dan:exact", name) { return known.as_str().map(String::from); }
    // A failed lookup is not remembered.
    let found = api("tags.json", &[("search[name_or_alias_matches]", name), ("search[post_count]", ">0"), ("limit", "1")]).ok()?;
    let tag = found[0]["name"].as_str().map(String::from);
    tagcache::put("dan:exact", name, json!(tag));
    tag
}

/// How many tags a search may have.
fn tag_limit() -> usize { if secret_path().exists() { 3 } else { 2 } }

fn suggest(word: &str) -> Result<Vec<(String, u64, u64)>, String> {
    let found = api("autocomplete.json", &[("search[query]", word), ("search[type]", "tag_query"), ("limit", "10")])?;
    Ok(found.as_array().ok_or("Unexpected answer from the site")?.iter()
        .filter_map(|h| Some((h["value"].as_str()?.to_string(), h["category"].as_u64().unwrap_or(0), h["post_count"].as_u64().unwrap_or(0))))
        .collect())
}

/// The real tag nearest to a typed word: the tag or alias itself, else the most used
/// tag starting with it, else the most used one containing it.
fn closest(word: &str) -> Option<String> {
    if let Some(known) = tagcache::get("dan:closest", word) { return known.as_str().map(String::from); }
    let tries = [("search[name_or_alias_matches]", word.to_string()), ("search[name_matches]", format!("{word}*")), ("search[name_matches]", format!("*{word}*"))];
    let mut failed = false;
    let found = tries.iter().find_map(|(key, pattern)| match api("tags.json", &[(*key, pattern.as_str()), ("search[order]", "count"), ("search[post_count]", ">0"), ("limit", "1")]) {
        Ok(found) => found[0]["name"].as_str().map(String::from),
        Err(_) => { failed = true; None }
    });
    if !failed { tagcache::put("dan:closest", word, json!(found)); }
    found
}

/// Converts each plain word; ratings, other metatags and wildcards are left as typed.
fn resolve(typed: &str, known: &HashSet<String>) -> String {
    // Words that spell one tag together ("spice and wolf") are joined first.
    let typed = phrase::merge(typed, &mut |t| known.contains(t) || exact_tag(t).is_some());
    typed.split_whitespace().map(|w| {
        let w = w.to_lowercase();
        let bare = w.trim_start_matches(['-', '~']);
        if bare.is_empty() || bare.contains([':', '*']) || known.contains(bare) || site_term(&w) != w { return w; }
        let operator = &w[..w.len() - bare.len()];
        closest(bare).map_or_else(|| w.clone(), |t| format!("{operator}{t}"))
    }).collect::<Vec<_>>().join(" ")
}

impl Browser {
    /// What the results on screen were searched for; empty before a search.
    pub fn searched(&self) -> &str { &self.asked }

    /// The number of the search on screen; each new one has its own.
    pub fn round(&self) -> u64 { self.round }

    /// The post open in the viewer.
    pub fn opened_post(&self) -> Option<u64> { self.view.as_ref().map(|v| v.id) }

    /// Fetching ahead waits while a page of results is still coming in.
    pub fn end_frame(&mut self, ctx: &egui::Context) { self.kept.end_frame(ctx, self.rx.is_some()); }
}

impl App {
    pub fn open_browser(&mut self, ctx: &egui::Context) {
        self.leave_addon_tabs();
        (self.browser.on, self.settings) = (true, false);
        // Nothing is searched until asked; the box is ready to type in.
        if self.browser.asked.is_empty() { chrome::focus_when_drawn(ctx, egui::Id::new("browser_search")); }
    }

    /// Back to waiting for a query.
    pub fn clear_browser(&mut self, ctx: &egui::Context) {
        let b = &mut self.browser;
        for p in b.posts.drain(..) { ctx.forget_image(&p.uri); }
        b.tags.clear();
        b.media = Default::default();
        b.complete.pending = None;
        b.asked.clear();
        b.kept.leave();
        b.kept = Default::default();
        b.error.clear();
        (b.rx, b.page, b.start, b.ended) = (None, 0, 1, false);
    }

    /// A new search: drops what is shown and loads from `page`.
    /// A search asked for from elsewhere, such as a library tile's menu.
    pub fn search_for(&mut self, ctx: &egui::Context, tag: String) {
        self.browser.view = None;
        self.browser.tags = format!("{tag} ");
        self.search_site(ctx, tag, 1);
    }

    fn search_site(&mut self, ctx: &egui::Context, tags: String, page: u32) {
        if tags.trim().is_empty() || self.search_link(ctx, &tags) { return; }
        for p in self.browser.posts.drain(..) { ctx.forget_image(&p.uri); }
        let b = &mut self.browser;
        if b.asked != tags {
            b.media = Default::default();
            b.kept.leave();
            b.kept = Default::default();
        }
        b.rated = self.max_rating;
        let page = page.clamp(1, PAGE_LIMIT);
        (b.asked, b.start, b.ended, b.loaded_at, b.round, b.resolve) = (tags, page, false, -1.0, b.round + 1, true);
        self.load_page(ctx, page);
    }

    /// Adds one page to what is already shown.
    fn load_page(&mut self, ctx: &egui::Context, page: u32) {
        let (tx, rx) = mpsc::channel();
        let b = &mut self.browser;
        (b.page, b.rx, b.got) = (page, Some(rx), 0);
        b.error.clear();
        // The library's own tags are filed as "meta" and may not exist on the site.
        let known: HashSet<String> = b.cats.keys().cloned().chain(self.known.iter().filter(|k| *k.1 != "meta").map(|k| k.0.clone())).collect();
        let (typed, resolving, sort) = (b.asked.clone(), b.resolve, SITE_SORTS[b.sort].1);
        let (max, ctx) = (self.max_rating, ctx.clone());
        std::thread::spawn(move || {
            // A post number: that post alone, not words to be turned into tags.
            if let Some(id) = crate::share::post_id(&typed, crate::share::DANBOORU_DIGITS) {
                if page > 1 { let _ = tx.send(Msg::Count(0)); }
                else if let Err(e) = fetch(&format!("id:{id}"), 1, max, &tx, &ctx) { let _ = tx.send(Msg::Failed(e)); }
                drop(tx);
                ctx.request_repaint();
                return;
            }
            let typed = if resolving {
                let real = resolve(&typed, &known);
                let _ = tx.send(Msg::Resolved(real.clone()));
                real
            } else {
                typed
            };
            // Only now is it known how many tags the words make.
            if resolving && tag_count(&typed, 0) > tag_limit() {
                let _ = tx.send(Msg::Note(format!("Danbooru allows {} tags per search here", tag_limit())));
                drop(tx);
                ctx.request_repaint();
                return;
            }
            let asked: Vec<String> = typed.split_whitespace().map(site_term).collect();
            let tags = format!("{} {sort}", asked.join(" ")).trim().to_string();
            if let Err(e) = fetch(&tags, page, max, &tx, &ctx) { let _ = tx.send(Msg::Failed(e)); }
            drop(tx);
            ctx.request_repaint();
        });
    }

    fn save_post(&mut self, ctx: &egui::Context, id: u64, raw: Arc<Value>) {
        let tx = self.browser.done.get_or_insert_with(mpsc::channel).0.clone();
        let progress = Arc::new(player::Progress::default());
        self.browser.saving.insert(id, Saving::Busy(progress.clone()));
        let (inbox, ctx) = (self.inbox.clone(), ctx.clone());
        std::thread::spawn(move || {
            let state = match download(&raw, &inbox, &progress, None, vec![]) { Ok(w) => Saving::Done(w), Err(e) => Saving::Failed(e) };
            let _ = tx.send((id, state));
            ctx.request_repaint();
        });
    }

    /// The same bar as the Library's: actions at the end, coloured words, suggestions beside the text.
    /// Returns the page to search from, if a search was asked for.
    fn browser_bar(&mut self, ui: &mut Ui, rating: &mut usize) -> Option<(String, u32)> {
        use egui_phosphor::regular as icon;
        let id = egui::Id::new("browser_search");
        let c = &mut self.browser.complete;
        if let Some(answer) = c.rx.as_ref().and_then(|r| r.try_recv().ok()) {
            c.rx = None;
            match answer {
                Ok((span, found)) => {
                    for h in &found { self.browser.cats.insert(h.0.clone(), category(h.1)); }
                    tagcache::put("dan:phrase", &c.word, json!((span, &found)));
                    c.cache.insert(c.word.clone(), (span, found.clone()));
                    (c.hints, c.span, c.picked) = (found, span, None);
                }
                // Not remembered, so typing the word again asks again.
                Err(e) => {
                    c.pending = None;
                    self.status = format!("Tag suggestions failed: {e}");
                }
            }
        }
        let (mut take, mut go) = (None, None);
        let mut edited = false;
        if ui.memory(|m| m.has_focus(id)) && !c.hints.is_empty() {
            let n = c.hints.len().min(5);
            ui.input_mut(|i| {
                if i.consume_key(Modifiers::NONE, Key::ArrowDown) { c.picked = Some(c.picked.map_or(0, |k| (k + 1) % n)); }
                if i.consume_key(Modifiers::NONE, Key::ArrowUp) { c.picked = Some(c.picked.map_or(n - 1, |k| (k + n - 1) % n)); }
                if i.consume_key(Modifiers::NONE, Key::Tab) { take = Some(c.picked.unwrap_or(0)); }
                if c.picked.is_some() && i.consume_key(Modifiers::NONE, Key::Enter) { take = c.picked; }
            });
        }
        // Words that make one known tag together count once.
        let used = tag_count(&phrase::merge(&self.browser.tags, &mut |t| self.browser.cats.contains_key(t)), self.browser.sort);
        let limit = tag_limit();
        let (mut search, mut clear) = (false, false);
        // Pasted text is searched at once: with the box focused it replaces nothing by itself, and with
        // nothing focused it fills the box. Looked at as the event arrives, not guessed from the text afterwards.
        let paste = ui.input(|i| i.events.iter().find_map(|e| if let egui::Event::Paste(t) = e { Some(t.clone()) } else { None })).filter(|t| !t.trim().is_empty());
        let focused = ui.memory(|m| m.has_focus(id));
        let loose_paste = paste.clone().filter(|_| !focused && !ui.ctx().wants_keyboard_input() && self.browser.view.is_none());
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
                    let before = self.browser.start;
                    let r = ui.add(egui::DragValue::new(&mut self.browser.start).range(1..=PAGE_LIMIT).prefix("Page "))
                        .on_hover_text("Start from page");
                    let dragged = view::page_drag(ui, &r, &mut self.browser.start, before, PAGE_LIMIT);
                    if dragged || (r.lost_focus() && ui.input(|x| x.key_pressed(Key::Enter))) { go = Some((self.browser.asked.clone(), self.browser.start)); }
                    ui.separator();
                    ui.scope(|ui| {
                        ui.visuals_mut().widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
                        let sorter = egui::ComboBox::from_id_salt("browser_sort")
                            .selected_text(format!("{}  {}", icon::SORT_DESCENDING, SITE_SORTS[self.browser.sort].0))
                            .show_ui(ui, |ui| for (n, s) in SITE_SORTS.iter().enumerate() {
                                if ui.selectable_value(&mut self.browser.sort, n, s.0).clicked() { search = true; }
                            }).response;
                        if view::reset_click(ui, &sorter) && self.browser.sort != 0 { self.browser.sort = 0; search = true; }
                        ui.separator();
                        let rater = egui::ComboBox::from_id_salt("browser_rating")
                            .selected_text(format!("{}  {}", icon::EYE, RATINGS[*rating]))
                            .show_ui(ui, |ui| for (n, s) in RATINGS.iter().enumerate() { ui.selectable_value(rating, n, format!("Up to {s}")); })
                            .response.on_hover_text("Highest rating to show. Right-click for Sensitive");
                        if view::reset_click(ui, &rater) { *rating = crate::DEFAULT_RATING; }
                    });
                    ui.separator();
                    ui.label(RichText::new(format!("{used}/{limit}")).size(12.0).color(if used > limit { Color32::LIGHT_RED } else { MUTED }))
                        .on_hover_text("Tags used of the site's limit");
                    if (!self.browser.tags.is_empty() || !self.browser.asked.is_empty())
                        && ui.add(flat(icon::X)).on_hover_text("Clear search (or right-click the bar)").clicked() {
                        clear = true;
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.label(RichText::new(icon::MAGNIFYING_GLASS).size(22.0));
                        let c = &self.browser.complete;
                        let typed = ui.fonts(|f| f.layout_no_wrap(self.browser.tags.clone(), FontId::proportional(18.0), Color32::WHITE).size().x);
                        let room = if c.hints.is_empty() { ui.available_width() } else { (typed + 14.0).min(ui.available_width() * 0.6) };
                        let cats = &self.browser.cats;
                        let mut layouter = |ui: &Ui, text: &str, _wrap: f32| {
                            let mut job = egui::text::LayoutJob::default();
                            for part in text.split_inclusive(char::is_whitespace) {
                                let word = part.trim_end();
                                let plain = egui::TextFormat { font_id: FontId::proportional(18.0), color: ui.visuals().text_color(), ..Default::default() };
                                let mut f = plain.clone();
                                if let Some(cat) = cats.get(&word.trim_start_matches(['-', '~']).to_lowercase()) {
                                    let tint = chrome::tint(cat);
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
                        let r = ui.add(egui::TextEdit::singleline(&mut self.browser.tags).id(id).lock_focus(true).frame(false)
                            .font(FontId::proportional(18.0)).hint_text("Search Danbooru tags").desired_width(room).min_size(vec2(room, 36.0))
                            .vertical_align(egui::Align::Center).layouter(&mut layouter));
                        edited |= r.changed();
                        if take.is_none() && r.lost_focus() && ui.input(|x| x.key_pressed(Key::Enter)) {
                            search = true;
                            // Enter finishes the last word, so it is not offered as a suggestion again.
                            if !self.browser.tags.trim().is_empty() && !self.browser.tags.ends_with(' ') { self.browser.tags.push(' '); }
                        }
                        if !c.hints.is_empty() { chrome::suggestion_divider(ui); }
                        ui.spacing_mut().item_spacing.x = 4.0;
                        for (k, (tag, cat, count)) in c.hints.iter().take(5).enumerate() {
                            if k > 0 && ui.available_width() < 170.0 { break; }
                            let next = k == c.picked.unwrap_or(0);
                            let word = chrome::suggestion(ui, &tag.replace('_', " "), chrome::tint(category(*cat)), next);
                            if word.on_hover_text(format!("{count} posts")).clicked() { take = Some(k); }
                            if next { ui.label(RichText::new("Tab").size(11.0).color(MUTED)); ui.add_space(8.0); }
                        }
                    });
                }));
            chrome::search_outline(ui, bar.response.rect, id);
            clear |= ui.rect_contains_pointer(bar.response.rect) && !view::over_reset_button(ui.ctx()) && ui.input(|i| i.pointer.secondary_clicked());
        });
        ui.add_space(6.0);
        if clear {
            self.clear_browser(ui.ctx());
            ui.memory_mut(|m| m.request_focus(id));
        }

        if let Some(text) = loose_paste {
            self.browser.tags = format!("{} ", phrase::tidy(&text));
            ui.memory_mut(|m| m.request_focus(id));
            search = true;
        } else if pasted {
            self.browser.tags = format!("{} ", phrase::tidy(&self.browser.tags));
            search = true;
        }
        let c = &mut self.browser.complete;
        if let Some(tag) = take.and_then(|k| c.hints.get(k)).map(|h| h.0.clone()) {
            self.browser.tags = phrase::replace_tail(&self.browser.tags, c.span, &tag);
            // A suggestion that was picked, by click or key, is searched straight away.
            search = true;
            edited = true;
            ui.memory_mut(|m| m.request_focus(id));
            if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), id) {
                let end = egui::text::CCursor::new(self.browser.tags.chars().count());
                state.cursor.set_char_range(Some(egui::text::CCursorRange::one(end)));
                state.store(ui.ctx(), id);
            }
        }

        // The words being typed that could together be one tag, such as "spice and wolf".
        let run = phrase::trailing(&self.browser.tags);
        let lookup = run.join("_");
        let finished = self.browser.tags.ends_with(' ');
        let mut word = if finished { String::new() } else { lookup.clone() };
        if edited { c.pending = Some(Instant::now()); }
        // A valid tag searches by itself, whether typed or completed.
        if let Some(edit) = c.pending {
            let text = self.browser.tags.trim().to_lowercase();
            let raw = text.split(' ').next_back().unwrap_or("");
            let last = raw.trim_start_matches(['-', '~']);
            let hits = c.cache.get(&lookup);
            // The tag the end of the text would be: "spice_and_wolf" for "spice and wolf".
            let tail = |span: usize| run[run.len().saturating_sub(span)..].join("_");
            let exact = hits.is_some_and(|(span, h)| *span > 0 && h.iter().any(|h| h.0 == tail(*span)));
            // "-explicit" and the like are not tags, but are complete as written.
            let rating = site_term(raw) != raw;
            if last.is_empty() || text == self.browser.asked.to_lowercase() {
                c.pending = None;
            } else if rating || (finished && (exact || self.browser.cats.contains_key(last) || self.known.get(last).is_some_and(|k| *k != "meta"))) {
                search = true;
            } else if finished {
                // Finished before its suggestions came: look it up, so it can be judged.
                if hits.is_none() { word = lookup.clone(); } else { c.pending = None; }
            } else if exact {
                // While longer tags begin the same way, wait in case one of those is meant.
                let longer = hits.is_some_and(|(span, h)| { let t = tail(*span); h.iter().any(|h| h.0 != t && h.0.starts_with(&t)) });
                let wait = Duration::from_millis(if longer { 800 } else { 0 }).saturating_sub(edit.elapsed());
                if wait.is_zero() { search = true; } else { ui.ctx().request_repaint_after(wait); }
            }
        }
        if word != c.word {
            (c.word, c.since, c.rx, c.picked) = (word, Some(Instant::now()), None, None);
            c.hints.clear();
            if let Some((span, known)) = c.cache.get(&c.word) { (c.hints, c.span, c.since) = (known.clone(), *span, None); }
            else if let Some(kept) = tagcache::get("dan:phrase", &c.word).and_then(|v| serde_json::from_value::<(usize, Vec<(String, u64, u64)>)>(v).ok()) {
                // Remembered from an earlier run.
                (c.hints, c.span, c.since) = (kept.1.clone(), kept.0, None);
                c.cache.insert(c.word.clone(), kept);
            } else if let Some((span, near)) = phrase::preview(&c.cache, &c.word, |h, w| h.0.starts_with(w)) {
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
                std::thread::spawn(move || { let _ = tx.send(suggest_phrase(&words)); ctx.request_repaint(); });
            } else {
                ui.ctx().request_repaint_after(wait);
            }
        }

        if search {
            c.pending = None;
            if self.browser.tags.trim().is_empty() {
                self.status = "Type a tag to search".into();
                ui.memory_mut(|m| m.request_focus(id));
            } else {
                go = Some((self.browser.tags.trim().to_string(), 1));
            }
        }
        go
    }

    /// Save button label, tooltip and whether it can be pressed.
    fn save_state(&self, id: u64) -> (String, String, bool) {
        use egui_phosphor::regular as icon;
        let text = |glyph: &str, word: &str| format!("{glyph}  {word}");
        if self.items.iter().any(|i| i.id == id) { return (text(icon::CHECK, "Saved"), "In your library".into(), false); }
        match self.browser.saving.get(&id) {
            Some(Saving::Busy(p)) => (text(icon::CIRCLE_NOTCH, &p.fraction().map_or_else(|| "Saving…".to_string(), |f| format!("{:.0}%", f * 100.0))), "Downloading".into(), false),
            Some(Saving::Done(_)) => (text(icon::CLOCK, "Queued"), "Waiting for the import".into(), false),
            Some(Saving::Failed(e)) => (text(icon::ARROW_CLOCKWISE, "Retry"), e.clone(), true),
            None => (text(icon::DOWNLOAD_SIMPLE, "Save"), "Save to your library".into(), true),
        }
    }

    /// How far a video being saved has downloaded.
    fn saving_video(&self, id: u64, raw: &Value) -> Option<f32> {
        match self.browser.saving.get(&id) { Some(Saving::Busy(p)) if moving(raw).is_some() => Some(p.fraction().unwrap_or(0.0)), _ => None }
    }

    /// Opens an online post in the viewer, growing out of its tile.
    fn view_post(&mut self, ctx: &egui::Context, n: usize, from: Rect) {
        let hovered = player::take_preview(&mut self.preview, &format!("dan:{}", self.browser.posts[n].id));
        let p = &self.browser.posts[n];
        let (send, full) = mpsc::channel();
        let progress = Arc::new(player::Progress::default());
        let shared = progress.clone();
        let url = p.raw["file_url"].as_str().map(String::from);
        let limit = ctx.input(|x| x.max_texture_side) as u32;
        let repaint = ctx.clone();
        let video = moving(&p.raw).map(|(u, e)| (u.to_string(), e.to_string()));
        let still = video.is_none();
        // A video already loading on the tile carries on here.
        let (cache, key) = (self.browser.media.clone(), format!("dan:{}", p.id));
        let player = video.map(|(u, e)| match hovered {
            Some(mut player) => { player.promote(ctx); player }
            None => player::Player::new(ctx, move |progress| player::keep(&cache, key, || player::Media::download(&u, &e, progress))),
        });
        let (kept, post) = (self.browser.kept.clone(), p.id);
        if still && kept.get(post).is_some() { progress.complete(); }
        std::thread::spawn(move || {
            // Failed downloads fail to decode, and the preview stays.
            if !still { return; }
            // Already here, on its way from the tile, or fetched now.
            let Some(bytes) = kept.wait(post, &shared, original_file(url)) else { return };
            let Ok(mut img) = image::load_from_memory(&bytes) else { kept.forget(post); return };
            if img.width() > limit || img.height() > limit { img = img.resize(limit, limit, image::imageops::FilterType::Triangle); }
            let rgba = img.into_rgba8();
            let size = [rgba.width() as usize, rgba.height() as usize];
            let _ = send.send(egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()));
            repaint.request_repaint();
        });
        self.browser.view = Some(Viewing { id: p.id, uri: p.uri.clone(), bytes: p.bytes.clone(), raw: p.raw.clone(), reveal: viewer::Reveal::new(progress, full, !still), player });
        (self.flip, self.origin, self.opened, self.tapped) = (false, Some(from), None, None);
        (self.zoom, self.pan) = (1.0, Default::default());
    }

    /// Opens a post of the current results again, for Back and Forward. There is no tile to grow out of.
    pub fn reopen_post(&mut self, ctx: &egui::Context, id: u64) {
        let Some(n) = self.browser.posts.iter().position(|p| p.id == id) else { return };
        self.view_post(ctx, n, Rect::NOTHING);
        self.origin = None;
    }

    /// The Library's viewer for an online post: Save takes the place of editing and delete.
    pub fn browser_overlay(&mut self, ctx: &egui::Context) {
        use egui_phosphor::regular as icon;
        let Some(mut v) = self.browser.view.take() else { return };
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
        let size = vec2(v.raw["image_width"].as_f64().unwrap_or(1.0).max(1.0) as f32, v.raw["image_height"].as_f64().unwrap_or(1.0).max(1.0) as f32);

        egui::Area::new(egui::Id::new("post_viewer")).order(egui::Order::Middle).fixed_pos(all.min).show(ctx, |ui| {
            ui.set_clip_rect(all);
            ui.allocate_rect(all, Sense::click_and_drag());
            if let Some(shot) = &self.shot {
                let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                ui.painter().image(shot.id(), all, uv, Color32::from_white_alpha((255.0 * t) as u8));
            }
            // Darker when there is no blurred picture to stand on.
            ui.painter().rect_filled(all, 0.0, Color32::from_black_alpha((if self.shot.is_some() { 80.0 } else { 225.0 } * t) as u8));
            self.viewer(ui, size, stage, t, &mut close, |app, ui, at| {
                if let Some(frame) = v.player.as_mut().and_then(|p| p.frame(ui.ctx())) { return Some(frame); }
                if let Some(bytes) = app.browser.kept.get(v.id) { app.translator.show(crate::translate::Pic::bytes(bytes, Some(v.id))); }
                let (full, lit) = v.reveal.step(ui.ctx(), t >= 1.0);
                if full.is_some() { return full; }
                app.lit = lit;
                app.visible.insert(v.uri.clone());
                match egui::Image::from_bytes(v.uri.clone(), v.bytes.clone()).load_for_size(ui.ctx(), at.size()) {
                    Ok(egui::load::TexturePoll::Ready { texture }) => Some(texture),
                    _ => None,
                }
            });

            let (seen, on) = self.side_handle(ui, all, edge);

            // A video has no still picture to copy.
            if self.copy_button(ui, stage, seen, on, v.player.is_none()) {
                // The file if it is already here, else fetched again.
                let source = self.browser.kept.get(v.id).map(menu::Source::Bytes)
                    .or_else(|| v.raw["file_url"].as_str().or_else(|| v.raw["large_file_url"].as_str()).map(|u| menu::Source::Url(u.to_string())));
                match source {
                    Some(source) => self.copy_image(ui.ctx(), source),
                    None => self.status = "There is no file to copy".into(),
                }
            }

            if self.share_button(ui, stage, seen, on) { self.share_link(ui.ctx(), crate::share::Link::Danbooru(v.id)); }

            if let Some(player) = &mut v.player {
                // Above the Save button.
                let at = Rect::from_center_size(pos2(stage.center().x, stage.bottom() - 100.0), vec2(440.0_f32.min(stage.width() - 60.0), 40.0));
                player.controls(ui, at, seen, on);
            }

            // On the picture, leaving and returning with the handle. S saves either way.
            let (label, tip, ready) = self.save_state(v.id);
            let key = !ui.ctx().wants_keyboard_input() && ui.input(|i| i.key_pressed(Key::S) && i.modifiers.is_none());
            if ready && key { save = true; }
            if seen > 0.0 {
                let at = Rect::from_center_size(pos2(stage.center().x, stage.bottom() - 44.0 + 90.0 * (1.0 - seen)), vec2(180.0, 46.0));
                let button = egui::Button::new(RichText::new(label).size(18.0).strong().color(Color32::WHITE))
                    .fill(if ready { ACCENT } else { Color32::from_black_alpha(215) }).rounding(23.0)
                    .sense(if ready && on { Sense::click() } else { Sense::hover() });
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(at));
                child.multiply_opacity(seen);
                if child.add_sized(at.size(), button).on_hover_text(format!("{tip} (S)")).clicked() { save = true; }
                if let Some(f) = self.saving_video(v.id, &v.raw) {
                    player::bar(child.painter(), Rect::from_min_max(pos2(at.left() + 20.0, at.bottom() - 8.0), pos2(at.right() - 20.0, at.bottom() - 4.0)), f);
                    child.ctx().request_repaint_after(Duration::from_millis(100));
                }
            }

            if slide > 1.0 {
                let panel = Rect::from_min_size(pos2(edge, all.top()), vec2(340.0, all.height()));
                ui.painter().rect_filled(panel, 0.0, Color32::from_rgba_unmultiplied(12, 12, 18, 215));
                let mut side = ui.new_child(egui::UiBuilder::new().max_rect(panel.shrink(16.0))).tap_clip(panel);
                let ui = &mut side;
                ui.horizontal(|ui| {
                    if ui.button(format!("{}  Back", icon::ARROW_LEFT)).clicked() { close = true; }
                });
                ui.add(egui::Label::new(RichText::new(post_title(&v.raw, v.id)).font(style::title_font(20.0))).truncate());
                ui.label(RichText::new(format!("{} × {}  ·  #{}", size.x, size.y, v.id)).color(MUTED));
                ui.separator();
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    self.work_links_section(ui, ("dan", v.id), || crate::work_links::Work::Danbooru((*v.raw).clone()));
                    for c in CATS {
                        let key = format!("tag_string_{c}");
                        if words(&v.raw, &key).next().is_none() { continue; }
                        ui.label(RichText::new(c).color(chrome::tint(c)));
                        ui.horizontal_wrapped(|ui| for t in words(&v.raw, &key) {
                            if chrome::chip(ui, &t.replace('_', " "), chrome::tint(c), false).clicked() { search = Some(t.to_string()); }
                        });
                    }
                    ui.separator();
                    ui.label(RichText::new(format!("Posted {}", v.raw["created_at"].as_str().unwrap_or(""))).color(MUTED));
                    // A web address is among the links above; other sources are only text.
                    let source = v.raw["source"].as_str().unwrap_or("");
                    if !source.starts_with("http") { ui.label(source); }
                });
            }
        });

        if save { self.save_post(ctx, v.id, v.raw.clone()); }
        if let Some(tag) = search {
            self.browser.tags = format!("{tag} ");
            self.search_site(ctx, tag, 1);
            return;
        }
        if !close { self.browser.view = Some(v); }
    }

    pub fn browser_page(&mut self, ctx: &egui::Context) {
        // The rating was changed elsewhere, such as in the Library: ask again before showing anything.
        if !self.browser.asked.is_empty() && self.browser.rated != self.max_rating {
            self.search_site(ctx, self.browser.asked.clone(), self.browser.start);
        }
        while let Some(rx) = &self.browser.rx {
            match rx.try_recv() {
                Ok(Msg::Resolved(real)) => {
                    let b = &mut self.browser;
                    b.resolve = false;
                    if real != b.asked.to_lowercase() {
                        self.status = format!("Searched for {real} instead of {}", b.asked);
                        // Leave the box alone if it has been edited since.
                        if b.tags.trim() == b.asked && real != b.asked.to_lowercase() { b.tags = format!("{real} "); }
                        self.history.renamed(&b.asked, &real);
                        b.asked = real;
                    }
                }
                Ok(Msg::Note(note)) => self.status = note,
                Ok(Msg::Count(n)) => self.browser.got = n,
                // New uploads push posts onto the next page, so some come twice.
                Ok(Msg::Post(p)) => if !self.browser.posts.iter().any(|x| x.id == p.id) {
                    // Only a search that found something is worth keeping.
                    self.recent.add(false, &self.browser.asked);
                    self.recent.pictures.keep("dan", &self.browser.asked, &p.bytes, level(p.raw["rating"].as_str().unwrap_or("")));
                    for c in CATS { for t in words(&p.raw, &format!("tag_string_{c}")) { self.browser.cats.insert(t.to_string(), c); } }
                    self.browser.posts.push(p);
                },
                Ok(Msg::Failed(e)) => self.browser.error = e,
                Err(mpsc::TryRecvError::Disconnected) => {
                    let b = &mut self.browser;
                    b.rx = None;
                    if b.error.is_empty() { b.ended = b.got == 0; }
                }
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
        while let Some((id, state)) = self.browser.done.as_ref().and_then(|d| d.1.try_recv().ok()) {
            match &state {
                Saving::Done(Some(warning)) => self.status = warning.clone(),
                Saving::Failed(e) => self.status = format!("Could not save #{id}: {e}"),
                _ => {}
            }
            self.browser.saving.insert(id, state);
        }
        egui::CentralPanel::default().show(ctx, |ui| {
            let (mut rating, mut wanted) = (self.max_rating, None);
            let mut open = None;
            let mut copy = None;
            let mut by_tag: Option<String> = None;
            let mut elsewhere = None;
            let sites = self.active_addons();
            let mut more = false;
            let (mut recent_did, mut empty) = (recent::Chosen::default(), None);
            let mut go = self.browser_bar(ui, &mut rating);

            let out = egui::ScrollArea::vertical().id_salt(("browser", self.browser.round)).auto_shrink(false).show(ui, |ui| {
                // Offered while the box is empty and nothing is shown.
                if self.browser.asked.is_empty() && self.browser.tags.trim().is_empty() && self.browser.posts.is_empty() {
                    recent_did = recent::list(ui, "dan", &self.recent.browser, &|_| None, &self.recent.pictures, self.max_rating);
                    if recent_did.run.is_some() { by_tag = recent_did.run.take(); }
                }
                let width = ui.available_width() - 16.0;
                let screen = ui.clip_rect();
                let near = screen.expand2(vec2(0.0, AHEAD));
                let mut from = 0;
                // Each page is laid out on its own, so earlier tiles never move.
                while from < self.browser.posts.len() {
                    let page = self.browser.posts[from].page;
                    let count = self.browser.posts[from..].iter().take_while(|p| p.page == page).count();
                    ui.vertical_centered(|ui| ui.label(RichText::new(format!("- Page {page} -")).color(MUTED)));
                    let shapes = (from..from + count).map(|n| (n, self.browser.posts[n].aspect)).collect();
                    let tiles = pack(shapes, width, self.tile_scale);
                    let total = tiles.last().map_or(0, |t| t[2] + t[4]);
                    let o = ui.cursor().min;
                    ui.allocate_space(vec2(width, total as f32));
                    for [n, x, y, w, h] in tiles {
                        let r = Rect::from_min_size(o + vec2(x as f32, y as f32), vec2(w as f32, h as f32));
                        if !near.intersects(r) { continue; }
                        let p = &self.browser.posts[n];
                        // Images not listed here are released at the end of the frame.
                        self.visible.insert(p.uri.clone());
                        if !screen.intersects(r) {
                            // Decoded (in the background) before it is scrolled to.
                            let _ = egui::Image::from_bytes(p.uri.clone(), p.bytes.clone()).load_for_size(ui.ctx(), r.size());
                            continue;
                        }
                        // On screen: its full file is fetched ahead.
                        let own = p.raw["file_url"].as_str().filter(|_| moving(&p.raw).is_none() && matches!(p.raw["file_ext"].as_str(), Some("jpg" | "jpeg" | "png" | "gif" | "webp")));
                        if let Some(url) = own { self.browser.kept.want(p.id, || original_file(Some(url.to_string()))); }
                        let hover = ui.ctx().animate_bool(ui.id().with(("post", p.id)), ui.rect_contains_pointer(r));
                        tile_shadow(ui, r, hover);
                        let tile = ui.interact(r, ui.id().with(("open", p.id)), Sense::click());
                        if tile.clicked() { open = Some((n, r)); }
                        let (label, tip, ready) = self.save_state(p.id);
                        tile.context_menu(|ui| {
                            menu::roomy(ui, 190.0);
                            let groups: Vec<(&str, Vec<(String, String)>)> = [("Character", "character"), ("Artist", "artist"), ("Series", "copyright")].iter()
                                .map(|(l, c)| (*l, words(&p.raw, &format!("tag_string_{c}")).map(|t| (t.replace('_', " "), t.to_string())).collect())).collect();
                            match menu::browse_menus(ui, &sites, &groups) {
                                Some((None, tag)) => by_tag = Some(tag),
                                Some((site, query)) => elsewhere = Some((site, query)),
                                None => {}
                            }
                            if ui.add_enabled(ready, egui::Button::new(&label)).clicked() {
                                wanted = Some((p.id, p.raw.clone()));
                                ui.close_menu();
                            }
                            crate::share::copy_link_entry(ui, &format!("{SITE}/posts/{}", p.id));
                            if !ui.button(format!("{}  Copy image", egui_phosphor::regular::COPY)).clicked() { return; }
                            let still = p.raw["file_url"].as_str().or_else(|| p.raw["large_file_url"].as_str());
                            copy = still.map(String::from);
                            ui.close_menu();
                        });
                        ui.painter().rect_filled(r, 10.0, PANEL);
                        // The same slight zoom on hover as in the library.
                        let uv = tile_uv(p.aspect, r, 1.0 + 0.05 * hover);
                        let image = egui::Image::from_bytes(p.uri.clone(), p.bytes.clone());
                        // A GIF is left to egui, which animates it.
                        if p.uri.ends_with(".gif") { image.uv(uv).rounding(10.0).paint_at(ui, r); } else { self.denoise.tile(ui, image, uv, r); }
                        // Larger than the site's 720 pixel copy: made from the file itself.
                        let full = p.raw["image_width"].as_f64().unwrap_or(0.0).max(p.raw["image_height"].as_f64().unwrap_or(0.0)) as f32;
                        let url = p.raw["file_url"].as_str().filter(|_| matches!(p.raw["file_ext"].as_str(), Some("jpg" | "jpeg" | "png" | "webp")))
                            .or_else(|| p.raw["large_file_url"].as_str().filter(|u| !player::is_video(u)));
                        if let (Some(url), Some(side)) = (url, super::sharp::wanted(ui.ctx(), r, full.min(720.0), full)) {
                            // Made from the file being fetched ahead, once it is here, rather than downloading it again.
                            let have = self.browser.kept.get(p.id).filter(|_| own == Some(url));
                            if have.is_some() || own != Some(url) || self.browser.kept.failed(p.id) {
                                let source = || have.map_or_else(|| menu::Source::Url(url.to_string()), menu::Source::Bytes);
                                if let Some(sharp) = self.sharp.get(ui.ctx(), url, side, source) {
                                    self.denoise.tile(ui, egui::Image::from_texture(sharp), uv, r);
                                }
                            }
                        }
                        let title = post_title(&p.raw, p.id);
                        tile_strip(ui, r, hover, title, p.raw["score"].as_i64(), p.raw["created_at"].as_str().unwrap_or(""));

                        if let Some((url, ext)) = moving(&p.raw) {
                            let (url, ext) = (url.to_string(), ext.to_string());
                            let idle = self.browser.view.is_none() && self.open.is_none();
                            let (cache, key) = (self.browser.media.clone(), format!("dan:{}", p.id));
                            let load = move |progress: &player::Progress| player::keep(&cache, key, || player::Media::download(&url, &ext, progress));
                            if !player::preview(&mut self.preview, idle, ui, format!("dan:{}", p.id), r, load) { player::badge(ui, r); }
                        }

                        let size = vec2(92.0, 32.0);
                        let button = egui::Button::new(RichText::new(label).size(14.0).strong().color(Color32::WHITE)).rounding(10.0)
                            .fill(if ready { ACCENT } else { Color32::from_black_alpha(190) })
                            .sense(if ready { Sense::click() } else { Sense::hover() });
                        // Top corner, clear of the title strip.
                        let at = Rect::from_min_size(r.right_top() + vec2(-size.x - 8.0, 8.0), size);
                        // In a child of its own: placing it directly would move where the next page is drawn.
                        if ui.new_child(egui::UiBuilder::new().max_rect(at)).add_sized(size, button).on_hover_text(tip).clicked() {
                            wanted = Some((p.id, p.raw.clone()));
                        }
                        if let Some(f) = self.saving_video(p.id, &p.raw) {
                            player::bar(ui.painter(), Rect::from_min_size(at.left_bottom() + vec2(0.0, 4.0), vec2(at.width(), 5.0)), f);
                            ui.ctx().request_repaint_after(Duration::from_millis(100));
                        }
                    }
                    ui.add_space(12.0);
                    from += count;
                }

                let b = &self.browser;
                if b.asked.is_empty() {
                    ui.add_space((screen.height() * 0.3).max(40.0));
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new(egui_phosphor::regular::MAGNIFYING_GLASS).size(64.0).color(ACCENT));
                        ui.label(RichText::new("Waiting for a search").size(28.0).strong());
                        ui.label(RichText::new("Type a tag above and press Enter").size(16.0).color(MUTED));
                    });
                } else if !b.error.is_empty() {
                    ui.colored_label(Color32::LIGHT_RED, format!("Could not load page {}: {}. A broad search can take too long for the site.", b.page, b.error));
                    if ui.button("Retry").clicked() { more = true; }
                } else if b.rx.is_some() {
                    ui.spinner();
                } else if b.ended {
                    if b.posts.is_empty() {
                        let detail = if self.max_rating < 3 { "Check the spelling or use fewer tags. The rating limit may also be hiding matches." } else { "Check the spelling or use fewer tags." };
                        let title = format!("No results for “{}”", b.asked.trim());
                        empty = recent::nothing(ui, egui_phosphor::regular::MAGNIFYING_GLASS, &title, detail, &["Edit search", "Clear search"]);
                    } else {
                        ui.label("No more posts.");
                    }
                } else if b.page >= PAGE_LIMIT {
                    ui.label(format!("Page {PAGE_LIMIT} is the site's limit. Narrow the search to see more."));
                } else if ui.button("Load more").clicked() {
                    more = true;
                }
            });

            // Load by itself only when the reader has scrolled further and reached the bottom.
            let b = &self.browser;
            let at = out.state.offset.y;
            let bottom = at + out.inner_rect.height() >= out.content_size.y - 200.0;
            if !b.asked.is_empty() && bottom && at > b.loaded_at + 1.0 && b.rx.is_none() && b.error.is_empty() && !b.ended && b.page < PAGE_LIMIT {
                more = true;
            }

            if let Some(q) = recent_did.forget { self.recent.forget(false, &q); }
            if recent_did.clear { self.recent.clear(false); }
            if let Some(button) = empty {
                if button == 1 {
                    let b = &mut self.browser;
                    b.tags.clear();
                    b.asked.clear();
                    b.ended = false;
                }
                ui.memory_mut(|m| m.request_focus(egui::Id::new("browser_search")));
            }
            if more {
                // A failed page is asked for again; otherwise move on to the next.
                let page = self.browser.page + u32::from(self.browser.error.is_empty());
                self.browser.loaded_at = out.state.offset.y;
                self.load_page(ui.ctx(), page);
            }
            if let Some(url) = copy { self.copy_image(ui.ctx(), menu::Source::Url(url)); }
            if let Some((n, from)) = open { self.view_post(ui.ctx(), n, from); }
            if let Some((id, raw)) = wanted { self.save_post(ui.ctx(), id, raw); }
            if rating != self.max_rating {
                self.set_rating(rating);
                go = Some((self.browser.asked.clone(), self.browser.start));
            }
            if let Some(tag) = by_tag { self.search_for(ui.ctx(), tag); }
            if let Some((site, query)) = elsewhere { self.browse_on(ui.ctx(), site, query); }
            else if let Some((tags, page)) = go { self.search_site(ui.ctx(), tags, page); }
        });
    }
}
