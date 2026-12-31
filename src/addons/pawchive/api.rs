//! Pawchive's API v1. Every address comes from the configured domain, and cookies go only to that domain and
//! its subdomains, over HTTPS.
use crate::{browser, player, ratelimit};
use serde_json::Value;
use std::{collections::BTreeMap, io::BufReader, sync::{Arc, Mutex}, time::Duration};
use super::cookies;

pub const DEFAULT_DOMAIN: &str = "pawchive.pw";
/// Posts in one page of a list.
pub const PER_PAGE: u32 = 50;
static LIMIT: ratelimit::Limit = ratelimit::Limit::new("Pawchive");
/// The image and file servers cool down apart from the site, so that one does not hold up the other.
static FILES: ratelimit::Limit = ratelimit::Limit::new("Pawchive");
/// The least time between two requests to the site. A list asks for many posts and creators one by one.
const SPACING: Duration = Duration::from_millis(350);
/// The longest cool-down that is waited out; a longer one is reported.
const PATIENCE: Duration = Duration::from_secs(90);
const JSON: &str = "application/json";
/// AVIF is left out: the image server may pick it when offered, and the app cannot decode it.
const PICTURES: &str = "image/webp,image/png,image/jpeg,image/gif,*/*;q=0.5";

static DOMAIN: Mutex<String> = Mutex::new(String::new());
static CREATORS: Mutex<Option<Arc<Vec<Creator>>>> = Mutex::new(None);
/// For each creator looked at, by "service/id": whether they have the AI generated tag, and whether any of
/// their posts has a blocked tag.
static AI: Mutex<BTreeMap<String, (bool, bool)>> = Mutex::new(BTreeMap::new());

/// A typed domain or address as a bare host name; the default for an empty or unusable one.
pub fn clean_domain(text: &str) -> String {
    let text = text.trim().to_lowercase();
    let text = text.split_once("://").map_or(text.as_str(), |x| x.1);
    let host = text.split(['/', '?', '#']).next().unwrap_or("").trim_matches('.');
    let usable = host.contains('.') && host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
    if usable { host.to_string() } else { DEFAULT_DOMAIN.to_string() }
}

pub fn configure(domain: &str) {
    if let Ok(mut d) = DOMAIN.lock() { *d = clean_domain(domain); }
    if let Ok(mut c) = CREATORS.lock() { *c = None; }
    if let Ok(mut a) = AI.lock() { a.clear(); }
    super::hosts::forget();
}

pub fn forget() {
    if let Ok(mut d) = DOMAIN.lock() { d.clear(); }
    if let Ok(mut c) = CREATORS.lock() { *c = None; }
    if let Ok(mut a) = AI.lock() { a.clear(); }
    super::hosts::forget();
}

pub fn domain() -> String { DOMAIN.lock().map(|d| d.clone()).unwrap_or_default() }
pub fn site() -> String { format!("https://{}", domain()) }
pub fn busy() -> Option<String> { LIMIT.active() }

/// Whether an address is on the configured domain, so that it may be given the cookies.
fn ours(url: &str) -> bool {
    let domain = domain();
    let Some(rest) = url.strip_prefix("https://") else { return false };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    !domain.is_empty() && !host.contains('@') && (host == domain || host.ends_with(&format!(".{domain}")))
}

fn agent() -> ureq::Agent {
    static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    // Redirects are not followed by itself, so that the cookies never follow one elsewhere.
    AGENT.get_or_init(|| ureq::AgentBuilder::new().timeout(Duration::from_secs(120)).redirects(0).build()).clone()
}

/// Waits for this request's turn, so that requests from several threads do not arrive together.
fn take_turn() {
    static NEXT: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    let now = std::time::Instant::now();
    let turn = match NEXT.lock() {
        Ok(mut next) => {
            let turn = next.map_or(now, |n| n.max(now));
            *next = Some(turn + SPACING);
            turn
        }
        Err(_) => now,
    };
    std::thread::sleep(turn.saturating_duration_since(now));
}

