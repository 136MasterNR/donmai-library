//! Pictures saved outside Danbooru, by the X userscript (schema 4). Each is turned into an ordinary inbox pair, which
//! the usual import then takes:
//! - Danbooru has the picture: its post is downloaded the way the Browser tab does it.
//! - Danbooru does not: the tag model names the tags. Without the model it waits in the inbox.
//! Either way only tags that Danbooru has are kept; the hashtags never create one.
use crate::{browser, library::{x_id, Res, CATS}, player, settings, tagcache, tagger};
use serde_json::{json, Value};
use std::{fs, io::Read, path::{Path, PathBuf}, sync::{atomic::{AtomicUsize, Ordering}, Mutex}};

/// Pictures the last scan left in the inbox because the tag model is not installed.
static WAITING: AtomicUsize = AtomicUsize::new(0);
/// Warnings for the scan's report.
static NOTES: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// At the start of a scan.
pub fn reset() {
    WAITING.store(0, Ordering::Relaxed);
    if let Ok(mut n) = NOTES.lock() { n.clear(); }
}

pub fn waiting() -> usize { WAITING.load(Ordering::Relaxed) }

pub fn notes() -> Vec<String> { NOTES.lock().map(|mut n| std::mem::take(&mut *n)).unwrap_or_default() }

/// Whether this record is one for `convert`.
pub fn is_outside(meta: &Value) -> bool { meta["schema"].as_u64() == Some(4) && meta["site"].is_string() }

/// Replaces the pair with one the usual import reads, and returns its JSON. None leaves the pair for a later scan.
pub fn convert(inbox: &Path, json_path: &Path, meta: &Value) -> Res<Option<PathBuf>> {
    if meta["site"] != "x.com" { return Err("unknown site".into()); }
    let file = meta["file"].as_str().ok_or("missing file")?;
    if file.contains(['/', '\\']) || file.contains("..") { return Err("unsafe file name".into()); }
    let image = inbox.join(file);
    if !image.is_file() { return Ok(None); }
    let ext = file.rsplit_once('.').ok_or("file has no extension")?.1.to_lowercase();
    if !matches!(ext.as_str(), "jpg" | "jpeg" | "png" | "gif" | "webp") { return Err(format!("The library cannot show .{ext} files").into()); }
    if fs::metadata(&image)?.len() > browser::MAX_FILE { return Err("The file is too large".into()); }
    let bytes = fs::read(&image)?;

    let found = danbooru_post(meta, &bytes).map_err(|e| format!("Could not look it up on Danbooru: {e}"))?;
    let new = match found {
        Some(mut post) => {
            // Saved from X, so that is the address "Copy link" gives.
            if meta["url"].is_string() { post["saved_from"] = meta["url"].clone(); }
            from_danbooru(inbox, &post, bytes, &ext)?
        }
        None => {
            if !tagger::ready() {
                WAITING.fetch_add(1, Ordering::Relaxed);
                return Ok(None);
            }
            from_model(inbox, meta, &bytes, &ext)?
        }
    };
    // The new pair is complete, so the old one can go. The JSON first: without it the picture is ignored.
    fs::remove_file(json_path)?;
    fs::remove_file(image)?;
    Ok(Some(new))
}

// ---- Danbooru has it ----

fn posts(term: &str) -> Result<Vec<Value>, String> {
    let found = browser::api("posts.json", &[("tags", term), ("limit", "40")])?;
    found.as_array().cloned().ok_or_else(|| "Unexpected answer from the site".to_string())
}

