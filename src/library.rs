use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::{fs, path::{Path, PathBuf}};

pub type Res<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
pub const CATS: [&str; 5] = ["artist", "character", "copyright", "general", "meta"];

#[derive(Clone)]
pub struct Item { pub id: u64, pub meta: Value }

impl Item {
    pub fn s(&self, k: &str) -> &str { self.meta[k].as_str().unwrap_or("") }
    pub fn n(&self, k: &str) -> u64 { self.meta[k].as_u64().unwrap_or(0) }
    pub fn tags(&self, cat: &str) -> impl Iterator<Item = &str> {
        self.meta["tags"][cat].as_array().into_iter().flatten().filter_map(Value::as_str)
    }
    /// The Browser tab the picture was downloaded in, "danbooru" or "pixiv". Older records do not say.
    pub fn downloaded_from(&self) -> Option<&str> { self.meta["downloaded_from"].as_str().or_else(|| self.meta["origin"]["site"].as_str()) }
    /// The post's score on the site. Older records have none.
    pub fn score(&self) -> Option<i64> { self.meta["score"].as_i64() }
    /// Site score plus site favourites.
    pub fn likes(&self) -> i64 { self.score().unwrap_or(0) + self.n("fav_count") as i64 }
    /// The other pictures of a work of several (a manga), in reading order after the item's own file, which is the
    /// first page and carries all the tags. Only plain file names are taken, as for `file`.
    pub fn pages(&self) -> Vec<&str> {
        self.meta["pages"].as_array().into_iter().flatten().filter_map(Value::as_str).filter(|n| !n.contains(['/', '\\']) && !n.contains("..")).collect()
    }
    pub fn fav(&self) -> bool { self.meta["user"]["favorite"].as_bool().unwrap_or(false) }
    pub fn stars(&self) -> u64 { self.meta["user"]["stars"].as_u64().unwrap_or(0) }
    pub fn has(&self, t: &str) -> bool {
        CATS.iter().any(|c| self.tags(c).any(|x| x == t))
            || self.meta["user"]["tags"].as_array().into_iter().flatten().any(|x| x == t)
    }
    pub fn title(&self) -> String {
        let own = self.s("title").trim();
        if !own.is_empty() { return own.to_string(); }
        let t = self.tags("character").next().or_else(|| self.tags("copyright").next());
        t.map(|t| t.replace('_', " ")).unwrap_or_else(|| format!("#{}", self.id))
    }
}

/// Seconds since 1970 for an ISO 8601 time, so times in different zones sort correctly.
pub fn seconds(iso: &str) -> i64 {
    let num = |from: usize, to: usize| iso.get(from..to).and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
    if iso.len() < 10 { return i64::MIN; }
    let (month, day) = (num(5, 7), num(8, 10));
    let year = num(0, 4) - i64::from(month <= 2);
    let days = year * 365 + year / 4 - year / 100 + year / 400 + (153 * ((month + 9) % 12) + 2) / 5 + day - 1 - 719468;
    let local = days * 86400 + num(11, 13) * 3600 + num(14, 16) * 60 + num(17, 19);
    // A trailing "+09:00" or "-05:00"; "Z" means no offset.
    let offset = iso.len().checked_sub(6).filter(|&n| n >= 19).and_then(|n| iso.get(n..)).map_or(0, |z| {
        let sign = match z.as_bytes()[0] { b'+' => 1, b'-' => -1, _ => 0 };
        let part = |r: std::ops::Range<usize>| z.get(r).and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
        sign * (part(1..3) * 3600 + part(4..6) * 60)
    });
    local - offset
}

/// "2024-03-05T..." as "5 Mar 24".
pub fn short_date(iso: &str) -> Option<String> {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let month: usize = iso.get(5..7)?.parse().ok()?;
    let day: u32 = iso.get(8..10)?.parse().ok()?;
    Some(format!("{day} {} {}", MONTHS.get(month.checked_sub(1)?)?, iso.get(2..4)?))
}

