//! The Pawchive Browser tab, which shows posts; creators are looked for on the Artists tab (`artists`). It works like the other Browser tabs. Save looks for the first picture on Danbooru by
//! its MD5 and saves with that post's details; a post Danbooru does not have is saved with the local tag model.
//! A search is: words, `artist:service/id` with `tag:` words, or `post:service/creator/id`. Addresses of creators and posts on the site can be pasted.
//! `artist:name` and `find:tag` searches are handed to the Artists tab.
use crate::*;
use crate::view::{fill_uv, pack, real_aspect, stack_back, stack_front, tile_shadow, tile_strip, tile_uv, AHEAD};
use egui::{Key, Modifiers};
use serde_json::Value;
use std::{collections::HashMap, sync::Arc, time::{Duration, Instant}};
use image::{codecs::gif::GifDecoder, AnimationDecoder};
use super::{api, artists, hosts, local, logo, unpack};

const PAGE_LIMIT: u32 = 1000;
const ROSE: Color32 = Color32::from_rgb(0x90, 0x2B, 0x4D);

fn brand() -> chrome::Brand { chrome::Brand { colour: ROSE, icon: logo() } }

/// A small label's background and text. The background is nearly solid, so the text reads over white pictures too.
type Tint = (Color32, Color32);
// Premultiplied: a deep blue and a deep amber.
const FANBOX_BLUE: Tint = (Color32::from_rgba_premultiplied(18, 52, 100, 220), Color32::from_rgb(225, 240, 255));
const PREVIEW_YELLOW: Tint = (Color32::from_rgba_premultiplied(78, 60, 0, 220), Color32::from_rgb(255, 238, 170));
const PREVIEW_WORD: &str = "Preview-only";
const DOWN_RED: Tint = (Color32::from_rgba_premultiplied(100, 24, 30, 232), Color32::from_rgb(255, 222, 224));

/// A small label at a tile's top right: beside the Save button when there is one, or under it on a narrow tile.
/// `left` is how far the label may reach.
fn tile_note(ui: &Ui, tile: Rect, save: Option<Rect>, left: f32, words: &str, (back, text): Tint) {
    let painter = ui.painter().with_clip_rect(tile.intersect(ui.clip_rect()));
    let words = painter.layout_no_wrap(words.to_string(), FontId::proportional(11.0), text);
    let size = words.size() + vec2(14.0, 6.0);
    let mut at = match save {
        Some(save) => pos2(save.left() - 6.0 - size.x, save.center().y - size.y / 2.0),
        None => pos2(tile.right() - 8.0 - size.x, tile.top() + 8.0),
    };
    if let Some(save) = save.filter(|_| at.x < left) { at = pos2(save.right() - size.x, save.bottom() + 4.0); }
    painter.rect_filled(Rect::from_min_size(at, size), size.y / 2.0, back);
    painter.galley(at + vec2(7.0, 3.0), words, text);
}

/// A post's service, creator and own ID.
fn key(raw: &Value) -> Option<(String, String, String)> {
    let part = |k: &str| raw[k].as_str().filter(|p| api::safe(p)).map(String::from);
    Some((part("service")?, part("user")?, part("id")?))
}

fn name_of(raw: &Value) -> String { key(raw).map_or_else(String::new, |(s, c, p)| format!("{s}/{c}/{p}")) }

/// The post's pictures and videos, each once. Videos come first; otherwise the cover and then the attachments.
fn page_list(raw: &Value) -> Vec<&Value> {
    let mut out: Vec<&Value> = vec![];
    for f in std::iter::once(&raw["file"]).chain(raw["attachments"].as_array().into_iter().flatten()) {
        let Some(path) = f["path"].as_str() else { continue };
        if (extension(path).is_some() || (player::is_video(path) && api::file_url(f).is_some())) && !out.iter().any(|o| o["path"] == f["path"]) { out.push(f); }
    }
    // Stable, so each kind keeps its order.
    out.sort_by_key(|f| !is_video(f));
    out
}

fn extension(path: &str) -> Option<String> {
    path.rsplit_once('.').map(|x| x.1.to_lowercase()).filter(|e| matches!(e.as_str(), "jpg" | "jpeg" | "png" | "gif" | "webp"))
}

fn is_video(file: &Value) -> bool { file["path"].as_str().is_some_and(player::is_video) }

/// An address without its query.
fn bare(url: &str) -> &str { url.split(['?', '#']).next().unwrap_or("") }

fn is_video_url(url: &str) -> bool { player::is_video(bare(url)) }

/// Fanbox's original pictures and .mp4 videos linked from Pawchive's post HTML, often as otherwise-empty anchors.
fn fanbox_links(raw: &Value) -> Vec<String> {
    if raw["service"].as_str() != Some("fanbox") { return vec![]; }
    let mut out = vec![];
    let mut rest = raw["content"].as_str().unwrap_or("");
    while let Some(start) = rest.find('<') {
        let Some(end) = rest[start..].find('>') else { break };
        let tag = &rest[start + 1..start + end];
        rest = &rest[start + end + 1..];
        let name = tag.trim_start_matches('/').chars().take_while(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase();
        if !matches!(name.as_str(), "a" | "video" | "source") { continue; }
        for attribute in ["href=\"", "src=\""] {
            let Some(url) = tag.split_once(attribute).and_then(|(_, tail)| tail.split('"').next()) else { continue };
            let url = unescape(url);
            let fanbox = crate::domains::get(crate::domains::Site::Fanbox);
            if fanbox.is_empty() { continue; }
            let Some(path) = bare(&url).strip_prefix(&format!("https://downloads.{fanbox}/")) else { continue };
            let picture = path.starts_with("images/post/") && extension(path).is_some();
            let video = (path.starts_with("files/post/") || path.starts_with("images/post/")) && path.to_ascii_lowercase().ends_with(".mp4");
            if (picture || video) && !out.contains(&url) { out.push(url); }
        }
    }
    out
}

/// The post's Fanbox files, unless Fanbox has already answered with an error.
fn fanbox_media(raw: &Value) -> Vec<String> {
    if raw["fanbox_error"].as_bool() == Some(true) { vec![] } else { fanbox_links(raw) }
}

fn fanbox_images(raw: &Value) -> Vec<String> { fanbox_media(raw).into_iter().filter(|u| !is_video_url(u)).collect() }

fn fanbox_videos(raw: &Value) -> Vec<String> { fanbox_media(raw).into_iter().filter(|u| is_video_url(u)).collect() }

/// Whether a picture can only be shown as Pawchive's preview, having no full file.
fn is_preview(raw: &Value, file: &Value) -> bool {
    !is_video(file) && api::file_url(file).is_none() && (detailed(raw) || raw["has_full"].as_bool() == Some(false))
}

/// The image host that is down and keeps a file's full copy out of reach, and why. None for a file already here.
fn held_back(ctx: &egui::Context, file: &Value, files: &player::Files, videos: &player::Cache) -> Option<(String, String)> {
    let url = api::file_url(file)?;
    let here = if is_video(file) { player::cached(videos, &url).is_some() } else { files.lock().is_ok_and(|f| f.contains_key(&url)) };
    if here { return None; }
    hosts::down(&url, ctx)
}

/// The post's pictures and videos as shown, videos first. Fanbox's links are the original files; Pawchive's own
/// pictures for these posts may be broken previews, so they give way rather than show the same pages twice.
/// While Fanbox works, pictures that are only previews are left out even when it links videos alone.
fn media(raw: &Value) -> Vec<Item> {
    let (videos, images) = (fanbox_videos(raw), fanbox_images(raw));
    let names: Vec<&str> = videos.iter().filter_map(|u| bare(u).rsplit('/').next()).collect();
    let (own_videos, own_pictures): (Vec<&Value>, Vec<&Value>) = page_list(raw).into_iter().partition(|f| is_video(f));
    let mut out: Vec<Item> = own_videos.into_iter().filter(|f| !f["name"].as_str().is_some_and(|n| names.contains(&n)))
        .map(|f| Item::File(f.clone())).collect();
    out.extend(videos.iter().cloned().map(Item::Url));
    if images.is_empty() {
        out.extend(own_pictures.into_iter().filter(|f| videos.is_empty() || api::file_url(f).is_some()).map(|f| Item::File(f.clone())));
    }
    out.extend(images.into_iter().map(Item::Url));
    out
}

/// Whether Save has anything to fetch.
fn savable(raw: &Value) -> bool { !fanbox_media(raw).is_empty() || !clips(raw).is_empty() || !zips(raw).is_empty() || (!pictures(raw).is_empty() && !preview_only(raw)) }

/// The addresses of the videos the viewer shows, Pawchive's own and Fanbox's.
fn clips(raw: &Value) -> Vec<String> {
    media(raw).into_iter().filter_map(|item| match item {
        Item::File(f) if is_video(&f) => api::file_url(&f),
        Item::Url(url) if is_video_url(&url) => Some(url),
        _ => None,
    }).collect()
}

/// A video to save, and the extension its content calls for: the viewer's copy if it downloaded one.
fn video_file(videos: &player::Cache, url: &str, progress: &player::Progress) -> Result<(Vec<u8>, String), String> {
    let here = match player::cached(videos, url).as_deref() { Some(player::Media::Video { path, .. }) => std::fs::read(path).ok(), _ => None };
    let data = match here {
        Some(data) => data,
        None => {
            let mut data = vec![];
            api::fetch_to(url, &mut data, browser::MAX_FILE, progress).map_err(|e| hosts::explain(url, e))?;
            data
        }
    };
    if data.len() as u64 > browser::MAX_FILE { return Err("The video is too large".into()); }
    let ext = match player::container(&data) { Some("mov") => "mp4", Some(_) => "webm", None => return Err("What was sent is not a video".into()) };
    Ok((data, ext.into()))
}

/// The post's pictures alone: what is copied.
fn pictures(raw: &Value) -> Vec<&Value> { page_list(raw).into_iter().filter(|f| !is_video(f)).collect() }

/// The post's own text without its HTML, and the web addresses it links to or embeds.
fn post_text(raw: &Value) -> (String, Vec<String>) {
    let mut links: Vec<String> = vec![];
    let mut link = |url: String| if (url.starts_with("https://") || url.starts_with("http://")) && !links.contains(&url) { links.push(url) };
    let (mut text, mut rest) = (String::new(), raw["content"].as_str().unwrap_or(""));
    while let Some(start) = rest.find('<') {
        text.push_str(&rest[..start]);
        let Some(end) = rest[start..].find('>') else { rest = &rest[start..]; break };
        let tag = &rest[start + 1..start + end];
        rest = &rest[start + end + 1..];
        let name: String = tag.trim_start_matches('/').chars().take_while(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase();
        match name.as_str() {
            "br" => text.push('\n'),
            "p" | "div" | "h1" | "h2" | "h3" | "h4" | "ul" | "ol" | "blockquote" if tag.starts_with('/') => text.push('\n'),
            "li" if !tag.starts_with('/') => text.push_str("\n• "),
            "a" => if let Some(url) = tag.split_once("href=\"").and_then(|(_, t)| t.split('"').next()) { link(unescape(url)) },
            _ => {}
        }
    }
    text.push_str(rest);
    if let Some(url) = raw["embed"]["url"].as_str() { link(url.to_string()); }
    let mut text = unescape(&text);
    while text.contains("\n\n\n") { text = text.replace("\n\n\n", "\n\n"); }
    (text.trim().to_string(), links)
}

/// Turns HTML's character references, such as `&amp;` and `&#12354;`, into their characters.
fn unescape(text: &str) -> String {
    let (mut out, mut rest) = (String::new(), text);
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let known = rest.find(';').filter(|&end| end <= 10).and_then(|end| {
            let c = match &rest[1..end] {
                "amp" => '&', "lt" => '<', "gt" => '>', "quot" => '"', "apos" => '\'', "nbsp" => ' ',
                code => {
                    let number = code.strip_prefix('#')?;
                    let value = match number.strip_prefix(['x', 'X']) { Some(hex) => u32::from_str_radix(hex, 16), None => number.parse() };
                    char::from_u32(value.ok()?)?
                }
            };
            Some((c, end))
        });
        match known {
            Some((c, end)) => { out.push(c); rest = &rest[end + 1..]; }
            None => { out.push('&'); rest = &rest[1..]; }
        }
    }
    out + rest
}

/// The post's zips that have a full file: (address, name), each once.
fn zips(raw: &Value) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = vec![];
    for f in std::iter::once(&raw["file"]).chain(raw["attachments"].as_array().into_iter().flatten()) {
        if !f["path"].as_str().is_some_and(unpack::is_zip) { continue; }
        let Some(url) = api::file_url(f) else { continue };
        if !out.iter().any(|o| o.0 == url) { out.push((url, f["name"].as_str().unwrap_or("Zip").to_string())); }
    }
    out
}

/// A page of the viewer: the post's own picture or video, one linked in its content, a zip, or an extracted entry.
#[derive(Clone)]
enum Item { File(Value), Url(String), Zip(String, String), Entry(String, Arc<unpack::Archive>, usize) }

impl Item {
    /// Stays the same while the pages around it change.
    fn id(&self) -> (String, usize) {
        match self {
            Item::File(f) => (f["path"].as_str().unwrap_or("").to_string(), 0),
            Item::Url(url) => (format!("url:{url}"), 0),
            Item::Zip(url, _) => (url.clone(), 0),
            Item::Entry(url, _, n) => (url.clone(), *n),
        }
    }

    fn is_video(&self) -> bool {
        match self { Item::File(f) => is_video(f), Item::Url(url) => is_video_url(url), Item::Zip(..) => false, Item::Entry(_, zip, n) => zip.is_video(*n) }
    }
}

/// A job on another thread, told to stop when nobody waits for it any more.
struct Job<T> { progress: Arc<player::Progress>, rx: mpsc::Receiver<T> }
impl<T> Drop for Job<T> { fn drop(&mut self) { self.progress.cancel(); } }

impl<T: Send + 'static> Job<T> {
    fn new(ctx: &egui::Context, work: impl FnOnce(&player::Progress) -> T + Send + 'static) -> Job<T> {
        let (tx, rx) = mpsc::channel();
        let progress = Arc::new(player::Progress::default());
        let (shared, ctx) = (progress.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(work(&shared));
            ctx.request_repaint();
        });
        Job { progress, rx }
    }
}

