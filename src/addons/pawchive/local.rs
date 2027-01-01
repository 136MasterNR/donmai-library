//! Saving a Pawchive post that Danbooru does not have. Pawchive's own tags are never used: every tag comes from the
//! local tag model and is one Danbooru has. The one exception is the artist, who is looked for on Danbooru under
//! their accounts and other names first, so that no second tag is made for them.
use crate::{browser, player, library::{extra_pages, pawchive_id, write_pages}, settings, tagger};
use serde_json::{json, Value};
use std::{collections::HashMap, path::Path};
use super::api;

/// A name as Danbooru would write it.
fn danbooru_form(name: &str) -> Option<String> {
    let name = name.trim().to_lowercase().split_whitespace().collect::<Vec<_>>().join("_");
    (!name.is_empty() && !name.contains([',', '*', '%', '#']) && !name.starts_with(['-', '~'])).then_some(name)
}

/// One of the creator's accounts.
struct Account { service: String, id: String, public: String, name: String }

impl Account {
    fn of(service: &str, id: &str, v: &Value) -> Self {
        let text = |k: &str| v[k].as_str().unwrap_or("").to_string();
        Account { service: service.into(), id: id.into(), public: text("public_id"), name: text("name") }
    }

    /// Patterns of the addresses Danbooru may list for this account.
    fn urls(&self) -> Vec<String> {
        let (id, public) = (self.id.as_str(), self.public.as_str());
        let mut urls = match self.service.as_str() {
            "patreon" => vec![format!("*patreon*/user?u={id}")],
            // A Fanbox creator's ID is their Pixiv user ID.
            "fanbox" => vec![format!("*pixiv*/users/{id}"), format!("*pixiv*/fanbox/creator/{id}")],
            "fantia" => vec![format!("*fantia*/fanclubs/{id}")],
            "boosty" => vec![format!("*boosty*/{id}")],
            "gumroad" => vec![format!("*{id}.gumroad*")],
            "subscribestar" => vec![format!("*subscribestar*/{id}")],
            _ => vec![],
        };
        if api::safe(public) {
            match self.service.as_str() {
                "patreon" => urls.push(format!("*patreon*/{public}")),
                "fanbox" => urls.push(format!("*{public}.fanbox*")),
                "gumroad" => urls.push(format!("*{public}.gumroad*")),
                _ => {}
            }
        }
        urls
    }
}

/// The part of an address that shows which site an account is on.
fn host_of(service: &str) -> &'static str {
    match service { "patreon" => "patreon", "fanbox" => "fanbox", "fantia" => "fantia", "boosty" => "boosty", "gumroad" => "gumroad", "subscribestar" => "subscribestar", _ => "" }
}

fn artists(key: &str, value: &str) -> Result<Vec<Value>, String> {
    let found = browser::api("artists.json", &[(key, value), ("search[is_deleted]", "false"), ("only", "name,other_names,urls"), ("limit", "5")])?;
    found.as_array().cloned().ok_or_else(|| "Unexpected answer from the artist list".into())
}

/// Whether an address fits one of `Account::urls`' patterns, where "*" stands for any text.
fn matches(pattern: &str, address: &str) -> bool {
    let mut parts = pattern.split('*');
    let Some(mut rest) = address.strip_prefix(parts.next().unwrap_or("")) else { return false };
    let mut parts: Vec<&str> = parts.collect();
    let Some(end) = parts.pop() else { return rest.is_empty() };
    for part in parts {
        let Some(at) = rest.find(part) else { return false };
        rest = &rest[at + part.len()..];
    }
    rest.ends_with(end)
}

/// Whether a Danbooru artist lists an account on one of these sites that is none of ours: someone else of the same name.
fn someone_else(artist: &Value, accounts: &[Account]) -> bool {
    let ours: Vec<String> = accounts.iter().flat_map(Account::urls).map(|u| u.to_lowercase()).collect();
    let listed: Vec<String> = artist["urls"].as_array().into_iter().flatten()
        .filter_map(|u| u["url"].as_str()).map(|u| u.trim_end_matches('/').to_lowercase()).collect();
    accounts.iter().map(|a| host_of(&a.service)).filter(|h| !h.is_empty())
        .any(|host| listed.iter().any(|u| u.contains(host)) && !listed.iter().any(|u| ours.iter().any(|p| matches(p, u))))
}