/// IDs from here up belong to pictures Danbooru does not have, so they can never be a Danbooru post ID.
pub const LOCAL_ID_BASE: u64 = 1 << 40;
/// The library ID of a Pixiv artwork saved without a Danbooru post.
pub fn local_id(pixiv_id: u64) -> u64 { LOCAL_ID_BASE + pixiv_id }
/// The library ID of a nhentai gallery saved without a Danbooru post. Above every Pixiv one.
#[cfg(addon_nhentai)]
pub fn nhentai_id(gallery: u64) -> u64 { (1 << 41) + gallery }
/// The library ID of a Pawchive post saved without a Danbooru post. Its IDs are only unique within a creator, so
/// it is made from a hash of all three, in a range of its own between nhentai's and X's.
#[cfg(addon_pawchive)]
pub fn pawchive_id(service: &str, creator: &str, post: &str) -> u64 {
    let hash = md5::compute(format!("pawchive:{service}/{creator}/{post}")).0;
    let n = hash[..8].iter().fold(0u64, |n, &b| n << 8 | u64::from(b));
    (1 << 61) | (n >> 4)
}
/// The library ID of a picture from X that Danbooru does not have. Tweet IDs are too long to add to a base, so it is
/// made from a hash of the tweet and picture number. In the top half of SQLite's range, above the others.
pub fn x_id(tweet: &str, index: u64) -> u64 {
    let hash = md5::compute(format!("x:{tweet}:{index}")).0;
    let n = hash[..8].iter().fold(0u64, |n, &b| n << 8 | u64::from(b));
    (1 << 62) | (n >> 2)
}
pub fn is_local(id: u64) -> bool { id >= LOCAL_ID_BASE }

/// The pictures and videos after the first of a work of several, as the files that go beside the first and the fields of its record
/// that describe them: `pages` (file names, named after `id`), `page_md5`, `page_sizes` and `page_count` (all pages).
pub fn extra_pages(id: u64, pages: Vec<(Vec<u8>, String)>) -> Result<(Vec<(String, Vec<u8>)>, Value), String> {
    let (mut files, mut names, mut sums, mut sizes) = (vec![], vec![], vec![], vec![]);
    for (n, (bytes, ext)) in pages.into_iter().enumerate() {
        let ext = ext.to_lowercase();
        if !matches!(ext.as_str(), "jpg" | "jpeg" | "png" | "gif" | "webp" | "mp4" | "webm") { return Err(format!("Page {} is a .{ext} file, which the library cannot show", n + 2)); }
        if bytes.len() as u64 > super::browser::MAX_FILE { return Err(format!("Page {} is too large", n + 2)); }
        let (w, h) = if super::player::is_video(&format!(".{ext}")) {
            video_dimensions(&bytes).ok_or_else(|| format!("Page {} is a video that ffmpeg could not read: ffmpeg must be beside this app or on PATH", n + 2))?
        } else {
            image::ImageReader::new(std::io::Cursor::new(&bytes)).with_guessed_format().ok().and_then(|r| r.into_dimensions().ok())
                .ok_or_else(|| format!("Page {} is not a picture", n + 2))?
        };
        let name = format!("{id}_p{}.{ext}", n + 1);
        sums.push(json!(format!("{:x}", md5::compute(&bytes))));
        sizes.push(json!([w, h]));
        names.push(json!(name));
        files.push((name, bytes));
    }
    let count = files.len() + 1;
    Ok((files, json!({ "pages": names, "page_md5": sums, "page_sizes": sizes, "page_count": count })))
}

/// A downloaded video's width and height.
pub fn video_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    // Only a real video goes to ffmpeg.
    super::player::container(bytes)?;
    let temp = super::player::TempFile::new("mp4");
    fs::write(temp.path(), bytes).ok()?;
    super::player::video_size(temp.path())
        .or_else(|| super::player::still(temp.path()).and_then(|s| image::load_from_memory(&s).ok()).map(|i| (i.width(), i.height())))
}