/// What is known of a zip. Kept until the next search.
enum Zipped {
    /// Its index is being read, to see whether it has anything to show.
    Looking(Job<Result<bool, String>>),
    Offered,
    Fetching(Job<Result<unpack::Opened, String>>),
    /// Downloaded, and waiting for its password.
    Locked(unpack::Locked),
    Ready(Arc<unpack::Archive>),
    /// It has no pictures or videos.
    Empty,
    Failed(String),
}

/// Files that are neither shown nor played, such as archives and deferred videos: (name, address if there is one).
fn other_files(raw: &Value) -> Vec<(String, Option<String>)> {
    std::iter::once(&raw["file"]).chain(raw["attachments"].as_array().into_iter().flatten())
        .filter(|f| !f["path"].as_str().is_some_and(|p| extension(p).is_some() || (player::is_video(p) && api::file_url(f).is_some())))
        .filter_map(|f| Some((f["name"].as_str()?.to_string(), api::file_url(f)))).collect()
}

/// The post's tags, which come as a database array: {a,"b c"}.
fn tags(raw: &Value) -> Vec<String> {
    if let Some(a) = raw["tags"].as_array() { return a.iter().filter_map(|v| v.as_str().map(String::from)).collect(); }
    let Some(text) = raw["tags"].as_str().and_then(|t| t.strip_prefix('{')?.strip_suffix('}')) else { return vec![] };
    let (mut out, mut word, mut quoted, mut chars) = (vec![], String::new(), false, text.chars());
    while let Some(c) = chars.next() {
        match c {
            '\\' => word.extend(chars.next()),
            '"' => quoted = !quoted,
            ',' if !quoted => out.push(std::mem::take(&mut word)),
            c => word.push(c),
        }
    }
    out.push(word);
    out.retain(|w| !w.is_empty());
    out
}

fn blocked(raw: &Value) -> bool {
    tags(raw).iter().any(|t| api::blocked_tag(t))
}

/// Letters and digits only, lower case, for comparing names.
fn squash(s: &str) -> String { s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect() }

/// The search word for one of a creator's tags.
fn term(tag: &str) -> String {
    if tag.contains(' ') { format!("tag:\"{tag}\"") } else { format!("tag:{tag}") }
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

/// An address of the site written as a search; anything else stays as typed.
pub(super) fn normalize(text: &str) -> String {
    let domain = api::domain();
    if domain.is_empty() { return text.to_string(); }
    text.split_whitespace().map(|w| {
        let Some((_, path)) = w.split_once(&format!("{domain}/")) else { return w.to_string() };
        if let Some(query) = path.strip_prefix("posts/popular") {
            let get = |name: &str| query.trim_start_matches('?').split('&').find_map(|p| p.strip_prefix(name)?.strip_prefix('=')).filter(|v| !v.is_empty());
            let words = get("q").map_or_else(String::new, |q| q.replace('+', " "));
            return with_popular(&words, Some(get("period").unwrap_or("day")), get("date"));
        }
        let parts: Vec<&str> = path.split(['?', '#']).next().unwrap_or("").split('/').filter(|p| !p.is_empty()).collect();
        match parts.as_slice() {
            [s, "user", c, "post", p, ..] => format!("post:{s}/{c}/{p}"),
            [s, "user", c, ..] => format!("artist:{s}/{c}"),
            _ => w.to_string(),
        }
    }).collect::<Vec<_>>().join(" ")
}

const PERIODS: [(&str, &str); 3] = [("day", "Popular: day"), ("week", "Popular: week"), ("month", "Popular: month")];

/// Whether the title has every one of the words.
fn titled(card: &Value, words: &str) -> bool {
    let title = card["title"].as_str().unwrap_or("").to_lowercase();
    words.to_lowercase().split_whitespace().all(|w| title.contains(w.trim_matches('"')))
}

/// A `popular:` search's period, its `date:` and its other words.
fn popular_of(search: &str) -> Option<(String, Option<String>, String)> {
    let (mut period, mut date, mut rest) = (None, None, vec![]);
    for (w, _) in words_of(search) {
        if let Some(v) = w.strip_prefix("popular:") { period = Some(v.to_string()); }
        else if let Some(v) = w.strip_prefix("date:") { date = Some(v.to_string()); }
        else if !w.is_empty() { rest.push(w); }
    }
    Some((period?, date, rest.join(" ")))
}

/// The search rewritten for another list: newest posts without a period, else popular ones.
fn with_popular(search: &str, period: Option<&str>, date: Option<&str>) -> String {
    let mut out: Vec<String> = period.map(|p| format!("popular:{p}")).into_iter().collect();
    out.extend(date.filter(|_| period.is_some()).map(|d| format!("date:{d}")));
    // The popular list cannot be narrowed to a creator or a tag.
    out.extend(words_of(search).into_iter().map(|w| w.0)
        .filter(|w| !w.is_empty() && !["popular:", "date:"].iter().any(|p| w.starts_with(p)))
        .filter(|w| period.is_none() || !["artist:", "tag:", "post:"].iter().any(|p| w.starts_with(p)))
        .map(String::from));
    out.join(" ")
}

/// The search for the Artists tab, if this one asks for creators: `find:tag`, or `artist:` with a name.
fn artist_search(search: &str) -> Option<String> {
    let search = search.trim();
    if search.starts_with("find:") { return Some(search.to_string()); }
    if popular_of(search).is_some() { return None; }
    let (artist, _, words) = parts(search);
    let name = artist.filter(|a| !a.contains('/'))?;
    Some(format!("{name} {words}").trim().to_string())
}

/// Days since 1970 of a calendar date, and back (Howard Hinnant's algorithms).
fn days_of(y: i64, m: i64, d: i64) -> i64 {
    let y = y - i64::from(m <= 2);
    let (era, yoe) = (y.div_euclid(400), y.rem_euclid(400));
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

pub(super) fn date_of(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, doy - (153 * mp + 2) / 5 + 1)
}

fn today() -> i64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |t| (t.as_secs() / 86_400) as i64) }

/// The date one period before or after, from today without one. None past today.
fn step(date: Option<&str>, period: &str, by: i64) -> Option<String> {
    let typed = date.and_then(|d| {
        let mut n = d.split('-').map(|n| n.parse::<i64>().ok());
        Some(days_of(n.next()??, n.next()??, n.next()??))
    });
    let from = typed.unwrap_or_else(today);
    let to = match period {
        "month" => {
            let (y, m, _) = date_of(from);
            let months = y * 12 + m - 1 + by;
            days_of(months.div_euclid(12), months.rem_euclid(12) + 1, 1)
        }
        "week" => from + 7 * by,
        _ => from + by,
    };
    let (y, m, d) = date_of(to);
    (to <= today()).then(|| format!("{y:04}-{m:02}-{d:02}"))
}

/// A search's `artist:` value, its tags and its other words.
fn parts(search: &str) -> (Option<String>, Vec<String>, String) {
    let (mut artist, mut tags, mut rest) = (None, vec![], vec![]);
    for (w, _) in words_of(search) {
        if let Some(v) = w.strip_prefix("artist:") { artist = Some(v.trim_matches('"').to_string()).filter(|v| !v.is_empty()); }
        else if let Some(v) = w.strip_prefix("tag:") { tags.push(v.trim_matches('"').to_string()); }
        else if !w.is_empty() { rest.push(w); }
    }
    (artist, tags, rest.join(" "))
}

/// Whose posts an artist search shows.
#[derive(Clone, Default)]
struct Who {
    service: String, id: String, name: String,
    tags: Vec<(String, u64)>,
}

fn who(value: &str) -> Result<Who, String> {
    let Some((service, id)) = value.split_once('/').filter(|(s, i)| api::safe(s) && api::safe(i)) else { return Err("That is not a creator's address".into()) };
    let name = api::profile(service, id)?["name"].as_str().unwrap_or(id).to_string();
    Ok(Who { service: service.into(), id: id.into(), name, ..Default::default() })
}

pub struct Post { page: u32, id: u64, aspect: f32, uri: String, bytes: Arc<[u8]>, raw: Arc<Value>, second: Option<Second> }

/// The second picture of a post of several, for the card behind the tile's first.
struct Second { uri: String, bytes: Arc<[u8]>, aspect: f32 }

/// Whether these are a post's details, not only its entry in a list, which may not say where the files are.
fn detailed(raw: &Value) -> bool { raw.get("content").is_some() }

/// Whether a list entry leaves a file to be asked for: a deferred one, or a picture or video without its full file.
fn unresolved(raw: &Value) -> bool {
    let has_full = raw["has_full"].as_bool() != Some(false);
    std::iter::once(&raw["file"]).chain(raw["attachments"].as_array().into_iter().flatten()).any(|f| {
        f["deferred"].as_bool() == Some(true)
            || has_full && f["path"].as_str().is_some_and(|p| (extension(p).is_some() || player::is_video(p) || unpack::is_zip(p)) && api::file_url(f).is_none())
    })
}

/// Whether Pawchive has only previews of the post's pictures. A list entry can say so of a post whose details
/// name the full files, so it takes the details, or the post's own `has_full`.
fn preview_only(raw: &Value) -> bool {
    let list = page_list(raw);
    fanbox_media(raw).is_empty() && !list.is_empty() && list.iter().all(|f| api::file_url(f).is_none()) && (detailed(raw) || raw["has_full"].as_bool() == Some(false))
}

/// Where a page is shown from: the full file, or the preview when that is known to be all there is.
fn shown_url(raw: &Value, file: &Value) -> Option<String> {
    api::file_url(file).or_else(|| (!is_video(file) && (detailed(raw) || raw["has_full"].as_bool() == Some(false))).then(|| file["path"].as_str().and_then(api::thumbnail_url)).flatten())
}

fn details_of(raw: &Arc<Value>) -> Result<Arc<Value>, String> {
    if detailed(raw) { return Ok(raw.clone()); }
    let (s, c, p) = key(raw).ok_or("Not a Pawchive post")?;
    api::post(&s, &c, &p).map(Arc::new)
}

fn title(raw: &Value) -> String {
    raw["title"].as_str().filter(|t| !t.is_empty()).map_or_else(|| format!("#{}", raw["id"].as_str().unwrap_or("")), String::from)
}

/// The extension that fits what the bytes really are, for a picture the app can show. A thumbnail's address
/// keeps the original's extension whatever the server sends, and egui picks its decoder by the name.
fn format_of(bytes: &[u8]) -> Option<&'static str> {
    let format = image::guess_format(bytes).ok()?;
    image::ImageReader::with_format(std::io::Cursor::new(bytes), format).into_dimensions().ok()?;
    format.extensions_str().first().copied()
}

/// A smaller copy of a full picture, for when there is no usable thumbnail.
fn shrink(bytes: &[u8]) -> Option<Vec<u8>> {
    let small = image::load_from_memory(bytes).ok()?.thumbnail(600, 600).into_rgb8();
    let mut out = std::io::Cursor::new(vec![]);
    small.write_to(&mut out, image::ImageFormat::Jpeg).ok()?;
    Some(out.into_inner())
}

/// A tile's picture and its extension: the thumbnail, else one made from the full file.
fn thumbnail(file: &Value) -> Option<(&'static str, Vec<u8>)> {
    let get = |url: String| api::fetch(&url, &player::Progress::default()).ok();
    if let Some(bytes) = file["path"].as_str().and_then(api::thumbnail_url).and_then(get) {
        if let Some(ext) = format_of(&bytes) { return Some((ext, bytes)); }
    }
    let full = api::file_url(file)?;
    // Not worth a long wait on a host that is down.
    hosts::verify(&full).ok()?;
    let bytes = shrink(&get(full)?)?;
    Some(("jpg", bytes))
}

/// A plain dark tile, so that a post whose pictures cannot be previewed can still be opened.
fn blank() -> Option<(&'static str, Vec<u8>)> {
    let mut out = std::io::Cursor::new(vec![]);
    image::RgbaImage::from_pixel(400, 300, image::Rgba([28, 28, 36, 255])).write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(("png", out.into_inner()))
}

fn uri(id: u64, part: &str, ext: &str) -> String { format!("bytes://pawchive/{id}-{part}.{ext}") }

/// A tile from a list entry. An entry without files, or without full ones, has its details asked for.
/// An error means the creator could not be checked for the AI tag, so the post is left out.
/// A Fanbox post is read from Fanbox itself, unless that fails.
fn load_post(page: u32, card: Value, files: &player::Files) -> Result<Option<Post>, ()> {
    let Some((s, c, p)) = key(&card) else { return Ok(None) };
    let card_favorites = card["favorites"].as_u64();
    let raw = if card.get("file").is_none() || (!detailed(&card) && (s == "fanbox" || unresolved(&card))) {
        match api::post(&s, &c, &p) {
            Ok(full) => full,
            Err(_) if card.get("file").is_some() => card,
            Err(_) => return Ok(None),
        }
    } else { card };
    let (hidden, uses_blocked) = api::creator_ai(&s, &c).map_err(|_| ())?;
    if hidden { return Ok(None); }
    // An entry of the recent posts has no tags, so its details are asked for when the creator uses a blocked one.
    let mut raw = if uses_blocked && !detailed(&raw) && raw.get("tags").is_none() { api::post(&s, &c, &p).map_err(|_| ())? } else { raw };
    // Only the popular page counts favorites, so the post's details keep its number.
    if let (Some(n), Some(post)) = (card_favorites, raw.as_object_mut()) { post.insert("favorites".into(), n.into()); }
    if blocked(&raw) { return Ok(None); }
    let id = pawchive_id(&s, &c, &p);
    // Fanbox is tried here, so that the viewer and Save know whether to use it.
    let from_fanbox = |url: &String| picture_file(files, url).ok().and_then(|b| shrink(&b)).map(|b| ("jpg", b));
    let linked = fanbox_images(&raw);
    let mut first = None;
    if !fanbox_media(&raw).is_empty() {
        let works = match linked.first() {
            Some(url) => { first = from_fanbox(url); first.is_some() }
            None => {
                let videos = fanbox_videos(&raw);
                let works = videos.first().is_some_and(|url| api::reachable(url));
                // With no full picture to show, the tile takes a frame of the video.
                if works && !pictures(&raw).iter().any(|f| api::file_url(f).is_some()) {
                    first = videos.first().and_then(|url| player::still(std::path::Path::new(url))).and_then(|b| shrink(&b)).map(|b| ("jpg", b));
                }
                works
            }
        };
        raw[if works { "fanbox_direct" } else { "fanbox_error" }] = true.into();
    }
    if media(&raw).is_empty() && zips(&raw).is_empty() { return Ok(None); }
    // Videos have no thumbnail on the site, so the tile shows the post's pictures.
    let mut stills = pictures(&raw);
    if !fanbox_media(&raw).is_empty() { stills.retain(|f| api::file_url(f).is_some()); }
    let direct = first.is_some();
    let Some((ext, bytes)) = first.or_else(|| stills.first().and_then(|f| thumbnail(f))).or_else(blank) else { return Ok(None) };
    let aspect = real_aspect(&bytes, 0.7);
    let second = if direct { linked.get(1).and_then(from_fanbox) } else { stills.get(1).and_then(|f| thumbnail(f)) };
    let second = second.map(|(ext, bytes)| {
        let aspect = real_aspect(&bytes, 0.7);
        Second { uri: uri(id, "p1", ext), bytes: bytes.into(), aspect }
    });
    Ok(Some(Post { page, id, aspect, uri: uri(id, "thumb", ext), bytes: bytes.into(), raw: Arc::new(raw), second }))
}

