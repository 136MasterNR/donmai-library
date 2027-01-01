//! MangaDex's public API, without a login. See `docs/api/mangadex_api_documentation.md`.
//! Requests name the app honestly: a browser User-Agent is sent to a bot challenge. Redirects are not followed.
use crate::{browser, player, ratelimit};
use crate::domains::{self, Site};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{sync::{Arc, Mutex}, time::{Duration, Instant}};

static LIMIT: ratelimit::Limit = ratelimit::Limit::new("MangaDex");

pub const RATINGS: [&str; 4] = ["safe", "suggestive", "erotica", "pornographic"];
pub const PAGE: u32 = 30;
const REFUSED: &str = "MangaDex refused the request. Try again later";

pub struct Manga {
    pub id: String, pub title: String, pub description: String, pub author: String, pub status: String,
    pub tags: Vec<String>, pub rating: usize, pub cover: String,
}

pub struct Chapter { pub id: String, pub label: String, pub group: String, pub pages: usize }

fn agent() -> ureq::Agent {
    static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    AGENT.get_or_init(|| ureq::AgentBuilder::new().timeout(Duration::from_secs(120)).redirects(0)
        .user_agent(concat!("donmai-library/", env!("CARGO_PKG_VERSION"))).build()).clone()
}

fn domain() -> Result<String, String> {
    let d = domains::get(Site::Mangadex);
    if d.is_empty() { Err(domains::NOT_FOUND.into()) } else { Ok(d) }
}

fn send(request: ureq::Request) -> Result<ureq::Response, String> {
    let response = LIMIT.run(|| request.call())?;
    // A redirect (to the bot challenge) arrives here as it is.
    if response.status() == 200 { Ok(response) } else { Err(REFUSED.into()) }
}

/// Keeps API requests under MangaDex's five a second.
fn pace() {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    if let Ok(mut last) = LAST.lock() {
        if let Some(t) = *last { std::thread::sleep(Duration::from_millis(250).saturating_sub(t.elapsed())); }
        *last = Some(Instant::now());
    }
}

fn get(path: &str, query: &[(&str, String)]) -> Result<Value, String> {
    let mut request = agent().get(&format!("https://api.{}/{path}", domain()?)).timeout(Duration::from_secs(30));
    for (k, v) in query { request = request.query(k, v); }
    pace();
    let text = send(request)?.into_string().map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|_| REFUSED.to_string())
}

fn entries(v: &Value) -> impl Iterator<Item = &Value> { v.as_array().into_iter().flatten() }

fn related<'a>(v: &'a Value, kind: &'a str) -> impl Iterator<Item = &'a Value> {
    entries(&v["relationships"]).filter(move |r| r["type"] == kind)
}

/// From a map of language to text: English, then romanised, then whatever there is.
fn text_of(v: &Value) -> Option<&str> {
    let map = v.as_object()?;
    map.get("en").or_else(|| map.iter().find(|(k, _)| k.ends_with("-ro")).map(|x| x.1)).or_else(|| map.values().next())?.as_str()
}

fn manga(v: &Value) -> Option<Manga> {
    let a = &v["attributes"];
    let title = a["title"]["en"].as_str()
        .or_else(|| entries(&a["altTitles"]).find_map(|t| t["en"].as_str()))
        .or_else(|| text_of(&a["title"]))
        .unwrap_or("Untitled");
    Some(Manga {
        id: v["id"].as_str()?.to_string(),
        title: title.to_string(),
        description: text_of(&a["description"]).unwrap_or_default().to_string(),
        author: related(v, "author").filter_map(|r| r["attributes"]["name"].as_str()).collect::<Vec<_>>().join(", "),
        status: a["status"].as_str().unwrap_or_default().to_string(),
        tags: entries(&a["tags"]).filter_map(|t| text_of(&t["attributes"]["name"]).map(String::from)).collect(),
        // An unknown rating counts as the strongest.
        rating: RATINGS.iter().position(|r| a["contentRating"] == *r).unwrap_or(3),
        cover: related(v, "cover_art").find_map(|r| r["attributes"]["fileName"].as_str()).unwrap_or_default().to_string(),
    })
}

/// One page of results and how many there are in all. No title lists the most followed.
pub fn search(title: &str, language: &str, max_rating: usize, offset: u32) -> Result<(u32, Vec<Manga>), String> {
    let order = if title.is_empty() { "order[followedCount]" } else { "order[relevance]" };
    let mut query = vec![
        ("limit", PAGE.to_string()), ("offset", offset.to_string()), (order, "desc".into()),
        ("hasAvailableChapters", "true".into()), ("availableTranslatedLanguage[]", language.into()),
        ("includes[]", "cover_art".into()), ("includes[]", "author".into()),
    ];
    // MangaDex is strict: an empty title is not sent.
    if !title.is_empty() { query.push(("title", title.into())); }
    query.extend(RATINGS.iter().take(max_rating + 1).map(|r| ("contentRating[]", r.to_string())));
    let answer = get("manga", &query)?;
    let total = answer["total"].as_u64().unwrap_or(0) as u32;
    Ok((total, entries(&answer["data"]).filter_map(manga).collect()))
}