/// Writes the extra pictures into the inbox. Done before the first picture and its record, which complete the set.
pub fn write_pages(inbox: &Path, files: &[(String, Vec<u8>)]) -> std::io::Result<()> {
    for (name, bytes) in files { fs::write(inbox.join(name), bytes)?; }
    Ok(())
}

pub fn image_path(lib: &Path, i: &Item) -> PathBuf { lib.join("images").join(i.s("file")) }
pub fn thumb_path(lib: &Path, id: u64) -> PathBuf { lib.join("thumbs").join(format!("{id}.hd.jpg")) }

/// The thumbnail of the second page of a work of several, for the card behind the first on its tile.
pub fn page_thumb_path(lib: &Path, id: u64) -> PathBuf { lib.join("thumbs").join(format!("{id}.p1.hd.jpg")) }

pub fn open(lib: &Path) -> Res<Connection> {
    fs::create_dir_all(lib.join("images"))?;
    fs::create_dir_all(lib.join("thumbs"))?;
    let db = Connection::open(lib.join("library.db"))?;
    db.busy_timeout(std::time::Duration::from_secs(5))?;
    db.execute_batch("PRAGMA foreign_keys=ON;
      CREATE TABLE IF NOT EXISTS images(post_id INTEGER PRIMARY KEY, md5 TEXT UNIQUE, rating TEXT, stars INTEGER, favorite INTEGER, saved_at TEXT, posted_at TEXT, file_size INTEGER, meta TEXT);
      CREATE TABLE IF NOT EXISTS tags(id INTEGER PRIMARY KEY, name TEXT, category TEXT, UNIQUE(name,category));
      CREATE TABLE IF NOT EXISTS image_tags(post_id INTEGER REFERENCES images ON DELETE CASCADE, tag_id INTEGER REFERENCES tags, PRIMARY KEY(post_id,tag_id));
      CREATE TABLE IF NOT EXISTS artists(id INTEGER PRIMARY KEY, name TEXT UNIQUE);
      CREATE TABLE IF NOT EXISTS artist_urls(artist_id INTEGER REFERENCES artists, url TEXT, active INTEGER, UNIQUE(artist_id,url));
      CREATE TABLE IF NOT EXISTS image_artists(post_id INTEGER REFERENCES images ON DELETE CASCADE, artist_id INTEGER REFERENCES artists, PRIMARY KEY(post_id,artist_id));
      CREATE INDEX IF NOT EXISTS i_saved ON images(saved_at); CREATE INDEX IF NOT EXISTS i_posted ON images(posted_at);
      CREATE INDEX IF NOT EXISTS i_stars ON images(stars); CREATE INDEX IF NOT EXISTS i_size ON images(file_size);
      CREATE INDEX IF NOT EXISTS i_tag ON image_tags(tag_id);")?;
    Ok(db)
}

fn upsert(db: &mut Connection, i: &Item) -> Res<()> {
    let tx = db.transaction()?;
    let id = i.id as i64;
    tx.execute("DELETE FROM images WHERE post_id=?", [id])?;
    tx.execute("INSERT INTO images VALUES(?,?,?,?,?,?,?,?,?)", params![id, i.s("md5"), i.s("rating"), i.stars() as i64, i.fav(), i.s("saved_at"), i.s("posted_at"), i.n("file_size") as i64, i.meta.to_string()])?;
    for c in CATS {
        for t in i.tags(c) {
            tx.execute("INSERT OR IGNORE INTO tags(name,category) VALUES(?,?)", [t, c])?;
            tx.execute("INSERT OR IGNORE INTO image_tags SELECT ?,id FROM tags WHERE name=? AND category=?", params![id, t, c])?;
        }
    }
    for a in i.meta["artists"].as_array().into_iter().flatten() {
        let Some(name) = a["name"].as_str() else { continue };
        tx.execute("INSERT OR IGNORE INTO artists(name) VALUES(?)", [name])?;
        let aid: i64 = tx.query_row("SELECT id FROM artists WHERE name=?", [name], |r| r.get(0))?;
        tx.execute("INSERT OR IGNORE INTO image_artists VALUES(?,?)", [id, aid])?;
        for u in a["urls"].as_array().into_iter().flatten() {
            tx.execute("INSERT OR REPLACE INTO artist_urls VALUES(?,?,?)", params![aid, u["url"].as_str(), u["active"].as_bool()])?;
        }
    }
    tx.commit()?;
    Ok(())
}

pub fn load(db: &Connection) -> Res<Vec<Item>> {
    let mut q = db.prepare("SELECT post_id, meta FROM images")?;
    let rows = q.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
    let mut out = vec![];
    for r in rows {
        let (id, m) = r?;
        out.push(Item { id: id as u64, meta: serde_json::from_str(&m)? });
    }
    Ok(out)
}

fn parse(path: &Path) -> Res<Item> {
    let meta: Value = serde_json::from_slice(&fs::read(path)?)?;
    let schema = meta["schema"].as_u64().ok_or("missing schema")?;
    // 2 adds "title"; 3 adds commentary, uploader, scores and status.
    // Anything later is refused rather than guessed at.
    if schema > 3 { return Err(format!("schema {schema} is newer than this app").into()); }
    let file = meta["file"].as_str().ok_or("missing file")?;
    if file.contains(['/', '\\']) || file.contains("..") { return Err("unsafe file name".into()); }
    let id = meta["post_id"].as_u64().ok_or("missing post_id")?;
    Ok(Item { id, meta })
}

fn hash(p: &Path) -> Res<String> { Ok(format!("{:x}", md5::compute(fs::read(p)?))) }

fn write_json(lib: &Path, i: &Item) -> Res<()> {
    let dst = lib.join("images").join(format!("{}.json", i.id));
    let tmp = dst.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_vec_pretty(&i.meta)?)?;
    fs::File::options().write(true).open(&tmp)?.sync_all()?;
    fs::rename(tmp, dst)?;
    Ok(())
}

