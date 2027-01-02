//! `mangadex.db` in the library folder: saved titles and chapters, and where reading stopped. Also the importer
//! of the add-on's inbox folders, which rebuilds the one shared library record of a title.
use crate::library::{self, Item, Res};
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::{collections::HashMap, fs, path::Path};

/// The library ID of a title: the plan's range above bit 60.
pub fn item_id(manga: &str) -> u64 {
    let d = md5::compute(format!("mangadex:{manga}"));
    let n = u64::from_be_bytes([d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]]);
    (1 << 60) | (n >> 5)
}

fn open(lib: &Path) -> Res<Connection> {
    fs::create_dir_all(lib)?;
    let db = Connection::open(lib.join("mangadex.db"))?;
    db.busy_timeout(std::time::Duration::from_secs(5))?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS titles(manga TEXT PRIMARY KEY, item INTEGER, data TEXT);
        CREATE TABLE IF NOT EXISTS chapters(id TEXT PRIMARY KEY, manga TEXT, data TEXT);
        CREATE TABLE IF NOT EXISTS progress(manga TEXT PRIMARY KEY, data TEXT);")?;
    Ok(db)
}

fn rows(db: &Connection, sql: &str, arg: &str) -> Res<Vec<Value>> {
    let mut q = db.prepare(sql)?;
    let found = q.query_map([arg], |r| r.get::<_, String>(0))?;
    Ok(found.filter_map(Result::ok).filter_map(|t| serde_json::from_str(&t).ok()).collect())
}

/// The saved chapters of a title, in reading order.
pub fn chapters(lib: &Path, manga: &str) -> Vec<Value> {
    let read = || -> Res<Vec<Value>> { rows(&open(lib)?, "SELECT data FROM chapters WHERE manga=?", manga) };
    let mut all = read().unwrap_or_default();
    let key = |c: &Value| {
        let n = |k: &str| c[k].as_str().and_then(|s| s.parse::<f64>().ok());
        (n("volume").unwrap_or(f64::MAX), n("number").unwrap_or(-1.0))
    };
    all.sort_by(|a, b| { let (x, y) = (key(a), key(b)); x.0.total_cmp(&y.0).then(x.1.total_cmp(&y.1)).then_with(|| a["published"].as_str().cmp(&b["published"].as_str())) });
    all
}

/// Where reading stopped: `lang`, `chapter`, `number`, `group`, `page`, `done`, `count`.
pub fn progress(lib: &Path, manga: &str) -> Value {
    let read = || -> Res<Vec<Value>> { rows(&open(lib)?, "SELECT data FROM progress WHERE manga=?", manga) };
    read().ok().and_then(|mut r| r.pop()).unwrap_or_else(|| json!({}))
}

pub fn keep_progress(lib: &Path, manga: &str, data: &Value) -> Res<()> {
    open(lib)?.execute("INSERT OR REPLACE INTO progress VALUES(?,?)", params![manga, data.to_string()])?;
    Ok(())
}