/// The post of this very picture: by the file's MD5, else among the posts whose source is the tweet or the image.
fn danbooru_post(meta: &Value, bytes: &[u8]) -> Result<Option<Value>, String> {
    if let Some(p) = posts(&format!("md5:{:x}", md5::compute(bytes)))?.into_iter().next() { return Ok(Some(p)); }
    let plain = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    let mut sources = vec![];
    let handle = meta["account"]["handle"].as_str().filter(|h| plain(h));
    let tweet = meta["post_id"].as_str().filter(|t| plain(t));
    if let (Some(h), Some(t)) = (handle, tweet) {
        for host in ["x.com", "twitter.com"] { sources.push(format!("https://{host}/{h}/status/{t}")); }
    }
    let media = meta["media_url"].as_str().and_then(|u| u.strip_prefix("https://pbs.twimg.com/media/"))
        .and_then(|u| u.split(['?', '.', ':']).next()).filter(|k| plain(k));
    if let Some(key) = media { sources.push(format!("https://pbs.twimg.com/media/{key}")); }

    // A tweet can hold several pictures, so a matching source is not enough: the picture must look the same.
    let mine = image::load_from_memory(bytes).map_err(|e| format!("The picture could not be read: {e}"))?;
    let mut best: Option<(u64, Value)> = None;
    let mut seen = vec![];
    for source in sources {
        for p in posts(&format!("source:{source}"))? {
            let Some(id) = p["id"].as_u64() else { continue };
            if seen.contains(&id) { continue; }
            seen.push(id);
            let Some(d) = difference(&mine, &p)? else { continue };
            if best.as_ref().map_or(true, |b| d < b.0) { best = Some((d, p)); }
        }
    }
    Ok(best.map(|b| b.1))
}

/// How far the post's preview is from the picture, or None when it is a different picture.
fn difference(mine: &image::DynamicImage, post: &Value) -> Result<Option<u64>, String> {
    const SIDE: u32 = 64;
    let (w, h) = (post["image_width"].as_f64().unwrap_or(0.0), post["image_height"].as_f64().unwrap_or(0.0));
    let shape = f64::from(mine.width()) / f64::from(mine.height().max(1));
    if w <= 0.0 || h <= 0.0 || (w / h / shape - 1.0).abs() > 0.02 { return Ok(None); }
    let Some(url) = post["preview_file_url"].as_str() else { return Ok(None) };
    let mut bytes = vec![];
    browser::agent().get(url).call().map_err(|e| e.to_string())?.into_reader().take(8_000_000).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    let theirs = image::load_from_memory(&bytes).map_err(|e| format!("A preview could not be read: {e}"))?;
    // The preview is small, so both are brought down to it before comparing.
    let small = |i: &image::DynamicImage| i.resize_exact(SIDE, SIDE, image::imageops::FilterType::Triangle).to_rgb8();
    let (a, b) = (small(mine), small(&theirs));
    let (mut total, mut far) = (0u64, 0u64);
    for (x, y) in a.as_raw().iter().zip(b.as_raw()) {
        let d = u64::from(x.abs_diff(*y));
        total += d;
        if d > 48 { far += 1; }
    }
    let values = a.as_raw().len() as u64;
    // Close overall, and without a patch that differs, such as another expression.
    Ok((total <= values * 10 && far * 200 <= values).then_some(total))
}

/// The usual Danbooru save: the site's own file and tags.
fn from_danbooru(inbox: &Path, post: &Value, bytes: Vec<u8>, ext: &str) -> Res<PathBuf> {
    let id = post["id"].as_u64().ok_or("Danbooru's answer had no post ID")?;
    let mut post = post.clone();
    // The artist's own title, as the Browser tab shows it. Without it the library names the picture by its tags.
    if let Ok(found) = browser::api("artist_commentaries.json", &[("search[post_id]", &id.to_string())]) {
        if let Some(t) = found[0]["original_title"].as_str().map(str::trim).filter(|t| !t.is_empty()) { post["commentary_title"] = json!(t); }
    }
    // Accounts that may not have the site's file keep the one from X.
    let own = post["file_url"].as_str().is_none().then(|| (bytes, ext.to_string()));
    let warning = browser::download_from(&post, inbox, &player::Progress::default(), "x", own, vec![])?;
    if let (Some(w), Ok(mut notes)) = (warning, NOTES.lock()) { notes.push(w); }
    Ok(inbox.join(format!("{id}.json")))
}

// ---- Danbooru does not have it ----

/// A hashtag as Danbooru would write it.
fn danbooru_form(tag: &str) -> Option<String> {
    let name = tag.trim().to_lowercase();
    let bad = name.is_empty() || name.contains([' ', ',', '*', '%', '#']) || name.starts_with(['-', '~']);
    (!bad).then_some(name)
}

/// The Danbooru tag whose wiki lists this as another name, such as a Japanese hashtag.
fn other_name(tag: &str) -> Option<String> {
    if let Some(kept) = tagcache::get("x:other", tag) { return kept.as_str().map(String::from); }
    // A failed lookup only leaves the tag out, and is not remembered.
    let found = browser::api("wiki_pages.json", &[("search[other_names_match]", tag), ("search[order]", "post_count"), ("limit", "1")]).ok()?;
    let name = found[0]["title"].as_str().map(String::from);
    tagcache::put("x:other", tag, json!(name));
    name
}