pub fn save(lib: &Path, db: &mut Connection, i: &Item) -> Res<()> { write_json(lib, i)?; upsert(db, i) }

fn thumb(lib: &Path, i: &Item) {
    let second = page_thumb_path(lib, i.id);
    let _ = fs::remove_file(&second);
    if let Some(page) = i.pages().first() {
        let src = lib.join("images").join(page);
        if super::player::is_video(page) { super::player::thumbnail(&src, &second); }
        else { picture_thumb(&src, &second, 240, 480); }
    }
    let dst = thumb_path(lib, i.id);
    for e in ["blur.jpg", "small.jpg"] { let _ = fs::remove_file(dst.with_extension(e)); }
    let src = image_path(lib, i);
    if super::player::is_video(i.s("file")) { return super::player::thumbnail(&src, &dst); }
    // Big enough for a tile at 150% scaling.
    picture_thumb(&src, &dst, 1280, 960);
}

/// A JPEG copy of a picture that fits within `width` by `height`; never enlarged.
fn picture_thumb(src: &Path, dst: &Path, width: u32, height: u32) {
    // By its contents, as the viewer does: a file's extension can name the wrong format.
    if let Ok(img) = image::ImageReader::open(src).and_then(|r| r.with_guessed_format()).map_err(image::ImageError::from).and_then(|r| r.decode()) {
        let img = if img.width() > width || img.height() > height { img.resize(width, height, image::imageops::FilterType::Lanczos3) } else { img };
        if let Ok(f) = fs::File::create(dst) {
            let _ = image::codecs::jpeg::JpegEncoder::new_with_quality(std::io::BufWriter::new(f), 92).encode_image(&img.to_rgb8());
        }
    }
}