/// Writes the title's shared record from its chapters: the cover, then every saved page.
fn record(lib: &Path, db: &Connection, manga: &str) -> Res<()> {
    let title = rows(db, "SELECT data FROM titles WHERE manga=?", manga)?.pop().ok_or("title missing")?;
    let saved = chapters(lib, manga);
    let mut shared = library::open(lib)?;
    let id = item_id(manga);
    let old = library::load(&shared)?.into_iter().find(|i| i.id == id);
    let (mut pages, mut sums, mut sizes, mut block) = (vec![], vec![], vec![], vec![]);
    let mut scores: HashMap<(String, String), f64> = HashMap::new();
    let level = |r: &str| ["g", "s", "q", "e"].iter().position(|x| *x == r).unwrap_or(3);
    let mut rating = title["rating"].as_str().unwrap_or("e").to_string();
    for c in &saved {
        for p in c["pages"].as_array().into_iter().flatten() {
            pages.push(p[0].clone());
            sums.push(p[1].clone());
            sizes.push(json!([p[2], p[3]]));
        }
        for t in c["tags"].as_array().into_iter().flatten() {
            let (Some(name), Some(cat), Some(score)) = (t[0].as_str(), t[1].as_str(), t[2].as_f64()) else { continue };
            let s = scores.entry((name.to_string(), cat.to_string())).or_insert(score);
            *s = s.max(score);
        }
        if let Some(r) = c["rating"].as_str() { if level(r) > level(&rating) { rating = r.to_string(); } }
        block.push(json!({ "id": c["id"], "number": c["number"], "volume": c["volume"], "lang": c["lang"], "published": c["published"], "pages": c["pages"].as_array().map_or(0, Vec::len), "tags": c["tags"] }));
    }
    let artists: Vec<&str> = title["artists"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let mut tags = serde_json::Map::new();
    let mut ai = vec![];
    for cat in library::CATS {
        let mut of: Vec<String> = scores.keys().filter(|k| k.1 == cat).map(|k| k.0.clone()).collect();
        of.sort();
        if cat == "artist" { of = artists.iter().map(|a| a.to_string()).collect(); }
        tags.insert(cat.into(), json!(of));
    }
    for ((name, cat), score) in &scores { ai.push(json!({ "name": name, "category": cat, "score": score.round() as u64 })); }
    let cover = &title["cover"];
    let now = crate::settings::stamp().replace(" UTC", "Z").replacen(' ', "T", 1);
    let meta = json!({
        "schema": 3, "post_id": id, "file": cover[0], "md5": cover[1], "width": cover[2], "height": cover[3],
        "file_size": fs::metadata(lib.join("images").join(cover[0].as_str().unwrap_or(""))).map_or(0, |m| m.len()),
        "title": title["name"], "rating": rating, "source": title["source"], "posted_at": saved.first().map_or(Value::Null, |c| c["published"].clone()),
        "saved_at": now, "score": null, "fav_count": null, "uploader_id": null, "tags": tags,
        "artists": artists.iter().map(|a| json!({ "name": a, "urls": [] })).collect::<Vec<_>>(), "ai_tags": ai,
        "user": old.as_ref().map_or_else(|| json!({}), |o| o.meta["user"].clone()), "downloaded_from": "mangadex",
        "origin": { "site": "mangadex", "id": manga, "on_danbooru": false, "tag_model": crate::tagger::MODEL_NAME },
        "pages": pages, "page_md5": sums, "page_sizes": sizes, "page_count": pages.len() + 1,
        "mangadex": { "manga": manga, "chapters": block },
    });
    library::save(lib, &mut shared, &Item { id, meta })?;
    // Made again by the scan: the first page may be another one now.
    let _ = fs::remove_file(library::page_thumb_path(lib, id));
    Ok(())
}

/// Takes in one inbox folder. Every step can be repeated, so a crash is finished at the next scan.
fn import_folder(lib: &Path, folder: &Path) -> Res<()> {
    let v: Value = serde_json::from_slice(&fs::read(folder.join("chapter.json"))?)?;
    let manga = v["title"]["manga"].as_str().ok_or("no title")?;
    let chapter = v["chapter"]["id"].as_str().ok_or("no chapter")?;
    let images = lib.join("images");
    fs::create_dir_all(&images)?;
    let take = |p: &Value| -> Res<()> {
        let name = p[0].as_str().ok_or("no file name")?;
        if name.contains(['/', '\\']) || name.contains("..") { return Err("unsafe file name".into()); }
        let from = folder.join(name);
        if !from.is_file() && images.join(name).is_file() { return Ok(()); }
        let tmp = images.join(format!("{name}.tmp"));
        fs::copy(from, &tmp)?;
        if format!("{:x}", md5::compute(fs::read(&tmp)?)) != p[1].as_str().unwrap_or("") { return Err("copy failed verification".into()); }
        fs::rename(tmp, images.join(name))?;
        Ok(())
    };
    take(&v["title"]["cover"])?;
    for p in v["chapter"]["pages"].as_array().into_iter().flatten() { take(p)?; }
    let mut db = open(lib)?;
    let tx = db.transaction()?;
    tx.execute("INSERT OR REPLACE INTO titles VALUES(?,?,?)", params![manga, item_id(manga) as i64, v["title"].to_string()])?;
    tx.execute("INSERT OR REPLACE INTO chapters VALUES(?,?,?)", params![chapter, manga, v["chapter"].to_string()])?;
    tx.commit()?;
    record(lib, &db, manga)?;
    fs::remove_dir_all(folder)?;
    Ok(())
}

/// Forgets the chapters of titles that were deleted from the library. Reading progress stays.
fn reconcile(lib: &Path) -> Res<()> {
    if !lib.join("mangadex.db").is_file() { return Ok(()); }
    let db = open(lib)?;
    let have: Vec<u64> = library::load(&library::open(lib)?)?.iter().map(|i| i.id).collect();
    let mut q = db.prepare("SELECT manga, item FROM titles")?;
    let titles: Vec<(String, i64)> = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.filter_map(Result::ok).collect();
    for (manga, item) in titles {
        if have.contains(&(item as u64)) { continue; }
        db.execute("DELETE FROM chapters WHERE manga=?", [&manga])?;
        db.execute("DELETE FROM titles WHERE manga=?", [&manga])?;
    }
    Ok(())
}

/// Run by the library's scan. Returns how many chapters were taken in, and what failed.
pub fn import(inbox: &Path, lib: &Path) -> (usize, Vec<String>) {
    let (mut ok, mut bad) = (0, vec![]);
    if let Err(e) = reconcile(lib) { bad.push(format!("mangadex.db: {e}")); }
    for folder in fs::read_dir(inbox.join("mangadex")).into_iter().flatten().flatten().map(|e| e.path()) {
        if !folder.join("chapter.json").is_file() { continue; }
        match import_folder(lib, &folder) {
            Ok(()) => ok += 1,
            Err(e) => bad.push(format!("{}: {e}", folder.file_name().unwrap_or_default().to_string_lossy())),
        }
    }
    (ok, bad)
}

/// Removes one saved chapter, its pages to the bin, and rebuilds the record.
pub fn remove(lib: &Path, manga: &str, chapter: &str) -> Res<()> {
    let db = open(lib)?;
    let saved = rows(&db, "SELECT data FROM chapters WHERE id=?", chapter)?.pop().ok_or("not saved")?;
    db.execute("DELETE FROM chapters WHERE id=?", [chapter])?;
    record(lib, &db, manga)?;
    let files: Vec<_> = saved["pages"].as_array().into_iter().flatten().filter_map(|p| p[0].as_str()).map(|f| lib.join("images").join(f)).filter(|f| f.is_file()).collect();
    trash::delete_all(files)?;
    Ok(())
}
