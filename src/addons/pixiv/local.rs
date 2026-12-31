//! Saving a Pixiv artwork that Danbooru does not have.
//!
//! The record is a Danbooru-style one, so the library treats it like any other picture, with these differences:
//! - Its ID is `local_id(pixiv_id)`, far above any Danbooru post ID, and the sync index leaves it out.
//! - Every tag in it is a tag that exists on Danbooru. Pixiv never creates one: its own tags are kept
//!   only where Danbooru knows them (by name, or by the other names on Danbooru's wiki), and the rest
//!   come from the local tag model, listed in `ai_tags` with how sure it was.
//! - The artist is the Danbooru artist whose URLs include the Pixiv account. The one exception to the rule above:
//!   without such an artist, the Pixiv account's own name is used, and `origin.artist_from` says so.
//! - `origin` says where it came from, so it can be told apart and linked to Danbooru later.
use crate::{artist_links::{self, Account}, browser, library::{extra_pages, local_id, write_pages}, settings};
use crate::tagger;
use super::api;
use serde_json::{json, Value};
use std::path::Path;

/// Pixiv's tag as Danbooru would write it, or None for one that cannot be a Danbooru tag.
fn danbooru_form(tag: &str) -> Option<String> {
    let name = tag.trim().to_lowercase().split_whitespace().collect::<Vec<_>>().join("_");
    let bad = name.is_empty() || name.contains([',', '*', '%', '#']) || name.starts_with(['-', '~']) || name.contains("users入り");
    (!bad).then_some(name)
}

/// Ratings from mildest to strongest.
fn level(rating: &str) -> usize { ["g", "s", "q", "e"].iter().position(|r| *r == rating).unwrap_or(3) }

/// The Danbooru artist that lists this Pixiv account among its URLs.
fn danbooru_artist(user_id: &str, url: &str) -> Result<Option<String>, String> {
    if user_id.is_empty() { return Ok(None); }
    let found = browser::api("artists.json", &[("search[url_matches]", url), ("search[is_deleted]", "false"), ("only", "name"), ("limit", "1")])?;
    Ok(found.as_array().and_then(|a| a.first()).and_then(|a| a["name"].as_str()).map(String::from))
}