/// The inbox image that belongs to this metadata: the one whose MD5 matches.
/// The browser may rename repeats to "name (1).ext", so those are tried too.
fn find_image(inbox: &Path, item: &Item) -> Option<PathBuf> {
    let name = item.s("file");
    let (stem, ext) = name.rsplit_once('.')?;
    let md5 = item.s("md5").to_lowercase();
    std::iter::once(name.to_string())
        .chain((1..30).map(|n| format!("{stem} ({n}).{ext}")))
        .map(|f| inbox.join(f))
        .find(|p| hash(p).is_ok_and(|h| h == md5))
}

/// Where the extra pictures named in a record are in the inbox, with the MD5 each must have. None while any is missing.
fn page_sources(inbox: &Path, item: &Item) -> Option<Vec<(PathBuf, String)>> {
    let sums = item.meta["page_md5"].as_array();
    item.pages().into_iter().enumerate().map(|(n, name)| {
        let src = inbox.join(name);
        let sum = sums.and_then(|s| s.get(n)).and_then(Value::as_str)?.to_lowercase();
        src.is_file().then_some((src, sum))
    }).collect()
}

/// Adds what the user put on `from` to `into`: tags, the favourite mark, stars and the note.
fn merge_user(into: &mut Value, from: &Value) {
    let mut tags = into["tags"].as_array().cloned().unwrap_or_default();
    for t in from["tags"].as_array().into_iter().flatten() { if !tags.contains(t) { tags.push(t.clone()); } }
    if !tags.is_empty() { into["tags"] = tags.into(); }
    if from["favorite"].as_bool() == Some(true) { into["favorite"] = true.into(); }
    if from["stars"].as_u64().unwrap_or(0) > into["stars"].as_u64().unwrap_or(0) { into["stars"] = from["stars"].clone(); }
    let (mine, theirs) = (into["note"].as_str().unwrap_or("").to_string(), from["note"].as_str().unwrap_or(""));
    if !theirs.is_empty() && !mine.contains(theirs) {
        into["note"] = if mine.is_empty() { theirs.to_string() } else { format!("{mine}\n{theirs}") }.into();
    }
}

