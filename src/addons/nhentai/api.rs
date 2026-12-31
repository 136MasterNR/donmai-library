//! The nhentai gallery server's API v2. Only its public routes are used, so no account or login is needed.
use crate::{browser, player, ratelimit};
use serde_json::{json, Value};
use std::{sync::Mutex, time::Duration};

pub const DEFAULT_URL: &str = "https://nhentai.net";
const MAX_GALLERY: u64 = 1_500_000_000;
static LIMIT: ratelimit::Limit = ratelimit::Limit::new("The nhentai");

#[derive(Default, Clone)]
struct Config { url: String, images: Vec<String>, thumbs: Vec<String> }

static CONFIG: Mutex<Option<Config>> = Mutex::new(None);

pub fn configure(url: &str) {
    let url = url.trim().trim_end_matches('/').trim_end_matches("/api/v2");
    let url = if url.is_empty() { DEFAULT_URL } else { url };
    if let Ok(mut c) = CONFIG.lock() { *c = Some(Config { url: url.into(), ..Default::default() }); }
}

/// Drops the settings, when the add-on is switched off.
pub fn forget() {
    if let Ok(mut c) = CONFIG.lock() { *c = None; }
}

fn config() -> Config { CONFIG.lock().ok().and_then(|c| c.clone()).unwrap_or_default() }

pub fn site() -> String { config().url }
pub fn busy() -> Option<String> { LIMIT.active() }

/// A path or address the server gave, as a full address on the server.
pub fn full(address: &str) -> String {
    if address.starts_with("http") { address.into() } else { format!("{}/{}", site(), address.trim_start_matches('/')) }
}

fn agent() -> ureq::Agent {
    static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    AGENT.get_or_init(|| ureq::AgentBuilder::new().timeout(Duration::from_secs(120)).user_agent("donmai-library/0.1").build()).clone()
}

fn request(method: &str, path: &str, query: &[(&str, &str)], body: Option<Value>) -> Result<Value, String> {
    let c = config();
    if c.url.is_empty() { return Err("The nhentai add-on is off".into()); }
    let mut r = agent().request(method, &format!("{}/api/v2/{path}", c.url)).timeout(Duration::from_secs(30));
    for (k, v) in query { r = r.query(k, v); }
    let mut status = 0;
    let answer = LIMIT.run(|| {
        let answer = match &body { Some(b) => r.set("Content-Type", "application/json").send_string(&b.to_string()), None => r.call() };
        if let Err(ureq::Error::Status(code, _)) = &answer { status = *code; }
        answer
    });
    let response = answer.map_err(|e| if status == 403 { format!("The nhentai refused the request; it may be checking for browsers. Try again later. {e}") } else { e })?;
    let text = response.into_string().map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

/// The entries of a list answer, however it is wrapped.
fn list(v: &Value) -> Result<&Vec<Value>, String> {
    v.as_array().or_else(|| ["result", "results", "items", "galleries", "tags"].iter().find_map(|k| v[*k].as_array()))
        .ok_or_else(|| "Unexpected answer from the nhentai".to_string())
}

/// The ID of a gallery, or of its entry in a list.
pub fn id_of(g: &Value) -> Option<u64> { g["id"].as_u64().or_else(|| g["id"].as_str()?.parse().ok()) }

/// The entries of a list of galleries, as the server gave them: enough to draw a tile without asking for each.
fn cards(v: &Value) -> Result<Vec<Value>, String> { Ok(list(v)?.clone()) }

pub fn search(query: &str, sort: &str, page: u32) -> Result<Vec<Value>, String> {
    cards(&request("GET", "search", &[("query", query), ("sort", sort), ("page", &page.to_string())], None)?)
}

pub fn related(id: u64) -> Result<Vec<Value>, String> { cards(&request("GET", &format!("galleries/{id}/related"), &[], None)?) }

pub fn gallery(id: u64) -> Result<Value, String> { request("GET", &format!("galleries/{id}"), &[], None) }

/// Tag suggestions: (type, name, uses).
pub fn suggest(word: &str) -> Result<Vec<(String, String, u64)>, String> {
    let found = request("POST", "tags/search", &[], Some(json!({ "query": word, "limit": 10 })))?;
    Ok(list(&found)?.iter().filter_map(|t| Some((t["type"].as_str()?.to_string(), t["name"].as_str()?.to_string(), t["count"].as_u64().unwrap_or(0))))
        .collect())
}

/// A file from the image or thumbnail hosts the server names.
pub fn file(path: &str, thumb: bool) -> Result<Vec<u8>, String> {
    // Tiles load side by side: one of them asks for the hosts, the others wait for it.
    static HOSTS: Mutex<()> = Mutex::new(());
    let asking = HOSTS.lock().map_err(|e| e.to_string())?;
    let mut c = config();
    if c.images.is_empty() || c.thumbs.is_empty() {
        let cdn = request("GET", "cdn", &[], None)?;
        let hosts = |k: &str| cdn[k].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect();
        (c.images, c.thumbs) = (hosts("image_servers"), hosts("thumb_servers"));
        if let Ok(mut now) = CONFIG.lock() { *now = Some(c.clone()); }
    }
    drop(asking);
    let host = if thumb { c.thumbs.first() } else { c.images.first() }.ok_or("The nhentai named no image server")?;
    let url = format!("{}/{}", full(host).trim_end_matches('/'), path.trim_start_matches('/'));
    let response = LIMIT.run(|| agent().get(&url).call())?;
    let mut out = vec![];
    player::copy(response, &mut out, browser::MAX_FILE + 1, &player::Progress::default())?;
    Ok(out)
}

/// A picture of a gallery, asked for up to three times, waiting out a "too many requests" answer in between.
fn page_file(path: &str, progress: &player::Progress) -> Result<Vec<u8>, String> {
    let mut tries = 0;
    loop {
        while LIMIT.active().is_some() && !progress.cancelled() { std::thread::sleep(Duration::from_millis(500)); }
        if progress.cancelled() { return Err("Cancelled".into()); }
        match file(path, false) {
            Ok(data) => return Ok(data),
            Err(e) => {
                tries += 1;
                if tries >= 3 { return Err(e); }
                std::thread::sleep(Duration::from_secs(2));
            }
        }
    }
}

/// The pictures at `paths`, in order, with their extensions, fetched one at a time from the image server (the
/// server's zip of a gallery needs an account). `before` and `total` place them in the gallery, for the progress
/// and the size limit: `before` is the pictures already fetched.
pub fn download(paths: &[&str], before: &[(Vec<u8>, String)], total: usize, progress: &player::Progress) -> Result<Vec<(Vec<u8>, String)>, String> {
    let mut size: u64 = before.iter().map(|p| p.0.len() as u64).sum();
    let mut pages = vec![];
    for (n, path) in paths.iter().enumerate() {
        progress.set((before.len() + n) as u64, total as u64);
        let number = before.len() + n + 1;
        let ext = path.rsplit_once('.').map(|x| x.1.to_lowercase()).filter(|e| matches!(e.as_str(), "jpg" | "jpeg" | "png" | "gif" | "webp"))
            .ok_or_else(|| format!("Page {number} is not a picture"))?;
        let data = page_file(path, progress).map_err(|e| format!("Page {number}: {e}"))?;
        if data.len() as u64 > browser::MAX_FILE { return Err(format!("Page {number} is too large")); }
        size += data.len() as u64;
        if size > MAX_GALLERY { return Err("The gallery is too large".into()); }
        pages.push((data, ext));
    }
    progress.set((before.len() + pages.len()) as u64, total as u64);
    Ok(pages)
}