/// Makes a request, and when the answer is "too many requests", waits as told and asks again. Twice at most.
fn patiently(limit: &ratelimit::Limit, spaced: bool, request: impl Fn() -> Result<ureq::Response, ureq::Error>) -> Result<ureq::Response, String> {
    let mut tries = 0;
    loop {
        if let Some(left) = limit.left().filter(|&left| left <= PATIENCE) { std::thread::sleep(left); }
        if spaced { take_turn(); }
        let answer = limit.run(&request);
        tries += 1;
        if tries > 2 || answer.is_ok() || !limit.left().is_some_and(|left| left <= PATIENCE) { return answer; }
    }
}

fn send(method: &str, url: &str, accept: &str, query: &[(&str, String)]) -> Result<ureq::Response, String> {
    send_with(agent(), method, url, accept, query)
}

fn send_with(agent: ureq::Agent, method: &str, url: &str, accept: &str, query: &[(&str, String)]) -> Result<ureq::Response, String> {
    if domain().is_empty() { return Err("The Pawchive add-on is off".into()); }
    let login = cookies::login(&domain());
    let mut r = agent.request(method, url).set("User-Agent", &login.agent).set("Accept", accept);
    for (k, v) in query { r = r.query(k, v); }
    if ours(url) {
        if let Some(c) = &login.cookie { r = r.set("Cookie", c); }
        r = r.set("Referer", &format!("{}/", site()));
    }
    patiently(&LIMIT, true, || r.clone().call())
}

fn get(path: &str, query: &[(&str, String)]) -> Result<Value, String> {
    let response = send("GET", &format!("{}/api/v1/{path}", site()), JSON, query)?;
    if response.status() != 200 { return Err(format!("Pawchive answered {}", response.status())); }
    serde_json::from_reader(BufReader::new(response.into_reader())).map_err(|e| e.to_string())
}

fn list(v: Value) -> Result<Vec<Value>, String> {
    match v { Value::Array(a) => Ok(a), _ => Err("Unexpected answer from Pawchive".into()) }
}

fn offset(page: u32) -> String { (page.saturating_sub(1) * PER_PAGE).to_string() }

/// A post Pawchive has not archived yet says `has_full: false`, but may still name a server for its files, as if
/// they were there. Each is marked as a preview, the way other entries already are.
fn mark_previews(post: &mut Value) {
    if post["has_full"].as_bool() != Some(false) { return; }
    let Some(post) = post.as_object_mut() else { return };
    for (key, value) in post.iter_mut() {
        let files = match key.as_str() {
            "file" => std::slice::from_mut(value),
            "attachments" => value.as_array_mut().map_or(&mut [][..], Vec::as_mut_slice),
            _ => continue,
        };
        for file in files {
            if let Some(file) = file.as_object_mut().filter(|f| f.contains_key("path")) { file.insert("preview_only".into(), true.into()); }
        }
    }
}

fn post_list(v: Value) -> Result<Vec<Value>, String> {
    let mut posts = list(v)?;
    posts.iter_mut().for_each(mark_previews);
    Ok(posts)
}

/// Recent posts of every creator, searched when there are words.
pub fn posts(words: &str, page: u32) -> Result<Vec<Value>, String> {
    let mut query = vec![("o", offset(page))];
    if !words.is_empty() { query.push(("q", words.to_string())); }
    post_list(get("posts", &query)?)
}

/// One creator's posts. Tags take the place of words, as on the site.
pub fn creator_posts(service: &str, id: &str, words: &str, tags: &[String], page: u32) -> Result<Vec<Value>, String> {
    let mut query = vec![("o", offset(page))];
    // `query` adds a repeated key each time, which is how several tags are asked for.
    for t in tags { query.push(("tag", t.clone())); }
    if tags.is_empty() && !words.is_empty() { query.push(("q", words.to_string())); }
    post_list(get(&format!("{service}/user/{id}"), &query)?)
}

/// Text of a page as it reads, for the few characters that are written as codes.
fn plain_text(html: &str) -> String {
    [("&#39;", "'"), ("&#34;", "\""), ("&quot;", "\""), ("&lt;", "<"), ("&gt;", ">"), ("&amp;", "&")]
        .iter().fold(html.trim().to_string(), |text, (code, character)| text.replace(code, character))
}