/// Ok(false) means the pair is not complete yet, so it is left for a later scan.
fn import_one(inbox: &Path, lib: &Path, db: &mut Connection, json_path: &Path) -> Res<bool> {
    // JSON that does not parse is still being written.
    let Ok(raw) = serde_json::from_slice::<Value>(&fs::read(json_path)?) else { return Ok(false) };
    // A picture from another site is first turned into an ordinary pair.
    if super::outside::is_outside(&raw) {
        return match super::outside::convert(inbox, json_path, &raw)? {
            Some(next) => import_one(inbox, lib, db, &next),
            None => Ok(false),
        };
    }
    let mut item = parse(json_path)?;
    // Pictures this one takes the place of: separately saved pages of a manga that now holds them.
    let absorb: Vec<u64> = item.meta.as_object_mut().and_then(|m| m.remove("absorb")).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
    let md5 = item.s("md5").to_lowercase();
    let name = item.s("file").to_string();
    let (_, ext) = name.rsplit_once('.').ok_or("file has no extension")?;
    let old = load(db)?.into_iter().find(|o| o.id == item.id || o.s("md5") == md5);
    let src = find_image(inbox, &item);
    let Some(src) = src else {
        // Finish a cleanup that was interrupted after the commit.
        let done = old.as_ref().is_some_and(|o| o.s("saved_at") == item.s("saved_at") && o.s("md5") == md5 && !inbox.join(&name).exists());
        if done {
            for page in item.pages() { let _ = fs::remove_file(inbox.join(page)); }
            fs::remove_file(json_path)?;
            return Ok(true);
        }
        // Not downloaded yet, or an older JSON beside a newer image.
        return Ok(false);
    };
    // A work of several pictures is complete only with all of them here.
    let Some(extra) = page_sources(inbox, &item) else { return Ok(false) };
    if let Some(o) = &old {
        item.id = o.id;
        item.meta["post_id"] = json!(o.id);
        // Keep unknown fields from the old record, and always the user block.
        let mut merged = o.meta.clone();
        if let (Some(m), Some(n)) = (merged.as_object_mut(), item.meta.as_object()) { m.extend(n.clone()); }
        merged["user"] = o.meta["user"].clone();
        // A lookup that failed this time must not lose the artists' links saved before.
        for artist in merged.get_mut("artists").and_then(Value::as_array_mut).into_iter().flatten() {
            let Some(before) = o.meta["artists"].as_array().into_iter().flatten().find(|b| b["name"] == artist["name"]) else { continue };
            let mut urls = artist["urls"].as_array().cloned().unwrap_or_default();
            super::artist_links::merge(&mut urls, before["urls"].as_array().map_or(&[][..], Vec::as_slice));
            artist["urls"] = urls.into();
        }
        item.meta = merged;
    }
    let file = format!("{}.{}", item.id, ext.to_lowercase());
    item.meta["file"] = json!(file);
    item.meta["md5"] = json!(md5);
    let dst = lib.join("images").join(&file);
    let tmp = lib.join("images").join(format!("{file}.tmp"));
    fs::copy(&src, &tmp)?;
    fs::File::options().write(true).open(&tmp)?.sync_all()?;
    if hash(&tmp)? != md5 { return Err("copy failed verification".into()); }
    fs::rename(&tmp, &dst)?;
    // The other pictures, under the post's own ID and checked like the first.
    let mut names = vec![];
    for (n, (page, sum)) in extra.iter().enumerate() {
        let ext = page.extension().and_then(|e| e.to_str()).unwrap_or("jpg").to_lowercase();
        let name = format!("{}_p{}.{ext}", item.id, n + 1);
        let tmp = lib.join("images").join(format!("{name}.tmp"));
        fs::copy(page, &tmp)?;
        fs::File::options().write(true).open(&tmp)?.sync_all()?;
        if hash(&tmp)? != *sum { return Err("copy of a page failed verification".into()); }
        fs::rename(&tmp, lib.join("images").join(&name))?;
        names.push(name);
    }
    if !names.is_empty() { item.meta["pages"] = json!(names); }
    let mut absorbed = vec![];
    if !absorb.is_empty() {
        for other in load(db)?.iter().filter(|o| o.id != item.id && absorb.contains(&o.id)) {
            merge_user(&mut item.meta["user"], &other.meta["user"]);
            absorbed.push(other.id);
        }
    }
    save(lib, db, &item)?;
    // Only marked, so they can be taken back until the next start.
    if !absorbed.is_empty() { super::deleted::add(lib, &absorbed)?; }
    if let Some(o) = old {
        if o.s("file") != file { let _ = fs::remove_file(image_path(lib, &o)); }
        // Pages of the old record that the new one does not have.
        for page in o.pages() { if !names.iter().any(|n| n == page) { let _ = fs::remove_file(lib.join("images").join(page)); } }
    }
    thumb(lib, &item);
    for (page, _) in &extra { let _ = fs::remove_file(page); }
    fs::remove_file(src)?;
    fs::remove_file(json_path)?;
    Ok(true)
}

fn jsons(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "json")).collect()
}

