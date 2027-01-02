//! Requests to MangaDex and what its answers mean (docs/api/mangadex_api_documentation.md). No UI.
//! Slow on purpose: 2 API requests a second, and fewer for page servers.
use crate::{browser, domains::{self, Site}, player};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{collections::VecDeque, sync::Mutex, time::{Duration, Instant, SystemTime, UNIX_EPOCH}};
use super::chapters::Chapter;

const AGENT_NAME: &str = concat!("donmai-library/", env!("CARGO_PKG_VERSION"));

/// Until when nothing is asked, and why.
static PAUSE: Mutex<Option<(Instant, &'static str)>> = Mutex::new(None);

pub fn busy() -> Option<String> {
    let (until, why) = (*PAUSE.lock().ok()?)?;
    let left = until.checked_duration_since(Instant::now())?;
    Some(format!("{why}. Try again in {} s", left.as_secs() + 1))
}

fn pause(secs: u64, why: &'static str) {
    if let Ok(mut p) = PAUSE.lock() { *p = Some((Instant::now() + Duration::from_secs(secs), why)); }
}

/// Waits for this kind of request's turn, keeping `gap` between two of them.
fn pace(last: &Mutex<Option<Instant>>, gap: Duration) {
    let Ok(mut last) = last.lock() else { return };
    if let Some(wait) = last.and_then(|t| (t + gap).checked_duration_since(Instant::now())) { std::thread::sleep(wait); }
    *last = Some(Instant::now());
}

fn agent() -> ureq::Agent {
    static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    // No redirects: a redirect here is the bot challenge.
    AGENT.get_or_init(|| ureq::AgentBuilder::new().timeout(Duration::from_secs(60)).redirects(0).user_agent(AGENT_NAME).build()).clone()
}

fn call(request: ureq::Request) -> Result<ureq::Response, String> {
    if let Some(m) = busy() { return Err(m); }
    match request.call() {
        Ok(r) if (300..400).contains(&r.status()) => { pause(600, "MangaDex refused the request"); Err("MangaDex refused the request".into()) }
        Ok(r) => Ok(r),
        Err(ureq::Error::Status(429, r)) => {
            let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
            let until = r.header("X-RateLimit-Retry-After").and_then(|v| v.parse::<u64>().ok());
            pause(until.map_or(60, |t| t.saturating_sub(now)).clamp(1, 3600), "MangaDex is limiting requests");
            Err(busy().unwrap_or_else(|| "MangaDex is limiting requests".into()))
        }
        Err(ureq::Error::Status(403, _)) => { pause(600, "MangaDex refused the request"); Err("MangaDex refused the request".into()) }
        Err(e) => Err(e.to_string()),
    }
}

pub fn site() -> String {
    let d = domains::get(Site::Mangadex);
    if d.is_empty() { d } else { format!("https://{d}") }
}

fn host(sub: &str) -> Result<String, String> {
    let d = domains::get(Site::Mangadex);
    if d.is_empty() { return Err(domains::NOT_FOUND.into()); }
    Ok(format!("https://{sub}.{d}"))
}

fn json(response: ureq::Response) -> Result<Value, String> {
    let text = response.into_string().map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|_| "MangaDex's answer was not understood".into())
}

pub fn get(path: &str, query: &[(&str, &str)]) -> Result<Value, String> {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let mut r = agent().get(&format!("{}/{path}", host("api")?));
    for (k, v) in query { r = r.query(k, v); }
    pace(&LAST, Duration::from_millis(500));
    json(call(r)?)
}

/// Whether a token is a signed-in session. It goes to the API host and nowhere else.
pub fn check_token(token: &str) -> Result<bool, String> {
    let r = agent().get(&format!("{}/auth/check", host("api")?)).set("Authorization", &format!("Bearer {token}"));
    Ok(json(call(r)?)?["isAuthenticated"].as_bool() == Some(true))
}

fn download(url: &str) -> Result<Vec<u8>, String> {
    let mut out = vec![];
    player::copy(call(agent().get(url))?, &mut out, browser::MAX_FILE + 1, &player::Progress::default())?;
    if out.len() as u64 > browser::MAX_FILE { return Err("The picture is too large".into()); }
    Ok(out)
}

/// A page or thumbnail, checked against the SHA-256 its name carries.
pub fn file(url: &str) -> Result<Vec<u8>, String> {
    let data = download(url)?;
    let name = url.rsplit('/').next().unwrap_or("");
    // Page names are `{page}-{sha256}.{ext}`; cover names are not.
    let sum = name.split_once('-').and_then(|(_, rest)| rest.split('.').next()).filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()));
    if let Some(sum) = sum {
        let got: String = Sha256::digest(&data).iter().map(|b| format!("{b:02x}")).collect();
        if !got.eq_ignore_ascii_case(sum) { return Err("The page failed verification".into()); }
    }
    Ok(data)
}

pub fn cover_url(manga: &str, file: &str, size: Option<u32>) -> Result<String, String> {
    let thumb = size.map_or_else(String::new, |s| format!(".{s}.jpg"));
    Ok(format!("{}/covers/{manga}/{file}{thumb}", host("uploads")?))
}

/// The page addresses of a chapter: (originals, data saver). Good for 15 minutes.
pub fn pages(chapter: &str) -> Result<(Vec<String>, Vec<String>), String> { page_list(chapter, 30) }

/// `pages` for tiles and cards, which leaves room for reading and saving.
pub fn pages_background(chapter: &str) -> Result<(Vec<String>, Vec<String>), String> { page_list(chapter, 20) }