/// The post cards of a page of the website: each post's address, title and favorite count.
fn cards(html: &str) -> Vec<Value> {
    html.split("<article").skip(1).filter_map(|block| {
        let block = block.split("</article>").next()?;
        let attr = |name: &str| block.split_once(&format!("{name}=\""))?.1.split('"').next().filter(|v| safe(v));
        let favorites = block.rsplit_once(" favorite").and_then(|(before, _)| {
            before.rsplit(|c: char| !c.is_ascii_digit() && c != ',').next()?.replace(',', "").parse::<u64>().ok()
        });
        let title = block.split_once("post-card__header\">").and_then(|(_, rest)| rest.split_once("</header>")).map_or_else(String::new, |(t, _)| plain_text(t));
        Some(serde_json::json!({ "title": title, "service": attr("data-service")?, "user": attr("data-user")?, "id": attr("data-id")?, "favorites": favorites }))
    }).collect()
}

/// The `date` of an address, if it has a plain one.
fn date_in(address: &str) -> Option<String> {
    address.split_once('?')?.1.split('&').find_map(|p| p.strip_prefix("date="))
        .filter(|d| !d.is_empty() && d.chars().all(|c| c.is_ascii_digit() || c == '-')).map(String::from)
}

/// The website's popular posts, most favorited first. The API has no such list, so the page is read.
/// The page ignores search words. A date it redirects to is left in `date`, for the pages after.
pub fn popular(period: &str, date: &mut Option<String>, page: u32) -> Result<Vec<Value>, String> {
    let mut query = vec![("period", period.to_string()), ("o", offset(page))];
    let latest = date.is_none();
    if let Some(d) = date { query.push(("date", d.clone())); }
    let url = format!("{}/posts/popular", site());
    let mut response = send("GET", &url, "text/html", &query)?;
    // A week or month without a date is redirected to an address with one, which loses the offset. So its
    // date is taken, and the whole question is asked again.
    if date.is_none() && (300..400).contains(&response.status()) {
        if let Some(d) = response.header("Location").and_then(date_in) {
            query.push(("date", d.clone()));
            *date = Some(d);
            response = send("GET", &url, "text/html", &query)?;
        }
    }
    if response.status() != 200 { return Err(format!("Pawchive answered {}", response.status())); }
    let found = cards(&response.into_string().map_err(|e| e.to_string())?);
    // There are always popular posts of late, so none means the page was not understood.
    if found.is_empty() && page == 1 && latest {
        return Err("No posts could be read from the popular page. The site may have changed".into());
    }
    Ok(found)
}