/// Imports the inbox, or rebuilds the database from images/. Returns a report.
pub fn scan(inbox: &Path, lib: &Path, rebuild: bool) -> String {
    let run = || -> Res<String> {
        let mut db = open(lib)?;
        let (mut ok, mut bad) = (0, vec![]);
        if rebuild { db.execute_batch("DELETE FROM images; DELETE FROM artist_urls; DELETE FROM artists; DELETE FROM tags;")?; }
        super::outside::reset();
        let dir = if rebuild { lib.join("images") } else { inbox.to_path_buf() };
        for p in jsons(&dir) {
            let r = if rebuild {
                parse(&p).and_then(|i| { upsert(&mut db, &i)?; thumb(lib, &i); Ok(true) })
            } else { import_one(inbox, lib, &mut db, &p) };
            match r {
                Ok(true) => ok += 1,
                Ok(false) => {}
                Err(e) => bad.push(format!("{}: {e}", p.file_name().unwrap_or_default().to_string_lossy())),
            }
        }
        // Titles saved by chapter wait in their own folders, and have their own importer.
        #[cfg(addon_mangadex)]
        if !rebuild {
            let (taken, failed) = super::addons::mangadex::import(inbox, lib);
            ok += taken;
            bad.extend(failed);
        }
        // Make any thumbnails that are missing, including after an update.
        for i in load(&db)? {
            let second = i.pages().first().is_some_and(|p| lib.join("images").join(p).exists()) && !page_thumb_path(lib, i.id).exists();
            if second || !thumb_path(lib, i.id).exists() { thumb(lib, &i); }
        }
        let skipped = bad.len();
        bad.extend(super::outside::notes());
        Ok(format!("{ok} imported, {skipped} skipped\n{}", bad.join("\n")))
    };
    run().unwrap_or_else(|e| format!("Scan failed: {e}"))
}

pub fn delete(lib: &Path, db: &Connection, i: &Item) -> Res<()> {
    let mut files = vec![image_path(lib, i), lib.join("images").join(format!("{}.json", i.id))];
    files.extend(i.pages().into_iter().map(|p| lib.join("images").join(p)));
    trash::delete_all(files.iter().filter(|p| p.exists()))?;
    let _ = fs::remove_file(thumb_path(lib, i.id));
    let _ = fs::remove_file(page_thumb_path(lib, i.id));
    for e in ["blur.jpg", "small.jpg"] { let _ = fs::remove_file(thumb_path(lib, i.id).with_extension(e)); }
    db.execute("DELETE FROM images WHERE post_id=?", [i.id as i64])?;
    Ok(())
}

/// Where the userscript's "Sync library" expects the index: beside the inbox.
pub fn index_path(inbox: &Path) -> PathBuf { inbox.parent().unwrap_or(inbox).join("library-index.json") }

/// Tells the userscript what is really downloaded: post ID to stored metadata schema.
/// Any doubt about the list is an error, and the old index is left alone, because
/// the script unmarks every post that is missing from it.
/// `now` must be taken before this is called, so that later saves are not unmarked.
pub fn write_index(inbox: &Path, lib: &Path, now: &str) -> Res<()> {
    if !lib.join("library.db").is_file() { return Err("the library is not reachable".into()); }
    let dst = index_path(inbox);
    // Never makes the folder (Downloads\donmai-library): the userscript's first download does that.
    if !dst.parent().is_some_and(Path::is_dir) { return Ok(()); }
    let items = load(&open(lib)?)?;
    let mut present = std::collections::HashSet::new();
    for e in fs::read_dir(lib.join("images"))? { present.insert(e?.file_name()); }
    let mut posts = std::collections::BTreeMap::new();
    // Pictures that are not Danbooru posts are not for the site to know about.
    for i in items.iter().filter(|i| !is_local(i.id)) {
        if present.contains(std::ffi::OsStr::new(i.s("file"))) { posts.insert(i.id.to_string(), i.n("schema")); }
    }
    // Complete pairs still waiting in the inbox count as downloaded too.
    match fs::read_dir(inbox) {
        Ok(entries) => for e in entries {
            let p = e?.path();
            if !p.extension().is_some_and(|x| x == "json") { continue; }
            if let Ok(i) = parse(&p) {
                if !is_local(i.id) && find_image(inbox, &i).is_some() { posts.insert(i.id.to_string(), i.n("schema")); }
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let tmp = dst.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_vec(&json!({ "schema": 1, "type": "donmai-library-index", "generated_at": now, "posts": posts }))?)?;
    fs::File::options().write(true).open(&tmp)?.sync_all()?;
    fs::rename(tmp, dst)?;
    Ok(())
}