/// The artist tag to use, and where it came from: "danbooru", "danbooru_name" or "pawchive".
/// A failed lookup is an error, so that it cannot lead to a second tag.
fn artist(service: &str, creator: &str) -> Result<Option<(String, &'static str)>, String> {
    let profile = api::profile(service, creator).map_err(|e| format!("Could not read the creator's profile: {e}"))?;
    let mut accounts = vec![Account::of(service, creator, &profile)];
    // The other accounts only help the search, so failing to get them is not an error.
    for l in api::links(service, creator).unwrap_or_default() {
        if let (Some(s), Some(i)) = (l["service"].as_str(), l["id"].as_str()) { accounts.push(Account::of(s, i, &l)); }
    }
    let failed = |e| format!("Could not look up the artist on Danbooru: {e}");

    for url in accounts.iter().flat_map(Account::urls) {
        if let Some(name) = artists("search[url_matches]", &url).map_err(failed)?.first().and_then(|a| a["name"].as_str()) {
            return Ok(Some((name.to_string(), "danbooru")));
        }
    }

    // No address is listed: the artist may still be there under this name, or have it as another name.
    let mut names: Vec<String> = vec![];
    for n in accounts.iter().flat_map(|a| [&a.name, &a.public]).filter_map(|n| danbooru_form(n)) {
        if !names.contains(&n) { names.push(n); }
    }
    for name in &names {
        let found = artists("search[any_name_matches]", name).map_err(failed)?;
        let same = |v: &Value| v.as_str().and_then(danbooru_form).as_deref() == Some(name.as_str());
        let exact: Vec<&Value> = found.iter().filter(|a| same(&a["name"]) || a["other_names"].as_array().is_some_and(|o| o.iter().any(same))).collect();
        // Only one artist of that name is sure enough.
        if let [one] = exact.as_slice() {
            if !someone_else(one, &accounts) {
                if let Some(found) = one["name"].as_str() { return Ok(Some((found.to_string(), "danbooru_name"))); }
            }
        }
    }

    let Some(name) = accounts.first().and_then(|a| danbooru_form(&a.name)) else { return Ok(None) };
    // A tag of that name already means something or someone else.
    let taken = tagger::known(std::slice::from_ref(&name)).map_err(failed)?.contains_key(&name);
    Ok(Some((if taken { format!("{name}_({service})") } else { name }, "pawchive")))
}

/// The address of the post on Pawchive.
pub fn source(service: &str, creator: &str, post: &str) -> String {
    format!("{}/{service}/user/{creator}/post/{post}", api::site())
}

/// A still of a video, for the tag model, and the video's size.
fn still_of(video: &[u8]) -> Result<(Vec<u8>, u32, u32), String> {
    let temp = player::TempFile::new("mp4");
    std::fs::write(temp.path(), video).map_err(|e| e.to_string())?;
    let still = player::still(temp.path()).ok_or("ffmpeg could not read the video: it must be beside this app or on PATH")?;
    let (width, height) = player::video_size(temp.path()).or_else(|| image::load_from_memory(&still).ok().map(|i| (i.width(), i.height())))
        .ok_or("The video's size could not be read")?;
    Ok((still, width, height))
}