/// The chapters MangaDex itself holds, in reading order. Links to other sites are left out.
pub fn chapters(manga: &str, language: &str) -> Result<Vec<Chapter>, String> {
    let (mut out, mut offset) = (vec![], 0u32);
    loop {
        let mut query = vec![
            ("limit", "500".to_string()), ("offset", offset.to_string()), ("translatedLanguage[]", language.into()),
            ("order[volume]", "asc".into()), ("order[chapter]", "asc".into()), ("includes[]", "scanlation_group".into()),
            ("includeExternalUrl", "0".into()), ("includeEmptyPages", "0".into()),
        ];
        query.extend(RATINGS.iter().map(|r| ("contentRating[]", r.to_string())));
        let answer = get(&format!("manga/{manga}/feed"), &query)?;
        out.extend(entries(&answer["data"]).filter_map(|c| {
            let a = &c["attributes"];
            let pages = a["pages"].as_u64().filter(|&n| n > 0)? as usize;
            let mut label = String::new();
            if let Some(v) = a["volume"].as_str().filter(|v| !v.is_empty()) { label = format!("Vol. {v} "); }
            match a["chapter"].as_str() { Some(n) => label += &format!("Ch. {n}"), None => label += "Oneshot" }
            if let Some(t) = a["title"].as_str().filter(|t| !t.is_empty()) { label += &format!(": {t}"); }
            let group = related(c, "scanlation_group").filter_map(|r| r["attributes"]["name"].as_str()).collect::<Vec<_>>().join(", ");
            Some(Chapter { id: c["id"].as_str()?.to_string(), label, group, pages })
        }));
        offset += 500;
        if u64::from(offset) >= answer["total"].as_u64().unwrap_or(0) || offset + 500 > 10_000 { return Ok(out); }
    }
}

fn download(url: &str) -> Result<(Vec<u8>, bool), String> {
    let response = send(agent().get(url))?;
    let cached = response.header("X-Cache").is_some_and(|v| v.starts_with("HIT"));
    let mut out = vec![];
    player::copy(response, &mut out, browser::MAX_FILE + 1, &player::Progress::default())?;
    if out.len() as u64 > browser::MAX_FILE { return Err("The file is too large".into()); }
    Ok((out, cached))
}

pub fn cover(manga: &str, file: &str) -> Result<Vec<u8>, String> {
    Ok(download(&format!("https://uploads.{}/covers/{manga}/{file}.256.jpg", domain()?))?.0)
}

/// A chapter's page server, good for 15 minutes.
pub struct Server { base: String, hash: String, files: Vec<String>, since: Instant }
pub type Cache = Arc<Mutex<Option<Server>>>;

/// The address and file name of page `n`, asking for a server if there is none or it is old.
fn address(chapter: &str, n: usize, cache: &Cache) -> Result<(String, String), String> {
    let mut cache = cache.lock().map_err(|e| e.to_string())?;
    if !cache.as_ref().is_some_and(|s| s.since.elapsed() < Duration::from_secs(14 * 60)) {
        let v = get(&format!("at-home/server/{chapter}"), &[])?;
        let (Some(base), Some(hash)) = (v["baseUrl"].as_str(), v["chapter"]["hash"].as_str()) else { return Err(REFUSED.into()) };
        let files = entries(&v["chapter"]["data"]).filter_map(|f| f.as_str().map(String::from)).collect();
        *cache = Some(Server { base: base.to_string(), hash: hash.to_string(), files, since: Instant::now() });
    }
    let server = cache.as_ref().ok_or(REFUSED)?;
    let file = server.files.get(n).ok_or("There is no such page")?;
    Ok((format!("{}/data/{}/{file}", server.base, server.hash), file.clone()))
}

/// Whether the file matches the SHA-256 in its name, where the name holds one.
fn verified(name: &str, data: &[u8]) -> bool {
    let want = name.rsplit_once('-').and_then(|x| x.1.split('.').next()).filter(|h| h.len() == 64);
    want.map_or(true, |want| format!("{:x}", Sha256::digest(data)) == want)
}

/// Tells MangaDex@Home how a page server did, as MangaDex asks. Nobody waits for it, and it may fail.
fn report(url: &str, success: bool, bytes: usize, cached: bool, started: Instant) {
    let Ok(domain) = domain() else { return };
    let host = url.split("://").nth(1).and_then(|x| x.split(['/', ':']).next()).unwrap_or_default();
    // MangaDex's own hosts are not reported.
    if host == domain || host.ends_with(&format!(".{domain}")) { return; }
    let mut labels = host.rsplit('.');
    let (Some(top), Some(name)) = (labels.next(), labels.next()) else { return };
    let to = format!("https://api.{name}.{top}/report");
    let body = json!({ "url": url, "success": success, "bytes": bytes, "cached": cached, "duration": started.elapsed().as_millis() as u64 }).to_string();
    std::thread::spawn(move || { let _ = agent().post(&to).timeout(Duration::from_secs(10)).set("Content-Type", "application/json").send_string(&body); });
}

/// Page `n` of a chapter in original quality. A failure is tried once more on a fresh server.
pub fn page(chapter: &str, n: usize, cache: &Cache) -> Result<Vec<u8>, String> {
    let mut second = false;
    loop {
        let (url, name) = address(chapter, n, cache)?;
        let started = Instant::now();
        let got = download(&url).and_then(|(data, cached)| if verified(&name, &data) { Ok((data, cached)) } else { Err("The page arrived damaged".into()) });
        match got {
            Ok((data, cached)) => { report(&url, true, data.len(), cached, started); return Ok(data); }
            Err(e) => {
                report(&url, false, 0, false, started);
                if second { return Err(e); }
                second = true;
                if let Ok(mut c) = cache.lock() { *c = None; }
            }
        }
    }
}