/// The Danbooru artist that lists this X account. No artist is made up when there is none.
fn artist(handle: &str) -> Option<String> {
    if handle.is_empty() { return None; }
    ["x.com", "twitter.com"].iter().find_map(|host| {
        let url = format!("https://{host}/{handle}");
        let found = browser::api("artists.json", &[("search[url_matches]", &url), ("search[is_deleted]", "false"), ("only", "name"), ("limit", "1")]).ok()?;
        found[0]["name"].as_str().map(String::from)
    })
}

fn from_model(inbox: &Path, meta: &Value, bytes: &[u8], ext: &str) -> Res<PathBuf> {
    let (width, height) = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?.into_dimensions()?;
    let guess = tagger::predict(bytes)?;
    let hashtags: Vec<String> = meta["tags"].as_array().into_iter().flatten().filter_map(Value::as_str).take(30).filter_map(danbooru_form).collect();
    let mut ask: Vec<String> = guess.tags.iter().map(|t| t.0.clone()).collect();
    ask.extend(hashtags.iter().cloned());
    let check = |names: &[String]| tagger::known(names).map_err(|e| format!("Could not check the tags with Danbooru: {e}"));
    let mut known = check(&ask)?;
    let mut carried: Vec<String> = hashtags.iter().filter(|t| known.contains_key(*t)).cloned().collect();
    let renamed: Vec<String> = hashtags.iter().filter(|t| !known.contains_key(*t)).take(20).filter_map(|t| other_name(t)).collect();
    if !renamed.is_empty() {
        known.extend(check(&renamed)?);
        carried.extend(renamed.into_iter().filter(|n| known.contains_key(n)));
    }

    // Danbooru's category decides the shelf; meta tags are not taken.
    let mut shelves: std::collections::HashMap<&str, Vec<String>> = Default::default();
    let mut ai = vec![];
    for name in &carried {
        let cat = known[name];
        if cat != "meta" && !shelves.values().flatten().any(|t| t == name) { shelves.entry(cat).or_default().push(name.clone()); }
    }
    for (name, p, _) in &guess.tags {
        let Some(&cat) = known.get(name) else { continue };
        if cat == "meta" || shelves.values().flatten().any(|t| t == name) { continue; }
        shelves.entry(cat).or_default().push(name.clone());
        ai.push(json!({ "name": name, "category": cat, "score": (p * 100.0).round() as u64 }));
    }
    let mut tags = serde_json::Map::new();
    for c in CATS { tags.insert(c.into(), json!(shelves.remove(c).unwrap_or_default())); }
    let handle = meta["account"]["handle"].as_str().unwrap_or("");
    let mut artists = vec![];
    if let Some(a) = artist(handle) {
        tags.insert("artist".into(), json!([a]));
        artists.push(json!({ "name": a, "urls": [{ "url": format!("https://x.com/{handle}"), "active": true }] }));
    }

    let tweet = meta["post_id"].as_str().ok_or("missing post_id")?;
    let id = x_id(tweet, meta["image_index"].as_u64().unwrap_or(1));
    let file = format!("{id}.{ext}");
    let record = json!({
        "schema": 3, "post_id": id, "file": file, "md5": format!("{:x}", md5::compute(bytes)), "title": meta["title"].as_str().unwrap_or(""),
        "rating": guess.rating, "width": width, "height": height, "file_size": bytes.len(),
        "score": null, "fav_count": null, "uploader_id": null, "source": meta["url"],
        "posted_at": meta["posted_at"], "saved_at": settings::stamp().replace(" UTC", "Z").replacen(' ', "T", 1),
        "tags": tags, "artists": artists, "ai_tags": ai, "user": {}, "downloaded_from": "x",
        "origin": { "site": "x", "id": tweet, "image_index": meta["image_index"], "on_danbooru": false, "handle": handle, "tag_model": tagger::MODEL_NAME },
    });
    fs::write(inbox.join(&file), bytes)?;
    let tmp = inbox.join(format!("{id}.json.tmp"));
    fs::write(&tmp, serde_json::to_vec_pretty(&record)?)?;
    let dst = inbox.join(format!("{id}.json"));
    fs::rename(tmp, &dst)?;
    Ok(dst)
}