/// Whether these can go into an address as they are.
pub fn safe(part: &str) -> bool { !part.is_empty() && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') }

pub fn post(service: &str, creator: &str, id: &str) -> Result<Value, String> {
    if ![service, creator, id].iter().all(|p| safe(p)) { return Err("Not a Pawchive post".into()); }
    let mut v = get(&format!("{service}/user/{creator}/post/{id}"), &[])?;
    // Some servers of this kind wrap the post.
    if v["post"].is_object() { v = v["post"].take(); }
    mark_previews(&mut v);
    Ok(v)
}

/// The services whose post IDs are numbers.
const NUMBERED: [&str; 5] = ["patreon", "fanbox", "fantia", "gumroad", "subscribestar"];

/// The service, creator and post for a post ID alone, asking each service in turn. This is the lookup of
/// Pawchive's predecessor, Kemono; it is not in Pawchive's documentation.
pub fn find_post(id: u64) -> Result<[String; 3], String> {
    for service in NUMBERED {
        match get(&format!("{service}/post/{id}"), &[]) {
            Ok(v) => if let Some(creator) = ["artist_id", "creator_id", "user"].iter().find_map(|k| v[*k].as_str()).filter(|c| safe(c)) {
                return Ok([service.to_string(), creator.to_string(), id.to_string()]);
            },
            Err(e) if e.contains("status code 404") => {}
            Err(e) => return Err(e),
        }
    }
    Err(format!("No post #{id} could be found by its number alone. Paste its link instead"))
}

pub fn profile(service: &str, creator: &str) -> Result<Value, String> { get(&format!("{service}/user/{creator}/profile"), &[]) }

/// The same creator's accounts on other services.
pub fn links(service: &str, creator: &str) -> Result<Vec<Value>, String> { list(get(&format!("{service}/user/{creator}/links"), &[])?) }

/// The creator's tags, most used first.
pub fn creator_tags(service: &str, creator: &str) -> Result<Vec<(String, u64)>, String> {
    Ok(list(get(&format!("{service}/user/{creator}/tags"), &[])?)?.iter()
        .filter_map(|t| Some((t["tag"].as_str()?.to_string(), t["post_count"].as_u64().unwrap_or(0)))).collect())
}

#[derive(Clone)]
pub struct Creator { pub service: String, pub id: String, pub name: String, pub favorited: u64,
    /// When their posts last changed: seconds since 1970 or an ISO time, as the site gives it.
    pub updated: Value }

/// Every creator of the site. The list is large, so it is asked for once and kept.
pub fn creators() -> Result<Arc<Vec<Creator>>, String> {
    let mut kept = CREATORS.lock().map_err(|e| e.to_string())?;
    if let Some(c) = &*kept { return Ok(c.clone()); }
    let found: Vec<Creator> = list(get("creators", &[])?)?.iter().filter_map(|c| Some(Creator {
        service: c["service"].as_str()?.to_string(), id: c["id"].as_str()?.to_string(),
        name: c["name"].as_str()?.to_string(), favorited: c["favorited"].as_u64().or_else(|| c["kemono_favorited"].as_u64()).unwrap_or(0),
        updated: c["updated"].clone(),
    })).collect();
    let found = Arc::new(found);
    *kept = Some(found.clone());
    Ok(found)
}

const LOGIN_NEEDED: &str = "Favorites need a login: log in to Pawchive in your browser (Settings, Pawchive)";

/// Posts with any of these tags never appear. Compared as letters and digits only, lower case.
const BLOCKED_TAGS: [&str; 10] = ["aigenerated", "aiassisted", "ai", "aivideos", "aiart", "ai生成", "aiillustration", "aiイラスト", "aigirl", "aiphotos"];

fn squash(tag: &str) -> String { tag.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect() }

pub fn blocked_tag(tag: &str) -> bool { BLOCKED_TAGS.contains(&squash(tag).as_str()) }

/// Whether a creator has the "AI generated" tag, which hides all their posts, and whether any of their posts
/// has a blocked tag. Asked once per creator. A failed lookup is an error and is not remembered.
pub fn creator_ai(service: &str, creator: &str) -> Result<(bool, bool), String> {
    if !safe(service) || !safe(creator) { return Err("That is not a creator's address".into()); }
    let key = format!("{service}/{creator}");
    if let Some(&known) = AI.lock().map_err(|e| e.to_string())?.get(&key) { return Ok(known); }
    let found = match creator_tags(service, creator) {
        Ok(tags) => (tags.iter().any(|t| squash(&t.0) == "aigenerated"), tags.iter().any(|t| blocked_tag(&t.0))),
        // No tag list at all.
        Err(e) if e.contains("status code 404") => (false, false),
        Err(e) => return Err(e),
    };
    AI.lock().map_err(|e| e.to_string())?.insert(key, found);
    Ok(found)
}

pub fn creator_is_ai(service: &str, creator: &str) -> Result<bool, String> { Ok(creator_ai(service, creator)?.0) }

pub fn set_favorite(service: &str, creator: &str, id: &str, on: bool) -> Result<(), String> {
    if ![service, creator, id].iter().all(|p| safe(p)) { return Err("Not a Pawchive post".into()); }
    let url = format!("{}/api/v1/favorites/post/{service}/{creator}/{id}", site());
    let response = send(if on { "POST" } else { "DELETE" }, &url, JSON, &[]).map_err(|e| if e.contains("status code 401") { LOGIN_NEEDED.into() } else { e })?;
    if !(200..300).contains(&response.status()) { return Err(LOGIN_NEEDED.into()); }
    Ok(())
}

/// The thumbnail of a picture. It is named by the file's hash, without the extra digit of the full file's folder.
pub fn thumbnail_url(path: &str) -> Option<String> {
    let name = path.rsplit('/').next()?;
    if name.len() < 4 || !name.is_ascii() || name.contains(['?', '#', '%']) { return None; }
    Some(format!("https://img.{}/thumbnail/data/{}/{}/{name}", domain(), &name[..2], &name[2..4]))
}

/// The full file of an entry that names its server.
pub fn file_url(file: &Value) -> Option<String> {
    if file["preview_only"].as_bool() == Some(true) { return None; }
    let (server, path) = (file["server"].as_str()?.trim_end_matches('/'), file["path"].as_str()?);
    (server.starts_with("https://") && path.starts_with('/') && !path.contains(['?', '#'])).then(|| format!("{server}/data{path}"))
}

/// A file asked for plainly, as the app's own self: no cookies, no referrer and no browser's name. Files are
/// public, and the file servers may refuse a request that claims to be a browser it does not look like.
fn plain(url: &str) -> Result<ureq::Response, String> {
    static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    let agent = AGENT.get_or_init(|| ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(30)).timeout_read(Duration::from_secs(120)).user_agent("donmai-library/0.1").build());
    patiently(&FILES, false, || agent.get(url).set("Accept", PICTURES).call())
}