/// `pages` are the post's videos (.mp4 or .webm) and then its pictures.
pub fn save(raw: &Value, service: &str, creator: &str, post: &str, mut pages: Vec<(Vec<u8>, String)>, inbox: &Path) -> Result<String, String> {
    let video = match pages.first() { Some((bytes, ext)) if player::is_video(&format!(".{ext}")) => Some(still_of(bytes)?), _ => None };
    // The tag model is shown the pictures; without any, a frame of the first video.
    let pictures: Vec<&[u8]> = pages.iter().filter(|p| !player::is_video(&format!(".{}", p.1))).map(|p| p.0.as_slice()).collect();
    let seen: Vec<&[u8]> = match &video {
        Some((still, ..)) if pictures.is_empty() => vec![still.as_slice()],
        _ => tagger::quarters(pictures.len()).into_iter().map(|n| pictures[n]).collect(),
    };
    let guess = tagger::predict_all(&seen)?;
    let ask: Vec<String> = guess.tags.iter().map(|t| t.0.clone()).collect();
    let known = tagger::known(&ask).map_err(|e| format!("Could not check the tags with Danbooru: {e}"))?;
    let artist = artist(service, creator)?;

    let mut shelves: HashMap<&str, Vec<String>> = Default::default();
    let mut ai = vec![];
    for (name, score, _) in &guess.tags {
        let Some(&cat) = known.get(name) else { continue };
        if cat == "meta" || cat == "artist" { continue; }
        shelves.entry(cat).or_default().push(name.clone());
        ai.push(json!({ "name": name, "category": cat, "score": (score * 100.0).round() as u64 }));
    }
    let mut tags = serde_json::Map::new();
    for c in crate::CATS { tags.insert(c.into(), json!(shelves.remove(c).unwrap_or_default())); }
    let names: Vec<&String> = artist.iter().map(|a| &a.0).collect();
    tags.insert("artist".into(), json!(names));
    let count: usize = tags.values().map(|v| v.as_array().map_or(0, Vec::len)).sum();

    let (bytes, ext) = pages.remove(0);
    let (width, height) = match &video {
        Some((_, width, height)) => (*width, *height),
        None => image::ImageReader::new(std::io::Cursor::new(&bytes)).with_guessed_format().ok().and_then(|r| r.into_dimensions().ok())
            .ok_or("The downloaded file is not a picture")?,
    };
    let id = pawchive_id(service, creator, post);
    let file = format!("{id}.{ext}");
    let (page_files, page_meta) = extra_pages(id, pages)?;
    let posted = raw["published"].as_str().filter(|s| !s.is_empty()).map(|s| format!("{s}Z"));
    let mut meta = json!({
        "schema": 3, "post_id": id, "file": file, "md5": format!("{:x}", md5::compute(&bytes)),
        "title": raw["title"].as_str().unwrap_or(""),
        // Pawchive has no ratings, so the model's is taken.
        "rating": guess.rating, "width": width, "height": height, "file_size": bytes.len(),
        "score": null, "fav_count": null, "uploader_id": null, "source": source(service, creator, post),
        "saved_from": format!("{}/{service}/user/{creator}/post/{post}", api::site()),
        "posted_at": posted,
        "saved_at": settings::stamp().replace(" UTC", "Z").replacen(' ', "T", 1),
        "tags": tags, "artists": names.iter().map(|a| json!({ "name": a, "urls": [] })).collect::<Vec<_>>(),
        "ai_tags": ai, "user": {}, "downloaded_from": "pawchive",
        "origin": { "site": "pawchive", "id": format!("{service}/{creator}/{post}"), "on_danbooru": false, "artist_from": artist.as_ref().map(|a| a.1), "tag_model": tagger::MODEL_NAME },
    });
    if let (Some(m), Some(x)) = (meta.as_object_mut(), page_meta.as_object()) { if !page_files.is_empty() { m.extend(x.clone()); } }

    let write = || -> std::io::Result<()> {
        std::fs::create_dir_all(inbox)?;
        write_pages(inbox, &page_files)?;
        std::fs::write(inbox.join(&file), &bytes)?;
        // The JSON appears last and all at once, so the import never sees half a pair.
        let tmp = inbox.join(format!("{id}.json.tmp"));
        std::fs::write(&tmp, serde_json::to_vec_pretty(&meta)?)?;
        std::fs::rename(tmp, inbox.join(format!("{id}.json")))
    };
    write().map_err(|e| format!("Could not write to the inbox: {e}"))?;
    let note = match &artist {
        Some((name, "pawchive")) => format!("; the artist is named {name}, after the Pawchive creator"),
        Some((name, "danbooru_name")) => format!("; the artist {name} was matched by name, so check it"),
        _ => String::new(),
    };
    Ok(format!("Saved the Pawchive post as a local picture with {count} tags{note}"))
}
