//! Saving a nhentai gallery that Danbooru does not have, as `pixiv::local` does for artworks: only tags Danbooru has
//! are kept, those of the gallery and those of the local tag model. The one exception is the artist.
use crate::{artist_links, browser, library::{extra_pages, nhentai_id, write_pages}, settings, tagger};
use serde_json::{json, Value};
use std::{collections::HashMap, path::Path};
use super::{api};

/// A nhentai tag as Danbooru would write it.
fn danbooru_form(tag: &str) -> Option<String> {
    let name = tag.trim().to_lowercase().split_whitespace().collect::<Vec<_>>().join("_");
    (!name.is_empty() && !name.contains([',', '*', '%', '#']) && !name.starts_with(['-', '~'])).then_some(name)
}

/// The Danbooru artist for a nhentai artist tag, as (tag, links): the one of that name, else the only one who has
/// it as another name. nhentai writes some as "name | other name", so each part is tried.
fn danbooru_artist(name: &str) -> Result<Option<(String, Vec<Value>)>, String> {
    let names: Vec<&str> = name.split('|').map(|n| n.trim_matches('_')).filter(|n| !n.is_empty()).collect();
    for name in &names {
        let artist = artist_links::danbooru_artist(name)?;
        if let Some(tag) = artist["name"].as_str() { return Ok(Some((tag.to_string(), artist_links::urls_of(&artist)))); }
    }
    for name in &names {
        let found = browser::api("artists.json", &[("search[any_name_matches]", *name), ("search[is_deleted]", "false"), ("only", "name,other_names,urls[url,is_active]"), ("limit", "5")])?;
        let same = |v: &Value| v.as_str().and_then(danbooru_form).as_deref() == Some(*name);
        let exact: Vec<&Value> = found.as_array().into_iter().flatten()
            .filter(|a| a["other_names"].as_array().is_some_and(|o| o.iter().any(same))).collect();
        // Only one artist of that name is sure enough.
        if let [one] = exact.as_slice() {
            if let Some(tag) = one["name"].as_str() { return Ok(Some((tag.to_string(), artist_links::urls_of(one)))); }
        }
    }
    Ok(None)
}

pub fn save(gallery: u64, raw: &Value, mut pages: Vec<(Vec<u8>, String)>, inbox: &Path) -> Result<String, String> {
    let seen: Vec<&[u8]> = tagger::quarters(pages.len()).into_iter().map(|n| pages[n].0.as_slice()).collect();
    let guess = tagger::predict_all(&seen)?;

    let of = |kind: &'static str| raw["tags"].as_array().into_iter().flatten().filter(move |t| t["type"] == kind).filter_map(|t| danbooru_form(t["name"].as_str()?));
    // Each artist as Danbooru has them: their tag there, and the links listed for it.
    let mut unlinked = None;
    let found: Vec<(String, bool, Vec<Value>)> = of("artist").map(|theirs| match danbooru_artist(&theirs) {
        Ok(Some((name, urls))) => (name, true, urls),
        Ok(None) => (theirs, false, vec![]),
        Err(e) => { unlinked = Some(format!("the artist's links could not be read from Danbooru: {e}")); (theirs, false, vec![]) }
    }).collect();
    let artists: Vec<String> = found.iter().map(|a| a.0.clone()).collect();
    let theirs: Vec<String> = ["tag", "character", "parody", "group", "category"].into_iter().flat_map(of).collect();
    let mut ask: Vec<String> = guess.tags.iter().map(|t| t.0.clone()).collect();
    ask.extend(theirs.iter().chain(&artists).cloned());
    let known = tagger::known(&ask).map_err(|e| format!("Could not check the tags with Danbooru: {e}"))?;

    let mut shelves: HashMap<&str, Vec<String>> = Default::default();
    let mut ai = vec![];
    let scored = theirs.iter().map(|t| (t, None)).chain(guess.tags.iter().map(|t| (&t.0, Some(t.1))));
    for (name, score) in scored {
        let Some(&cat) = known.get(name) else { continue };
        // Artists come only from the gallery's own artist tags.
        if cat == "meta" || cat == "artist" || shelves.values().flatten().any(|t| t == name) { continue; }
        shelves.entry(cat).or_default().push(name.clone());
        if let Some(p) = score { ai.push(json!({ "name": name, "category": cat, "score": (p * 100.0).round() as u64 })); }
    }
    let mut tags = serde_json::Map::new();
    for c in crate::CATS { tags.insert(c.into(), json!(shelves.remove(c).unwrap_or_default())); }
    tags.insert("artist".into(), json!(artists));
    let from_nhentai = found.iter().any(|a| !a.1 && known.get(&a.0) != Some(&"artist"));
    let count: usize = tags.values().map(|v| v.as_array().map_or(0, Vec::len)).sum();

    let (bytes, ext) = pages.remove(0);
    let (width, height) = image::ImageReader::new(std::io::Cursor::new(&bytes)).with_guessed_format().ok().and_then(|r| r.into_dimensions().ok())
        .ok_or("The downloaded file is not a picture")?;
    let id = nhentai_id(gallery);
    let file = format!("{id}.{ext}");
    let (page_files, page_meta) = extra_pages(id, pages)?;
    let source = format!("{}/g/{gallery}", api::site());
    let mut meta = json!({
        "schema": 3, "post_id": id, "file": file, "md5": format!("{:x}", md5::compute(&bytes)),
        "title": raw["title"]["pretty"].as_str().or(raw["title"]["english"].as_str()).unwrap_or(""),
        // The server has no ratings, so it counts as the strongest.
        "rating": "e", "width": width, "height": height, "file_size": bytes.len(),
        "score": null, "fav_count": null, "uploader_id": null, "source": source,
        "posted_at": super::tab::date(raw["upload_date"].as_u64().unwrap_or(0)),
        "saved_at": settings::stamp().replace(" UTC", "Z").replacen(' ', "T", 1),
        "tags": tags, "artists": found.iter().map(|a| json!({ "name": a.0, "urls": a.2 })).collect::<Vec<_>>(),
        "ai_tags": ai, "user": {}, "downloaded_from": "nhentai",
        "origin": { "site": "nhentai", "id": gallery, "on_danbooru": false, "artist_from": (!artists.is_empty()).then(|| if from_nhentai { "nhentai" } else { "danbooru" }), "tag_model": tagger::MODEL_NAME },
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
    let unlinked = unlinked.map_or_else(String::new, |e| format!("; {e}"));
    Ok(format!("Saved nhentai #{gallery} as a local picture with {count} tags{}{unlinked}", if from_nhentai { "; the artist is named as on the nhentai" } else { "" }))
}