/// The same file asked for with the browser's cookies, for when a check in front of the server wants them.
fn as_browser(url: &str) -> Result<ureq::Response, String> {
    // Only a stalled connection times out: a large zip takes longer than the usual limit for a whole request.
    static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    let agent = AGENT.get_or_init(|| ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(30)).timeout_read(Duration::from_secs(120)).redirects(0).build()).clone();
    let response = send_with(agent, "GET", url, PICTURES, &[])?;
    if !(300..400).contains(&response.status()) { return Ok(response); }
    let next = response.header("Location").filter(|l| l.starts_with("https://")).ok_or("The file has moved to an unusable address")?.to_string();
    // Followed without cookies.
    plain(&next)
}

/// Bytes `from..to` of a file, and the whole file's size. Fails if the server sends the whole file instead.
pub fn range(url: &str, from: u64, to: u64) -> Result<(Vec<u8>, u64), String> {
    if domain().is_empty() { return Err("The Pawchive add-on is off".into()); }
    static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    let agent = AGENT.get_or_init(|| ureq::AgentBuilder::new().timeout(Duration::from_secs(30)).user_agent("donmai-library/0.1").build());
    let wanted = format!("bytes={from}-{}", to.saturating_sub(1));
    let response = patiently(&FILES, false, || agent.get(url).set("Range", &wanted).call())?;
    if response.status() != 206 { return Err("The server does not send parts of files".into()); }
    let total = response.header("Content-Range").and_then(|r| r.rsplit('/').next()?.parse().ok()).ok_or("The server did not give the file's size")?;
    let mut out = vec![];
    std::io::Read::read_to_end(&mut std::io::Read::take(response.into_reader(), to - from), &mut out).map_err(|e| e.to_string())?;
    Ok((out, total))
}

/// Whether the server gives the file, told by its answer alone: the body is not downloaded.
pub fn reachable(url: &str) -> bool {
    !domain().is_empty() && plain(url).is_ok_and(|r| r.status() == 200 && !r.content_type().starts_with("text/"))
}

pub fn fetch(url: &str, progress: &player::Progress) -> Result<Vec<u8>, String> {
    let mut out = vec![];
    fetch_to(url, &mut out, browser::MAX_FILE, progress)?;
    Ok(out)
}

/// Downloads a file of at most `limit` bytes into `to`.
pub fn fetch_to(url: &str, to: &mut impl std::io::Write, limit: u64, progress: &player::Progress) -> Result<(), String> {
    if domain().is_empty() { return Err("The Pawchive add-on is off".into()); }
    let refused = |answer: &Result<ureq::Response, String>| matches!(answer, Err(e) if e.contains("status code 403") || e.contains("status code 503"));
    let mut answer = plain(url);
    // A refusal is often passing, so it is asked again both ways, a little later each time.
    for (wait, browser_like) in [(300, true), (1500, false), (3000, true)] {
        if !refused(&answer) || progress.cancelled() { break; }
        std::thread::sleep(Duration::from_millis(wait));
        answer = if browser_like { as_browser(url) } else { plain(url) };
    }
    let response = answer?;
    if response.status() != 200 { return Err(format!("Pawchive answered {}", response.status())); }
    if player::copy(response, to, limit + 1, progress)? > limit { return Err("The file is too large".into()); }
    Ok(())
}