/// Waits until fewer than `limit` page server requests were sent in the last minute. A burst goes at once.
fn page_turn(limit: usize) {
    static SENT: Mutex<VecDeque<Instant>> = Mutex::new(VecDeque::new());
    let minute = Duration::from_secs(60);
    loop {
        let wait = {
            let Ok(mut sent) = SENT.lock() else { return };
            while sent.front().is_some_and(|t| t.elapsed() >= minute) { sent.pop_front(); }
            if sent.len() < limit { sent.push_back(Instant::now()); return; }
            (sent[sent.len() - limit] + minute).saturating_duration_since(Instant::now())
        };
        std::thread::sleep(wait.min(Duration::from_millis(500)));
    }
}

fn page_list(chapter: &str, limit: usize) -> Result<(Vec<String>, Vec<String>), String> {
    page_turn(limit);
    let v = get(&format!("at-home/server/{chapter}"), &[])?;
    let (base, hash) = (v["baseUrl"].as_str(), v["chapter"]["hash"].as_str());
    let (Some(base), Some(hash)) = (base, hash) else { return Err("MangaDex named no page server".into()) };
    let list = |key: &str, folder: &str| v["chapter"][key].as_array().into_iter().flatten().filter_map(Value::as_str).map(|f| format!("{base}/{folder}/{hash}/{f}")).collect::<Vec<_>>();
    Ok((list("data", "data"), list("dataSaver", "data-saver")))
}

#[derive(Clone, Default)]
pub struct Title {
    pub id: String,
    pub name: String,
    pub authors: Vec<String>,
    pub description: String,
    /// (name, group, UUID)
    pub tags: Vec<(String, String, String)>,
    pub rating: String,
    pub language: String,
    pub status: String,
    pub year: Option<u64>,
    pub cover: String,
}

/// The first of `en`, a romanised form, and anything in a language map.
fn pick(map: &Value) -> Option<&str> {
    let o = map.as_object()?;
    o.get("en").or_else(|| o.iter().find(|(k, _)| k.ends_with("-ro")).map(|x| x.1)).or_else(|| o.values().next())?.as_str()
}

pub fn parse_title(v: &Value) -> Option<Title> {
    let a = &v["attributes"];
    let rels = || v["relationships"].as_array().into_iter().flatten();
    let mut authors: Vec<String> = vec![];
    for r in rels().filter(|r| r["type"] == "author" || r["type"] == "artist") {
        if let Some(n) = r["attributes"]["name"].as_str() { if !authors.iter().any(|x| x == n) { authors.push(n.to_string()); } }
    }
    Some(Title {
        id: v["id"].as_str()?.to_string(),
        name: pick(&a["title"]).or_else(|| a["altTitles"].as_array()?.iter().find_map(pick)).unwrap_or("Untitled").to_string(),
        authors,
        description: pick(&a["description"]).unwrap_or("").to_string(),
        tags: a["tags"].as_array().into_iter().flatten().filter_map(|t| Some((pick(&t["attributes"]["name"])?.to_string(), t["attributes"]["group"].as_str()?.to_string(), t["id"].as_str()?.to_string()))).collect(),
        rating: a["contentRating"].as_str().unwrap_or("pornographic").to_string(),
        language: a["originalLanguage"].as_str().unwrap_or("").to_string(),
        status: a["status"].as_str().unwrap_or("").to_string(),
        year: a["year"].as_u64(),
        cover: rels().find(|r| r["type"] == "cover_art").and_then(|r| r["attributes"]["fileName"].as_str()).unwrap_or("").to_string(),
    })
}

pub const INCLUDES: [(&str, &str); 3] = [("includes[]", "cover_art"), ("includes[]", "author"), ("includes[]", "artist")];
const CONTENT: [&str; 4] = ["safe", "suggestive", "erotica", "pornographic"];

/// `contentRating[]` for the app's rating limit. Always sent.
pub fn ratings(max: usize) -> Vec<(&'static str, &'static str)> { CONTENT.iter().take(max + 1).map(|r| ("contentRating[]", *r)).collect() }

pub fn title(id: &str) -> Result<Title, String> {
    let v = get(&format!("manga/{id}"), &INCLUDES)?;
    parse_title(&v["data"]).ok_or_else(|| "MangaDex has no such title".into())
}

/// Every chapter that can be read here, in all languages.
pub fn feed(id: &str) -> Result<Vec<Chapter>, String> {
    let mut out = vec![];
    let mut offset = 0usize;
    loop {
        let at = offset.to_string();
        let mut q = vec![("limit", "500"), ("offset", at.as_str()), ("includeExternalUrl", "0"), ("includeEmptyPages", "0"), ("includes[]", "scanlation_group")];
        q.extend(ratings(3));
        let v = get(&format!("manga/{id}/feed"), &q)?;
        let list = v["data"].as_array().ok_or("Unexpected chapter list")?;
        out.extend(list.iter().filter_map(|c| {
            let a = &c["attributes"];
            let pages = a["pages"].as_u64().filter(|&p| p > 0)? as u32;
            let text = |k: &str| a[k].as_str().filter(|s| !s.is_empty()).map(String::from);
            let group = c["relationships"].as_array().into_iter().flatten().find(|r| r["type"] == "scanlation_group").and_then(|r| r["attributes"]["name"].as_str());
            Some(Chapter { id: c["id"].as_str()?.into(), number: text("chapter"), volume: text("volume"), title: text("title").unwrap_or_default(),
                lang: a["translatedLanguage"].as_str()?.into(), group: group.unwrap_or("").into(), pages, published: text("publishAt").unwrap_or_default() })
        }));
        offset += 500;
        if list.is_empty() || offset as u64 >= v["total"].as_u64().unwrap_or(0) || offset >= 10_000 { break; }
    }
    Ok(out)
}