fn forget(ctx: &egui::Context, p: &Post) {
    ctx.forget_image(&p.uri);
    if let Some(s) = &p.second { ctx.forget_image(&s.uri); }
}

enum Msg { At(u32), Count(usize), Creator(Who), Post(Post), Note(String), Failed(String) }

/// How many posts one load looks for, and the most pages of the site it goes through for them.
const ENOUGH: usize = 20;
const SCAN: u32 = 25;

/// Where a search's posts come from, page by page.
enum Source { One([String; 3]), Popular(String, Option<String>), Creator(Who, String, Vec<String>), Recent }

fn fetch(search: &str, page: u32, least: u64, files: &player::Files, tx: &mpsc::Sender<Msg>, ctx: &egui::Context) -> Result<(), String> {
    // Words that the site cannot search its popular list for, matched here.
    let mut wanted = String::new();
    let mut source = if let Some(post) = search.strip_prefix("post:") {
        match post.trim().split('/').collect::<Vec<_>>().as_slice() {
            [s, c, p] => Source::One([s.to_string(), c.to_string(), p.to_string()]),
            _ => return Err("That is not a post's address".into()),
        }
    } else if let Some(id) = crate::share::post_id(search, crate::share::PAWCHIVE_DIGITS) {
        Source::One(api::find_post(id)?)
    } else if let Some((period, date, words)) = popular_of(search) {
        if !PERIODS.iter().any(|p| p.0 == period) { return Err("Popular posts are by day, week or month".into()); }
        let (artist, tags, words) = parts(&words);
        if artist.is_some() || !tags.is_empty() { return Err("Popular posts cannot be narrowed by artist: or tag:".into()); }
        wanted = words;
        Source::Popular(period, date)
    } else {
        let (artist, tags, words) = parts(search);
        match artist {
            Some(value) => {
                let mut found = who(&value)?;
                if api::creator_is_ai(&found.service, &found.id)? {
                    return Err(format!("{} is hidden: their profile has the \"AI generated\" tag", found.name));
                }
                if least > 0 {
                    let favorites = api::creators()?.iter().find(|c| c.service == found.service && c.id == found.id).map_or(0, |c| c.favorited);
                    if favorites < least { return Err(format!("{} has {favorites} favorites, fewer than your minimum of {least}", found.name)); }
                }
                if page == 1 {
                    found.tags = api::creator_tags(&found.service, &found.id).unwrap_or_default();
                    if tx.send(Msg::Creator(found.clone())).is_err() { return Ok(()); }
                }
                Source::Creator(found, words, tags)
            }
            None => Source::Recent,
        }
    };
    // A post asked for by itself is shown however few favorites its creator has.
    let least = if matches!(source, Source::One(_)) { 0 } else { least };
    let (mut shown, mut looked, mut unchecked) = (0, 0, 0);
    for n in page..page.saturating_add(SCAN).min(PAGE_LIMIT + 1) {
        // A retry after a failure starts at the page that failed.
        if tx.send(Msg::At(n)).is_err() { return Ok(()); }
        let mut cards = match &mut source {
            Source::One([s, c, p]) => if n == 1 { vec![api::post(s, c, p)?] } else { vec![] },
            Source::Popular(period, date) => api::popular(period, date, n)?,
            Source::Creator(who, words, tags) => api::creator_posts(&who.service, &who.id, words, tags, n)?,
            Source::Recent => api::posts(search, n)?,
        };
        // The count is of what the site sent, so that a page filtered empty is not taken for the last.
        if tx.send(Msg::Count(cards.len())).is_err() { return Ok(()); }
        if cards.is_empty() { break; }
        looked += 1;
        if !wanted.is_empty() { cards.retain(|card| titled(card, &wanted)); }
        if least > 0 {
            let creators = api::creators()?;
            let enough: HashSet<(&str, &str)> = creators.iter().filter(|c| c.favorited >= least).map(|c| (c.service.as_str(), c.id.as_str())).collect();
            cards.retain(|card| key(card).is_some_and(|(s, c, _)| enough.contains(&(s.as_str(), c.as_str()))));
        }
        // A few at a time, handed over in order.
        for batch in cards.chunks(4) {
            let jobs: Vec<_> = batch.iter().cloned().map(|card| { let files = files.clone(); std::thread::spawn(move || load_post(page, card, &files)) }).collect();
            for job in jobs {
                match job.join() {
                    Ok(Ok(Some(post))) => {
                        if tx.send(Msg::Post(post)).is_err() { return Ok(()); }
                        shown += 1;
                        ctx.request_repaint();
                    }
                    Ok(Err(())) => unchecked += 1,
                    _ => {}
                }
            }
            if let Some(message) = api::busy() { return Err(message); }
        }
        if shown >= ENOUGH { break; }
    }
    if unchecked > 0 {
        let _ = tx.send(Msg::Note(format!("{unchecked} posts are hidden: they could not be checked for AI tags")));
    } else if looked > 1 {
        let _ = tx.send(Msg::Note(format!("Looked through {looked} pages and found {shown} posts")));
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

/// Starts the message of a failure that Pawchive's own copies may get round.
const FANBOX: &str = "Fanbox: ";

/// What the viewer already knows of a zip, handed to Save.
enum Held {
    Ready(Arc<unpack::Archive>),
    /// Its password was asked for and not given.
    Locked,
    Empty,
}

/// Zips that Save downloaded, for the viewer to take over.
type Found = Arc<std::sync::Mutex<Vec<(String, unpack::Opened)>>>;

/// Where one page of a saved post comes from.
enum PageSource { Clip(String), Picture(usize), Packed(Arc<unpack::Archive>, usize) }

/// Saves the post. Should Fanbox fail on a file while Pawchive has copies, those are saved.
#[allow(clippy::too_many_arguments)]
fn save(raw: &Value, inbox: &std::path::Path, have: &HashSet<u64>, files: &player::Files, videos: &player::Cache, mut held: Vec<(String, Held)>, found: &Found, progress: &player::Progress) -> Saving {
    match save_from(raw, inbox, have, files, videos, &mut held, found, progress) {
        Saving::Failed(e) if e.starts_with(FANBOX) && (page_list(raw).iter().any(|f| api::file_url(f).is_some()) || !zips(raw).is_empty()) => {
            let mut own = raw.clone();
            own["fanbox_error"] = true.into();
            save_from(&own, inbox, have, files, videos, &mut held, found, progress)
        }
        state => state,
    }
}

#[allow(clippy::too_many_arguments)]
fn save_from(raw: &Value, inbox: &std::path::Path, have: &HashSet<u64>, cache: &player::Files, videos: &player::Cache, held: &mut Vec<(String, Held)>, found: &Found, progress: &player::Progress) -> Saving {
    if blocked(raw) { return Saving::Failed("This post is excluded".into()); }
    let Some((s, c, p)) = key(raw) else { return Saving::Failed("Not a Pawchive post".into()) };
    match api::creator_is_ai(&s, &c) {
        Ok(false) => {}
        Ok(true) => return Saving::Failed("This creator is excluded".into()),
        Err(e) => return Saving::Failed(format!("Could not check the creator for the AI tag: {e}")),
    }
    let linked = fanbox_images(raw);
    let fanbox = !linked.is_empty();
    let list = pictures(raw);
    let files: Vec<(String, String)> = if fanbox {
        linked.into_iter().filter_map(|u| { let ext = extension(bare(&u))?; Some((u, ext)) }).collect()
    } else {
        list.iter().filter_map(|f| Some((api::file_url(f)?, extension(f["path"].as_str()?)?))).collect()
    };
    let clips = clips(raw);
    // Pictures with only a preview are left out.
    let mut left_out = match list.len().saturating_sub(files.len()) { n if n > 0 && !fanbox => format!("; {n} pictures with only a preview were left out"), _ => String::new() };
    // Fanbox failed and Pawchive's copies are being saved, which may lack some of its videos.
    if raw["fanbox_error"].as_bool() == Some(true) {
        let missing = fanbox_links(raw).iter().filter(|u| is_video_url(u)).count().saturating_sub(clips.len());
        if missing > 0 { left_out += &format!("; {missing} Fanbox videos were not saved"); }
    }

    // What is in the zips, extracting those the viewer has not.
    let mut packed: Vec<(Arc<unpack::Archive>, usize)> = vec![];
    for (url, name) in zips(raw) {
        let zip = match held.iter().find(|h| h.0 == url).map(|h| &h.1) {
            Some(Held::Ready(zip)) => zip.clone(),
            Some(Held::Empty) => continue,
            Some(Held::Locked) => { left_out += &format!("; {name} needs a password and was left out"); continue; }
            None => {
                if unpack::has_media(&url) == Ok(false) { continue; }
                match unpack::fetch(&url, progress) {
                    Err(e) => return Saving::Failed(format!("{name}: {}", hosts::explain(&url, e))),
                    Ok(unpack::Opened::Locked(locked)) => {
                        if let Ok(mut f) = found.lock() { f.push((url, unpack::Opened::Locked(locked))); }
                        return Saving::Failed(format!("{name} needs a password: enter it in the post's viewer, or press Retry to save without this zip"));
                    }
                    Ok(unpack::Opened::Ready(zip, closed)) => {
                        if closed > 0 { left_out += &format!("; {closed} files in {name} could not be opened"); }
                        if let Ok(mut f) = found.lock() { f.push((url.clone(), unpack::Opened::Ready(zip.clone(), closed))); }
                        held.push((url, Held::Ready(zip.clone())));
                        zip
                    }
                }
            }
        };
        packed.extend((0..zip.len()).map(|n| (zip.clone(), n)));
    }

    // Videos come first, then pictures; in each, the post's own files before those in zips.
    let (packed_videos, packed_pictures): (Vec<_>, Vec<_>) = packed.into_iter().partition(|(zip, n)| zip.is_video(*n));
    let mut sources: Vec<PageSource> = clips.into_iter().map(PageSource::Clip).collect();
    sources.extend(packed_videos.into_iter().map(|(zip, n)| PageSource::Packed(zip, n)));
    let movies = sources.len();
    sources.extend((0..files.len()).map(PageSource::Picture));
    sources.extend(packed_pictures.into_iter().map(|(zip, n)| PageSource::Packed(zip, n)));
    let total = sources.len();
    if total == 0 {
        return Saving::Failed(if list.is_empty() { "The post has no pictures or videos" } else { "Pawchive has only previews of this post's pictures" }.into());
    }
    // Asked before anything is downloaded, rather than failing half way through a post.
    let here = |url: &str| cache.lock().is_ok_and(|f| f.contains_key(url)) || player::cached(videos, url).is_some();
    let addresses = sources.iter().filter_map(|s| match s { PageSource::Clip(url) => Some(url.as_str()), PageSource::Picture(n) => Some(files[*n].0.as_str()), PageSource::Packed(..) => None });
    if let Some(e) = addresses.filter(|url| !here(url)).find_map(|url| hosts::verify(url).err()) { return Saving::Failed(e); }
    let linked_videos = fanbox_videos(raw);
    let get = |at: usize, done: usize| -> Result<(Vec<u8>, String), String> {
        progress.set(done as u64, total as u64);
        match &sources[at] {
            PageSource::Clip(url) => {
                let from = if linked_videos.contains(url) { FANBOX } else { "" };
                // A lone file shows its bytes; among several they would confuse the count of pages.
                let quiet = player::Progress::default();
                video_file(videos, url, if total == 1 { progress } else { &quiet }).map_err(|e| format!("{from}Page {}: {e}", at + 1))
            }
            PageSource::Picture(n) => {
                let from = if fanbox { FANBOX } else { "" };
                let data = picture_file(cache, &files[*n].0).map_err(|e| format!("{from}Page {}: {e}", at + 1))?;
                if fanbox && image::guess_format(&data).is_err() { return Err(format!("{from}Page {} is not a picture", at + 1)); }
                Ok((data.to_vec(), files[*n].1.clone()))
            }
            PageSource::Packed(zip, n) => packed_file(zip, *n).map_err(|e| format!("{}: {e}", zip.name(*n))),
        }
    };
    // The first picture, or video without any, tells whether Danbooru has the post, before the rest is fetched.
    let key_page = if movies < total { movies } else { 0 };
    let first = match get(key_page, 0) { Ok(first) => first, Err(e) => return Saving::Failed(e) };
    let found_post = match danbooru_post(&first.0) {
        Ok(f) => f,
        Err(e) => return Saving::Failed(format!("Could not look it up on Danbooru: {e}")),
    };
    let dan = match found_post.as_ref().map(|p| p["id"].as_u64()) {
        Some(None) => return Saving::Failed("Danbooru's answer had no post ID".into()),
        Some(Some(dan)) if have.contains(&dan) => return Saving::Have(dan),
        Some(dan) => dan,
        None if !tagger::ready() => return Saving::Missing("This post is not on Danbooru, and saving it needs the tag model (Settings, Tag model)".into()),
        None => None,
    };
    let mut pages = Vec::with_capacity(total);
    for at in (0..total).filter(|&at| at != key_page) {
        if progress.cancelled() { return Saving::Failed("Cancelled".into()); }
        match get(at, pages.len() + 1) { Ok(page) => pages.push(page), Err(e) => return Saving::Failed(e) }
    }
    pages.insert(key_page, first);
    // A zip often repeats the post's own files.
    let mut seen = HashSet::new();
    pages.retain(|page| seen.insert(md5::compute(&page.0).0));
    progress.set(total as u64, total as u64);
    if let (Some(post), Some(dan)) = (found_post.as_ref(), dan) {
        let first = pages.remove(0);
        let mut post = post.clone();
        post["saved_from"] = format!("{}/{s}/user/{c}/post/{p}", api::site()).into();
        // Danbooru's size is the picture's, while the file that goes first is a video.
        if movies > 0 && key_page > 0 {
            let Some((width, height)) = crate::library::video_dimensions(&first.0) else { return Saving::Failed("ffmpeg could not read the video: it must be beside this app or on PATH".into()) };
            post["image_width"] = width.into();
            post["image_height"] = height.into();
        }
        return match browser::download_from(&post, inbox, progress, "pawchive", Some(first), pages) {
            Ok(w) => Saving::Done(w.or_else(|| (!left_out.is_empty()).then(|| "Saved the post".to_string())).map(|w| w + &left_out), dan),
            Err(e) => Saving::Failed(e),
        };
    }
    match local::save(raw, &s, &c, &p, pages, inbox) { Ok(note) => Saving::Local(note + &left_out), Err(e) => Saving::Failed(e) }
}

/// A picture or video out of a zip, and the extension its content calls for.
fn packed_file(zip: &unpack::Archive, n: usize) -> Result<(Vec<u8>, String), String> {
    if zip.is_video(n) {
        let media = zip.video(n)?;
        let player::Media::Video { ref path, .. } = media else { return Err("Not a video".into()) };
        if std::fs::metadata(path).map_err(|e| e.to_string())?.len() > browser::MAX_FILE { return Err("The video is too large".into()); }
        let data = std::fs::read(path).map_err(|e| e.to_string())?;
        let ext = match player::container(&data) { Some("mov") => "mp4", Some(_) => "webm", None => return Err("This is not a video".into()) };
        return Ok((data, ext.into()));
    }
    let data = zip.picture(n)?;
    let ext = image::guess_format(&data).ok().and_then(|f| f.extensions_str().first()).ok_or("This is not a picture")?;
    Ok((data, ext.to_string()))
}

type Detail = (u64, Result<Arc<Value>, String>);

/// A suggestion for the search bar: what is shown, its kind, and the search word it stands for.
type Hint = (String, &'static str, String);

#[derive(Default)]
struct Complete {
    /// The word the suggestions are for.
    word: String,
    hints: Vec<Hint>,
    picked: Option<usize>,
}

/// A page of the open post. It is decoded and made a texture here, ahead of being turned to, so that turning
/// to it shows it at once.
struct Page {
    rx: mpsc::Receiver<Result<Frame, String>>,
    ready: Option<(egui::TextureHandle, Arc<[u8]>)>,
    failed: bool,
    /// The preview, shown because the full file's host is down.
    stand_in: bool,
    /// When an animation's next frame goes on screen; None for a still picture.
    due: Option<Instant>,
}

/// A page's picture, its file, and how long it stays up (zero for a still picture).
type Frame = (egui::ColorImage, Arc<[u8]>, Duration);

/// A picture file, from this search's downloads or from its address.
fn picture_file(files: &player::Files, url: &str) -> Result<Arc<[u8]>, String> {
    player::file(files, url, || api::fetch(url, &player::Progress::default()).map_err(|e| hosts::explain(url, e)))
}

/// The post open in the viewer and the pages fetched for it.
pub struct Viewing {
    id: u64, raw: Arc<Value>, uri: String, bytes: Arc<[u8]>, page: usize,
    /// The page on screen: the one left, until the open one is ready.
    shown: usize,
    pages: HashMap<usize, Page>,
    thumbs: reader::Thumbs,
    /// The player of the open page when it is a video, with the address it plays.
    player: Option<(String, player::Player)>,
    /// This search's videos and picture files, which outlast the viewer.
    media: player::Cache,
    files: player::Files,
    /// The pages as last laid out, to keep the place when a zip is extracted or dropped.
    layout: Vec<(String, usize)>,
}

/// A picture ready to be made a texture, no larger than `limit`.
fn texture_image(mut img: image::DynamicImage, limit: u32) -> egui::ColorImage {
    if img.width() > limit || img.height() > limit { img = img.resize(limit, limit, image::imageops::FilterType::Triangle); }
    let rgba = img.into_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw())
}

/// Sends a page's picture, or a GIF's frames round and round until the page is dropped. Frames are decoded
/// as they are wanted, so a long animation is never whole in memory.
fn decode(bytes: Arc<[u8]>, limit: u32, tx: &mpsc::SyncSender<Result<Frame, String>>, ctx: &egui::Context) -> Result<(), String> {
    let bad = |e: image::ImageError| format!("The page is not a picture: {e}");
    let send = |img: image::DynamicImage, delay: Duration| {
        let sent = tx.send(Ok((texture_image(img, limit), bytes.clone(), delay))).is_ok();
        ctx.request_repaint();
        sent
    };
    // Told by the content, not the name.
    if !matches!(image::guess_format(&bytes), Ok(image::ImageFormat::Gif)) {
        send(image::load_from_memory(&bytes).map_err(bad)?, Duration::ZERO);
        return Ok(());
    }
    loop {
        let mut count = 0;
        for frame in GifDecoder::new(std::io::Cursor::new(&bytes[..])).map_err(bad)?.into_frames() {
            let frame = match frame {
                Ok(f) => f,
                // A damaged end: what came before it still plays.
                Err(_) if count > 0 => break,
                Err(e) => return Err(bad(e)),
            };
            let (ms, per) = frame.delay().numer_denom_ms();
            let ms = u64::from(ms / per.max(1));
            // As browsers do with delays too short to be meant.
            let delay = Duration::from_millis(if ms < 20 { 100 } else { ms });
            if !send(image::DynamicImage::ImageRgba8(frame.into_buffer()), delay) { return Ok(()); }
            count += 1;
        }
        if count < 2 { return Ok(()); }
    }
}

impl Viewing {
    /// Takes in the pages that have arrived, and asks for the open one and the next.
    /// Takes in a changed list of pages. Pages are cached by number, so those are made again.
    fn lay_out(&mut self, list: &[Item]) {
        let ids: Vec<_> = list.iter().map(Item::id).collect();
        if ids == self.layout { return; }
        if let Some(old) = self.layout.get(self.page) {
            self.page = ids.iter().position(|id| id == old).or_else(|| ids.iter().position(|id| id.0 == old.0))
                .unwrap_or(self.page.min(ids.len().saturating_sub(1)));
            self.shown = self.page;
            self.pages.clear();
            self.thumbs = Default::default();
            self.player = None;
        }
        self.layout = ids;
    }

    fn fetch(&mut self, ctx: &egui::Context, list: &[Item]) -> Result<(), String> {
        let (open, shown) = (self.page, self.shown);
        self.pages.retain(|&n, _| n == shown || n.abs_diff(open) <= 2);
        // A preview is replaced once its host is back, and a page still waiting on a host found to be down
        // gives way to its preview.
        let (raw_files, videos) = (&self.files, &self.media);
        self.pages.retain(|&n, page| {
            let Some(Item::File(f)) = list.get(n).filter(|i| !i.is_video()) else { return true };
            let down = held_back(ctx, f, raw_files, videos).is_some();
            if page.stand_in { down } else { page.ready.is_some() || !down }
        });
        let video = list.get(open).filter(|i| i.is_video()).and_then(|i| match i {
            // Not started on a host that is down.
            Item::File(f) => api::file_url(f).filter(|url| self.player.as_ref().is_some_and(|p| &p.0 == url) || held_back(ctx, f, &self.files, &self.media).is_none()),
            Item::Entry(url, _, n) => Some(format!("{url}#{n}")),
            Item::Url(url) => Some(url.clone()),
            Item::Zip(..) => None,
        });
        if self.player.as_ref().map(|p| &p.0) != video.as_ref() {
            self.player = video.and_then(|key| {
                let (cache, address) = (self.media.clone(), key.clone());
                let player = match list.get(open)? {
                    Item::Entry(_, zip, n) => {
                        let (zip, n) = (zip.clone(), *n);
                        player::Player::new(ctx, move |_| player::keep(&cache, address, || zip.video(n)))
                    }
                    _ => {
                        let ext = bare(&key).rsplit_once('.').map_or("mp4", |x| x.1).to_lowercase();
                        player::Player::new(ctx, move |progress| player::keep(&cache, address.clone(), || player::Media::download_any_size(&address, &ext, progress).map_err(|e| hosts::explain(&address, e))))
                    }
                };
                Some((key, player))
            });
        }
        // The player shows its own progress, and a zip's page has nothing to load.
        let waiting_video = matches!(list.get(open), Some(Item::File(f)) if is_video(f) && self.player.is_none());
        if self.player.is_some() || waiting_video || matches!(list.get(open), Some(Item::Zip(..))) { self.shown = open; }
        for n in [open, open + 1] {
            // Where the page's picture comes from.
            let files = self.files.clone();
            let mut stand_in = false;
            let source: Box<dyn FnOnce() -> Result<Arc<[u8]>, String> + Send> = match list.get(n) {
                Some(Item::File(f)) if !is_video(f) => {
                    stand_in = held_back(ctx, f, &self.files, &self.media).is_some();
                    let url = if stand_in { f["path"].as_str().and_then(api::thumbnail_url) } else { shown_url(&self.raw, f) };
                    let Some(url) = url else { continue };
                    Box::new(move || picture_file(&files, &url))
                }
                Some(Item::Url(url)) if !is_video_url(url) => {
                    let url = url.clone();
                    Box::new(move || picture_file(&files, &url))
                }
                Some(Item::Entry(_, zip, k)) if !zip.is_video(*k) => {
                    let (zip, k) = (zip.clone(), *k);
                    Box::new(move || zip.picture(k).map(Arc::<[u8]>::from))
                }
                _ => continue,
            };
            self.pages.entry(n).or_insert_with(|| {
                // A few frames ahead at most.
                let (tx, rx) = mpsc::sync_channel(2);
                let ctx = ctx.clone();
                let limit = ctx.input(|x| x.max_texture_side) as u32;
                std::thread::spawn(move || {
                    if let Err(e) = source().and_then(|b| decode(b, limit, &tx, &ctx)) {
                        let _ = tx.send(Err(e));
                        ctx.request_repaint();
                    }
                });
                Page { rx, ready: None, failed: false, stand_in, due: None }
            });
        }
        let mut problem = Ok(());
        let now = Instant::now();
        for (&n, page) in &mut self.pages {
            // The first picture is taken at once, later frames when their time comes and only on the page on screen.
            if page.ready.is_none() || (n == self.shown && page.due.is_some_and(|d| now >= d)) {
                match page.rx.try_recv() {
                    Ok(Ok((img, bytes, delay))) => {
                        match &mut page.ready {
                            Some((texture, _)) => texture.set(img, egui::TextureOptions::LINEAR),
                            None => page.ready = Some((ctx.load_texture(format!("pawchive-{}-{n}", self.id), img, egui::TextureOptions::LINEAR), bytes)),
                        }
                        page.due = (!delay.is_zero()).then(|| now + delay);
                    }
                    Ok(Err(e)) => { page.failed = true; if n == open { problem = Err(e); } }
                    Err(_) => {}
                }
            }
        }
        if self.pages.get(&open).is_some_and(|p| p.ready.is_some()) { self.shown = open; }
        // Wake for the next frame. One that is late wakes the screen itself when it is sent.
        if let Some(due) = self.pages.get(&self.shown).and_then(|p| p.due).filter(|&d| d > now) { ctx.request_repaint_after(due - now); }
        problem
    }

    fn ready(&self, n: usize) -> Option<&(egui::TextureHandle, Arc<[u8]>)> { self.pages.get(&n)?.ready.as_ref() }
}

#[derive(Default)]
pub struct Pawchive {
    pub view: Option<Viewing>,
    /// A Pawchive tab is on show, and whether it is the Artists tab.
    pub(super) on: bool,
    pub(super) artists_on: bool,
    pub(super) finder: artists::Finder,
    tags: String, asked: String, page: u32, posts: Vec<Post>,
    rx: Option<mpsc::Receiver<Msg>>, error: String,
    start: u32,
    ended: bool,
    got: usize,
    loaded_at: f32,
    round: u64,
    /// The least favorites a creator needs, and the number the results were asked with.
    pub(super) least: u64,
    applied: u64,
    who: Option<Who>,
    complete: Complete,
    saving: HashMap<u64, Saving>,
    done: Option<(mpsc::Sender<(u64, Saving)>, mpsc::Receiver<(u64, Saving)>)>,
    /// Posts' details, fetched when something needs them.
    details: Option<(mpsc::Sender<Detail>, mpsc::Receiver<Detail>)>,
    asking: HashSet<u64>,
    /// How changing a favorite went.
    favoring: Option<(mpsc::Sender<String>, mpsc::Receiver<String>)>,
    /// Posts to the Danbooru post that has their first picture, for those found when opened.
    found: HashMap<u64, u64>,
    looked: HashSet<u64>,
    lookups: Option<(mpsc::Sender<(u64, u64)>, mpsc::Receiver<(u64, u64)>)>,
    /// Posts to the Danbooru post they were saved from, kept in the config file.
    linked: Option<HashMap<u64, u64>>,
    /// The zips looked into since the last search, by address.
    zips: HashMap<String, Zipped>,
    found_zips: Found,
    /// Videos and picture files downloaded since the search last changed.
    media: player::Cache,
    files: player::Files,
    /// The zip password being typed and the zip it is for, and whether the field has the keyboard.
    password: (String, String),
    typing: bool,
}

impl Pawchive {
    pub fn searched(&self) -> &str { &self.asked }

    pub fn round(&self) -> u64 { self.round }

    /// The least favorites a creator needs to be listed.
    pub(super) fn least(&self) -> u64 { self.least }

    pub fn opened_post(&self) -> Option<u64> { self.view.as_ref().map(|v| v.id) }

    fn linked(&mut self) -> &mut HashMap<u64, u64> {
        self.linked.get_or_insert_with(|| {
            let cfg: Value = std::fs::read(config()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
            cfg["pawchive_linked"].as_object().into_iter().flatten().filter_map(|(k, v)| Some((k.parse().ok()?, v.as_u64()?))).collect()
        })
    }
}

impl App {
    /// Keeps the image hosts' state fresh while Pawchive is on show, and tells of changes.
    pub(super) fn tend_pawchive_hosts(&mut self, ctx: &egui::Context) {
        if self.pawchive.on || self.pawchive.view.is_some() {
            for host in hosts::known() { hosts::refresh(&host, ctx, false); }
        }
        for news in hosts::take_news() {
            if !self.logs.quiet { self.toasts.push(news); }
        }
    }

    fn want_pawchive_details(&mut self, ctx: &egui::Context, id: u64, raw: Arc<Value>) {
        if !self.pawchive.asking.insert(id) { return; }
        let tx = self.pawchive.details.get_or_insert_with(mpsc::channel).0.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send((id, details_of(&raw)));
            ctx.request_repaint();
        });
    }

    fn favorite_pawchive(&mut self, ctx: &egui::Context, raw: &Value, on: bool) {
        let Some((s, c, p)) = key(raw) else { return };
        let tx = self.pawchive.favoring.get_or_insert_with(mpsc::channel).0.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let note = match api::set_favorite(&s, &c, &p, on) {
                Ok(()) => (if on { "Added to your Pawchive favorites" } else { "Removed from your Pawchive favorites" }).to_string(),
                Err(e) => format!("Could not change the favorite: {e}"),
            };
            let _ = tx.send(note);
            ctx.request_repaint();
        });
    }

    pub fn open_pawchive(&mut self, ctx: &egui::Context) {
        self.leave_addon_tabs();
        (self.pawchive.on, self.pawchive.artists_on) = (true, false);
        (self.browser.on, self.settings) = (false, false);
        if self.pawchive.asked.is_empty() { chrome::focus_when_drawn(ctx, egui::Id::new("pawchive_search")); }
    }

    pub fn clear_pawchive(&mut self, ctx: &egui::Context) {
        let b = &mut self.pawchive;
        for p in b.posts.drain(..) { forget(ctx, &p); }
        b.tags.clear();
        b.asked.clear();
        b.error.clear();
        b.zips.clear();
        b.found_zips = Default::default();
        b.media = Default::default();
        b.files = Default::default();
        b.password = Default::default();
        (b.rx, b.page, b.start, b.ended, b.who) = (None, 0, 1, false, None);
    }

    pub fn pawchive_search_again(&mut self, ctx: &egui::Context, words: String) {
        self.pawchive.tags = format!("{words} ");
        self.search_pawchive(ctx, words, 1);
    }

    fn search_pawchive(&mut self, ctx: &egui::Context, words: String, page: u32) {
        if words.trim().is_empty() || self.search_link(ctx, &words) { return; }
        // The number of a post already in the library needs no asking around.
        let saved = crate::share::post_id(&words, crate::share::PAWCHIVE_DIGITS).and_then(|id| {
            let end = format!("/{id}");
            self.items.iter().chain(&self.over_rating).filter(|i| i.meta["origin"]["site"] == "pawchive")
                .find_map(|i| i.meta["origin"]["id"].as_str().filter(|o| o.ends_with(&end)).map(|o| format!("post:{o}")))
        });
        let words = saved.unwrap_or(words);
        // A search for creators, not posts, belongs to the Artists tab.
        if let Some(wanted) = artist_search(&words) {
            // The bar here goes back to the search whose results it shows.
            let kept = &self.pawchive.asked;
            self.pawchive.tags = if kept.is_empty() { String::new() } else { format!("{kept} ") };
            self.open_pawchive_artists(ctx);
            self.search_pawchive_artists(ctx, wanted);
            return;
        }
        for p in self.pawchive.posts.drain(..) { forget(ctx, &p); }
        self.pawchive.looked.clear();
        if self.pawchive.asked != words {
            self.pawchive.zips.clear();
            self.pawchive.found_zips = Default::default();
            self.pawchive.media = Default::default();
            self.pawchive.files = Default::default();
        }
        self.pawchive.password = Default::default();
        let b = &mut self.pawchive;
        let page = page.clamp(1, PAGE_LIMIT);
        // The header stays while the same creator is searched.
        if b.who.is_some() && parts(&b.asked).0 != parts(&words).0 { b.who = None; }
        (b.asked, b.start, b.ended, b.loaded_at, b.round) = (words, page, false, -1.0, b.round + 1);
        self.load_pawchive_page(ctx, page);
    }

    fn load_pawchive_page(&mut self, ctx: &egui::Context, page: u32) {
        // Posts have no rating, so they are all Explicit.
        if self.max_rating < 3 { return; }
        let (tx, rx) = mpsc::channel();
        let b = &mut self.pawchive;
        let files = b.files.clone();
        (b.page, b.rx, b.got) = (page, Some(rx), 0);
        b.error.clear();
        let (words, least, ctx) = (b.asked.clone(), b.least, ctx.clone());
        b.applied = least;
        std::thread::spawn(move || {
            if let Err(e) = fetch(&words, page, least, &files, &tx, &ctx) { let _ = tx.send(Msg::Failed(e)); }
            drop(tx);
            ctx.request_repaint();
        });
    }

    /// Whether the post is known to be on Danbooru. Until then Save carries the pawchive's icon: only the first
    /// page itself can tell, and tiles do not fetch it.
    fn pawchive_on_danbooru(&self, id: u64) -> bool {
        self.pawchive.linked.as_ref().is_some_and(|l| l.contains_key(&id)) || self.pawchive.found.contains_key(&id)
            || matches!(self.pawchive.saving.get(&id), Some(Saving::Done(..) | Saving::Have(_)))
    }

    /// Looks an opened post's first page up on Danbooru, once. A failed lookup only leaves the icon as it is.
    fn look_up_pawchive(&mut self, ctx: &egui::Context, id: u64, first: Arc<[u8]>) {
        if self.pawchive_on_danbooru(id) || !self.pawchive.looked.insert(id) { return; }
        let tx = self.pawchive.lookups.get_or_insert_with(mpsc::channel).0.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            if let Ok(Some(dan)) = danbooru_post(&first).map(|p| p.and_then(|p| p["id"].as_u64())) {
                let _ = tx.send((id, dan));
                ctx.request_repaint();
            }
        });
    }

    fn pawchive_in_library(&self, id: u64) -> bool { self.items.iter().chain(&self.over_rating).any(|i| i.id == id) }

    fn pawchive_needs_tagger(&self, id: u64) -> bool { matches!(self.pawchive.saving.get(&id), Some(Saving::Missing(_))) && !tagger::ready() }

    fn pawchive_save_shown(&self, raw: &Value, id: u64) -> bool { savable(raw) && (!self.pawchive_needs_tagger(id) || !self.hide_install) }

    /// Save button label, tooltip and whether it can be pressed.
    fn pawchive_save_state(&mut self, id: u64) -> (String, String, bool) {
        use egui_phosphor::regular as icon;
        let text = |glyph: &str, word: &str| format!("{glyph}  {word}");
        let dan = self.pawchive.linked().get(&id).copied().or(self.pawchive.found.get(&id).copied());
        if dan.is_some_and(|d| self.pawchive_in_library(d)) || self.pawchive_in_library(id) {
            return (text(icon::CHECK, "Saved"), "In your library".into(), false);
        }
        if self.pawchive_needs_tagger(id) {
            return (text(icon::DOWNLOAD_SIMPLE, "Install Tagger"), "Danbooru does not have this post, and saving it needs the tag model. Opens Settings.".into(), true);
        }
        match self.pawchive.saving.get(&id) {
            Some(Saving::Busy(p)) => (text(icon::CIRCLE_NOTCH, &p.fraction().map_or_else(|| "Saving…".to_string(), |f| format!("{:.0}%", f * 100.0))), "Downloading from Pawchive".into(), false),
            Some(Saving::Done(..) | Saving::Local(_)) => (text(icon::CLOCK, "Queued"), "Waiting for the import".into(), false),
            Some(Saving::Have(_)) => (text(icon::CHECK, "Saved"), "In your library".into(), false),
            Some(Saving::Failed(e)) => (text(icon::ARROW_CLOCKWISE, "Retry"), e.clone(), true),
            _ => (text(icon::DOWNLOAD_SIMPLE, "Save"), "Save the post, with details from Danbooru when it has the picture".into(), true),
        }
    }

    fn save_pawchive(&mut self, ctx: &egui::Context, id: u64, raw: Arc<Value>) {
        if self.pawchive_needs_tagger(id) {
            (self.settings, self.browser.on, self.pawchive.on) = (true, false, false); self.settings_section = crate::settings::Section::Addon("pawchive");
            self.flash_tagger = Some(ctx.input(|i| i.time));
            ctx.request_repaint();
            return;
        }
        let tx = self.pawchive.done.get_or_insert_with(mpsc::channel).0.clone();
        let progress = Arc::new(player::Progress::default());
        self.pawchive.saving.insert(id, Saving::Busy(progress.clone()));
        let have: HashSet<u64> = self.items.iter().chain(&self.over_rating).map(|i| i.id).collect();
        let (inbox, ctx) = (self.inbox.clone(), ctx.clone());
        let details = self.pawchive.details.get_or_insert_with(mpsc::channel).0.clone();
        let (files, videos) = (self.pawchive.files.clone(), self.pawchive.media.clone());
        self.take_found_zips();
        let held: Vec<(String, Held)> = self.pawchive.zips.iter().filter_map(|(url, zip)| Some((url.clone(), match zip {
            Zipped::Ready(zip) => Held::Ready(zip.clone()),
            Zipped::Locked(_) => Held::Locked,
            Zipped::Empty => Held::Empty,
            _ => return None,
        }))).collect();
        let found = self.pawchive.found_zips.clone();
        std::thread::spawn(move || {
            let state = match details_of(&raw) {
                Ok(raw) => { let _ = details.send((id, Ok(raw.clone()))); save(&raw, &inbox, &have, &files, &videos, held, &found, &progress) }
                Err(e) => Saving::Failed(e),
            };
            let _ = tx.send((id, state));
            ctx.request_repaint();
        });
    }

    fn copy_pawchive(&mut self, ctx: &egui::Context, raw: &Arc<Value>) {
        let (raw, files) = (raw.clone(), self.pawchive.files.clone());
        self.copy_image(ctx, menu::Source::Custom(Box::new(move || {
            let raw = details_of(&raw)?;
            let url = media(&raw).iter().find_map(|item| match item {
                Item::File(f) if !is_video(f) => shown_url(&raw, f),
                Item::Url(url) if !is_video_url(url) => Some(url.clone()),
                _ => None,
            }).ok_or("The post has no picture")?;
            picture_file(&files, &url).map(|b| b.to_vec())
        })));
    }

    /// The search bar. Returns the page to search from, if a search was asked for.
    fn pawchive_bar(&mut self, ui: &mut Ui, rating: &mut usize) -> Option<(String, u32)> {
        use egui_phosphor::regular as icon;
        let id = egui::Id::new("pawchive_search");
        let c = &mut self.pawchive.complete;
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
        let loose_paste = paste.clone().filter(|_| !focused && !ui.ctx().wants_keyboard_input() && self.pawchive.view.is_none());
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
                    let before = self.pawchive.start;
                    let r = ui.add(egui::DragValue::new(&mut self.pawchive.start).range(1..=PAGE_LIMIT).prefix("Page ")).on_hover_text("Start from page");
                    let dragged = view::page_drag(ui, &r, &mut self.pawchive.start, before, PAGE_LIMIT);
                    if dragged || (r.lost_focus() && ui.input(|x| x.key_pressed(Key::Enter))) { go = Some((self.pawchive.asked.clone(), self.pawchive.start)); }
                    ui.separator();
                    ui.scope(|ui| {
                        ui.visuals_mut().widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
                        let rater = egui::ComboBox::from_id_salt("pawchive_rating")
                            .selected_text(format!("{}  {}", icon::EYE, RATINGS[*rating]))
                            .show_ui(ui, |ui| for (n, s) in RATINGS.iter().enumerate() { ui.selectable_value(rating, n, format!("Up to {s}")); })
                            .response.on_hover_text("Highest rating to show. Right-click for Sensitive");
                        if view::reset_click(ui, &rater) { *rating = crate::DEFAULT_RATING; }
                        ui.separator();
                        let least = ui.add(egui::DragValue::new(&mut self.pawchive.least).range(0..=1_000_000u64).speed(10.0)
                            .prefix(format!("{}  ", icon::HEART)).suffix("+"))
                            .on_hover_text("Only from creators with at least this many favorites. Drag or click to type; right-click for any");
                        if view::reset_click(ui, &least) { self.pawchive.least = 0; }
                        // Searched again once the number is settled, not at every step of a drag.
                        if !least.dragged() && !least.has_focus() && self.pawchive.least != self.pawchive.applied {
                            self.pawchive.applied = self.pawchive.least;
                            go = Some((self.pawchive.asked.clone(), 1));
                        }
                    });
                    ui.separator();
                    let now = popular_of(&self.pawchive.tags);
                    let (mut period, mut date) = (now.as_ref().map(|p| p.0.clone()), now.as_ref().and_then(|p| p.1.clone()));
                    let mut changed = false;
                    let shown = PERIODS.iter().find(|p| Some(p.0) == period.as_deref()).map_or("Newest", |p| p.1);
                    egui::ComboBox::from_id_salt("pawchive_order").selected_text(shown).show_ui(ui, |ui| {
                        changed |= ui.selectable_value(&mut period, None, "Newest").changed();
                        for (value, name) in PERIODS { changed |= ui.selectable_value(&mut period, Some(value.to_string()), name).changed(); }
                    });
                    // Right to left: the later date's arrow comes first.
                    if let Some(p) = now.as_ref().map(|p| p.0.as_str()) {
                        let later = date.as_deref().and_then(|d| step(Some(d), p, 1));
                        if ui.add_enabled(later.is_some(), flat(icon::CARET_RIGHT)).on_hover_text("Later").clicked() { (date, changed) = (later, true); }
                        ui.label(date.as_deref().unwrap_or("Latest"));
                        if ui.add(flat(icon::CARET_LEFT)).on_hover_text("Earlier").clicked() {
                            if let Some(earlier) = step(date.as_deref(), p, -1) { (date, changed) = (Some(earlier), true); }
                        }
                    }
                    if changed {
                        let words = with_popular(&self.pawchive.tags, period.as_deref(), date.as_deref());
                        if words.is_empty() { clear = true; } else { (self.pawchive.tags, search) = (format!("{words} "), true); }
                    }
                    ui.separator();
                    if (!self.pawchive.tags.is_empty() || !self.pawchive.asked.is_empty()) && ui.add(flat(icon::X)).on_hover_text("Clear search (or right-click the bar)").clicked() {
                        clear = true;
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.label(RichText::new(icon::MAGNIFYING_GLASS).size(22.0));
                        let c = &self.pawchive.complete;
                        let typed = ui.fonts(|f| f.layout_no_wrap(self.pawchive.tags.clone(), FontId::proportional(18.0), Color32::WHITE).size().x);
                        let room = if c.hints.is_empty() { ui.available_width() } else { (typed + 14.0).min(ui.available_width() * 0.6) };
                        let mut layouter = |ui: &Ui, text: &str, _wrap: f32| {
                            let mut job = egui::text::LayoutJob::default();
                            for (word, space) in words_of(text) {
                                let plain = egui::TextFormat { font_id: FontId::proportional(18.0), color: ui.visuals().text_color(), ..Default::default() };
                                let mut f = plain.clone();
                                let kind = if word.starts_with("artist:") || word.starts_with("find:") { Some("artist") } else if word.starts_with("tag:") { Some("general") } else { None };
                                if let Some(kind) = kind { (f.color, f.background) = (Color32::WHITE, chrome::tint(kind).gamma_multiply(0.5)); }
                                job.append(word, 0.0, f);
                                job.append(space, 0.0, plain);
                            }
                            job.first_row_min_height = ui.fonts(|fonts| fonts.row_height(&FontId::proportional(18.0)));
                            ui.fonts(|fonts| fonts.layout_job(job))
                        };
                        chrome::search_caret(ui, id);
                        let r = ui.add(egui::TextEdit::singleline(&mut self.pawchive.tags).id(id).lock_focus(true).frame(false)
                            .font(FontId::proportional(18.0)).hint_text("Search Pawchive posts, or paste a creator or post address").desired_width(room).min_size(vec2(room, 36.0))
                            .vertical_align(egui::Align::Center).layouter(&mut layouter));
                        if take.is_none() && r.lost_focus() && ui.input(|x| x.key_pressed(Key::Enter)) {
                            search = true;
                            if !self.pawchive.tags.trim().is_empty() && !self.pawchive.tags.ends_with(' ') { self.pawchive.tags.push(' '); }
                        }
                        if !c.hints.is_empty() { chrome::suggestion_divider(ui); }
                        ui.spacing_mut().item_spacing.x = 4.0;
                        for (k, (shown, kind, _)) in c.hints.iter().take(5).enumerate() {
                            if k > 0 && ui.available_width() < 170.0 { break; }
                            let next = k == c.picked.unwrap_or(0);
                            if chrome::suggestion(ui, shown, chrome::tint(kind), next).clicked() { take = Some(k); }
                            if next { ui.label(RichText::new("Tab").size(11.0).color(MUTED)); ui.add_space(8.0); }
                        }
                    });
                }));
            chrome::search_outline(ui, bar.response.rect, id);
            clear |= ui.rect_contains_pointer(bar.response.rect) && !view::over_reset_button(ui.ctx()) && ui.input(|i| i.pointer.secondary_clicked());
        });
        ui.add_space(6.0);
        if clear {
            self.clear_pawchive(ui.ctx());
            ui.memory_mut(|m| m.request_focus(id));
        }
        if let Some(text) = loose_paste {
            self.pawchive.tags = format!("{} ", text.trim());
            ui.memory_mut(|m| m.request_focus(id));
            search = true;
        } else if pasted {
            search = true;
        }

        let c = &mut self.pawchive.complete;
        if let Some((_, _, word)) = take.and_then(|k| c.hints.get(k)) {
            // The word being typed is the last one.
            let start = words_of(&self.pawchive.tags).last().map_or(0, |w| w.0.as_ptr() as usize - self.pawchive.tags.as_ptr() as usize);
            let new = format!("{}{word} ", &self.pawchive.tags[..start]);
            self.pawchive.tags = new;
            search = true;
            ui.memory_mut(|m| m.request_focus(id));
            if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), id) {
                let end = egui::text::CCursor::new(self.pawchive.tags.chars().count());
                state.cursor.set_char_range(Some(egui::text::CCursorRange::one(end)));
                state.store(ui.ctx(), id);
            }
        }
        let word = if self.pawchive.tags.ends_with(' ') { String::new() } else { self.pawchive.tags.split_whitespace().last().unwrap_or("").to_string() };
        let tags = self.pawchive.who.as_ref().map_or(&[][..], |w| w.tags.as_slice());
        let c = &mut self.pawchive.complete;
        if word != c.word {
            (c.word, c.picked) = (word, None);
            c.hints.clear();
            if let Some(typed) = c.word.strip_prefix("tag:") {
                let typed = squash(typed);
                c.hints = tags.iter().filter(|t| squash(&t.0).contains(&typed)).take(5).map(|t| (t.0.clone(), "general", term(&t.0))).collect();
            }
        }
        if search {
            let typed = normalize(&self.pawchive.tags);
            if typed.is_empty() {
                self.status = "Type something to search".into();
                ui.memory_mut(|m| m.request_focus(id));
            } else {
                self.pawchive.tags = format!("{typed} ");
                go = Some((typed, 1));
            }
        }
        go
    }

    fn view_pawchive(&mut self, ctx: &egui::Context, n: usize, from: Rect) {
        let id = self.pawchive.posts[n].id;
        let raw = self.pawchive.posts[n].raw.clone();
        if !detailed(&raw) { self.want_pawchive_details(ctx, id, raw); }
        let p = &self.pawchive.posts[n];
        self.pawchive.view = Some(Viewing { id: p.id, raw: p.raw.clone(), uri: p.uri.clone(), bytes: p.bytes.clone(), page: 0, shown: 0, pages: Default::default(), thumbs: Default::default(), player: None, media: self.pawchive.media.clone(), files: self.pawchive.files.clone(), layout: Default::default() });
        (self.flip, self.origin, self.opened, self.tapped) = (false, Some(from), None, None);
        (self.zoom, self.pan) = (1.0, Default::default());
        ctx.request_repaint();
    }

    /// Opens a post of the current results again, for Back and Forward.
    pub fn reopen_pawchive(&mut self, ctx: &egui::Context, id: u64) {
        let Some(n) = self.pawchive.posts.iter().position(|p| p.id == id) else { return };
        self.view_pawchive(ctx, n, Rect::NOTHING);
        self.origin = None;
    }

    /// Takes over the zips that Save downloaded, unless the viewer has got further with them.
    fn take_found_zips(&mut self) {
        let found = self.pawchive.found_zips.lock().map(|mut f| std::mem::take(&mut *f)).unwrap_or_default();
        for (url, opened) in found {
            if matches!(self.pawchive.zips.get(&url), Some(Zipped::Ready(_) | Zipped::Locked(_) | Zipped::Fetching(_))) { continue; }
            let state = match opened {
                unpack::Opened::Locked(locked) => Zipped::Locked(locked),
                unpack::Opened::Ready(zip, _) => if zip.len() > 0 { Zipped::Ready(zip) } else { Zipped::Empty },
            };
            self.pawchive.zips.insert(url, state);
        }
    }

    /// The open post's media, from Fanbox where it links them, followed by its zips. Starts and takes in the work on the zips.
    fn pawchive_items(&mut self, ctx: &egui::Context, raw: &Value) -> Vec<Item> {
        self.take_found_zips();
        let mut list = media(raw);
        for (url, name) in zips(raw) {
            let state = self.pawchive.zips.entry(url.clone()).or_insert_with(|| {
                let url = url.clone();
                Zipped::Looking(Job::new(ctx, move |_| unpack::has_media(&url)))
            });
            let mut note = None;
            let next = match state {
                // When it cannot be told, the zip is offered and checked once downloaded.
                Zipped::Looking(job) => job.rx.try_recv().ok().map(|found| if found == Ok(false) { Zipped::Empty } else { Zipped::Offered }),
                Zipped::Fetching(job) => job.rx.try_recv().ok().map(|done| match done {
                    Ok(unpack::Opened::Locked(locked)) => Zipped::Locked(locked),
                    Ok(unpack::Opened::Ready(zip, locked)) => {
                        if locked > 0 { note = Some(format!("{name}: {locked} files could not be opened (another password, or an unsupported compression)")); }
                        if zip.len() > 0 { Zipped::Ready(zip) } else {
                            if locked == 0 { note = Some(format!("{name} has no pictures or videos, so it was left out")); }
                            Zipped::Empty
                        }
                    }
                    Err(e) => Zipped::Failed(e),
                }),
                _ => None,
            };
            if let Some(next) = next { *state = next; }
            match state {
                Zipped::Empty => {}
                Zipped::Ready(zip) => list.extend((0..zip.len()).map(|n| Item::Entry(url.clone(), zip.clone(), n))),
                _ => list.push(Item::Zip(url, name)),
            }
            if let Some(note) = note { self.status = note; }
        }
        list
    }

    /// The panel on a zip's page, with the button that extracts it.
    fn pawchive_zip_panel(&mut self, ui: &mut Ui, stage: Rect, url: &str, name: &str) {
        let at = Rect::from_center_size(stage.center(), vec2(360.0_f32.min(stage.width() - 20.0), 200.0));
        ui.painter().rect_filled(at, 14.0, Color32::from_black_alpha(225));
        // Clicks on the panel must not close the viewer.
        ui.interact(at, ui.id().with("zip_panel"), Sense::click());
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(at.shrink(16.0)).layout(egui::Layout::top_down(egui::Align::Center)));
        let ui = &mut child;
        ui.add(egui::Label::new(RichText::new(format!("{}  {name}", egui_phosphor::regular::FILE_ZIP)).size(16.0).color(Color32::WHITE)).truncate());
        ui.add_space(8.0);
        let mut start = false;
        // A password to try, or None to go on without the locked files.
        let mut unlock: Option<(unpack::Locked, Option<String>)> = None;
        if self.pawchive.password.0 != url { self.pawchive.password = (url.to_string(), String::new()); }
        match self.pawchive.zips.get(url) {
            Some(Zipped::Looking(_)) => { ui.spinner(); ui.label(RichText::new("Checking what is inside…").color(MUTED)); }
            Some(Zipped::Fetching(job)) => {
                ui.spinner();
                ui.label(RichText::new(job.progress.text()).color(MUTED));
                ui.ctx().request_repaint_after(Duration::from_millis(100));
            }
            Some(Zipped::Failed(e)) => {
                ui.label(RichText::new(e).color(Color32::from_rgb(255, 208, 0)));
                start = ui.button("Retry").clicked();
            }
            Some(Zipped::Locked(locked)) => {
                let typed = &mut self.pawchive.password.1;
                let (text, colour) = if locked.wrong { ("Wrong password", Color32::from_rgb(255, 208, 0)) } else { ("This zip needs a password", MUTED) };
                ui.label(RichText::new(text).color(colour));
                ui.add_space(6.0);
                let field = ui.add(egui::TextEdit::singleline(typed).hint_text("Password").desired_width(240.0));
                self.pawchive.typing = field.has_focus();
                let entered = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                ui.add_space(6.0);
                if (ui.button("Unlock").clicked() || entered) && !typed.is_empty() { unlock = Some((locked.clone(), Some(typed.clone()))); }
                if locked.open_files > 0 && ui.button(format!("Show only the {} unlocked files", locked.open_files)).clicked() { unlock = Some((locked.clone(), None)); }
            }
            _ => {
                ui.label(RichText::new("Only pictures and videos are taken out").color(MUTED));
                ui.add_space(8.0);
                start = ui.add_enabled(hosts::down(url, ui.ctx()).is_none(), egui::Button::new(RichText::new("Extract images").size(16.0))).clicked();
            }
        }
        if start {
            let address = url.to_string();
            let job = Job::new(ui.ctx(), move |progress| unpack::fetch(&address, progress).map_err(|e| hosts::explain(&address, e)));
            self.pawchive.zips.insert(url.to_string(), Zipped::Fetching(job));
        }
        if let Some((locked, password)) = unlock {
            let job = Job::new(ui.ctx(), move |progress| match password {
                Some(password) => unpack::unlock(locked, &password, progress),
                None => unpack::without_password(locked, progress),
            });
            self.pawchive.zips.insert(url.to_string(), Zipped::Fetching(job));
        }
    }

    /// The Library's viewer for a post, with the page reader.
    pub fn pawchive_overlay(&mut self, ctx: &egui::Context) {
        use egui_phosphor::regular as icon;
        let Some(mut v) = self.pawchive.view.take() else { return };
        let typing = std::mem::take(&mut self.pawchive.typing);
        let esc = !typing && ctx.input(|x| x.key_pressed(Key::Escape));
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
        let list = self.pawchive_items(ctx, &v.raw);
        v.lay_out(&list);
        let count = list.len().max(1);
        // On a video, Space plays and pauses instead of turning the page.
        let space = list.get(v.page).is_some_and(Item::is_video) && ctx.input(|i| i.key_pressed(Key::Space));
        let mut turn = if count > 1 && !space { reader::page_keys(ctx, v.page, count, self.reader_rtl).filter(|&n| n < count && n != v.page) } else { None };
        if let Err(e) = v.fetch(ctx, &list) {
            self.status = e;
            // Fanbox failed on a page: Pawchive's own pictures take its place, if it has any.
            if matches!(list.get(v.page), Some(Item::Url(_))) && pictures(&v.raw).iter().any(|f| shown_url(&v.raw, f).is_some()) {
                Arc::make_mut(&mut v.raw)["fanbox_error"] = true.into();
                ctx.request_repaint();
            }
        }
        let first = list.iter().position(|item| !item.is_video() && !matches!(item, Item::Zip(..)));
        if let Some((_, first)) = first.filter(|n| !v.pages.get(n).is_some_and(|p| p.stand_in)).and_then(|n| v.ready(n)) { self.look_up_pawchive(ctx, v.id, first.clone()); }
        let frame = v.player.as_mut().and_then(|p| p.1.frame(ctx));
        // The shape of the page on screen, which stays until the open one is ready.
        // Pawchive gives no sizes: the page's own once it is here, until then the thumbnail's shape.
        let size = frame.map(|f| f.size).or_else(|| v.ready(v.shown).map(|p| p.0.size_vec2())).unwrap_or_else(|| vec2(real_aspect(&v.bytes, 0.7) * 1000.0, 1000.0));

        egui::Area::new(egui::Id::new("pawchive_viewer")).order(egui::Order::Middle).fixed_pos(all.min).show(ctx, |ui| {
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
                if frame.is_none() {
                    if let Some((_, bytes)) = v.ready(v.shown) { app.translator.show(crate::translate::Pic::bytes(bytes.clone(), None)); }
                    app.translator.ahead(v.ready(v.shown + 1).map(|(_, bytes)| crate::translate::Pic::bytes(bytes.clone(), None)));
                }
                // The cover stands in for the first page until it has arrived.
                frame.or_else(|| v.ready(v.shown).filter(|_| t >= 1.0).map(|(texture, _)| egui::load::SizedTexture::from_handle(texture)))
                    .or_else(|| if v.shown == 0 && matches!(list.first(), Some(Item::File(_) | Item::Url(_))) { load(&v.uri, &v.bytes) } else { None })
            });
            turn = self.edge_arrows(ui, size, stage, t, v.page, count, &mut close).or(turn);
            match list.get(v.page) {
                Some(Item::Zip(url, name)) => self.pawchive_zip_panel(ui, stage, url, name),
                None => { ui.painter().text(stage.center(), Align2::CENTER_CENTER, "No pictures or videos in this post's files", FontId::proportional(16.0), Color32::WHITE); }
                _ => {}
            }
            if v.page != v.shown {
                let text = if v.pages.get(&v.page).is_some_and(|p| p.failed) { "This page could not be loaded. Turn away and back to retry.".to_string() }
                    else { format!("Loading page {}…", v.page + 1) };
                let painter = ui.painter();
                let words = painter.layout_no_wrap(text, FontId::proportional(16.0), Color32::WHITE);
                let at = Rect::from_center_size(stage.center(), words.size());
                painter.rect_filled(at.expand(10.0), 8.0, Color32::from_black_alpha(190));
                painter.galley(at.min, words, Color32::WHITE);
            }

            if matches!(list.get(v.shown), Some(Item::File(f)) if is_preview(&v.raw, f)) {
                let words = ui.painter().layout_no_wrap(PREVIEW_WORD.to_string(), FontId::proportional(12.0), PREVIEW_YELLOW.1);
                let pill = Rect::from_center_size(pos2(stage.center().x, stage.top() + 24.0), words.size() + vec2(16.0, 6.0));
                ui.painter().rect_filled(pill, pill.height() / 2.0, PREVIEW_YELLOW.0);
                ui.painter().galley(pill.min + vec2(8.0, 3.0), words, PREVIEW_YELLOW.1);
            }

            // The open page's full file is out of reach.
            let blocked_page = match list.get(v.page) {
                Some(Item::File(f)) => held_back(ui.ctx(), f, &v.files, &v.media).map(|h| (h, if is_video(f) { "This video cannot be played until it is back." } else { "Showing the low-resolution preview instead." })),
                Some(Item::Zip(url, _)) => hosts::down(url, ui.ctx()).map(|h| (h, "This zip cannot be extracted until it is back.")),
                _ => None,
            };
            if let Some(((host, why), effect)) = blocked_page {
                let at = Rect::from_min_size(pos2(stage.center().x - 230.0_f32.min(stage.width() / 2.0 - 16.0), stage.top() + 16.0), vec2(460.0_f32.min(stage.width() - 32.0), 118.0));
                ui.painter().rect_filled(at, 14.0, DOWN_RED.0);
                // Clicks on the banner must not close the viewer.
                ui.interact(at, ui.id().with("host_down"), Sense::click());
                let mut banner = ui.new_child(egui::UiBuilder::new().max_rect(at.shrink(12.0)).layout(egui::Layout::top_down(egui::Align::Center)));
                banner.label(RichText::new(format!("{}  Full resolution unavailable", icon::CLOUD_SLASH)).size(16.0).strong().color(Color32::WHITE));
                banner.add(egui::Label::new(RichText::new(format!("{host} is down: {why}. {effect}")).size(12.5).color(DOWN_RED.1)).wrap());
                let checking = hosts::state(&host).checking;
                if banner.add_enabled(!checking, egui::Button::new(if checking { "Checking…" } else { "Check again" })).clicked() { hosts::refresh(&host, banner.ctx(), true); }
            }

            let (seen, on) = self.side_handle(ui, all, edge);
            if count > 1 {
                let before = self.reader_rtl;
                let (thumbs, media, files) = (&mut v.thumbs, &v.media, &v.files);
                turn = reader::page_controls_marked(ui, stage, 80.0, seen, on, v.page, count, &mut self.reader_rtl, &mut |ctx, n| {
                    let file = match list.get(n)? {
                        Item::File(f) => f,
                        Item::Url(url) if is_video_url(url) => {
                            let (url, media) = (url.clone(), media.clone());
                            return thumbs.get(ctx, n, move || match player::cached(&media, &url).as_deref() {
                                Some(player::Media::Video { path, .. }) => player::still(path),
                                _ => player::still(std::path::Path::new(&url)),
                            });
                        }
                        Item::Url(url) => {
                            let (url, files) = (url.clone(), files.clone());
                            return thumbs.get(ctx, n, move || picture_file(&files, &url).ok().map(|b| b.to_vec()));
                        }
                        Item::Zip(..) => return None,
                        Item::Entry(_, zip, k) => {
                            let (zip, k, media, key) = (zip.clone(), *k, media.clone(), format!("{}#{k}", list[n].id().0));
                            return thumbs.get(ctx, n, move || if zip.is_video(k) {
                                // Shared with the player, so that a video is taken out once.
                                match *player::keep(&media, key, || zip.video(k)).ok()? { player::Media::Video { ref path, .. } => player::still(path), _ => None }
                            } else {
                                zip.picture(k).ok()
                            });
                        }
                    };
                    // The site has no thumbnail of a video, so a frame is taken: from the download if it is here.
                    if is_video(file) {
                        let (url, media) = (api::file_url(file)?, media.clone());
                        return thumbs.get(ctx, n, move || match player::cached(&media, &url).as_deref() {
                            Some(player::Media::Video { path, .. }) => player::still(path),
                            _ => player::still(std::path::Path::new(&url)),
                        });
                    }
                    let url = api::thumbnail_url(file["path"].as_str()?)?;
                    let files = files.clone();
                    thumbs.get(ctx, n, move || picture_file(&files, &url).ok().map(|b| b.to_vec()))
                }, &|n| matches!(list.get(n), Some(Item::Zip(..))).then_some("Not extracted")).or(turn);
                if self.reader_rtl != before {
                    if let Err(e) = save_config(serde_json::json!({ "reader_right_to_left": self.reader_rtl })) { self.status = e.to_string(); }
                }
            }

            if self.share_button(ui, stage, seen, on) {
                if let Some((s, c, p)) = key(&v.raw) { self.share_link(ui.ctx(), crate::share::Link::Pawchive(s, c, p)); }
            }

            if let Some((_, player)) = &mut v.player {
                // Above the Save button, and above the page strip when there is one.
                let lift = if count > 1 { 270.0 } else { 100.0 };
                let at = Rect::from_center_size(pos2(stage.center().x, stage.bottom() - lift), vec2(440.0_f32.min(stage.width() - 60.0), 40.0));
                player.controls(ui, at, seen, on);
            }

            // The page on screen; the first is fetched if it has not arrived. A video has no still to copy.
            // Until it is ready, only the post's own picture can be fetched to copy.
            let copyable = v.player.is_none() && (matches!(list.get(v.page), Some(Item::File(_))) || v.page == v.shown && v.ready(v.shown).is_some())
                && !v.pages.get(&v.shown).is_some_and(|p| p.stand_in)
                && !matches!(list.get(v.page), Some(Item::File(f)) if held_back(ui.ctx(), f, &v.files, &v.media).is_some());
            if self.copy_button(ui, stage, seen, on, copyable) {
                match v.ready(v.shown) {
                    Some((_, bytes)) => self.copy_image(ui.ctx(), menu::Source::Bytes(bytes.clone())),
                    None => self.copy_pawchive(ui.ctx(), &v.raw),
                }
            }

            let (label, tip, ready) = self.pawchive_save_state(v.id);
            let shown = self.pawchive_save_shown(&v.raw, v.id);
            let pressed = !ui.ctx().wants_keyboard_input() && ui.input(|i| i.key_pressed(Key::S) && i.modifiers.is_none());
            if shown && ready && pressed { save = true; }
            if seen > 0.0 && shown {
                let at = Rect::from_center_size(pos2(stage.center().x, stage.bottom() - 44.0 + 90.0 * (1.0 - seen)), vec2(180.0, 46.0));
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(at));
                child.multiply_opacity(seen);
                let local = !self.pawchive_on_danbooru(v.id);
                if chrome::site_button(&mut child, at.size(), 18.0, &label, ready, ready && on, local.then(brand)).on_hover_text(format!("{tip} (S)")).clicked() { save = true; }
            }

            if slide > 1.0 {
                let panel = Rect::from_min_size(pos2(edge, all.top()), vec2(340.0, all.height()));
                ui.painter().rect_filled(panel, 0.0, Color32::from_rgba_unmultiplied(12, 12, 18, 215));
                let mut side = ui.new_child(egui::UiBuilder::new().max_rect(panel.shrink(16.0))).tap_clip(panel);
                let ui = &mut side;
                if ui.button(format!("{}  Back", icon::ARROW_LEFT)).clicked() { close = true; }
                ui.add(egui::Label::new(RichText::new(title(&v.raw)).font(style::title_font(20.0))).truncate());
                ui.label(RichText::new(format!("{count} pages  ·  {}", name_of(&v.raw))).color(MUTED));
                ui.separator();
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    if let Some((s, c, p)) = key(&v.raw) {
                        if ui.button(format!("{}  This creator's posts", icon::USER)).clicked() { search = Some(format!("artist:{s}/{c}")); }
                        ui.horizontal(|ui| {
                            if ui.button(format!("{}  Favorite", icon::HEART)).clicked() { self.favorite_pawchive(ui.ctx(), &v.raw, true); }
                            if ui.button("Remove favorite").clicked() { self.favorite_pawchive(ui.ctx(), &v.raw, false); }
                        });
                        let names = tags(&v.raw);
                        if !names.is_empty() {
                            ui.label(RichText::new("Creator's tags").size(12.0).color(MUTED));
                            ui.horizontal_wrapped(|ui| for name in &names {
                                if chrome::chip(ui, name, chrome::tint("general"), false).clicked() { search = Some(format!("artist:{s}/{c} {}", term(name))); }
                            });
                        }
                        let (text, links) = post_text(&v.raw);
                        if !text.is_empty() || !links.is_empty() {
                            ui.separator();
                            ui.label(RichText::new("Post").size(12.0).color(MUTED));
                            if !text.is_empty() { ui.add(egui::Label::new(text).wrap()); }
                            for url in &links { ui.add(egui::Hyperlink::from_label_and_url(url, url)); }
                            ui.separator();
                        }
                        let others = other_files(&v.raw);
                        if !others.is_empty() {
                            ui.label(RichText::new("Other files (not saved)").size(12.0).color(MUTED));
                            for (name, url) in &others {
                                match url { Some(url) => { ui.hyperlink_to(name, url); } None => { ui.label(name); } }
                            }
                        }
                        ui.separator();
                        if let Some(n) = v.raw["favorites"].as_u64() { ui.label(RichText::new(format!("{n} favorites")).color(MUTED)); }
                        if preview_only(&v.raw) { ui.label(RichText::new("Preview only: there is no full file to save").color(Color32::from_rgb(255, 208, 0))); }
                        if let Some(date) = v.raw["published"].as_str() { ui.label(RichText::new(format!("Posted {date}")).color(MUTED)); }
                        if self.pawchive.asking.contains(&v.id) { ui.spinner(); }
                        link(ui, &local::source(&s, &c, &p));
                    }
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
            close |= self.pawchive_needs_tagger(v.id);
            self.save_pawchive(ctx, v.id, v.raw.clone());
        }
        if let Some(q) = search { self.pawchive_search_again(ctx, q); return; }
        if !close { self.pawchive.view = Some(v); }
    }

    /// Takes in what the workers have sent.
    fn poll_pawchive(&mut self) {
        while let Some(rx) = &self.pawchive.rx {
            match rx.try_recv() {
                Ok(Msg::At(n)) => self.pawchive.page = n,
                Ok(Msg::Count(n)) => self.pawchive.got = n,
                Ok(Msg::Creator(who)) => self.pawchive.who = Some(who),
                Ok(Msg::Post(p)) => if !self.pawchive.posts.iter().any(|x| x.id == p.id) {
                    self.recent.add_pawchive(&self.pawchive.asked);
                    // Posts have no rating, so they are all Explicit.
                    self.recent.pictures.keep("paw", &self.pawchive.asked, &p.bytes, 3);
                    self.pawchive.posts.push(p);
                },
                Ok(Msg::Note(note)) => self.status = note,
                Ok(Msg::Failed(e)) => self.pawchive.error = e,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.pawchive.rx = None;
                    if self.pawchive.error.is_empty() { self.pawchive.ended = self.pawchive.got == 0; }
                }
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
        while let Some((id, answer)) = self.pawchive.details.as_ref().and_then(|d| d.1.try_recv().ok()) {
            self.pawchive.asking.remove(&id);
            match answer {
                Ok(raw) => {
                    if let Some(p) = self.pawchive.posts.iter_mut().find(|p| p.id == id) { p.raw = raw.clone(); }
                    if let Some(v) = self.pawchive.view.as_mut().filter(|v| v.id == id) { v.raw = raw; }
                }
                Err(e) => self.status = format!("Could not load the Pawchive post: {e}"),
            }
        }
        while let Some(note) = self.pawchive.favoring.as_ref().and_then(|d| d.1.try_recv().ok()) { self.status = note; }
        while let Some((id, dan)) = self.pawchive.lookups.as_ref().and_then(|d| d.1.try_recv().ok()) {
            self.pawchive.found.insert(id, dan);
        }
        while let Some((id, state)) = self.pawchive.done.as_ref().and_then(|d| d.1.try_recv().ok()) {
            match &state {
                Saving::Done(_, dan) | Saving::Have(dan) => {
                    self.pawchive.linked().insert(id, *dan);
                    let saved: serde_json::Map<String, Value> = self.pawchive.linked().iter().map(|(k, v)| (k.to_string(), (*v).into())).collect();
                    if let Err(e) = save_config(serde_json::json!({ "pawchive_linked": saved })) { self.status = e.to_string(); }
                    match &state {
                        Saving::Done(Some(w), _) => self.status = w.clone(),
                        Saving::Have(_) => self.status = format!("That post is already in your library (Danbooru #{dan})"),
                        _ => {}
                    }
                }
                Saving::Missing(e) => self.status = format!("{e}."),
                Saving::Local(note) => self.status = format!("{note}."),
                Saving::Failed(e) => self.status = format!("Could not save the Pawchive post: {e}"),
                Saving::Busy(_) => {}
            }
            self.pawchive.saving.insert(id, state);
        }
    }

    pub fn pawchive_page(&mut self, ctx: &egui::Context) {
        if api::domain().is_empty() {
            if crate::settings::no_domain(ctx) { (self.settings, self.browser.on, self.pawchive.on) = (true, false, false); self.settings_section = crate::settings::Section::Addon("pawchive"); }
            return;
        }
        self.poll_pawchive();
        egui::CentralPanel::default().show(ctx, |ui| {
            let (mut rating, mut open, mut wanted, mut copy) = (self.max_rating, None, None, None);
            let (mut by_search, mut more): (Option<String>, bool) = (None, false);
            let mut favor = None;
            let (mut recent_did, mut empty) = (recent::Chosen::default(), None);
            let mut go = self.pawchive_bar(ui, &mut rating);

            // Whose posts these are, while a creator is searched, and their tags.
            if let Some(who) = &self.pawchive.who {
                ui.horizontal(|ui| {
                    ui.add_space(12.0);
                    ui.label(RichText::new(egui_phosphor::regular::USER_CIRCLE).size(22.0).color(chrome::tint("artist")));
                    ui.label(RichText::new(&who.name).size(20.0).strong());
                    ui.label(RichText::new(&who.service).color(MUTED));
                });
                egui::ScrollArea::horizontal().id_salt("pawchive_who").show(ui, |ui| ui.horizontal(|ui| {
                    ui.add_space(12.0);
                    for (tag, count) in who.tags.iter().take(30) {
                        if chrome::chip(ui, tag, chrome::tint("general"), false).on_hover_text(format!("{count} posts")).clicked() { by_search = Some(format!("artist:{}/{} {}", who.service, who.id, term(tag))); }
                    }
                }));
                ui.add_space(4.0);
            }

            let out = egui::ScrollArea::vertical().id_salt(("pawchive", self.pawchive.round)).auto_shrink(false).show(ui, |ui| {
                if self.max_rating < 3 {
                    ui.add_space(60.0);
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new("Pawchive posts are unrated, so they show only when the rating limit is Explicit.").size(18.0));
                        if ui.button("Settings").clicked() { (self.settings, self.browser.on, self.pawchive.on) = (true, false, false); self.settings_section = crate::settings::Section::Addon("pawchive"); }
                    });
                    return;
                }
                if self.pawchive.asked.is_empty() && self.pawchive.tags.trim().is_empty() && self.pawchive.posts.is_empty() {
                    recent_did = recent::list(ui, "paw", &self.recent.pawchive, &|_| None, &self.recent.pictures, self.max_rating);
                    if recent_did.run.is_some() { by_search = recent_did.run.take(); }
                }
                let width = ui.available_width() - 16.0;
                let screen = ui.clip_rect();
                let near = screen.expand2(vec2(0.0, AHEAD));
                let mut from = 0;
                while from < self.pawchive.posts.len() {
                    let page = self.pawchive.posts[from].page;
                    let count = self.pawchive.posts[from..].iter().take_while(|p| p.page == page).count();
                    ui.vertical_centered(|ui| ui.label(RichText::new(format!("- Page {page} -")).color(MUTED)));
                    let tiles = pack((from..from + count).map(|n| (n, self.pawchive.posts[n].aspect)).collect(), width, self.tile_scale);
                    let total = tiles.last().map_or(0, |t| t[2] + t[4]);
                    let o = ui.cursor().min;
                    ui.allocate_space(vec2(width, total as f32));
                    for [n, x, y, w, h] in tiles {
                        let r = Rect::from_min_size(o + vec2(x as f32, y as f32), vec2(w as f32, h as f32));
                        if !near.intersects(r) { continue; }
                        let (id, raw) = (self.pawchive.posts[n].id, self.pawchive.posts[n].raw.clone());
                        let (label, tip, ready) = self.pawchive_save_state(id);
                        let p = &self.pawchive.posts[n];
                        self.visible.insert(p.uri.clone());
                        if let Some(s) = &p.second { self.visible.insert(s.uri.clone()); }
                        if !screen.intersects(r) {
                            let _ = egui::Image::from_bytes(p.uri.clone(), p.bytes.clone()).load_for_size(ui.ctx(), r.size());
                            if let Some(s) = &p.second { let _ = egui::Image::from_bytes(s.uri.clone(), s.bytes.clone()).load_for_size(ui.ctx(), r.size()); }
                            continue;
                        }
                        let hover = ui.ctx().animate_bool(ui.id().with(("pawchive_post", id)), ui.rect_contains_pointer(r));
                        tile_shadow(ui, r, hover);
                        let tile = ui.interact(r, ui.id().with(("pawchive_open", id)), Sense::click());
                        if tile.clicked() { open = Some((n, r)); }
                        tile.context_menu(|ui| {
                            menu::roomy(ui, 190.0);
                            if let Some((s, c, _)) = key(&raw) {
                                if ui.button(format!("{}  This creator's posts", egui_phosphor::regular::USER)).clicked() { by_search = Some(format!("artist:{s}/{c}")); ui.close_menu(); }
                            }
                            if self.pawchive_save_shown(&raw, id) && ui.add_enabled(ready, egui::Button::new(&label)).on_hover_text(&tip).on_disabled_hover_text(&tip).clicked() {
                                wanted = Some((id, raw.clone()));
                                ui.close_menu();
                            }
                            if ui.button(format!("{}  Favorite", egui_phosphor::regular::HEART)).clicked() { favor = Some((raw.clone(), true)); ui.close_menu(); }
                            if ui.button("Remove favorite").clicked() { favor = Some((raw.clone(), false)); ui.close_menu(); }
                            if let Some((s, c, p)) = key(&raw) { crate::share::copy_link_entry(ui, &format!("{}/{s}/user/{c}/post/{p}", api::site())); }
                            if ui.button(format!("{}  Copy image", egui_phosphor::regular::COPY)).clicked() { copy = Some(raw.clone()); ui.close_menu(); }
                        });
                        // A post of several pages is two cards, as in the Pixiv browser.
                        let front = p.second.as_ref().map_or(r, |s| stack_back(ui, r, egui::Image::from_bytes(s.uri.clone(), s.bytes.clone()), fill_uv(s.aspect, r.width() / r.height()), &self.denoise));
                        let uv = tile_uv(p.aspect, front, 1.0 + 0.05 * hover);
                        ui.painter().rect_filled(front, 10.0, PANEL);
                        let image = egui::Image::from_bytes(p.uri.clone(), p.bytes.clone());
                        if p.uri.ends_with(".gif") { image.uv(uv).rounding(10.0).paint_at(ui, front); } else { self.denoise.tile(ui, image, uv, front); }
                        // The page count goes on the card behind; 0 when the list did not give it.
                        let shown = media(&raw);
                        if p.second.is_some() { stack_front(ui, front, pos2(r.right() - front.width() + 8.0, r.top() + 8.0), shown.len() as u64); }
                        let pages = match shown.len() { 0 => if zips(&raw).is_empty() { String::new() } else { "Zip".into() }, 1 => "1 page".into(), n => format!("{n} pages") };
                        if shown.iter().any(Item::is_video) { player::badge(ui, front); }
                        let pages = match raw["favorites"].as_u64() { Some(n) => format!("{} {n}  ·  {pages}", egui_phosphor::regular::HEART), None => pages };
                        tile_strip(ui, front, hover, title(&raw), None, &pages);

                        let size = vec2(if self.pawchive_needs_tagger(id) { 136.0 } else { 92.0 }, 32.0);
                        let at = Rect::from_min_size(r.right_top() + vec2(-size.x - 8.0, 8.0), size);
                        let local = !self.pawchive_on_danbooru(id);
                        // Where the tile's picture came from, when that is worth saying.
                        let preview = shown.iter().find(|i| !i.is_video()).is_some_and(|i| matches!(i, Item::File(f) if is_preview(&raw, f)));
                        let down = shown.iter().find_map(|i| match i { Item::File(f) => held_back(ui.ctx(), f, &self.pawchive.files, &self.pawchive.media), _ => None });
                        let note = if let Some((host, _)) = down {
                            Some((format!("{} is down", host.split('.').next().unwrap_or(&host)), DOWN_RED))
                        } else if raw["fanbox_direct"].as_bool() == Some(true) {
                            Some(("Fetched directly from Fanbox".to_string(), FANBOX_BLUE))
                        } else {
                            preview.then(|| (PREVIEW_WORD.to_string(), PREVIEW_YELLOW))
                        };
                        if let Some((words, colour)) = note {
                            let save = self.pawchive_save_shown(&raw, id).then_some(at);
                            // Clear of the page count on a stack.
                            let left = if p.second.is_some() { front.left() + 56.0 } else { r.left() + 8.0 };
                            tile_note(ui, r, save, left, &words, colour);
                        }
                        if self.pawchive_save_shown(&raw, id) && chrome::site_button(&mut ui.new_child(egui::UiBuilder::new().max_rect(at)), size, 14.0, &label, ready, ready, local.then(brand)).on_hover_text(tip).clicked() {
                            wanted = Some((id, raw.clone()));
                        }
                    }
                    ui.add_space(12.0);
                    from += count;
                }

                let b = &self.pawchive;
                if b.asked.is_empty() {
                    ui.add_space((screen.height() * 0.3).max(40.0));
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new(egui_phosphor::regular::MAGNIFYING_GLASS).size(64.0).color(ACCENT));
                        ui.label(RichText::new("Waiting for a search").size(28.0).strong());
                        ui.label(RichText::new("Type above and press Enter").size(16.0).color(MUTED));
                    });
                } else if !b.error.is_empty() {
                    ui.colored_label(Color32::LIGHT_RED, format!("Could not load page {}: {}.", b.page, b.error));
                    if ui.button("Retry").clicked() { more = true; }
                } else if b.rx.is_some() {
                    ui.spinner();
                } else if b.ended {
                    if b.posts.is_empty() {
                        let heading = format!("No results for “{}”", b.asked.trim());
                        empty = recent::nothing(ui, egui_phosphor::regular::MAGNIFYING_GLASS, &heading, "Check the spelling or use fewer words.", &["Edit search", "Clear search"]);
                    } else {
                        ui.label("No more posts.");
                    }
                } else if ui.button("Load more").clicked() {
                    more = true;
                }
            });

            let b = &self.pawchive;
            let at = out.state.offset.y;
            let bottom = at + out.inner_rect.height() >= out.content_size.y - 200.0;
            if !b.asked.is_empty() && bottom && at > b.loaded_at + 1.0 && b.rx.is_none() && b.error.is_empty() && !b.ended && b.page < PAGE_LIMIT { more = true; }

            if let Some(q) = recent_did.forget { self.recent.forget_pawchive(&q); }
            if recent_did.clear { self.recent.clear_pawchive(); }
            if let Some(button) = empty {
                if button == 1 { self.clear_pawchive(ui.ctx()); }
                ui.memory_mut(|m| m.request_focus(egui::Id::new("pawchive_search")));
            }
            if more && self.pawchive.rx.is_none() {
                let page = self.pawchive.page + u32::from(self.pawchive.error.is_empty());
                self.pawchive.loaded_at = out.state.offset.y;
                self.load_pawchive_page(ui.ctx(), page);
            }
            if let Some((n, from)) = open { self.view_pawchive(ui.ctx(), n, from); }
            if let Some((id, raw)) = wanted { self.save_pawchive(ui.ctx(), id, raw); }
            if let Some(raw) = copy { self.copy_pawchive(ui.ctx(), &raw); }
            if let Some((raw, on)) = favor { self.favorite_pawchive(ui.ctx(), &raw, on); }
            if rating != self.max_rating {
                self.set_rating(rating);
                go = Some((self.pawchive.asked.clone(), self.pawchive.start));
            }
            if let Some(q) = by_search {
                self.pawchive.tags = format!("{q} ");
                go = Some((q, 1));
            }
            if let Some((words, page)) = go { self.search_pawchive(ui.ctx(), words, page); }
        });
    }
}