/// Writes the picture and its record into the inbox, for the usual import. Returns what to tell the user.
/// `original` is Pixiv's file and its extension: the first picture, which carries all the tags. The tag model
/// sees it, or for a work of several, the pictures `tagger::quarters` picks, and their tags are mixed.
/// `pages` are the other pictures of a work of several, saved beside it.
/// For an animation `original` is the video made of it, and `frames` are those of its frames the tag model sees.
pub fn save(pixiv_id: u64, raw: &Value, inbox: &Path, original: (Vec<u8>, String), pages: Vec<(Vec<u8>, String)>, frames: Vec<Vec<u8>>, account: Account) -> Result<String, String> {
    let (bytes, ext) = original;
    let ext = ext.to_lowercase();
    let video = !frames.is_empty() && ext == "mp4";
    if !video && !matches!(ext.as_str(), "jpg" | "jpeg" | "png" | "gif" | "webp") { return Err(format!("The library cannot show .{ext} files")); }
    if bytes.len() as u64 > browser::MAX_FILE { return Err("The file is too large".into()); }
    let (width, height) = image::ImageReader::new(std::io::Cursor::new(frames.first().unwrap_or(&bytes))).with_guessed_format().ok().and_then(|r| r.into_dimensions().ok())
        .ok_or("The downloaded file is not a picture")?;

    // What the model sees, then what Danbooru accepts of it and of Pixiv's own tags.
    let seen: Vec<&[u8]> = if frames.is_empty() {
        let all: Vec<&[u8]> = std::iter::once(&bytes).chain(pages.iter().map(|p| &p.0)).map(Vec::as_slice).collect();
        tagger::quarters(all.len()).into_iter().map(|n| all[n]).collect()
    } else {
        frames.iter().map(Vec::as_slice).collect()
    };
    let guess = tagger::predict_all(&seen)?;
    let pixiv_tags: Vec<String> = raw["tags"].as_array().into_iter().flatten().filter_map(|t| t.as_str()).take(30).filter_map(danbooru_form).collect();
    let mut ask: Vec<String> = guess.tags.iter().map(|t| t.0.clone()).collect();
    ask.extend(pixiv_tags.iter().cloned());
    let mut known = tagger::known(&ask).map_err(|e| format!("Could not check the tags with Danbooru: {e}"))?;

    // Pixiv tags Danbooru does not have by that name, in another language, say: Danbooru's wiki may list them as another name.
    let mut carried: Vec<String> = pixiv_tags.iter().filter(|t| known.contains_key(*t)).cloned().collect();
    let unmatched: Vec<&String> = pixiv_tags.iter().filter(|t| !known.contains_key(*t)).take(20).collect();
    let mut renamed = vec![];
    for tag in unmatched {
        // A lookup that fails only leaves that tag out.
        if let Some(name) = api::english_name(tag).ok().flatten().as_deref().and_then(danbooru_form) { renamed.push(name); }
    }
    if !renamed.is_empty() {
        known.extend(tagger::known(&renamed).map_err(|e| format!("Could not check the tags with Danbooru: {e}"))?);
        carried.extend(renamed.into_iter().filter(|n| known.contains_key(n)));
    }

    // Danbooru's own category decides the shelf; meta tags are never taken from either source.
    let mut tags = serde_json::Map::new();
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
    for c in crate::CATS { tags.insert(c.into(), json!(shelves.remove(c).unwrap_or_default())); }

    // The artist, when Danbooru knows the account.
    let user_id = raw["userId"].as_str().map(String::from).or_else(|| raw["userId"].as_u64().map(|n| n.to_string())).unwrap_or_default();
    let user_url = format!("https://www.pixiv.net/users/{user_id}");
    // The artists list can be switched off on the site, or fail: that counts as not found.
    let found = danbooru_artist(&user_id, &user_url).ok().flatten();
    // Not on Danbooru: the Pixiv account's name, written the way Danbooru writes artist names.
    let (artist, artist_from) = match found {
        Some(name) => (Some(name), "danbooru"),
        None => (raw["userName"].as_str().and_then(danbooru_form), "pixiv"),
    };
    // A name made from Pixiv's is not looked up: a Danbooru artist of that name would be someone else.
    let (artists, unlinked) = if artist_from == "danbooru" {
        artist_links::records(artist.iter().map(String::as_str), Some(&account))
    } else {
        let mut own: Vec<Value> = artist.iter().map(|a| json!({ "name": a, "urls": [] })).collect();
        artist_links::attach(&mut own, &account);
        (own, None)
    };
    if let Some(a) = &artist { tags.insert("artist".into(), json!([a])); }
    let count: usize = tags.values().map(|v| v.as_array().map_or(0, Vec::len)).sum();

    // The model's rating, but never milder than Pixiv's own R-18 mark.
    let floor = match raw["xRestrict"].as_u64().unwrap_or(0) { 0 => "g", 1 => "q", _ => "e" };
    let rating = if level(floor) > level(guess.rating) { floor } else { guess.rating };

    let id = local_id(pixiv_id);
    let file = format!("{id}.{ext}");
    let (page_files, page_meta) = extra_pages(id, pages)?;
    let mut meta = json!({
        "schema": 3, "post_id": id, "file": file, "md5": format!("{:x}", md5::compute(&bytes)), "title": raw["title"].as_str().unwrap_or(""),
        "rating": rating, "width": width, "height": height, "file_size": bytes.len(),
        // Danbooru has no score, favourites or uploader for it.
        "score": null, "fav_count": null, "uploader_id": null,
        "source": format!("https://www.pixiv.net/artworks/{pixiv_id}"),
        "posted_at": raw["createDate"], "saved_at": settings::stamp().replace(" UTC", "Z").replacen(' ', "T", 1),
        "tags": tags, "artists": artists, "ai_tags": ai, "user": {}, "downloaded_from": "pixiv",
        "origin": { "site": "pixiv", "id": pixiv_id, "on_danbooru": false, "user_id": user_id, "user_name": raw["userName"], "artist_from": artist.as_ref().map(|_| artist_from), "tag_model": tagger::MODEL_NAME },
    });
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
    let unlinked = unlinked.map_or_else(String::new, |e| format!("; {e}"));
    Ok(format!("{}{unlinked}", format!("Saved Pixiv #{pixiv_id} as a local picture: Danbooru does not have it, so its {count} tags are only those Danbooru knows, from the tag model and Pixiv's tags{}", if artist_from == "pixiv" && artist.is_some() { ", except the artist, which is named as on Pixiv" } else { "" })))
}
