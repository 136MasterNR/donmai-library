//! The Pixiv backend. Takes the Pixiv login from Firefox's cookies or a session copied from Chrome, talks to Pixiv's
//! web API (endpoints as in Pixiv-API: search-web and illust-web) and finds the
//! Danbooru post that belongs to a Pixiv ID.
use serde_json::Value;
use crate::domains::{self, Site};
use std::{io::Read, path::{Path, PathBuf}, time::{Duration, SystemTime, UNIX_EPOCH}};

pub const LOGIN_HINT: &str = "No Pixiv login was found. Log in to Pixiv in Firefox, or paste your Chrome session in Settings.";
/// The choices of where the login comes from; the setting is a position in this list.
pub const BROWSERS: [&str; 3] = ["Auto", "Firefox", "Chrome"];
/// The site at the typed domain.
fn site() -> Result<String, String> {
    let domain = domains::get(Site::Pixiv);
    if domain.is_empty() { Err(domains::NOT_FOUND.into()) } else { Ok(format!("https://www.{domain}")) }
}
const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:128.0) Gecko/20100101 Firefox/128.0";

/// Shared by the site and its image host.
pub static LIMIT: crate::ratelimit::Limit = crate::ratelimit::Limit::new("Pixiv");

/// One agent for everything, so connections to Pixiv are kept and reused.
fn client() -> ureq::Agent {
    static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    AGENT.get_or_init(|| ureq::AgentBuilder::new().timeout(Duration::from_secs(120)).max_idle_connections_per_host(16).user_agent(USER_AGENT).build()).clone()
}

/// Tag suggestions for a typed word: (tag, translation, uses). The answer has no usual envelope.
pub fn suggest(word: &str) -> Result<Vec<(String, String, u64)>, String> {
    let origin = site()?;
    let request = client().get(&format!("{origin}/rpc/cps.php")).query("keyword", word)
        .timeout(Duration::from_secs(10)).set("Referer", &format!("{origin}/"));
    let answer: Value = serde_json::from_reader(LIMIT.run(|| request.call())?.into_reader()).map_err(|e| e.to_string())?;
    Ok(answer["candidates"].as_array().ok_or("Unexpected answer from Pixiv")?.iter().filter_map(|c| Some((
        c["tag_name"].as_str()?.to_string(),
        c["tag_translation"].as_str().unwrap_or("").to_string(),
        c["access_count"].as_str().and_then(|n| n.parse().ok()).unwrap_or(0),
    ))).collect())
}

// ---- Firefox cookies ----

/// The Cookie header last read from Firefox, with that Firefox's User-Agent.
static FIREFOX: std::sync::Mutex<Option<(String, String)>> = std::sync::Mutex::new(None);

/// The User-Agent to go with a login: Cloudflare's cookie only counts with the browser that got it.
fn user_agent(cookie: &str) -> String {
    if let Some((agent, pasted)) = CHROME.lock().ok().map(|c| c.clone()) {
        if pasted == cookie { return if agent.is_empty() { CHROME_AGENT.to_string() } else { agent }; }
    }
    FIREFOX.lock().ok().and_then(|f| f.as_ref().filter(|f| f.0 == cookie).map(|f| f.1.clone())).unwrap_or_else(|| USER_AGENT.to_string())
}

/// The User-Agent of the Firefox that last used a profile, from its compatibility.ini.
fn firefox_agent(profile: &Path) -> Option<String> {
    let ini = std::fs::read_to_string(profile.join("compatibility.ini")).ok()?;
    let major: u32 = ini.lines().find_map(|l| l.strip_prefix("LastVersion="))?.split('.').next()?.parse().ok()?;
    let system = if cfg!(windows) { "Windows NT 10.0; Win64; x64" } else if cfg!(target_os = "macos") { "Macintosh; Intel Mac OS X 10.15" } else { "X11; Linux x86_64" };
    Some(format!("Mozilla/5.0 ({system}; rv:{major}.0) Gecko/20100101 Firefox/{major}.0"))
}

/// Where Firefox keeps its profiles on Windows, Linux (also Snap) and macOS.
fn profile_roots() -> Vec<PathBuf> {
    let mut roots = vec![];
    if let Some(c) = dirs::config_dir() { roots.push(c.join("Mozilla").join("Firefox").join("Profiles")); }
    if let Some(h) = dirs::home_dir() {
        roots.push(h.join(".mozilla").join("firefox"));
        roots.push(h.join("snap").join("firefox").join("common").join(".mozilla").join("firefox"));
        roots.push(h.join("Library").join("Application Support").join("Firefox").join("Profiles"));
    }
    roots
}

/// The Cookie header for Pixiv from one profile's cookie file, if it holds a login.
fn read_profile(db: &Path, domain: &str) -> Option<String> {
    // Firefox keeps the file open and its newest writes in the -wal file, so copies of both are read.
    let tmp = std::env::temp_dir().join(format!("donmai-firefox-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).ok()?;
    let copy = tmp.join("cookies.sqlite");
    let result = (|| {
        std::fs::copy(db, &copy).ok()?;
        let wal = db.with_file_name("cookies.sqlite-wal");
        if wal.exists() { let _ = std::fs::copy(&wal, tmp.join("cookies.sqlite-wal")); }
        let conn = rusqlite::Connection::open(&copy).ok()?;
        let mut q = conn.prepare("SELECT name, value, expiry FROM moz_cookies WHERE host = ?1 OR host LIKE '%.' || ?1").ok()?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs() as i64;
        let rows = q.query_map([domain], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2).unwrap_or(0)))).ok()?;
        let mut parts = vec![];
        let mut logged_in = false;
        for (name, value, expiry) in rows.flatten() {
            // Some Firefox versions store milliseconds.
            let expiry = if expiry > 100_000_000_000 { expiry / 1000 } else { expiry };
            if expiry != 0 && expiry <= now { continue; }
            if value.chars().any(|c| c.is_control()) || name.is_empty() { continue; }
            // A real session looks like "<user id>_<token>".
            if name == "PHPSESSID" && is_session(&value) { logged_in = true; }
            parts.push(format!("{name}={value}"));
        }
        logged_in.then(|| parts.join("; "))
    })();
    let _ = std::fs::remove_dir_all(&tmp);
    result
}

/// A real session looks like "<user id>_<token>".
fn is_session(value: &str) -> bool {
    value.split_once('_').is_some_and(|(id, token)| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())
        && !token.is_empty() && token.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// The Cookie header for what was copied out of Chrome: the whole Cookie header of a Pixiv request
/// (best, as Pixiv then sees the same visitor as in Chrome), or just the PHPSESSID, with or without its
/// name. Chrome on Windows encrypts its cookies so that only Chrome can read them, so they are pasted.
pub fn pasted_session(text: &str) -> Option<String> {
    let text = text.trim();
    let text = text.strip_prefix("Cookie:").or_else(|| text.strip_prefix("cookie:")).unwrap_or(text).trim();
    let bare = text.trim_start_matches("PHPSESSID=").trim_end_matches(';');
    if is_session(bare) { return Some(format!("PHPSESSID={bare}")); }
    if !text.bytes().all(|b| b == b' ' || b.is_ascii_graphic()) { return None; }
    let parts: Vec<&str> = text.split(';').map(str::trim).filter(|p| p.contains('=')).collect();
    parts.iter().any(|p| p.strip_prefix("PHPSESSID=").is_some_and(is_session)).then(|| parts.join("; "))
}

/// Chrome's User-Agent for a pasted login, when none is pasted with it.
const CHROME_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/146.0.0.0 Safari/537.36";
/// The User-Agent pasted in Settings, and the Cookie header last made from a pasted login.
static CHROME: std::sync::Mutex<(String, String)> = std::sync::Mutex::new((String::new(), String::new()));

pub fn set_chrome_agent(agent: &str) {
    if let Ok(mut c) = CHROME.lock() { c.0 = agent.trim().chars().filter(|c| c.is_ascii_graphic() || *c == ' ').collect(); }
}

fn chrome_session(text: &str) -> Option<String> {
    let cookie = pasted_session(text)?;
    if let Ok(mut c) = CHROME.lock() { c.1 = cookie.clone(); }
    Some(cookie)
}

/// The Cookie header for the chosen browser (a position in `BROWSERS`). Auto takes Firefox's login,
/// and the Chrome session when Firefox has none.
pub fn session(browser: usize, chrome: &str) -> Result<String, String> {
    site()?;
    match browser {
        1 => firefox_session().map_err(|_| "No Pixiv login was found in Firefox. Log in to Pixiv there, then check again.".into()),
        2 => chrome_session(chrome).ok_or_else(|| "No Chrome session is saved. Paste it in Settings, Pixiv login.".into()),
        _ => firefox_session().or_else(|e| chrome_session(chrome).ok_or(e)),
    }
}

/// The Cookie header from Firefox's most recently used profile that is logged in to Pixiv.
fn firefox_session() -> Result<String, String> {
    let domain = domains::get(Site::Pixiv);
    if domain.is_empty() { return Err(domains::NOT_FOUND.into()); }
    let mut best: Option<(SystemTime, String, PathBuf)> = None;
    for root in profile_roots() {
        for entry in std::fs::read_dir(&root).into_iter().flatten().flatten() {
            let db = entry.path().join("cookies.sqlite");
            let Ok(modified) = std::fs::metadata(&db).and_then(|m| m.modified()) else { continue };
            let Some(cookie) = read_profile(&db, &domain) else { continue };
            if best.as_ref().map_or(true, |b| modified > b.0) { best = Some((modified, cookie, entry.path())); }
        }
    }
    let (_, cookie, profile) = best.ok_or_else(|| LOGIN_HINT.to_string())?;
    if let (Some(agent), Ok(mut f)) = (firefox_agent(&profile), FIREFOX.lock()) { *f = Some((cookie.clone(), agent)); }
    Ok(cookie)
}

/// Suggestions for the longest end of the typed words that has any, with how many words that is.
/// Pixiv matches phrases written with spaces, and also the English translations of its tags.
pub fn suggest_phrase(words: &[String]) -> Result<(usize, Vec<(String, String, u64)>), String> {
    for k in (1..=words.len()).rev() {
        let phrase = words[words.len() - k..].join(" ");
        let mut hits = suggest(&phrase)?;
        // Several words are an English series name more often than a tag Pixiv's suggestions can find.
        if k > 1 {
            if let Some((jp, uses)) = japanese_named(&phrase) {
                hits.retain(|h| h.0 != jp);
                hits.insert(0, (jp, phrase.clone(), uses));
            }
        }
        if !hits.is_empty() { return Ok((k, hits)); }
    }
    Ok((0, vec![]))
}

/// Letters and digits only, lower case, for comparing a typed phrase with a translation.
fn squash(s: &str) -> String { s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect() }

/// The Japanese names Danbooru's wiki lists for a tag (following an alias once).
fn danbooru_names(title: &str) -> Result<Vec<String>, String> {
    let wiki = |t: &str| -> Result<Vec<String>, String> {
        let found = crate::browser::api("wiki_pages.json", &[("search[title]", t), ("limit", "1")])?;
        Ok(found.as_array().and_then(|a| a.first()).map(|w| w["other_names"].as_array().into_iter().flatten().filter_map(|n| n.as_str()).map(String::from).collect()).unwrap_or_default())
    };
    let names = wiki(title)?;
    if !names.is_empty() { return Ok(names); }
    let alias = crate::browser::api("tag_aliases.json", &[("search[antecedent_name]", title), ("search[status]", "active"), ("limit", "1")])?;
    match alias.as_array().and_then(|a| a.first()).and_then(|a| a["consequent_name"].as_str()) {
        Some(t) => wiki(t),
        None => Ok(vec![]),
    }
}

/// The Pixiv tag for a series or character typed in English, by way of Danbooru's Japanese names
/// (Pixiv's own suggestions do not look at English translations: "spice and wolf" finds nothing there).
/// Names that are Pixiv tags win, the most used first; else the first Japanese name. With its uses.
fn danbooru_japanese(phrase: &str) -> Result<Option<(String, u64)>, String> {
    let title = phrase.split_whitespace().collect::<Vec<_>>().join("_").to_lowercase();
    let names: Vec<String> = danbooru_names(&title)?.into_iter().filter(|n| !n.is_ascii()).collect();
    let mut best: Option<(String, u64)> = None;
    for name in &names {
        let Some(uses) = suggest(name).ok().and_then(|h| h.into_iter().find(|h| &h.0 == name).map(|h| h.2)) else { continue };
        if best.as_ref().map_or(true, |b| uses > b.1) { best = Some((name.clone(), uses)); }
    }
    Ok(best.or_else(|| names.into_iter().next().map(|n| (n, 0))))
}

/// The English name of a tag written in another language, from the Danbooru wiki page that lists it among
/// its other names. Remembered between runs, including "there is none".
pub fn english_name(tag: &str) -> Result<Option<String>, String> {
    if let Some(kept) = crate::tagcache::get("pix:en", tag) { return Ok(kept.as_str().map(String::from)); }
    let found = crate::browser::api("wiki_pages.json", &[("search[other_names_match]", tag), ("search[order]", "post_count"), ("limit", "1")])?;
    let name = found.as_array().and_then(|a| a.first()).and_then(|w| w["title"].as_str()).map(|t| t.replace('_', " "));
    crate::tagcache::put("pix:en", tag, serde_json::json!(name));
    Ok(name)
}

/// The Japanese tag whose English translation is this phrase, when Pixiv or Danbooru has one.
pub fn japanese_tag(phrase: &str) -> Option<String> { japanese_named(phrase).map(|h| h.0) }

/// `japanese_tag` with the tag's uses.
fn japanese_named(phrase: &str) -> Option<(String, u64)> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, Option<(String, u64)>>>> = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let key = squash(phrase);
    if key.is_empty() { return None; }
    if let Some(known) = cache.lock().ok()?.get(&key) { return known.clone(); }
    if let Some(kept) = crate::tagcache::get("pix:jp", &key).and_then(|v| serde_json::from_value::<Option<(String, u64)>>(v).ok()) {
        // Remembered from an earlier run.
        cache.lock().ok()?.insert(key, kept.clone());
        return kept;
    }
    // A failed lookup is not remembered, so the next search asks again.
    let hits = suggest(phrase).ok()?;
    let found = match hits.into_iter().filter(|h| !h.0.is_ascii() && squash(&h.1) == key).max_by_key(|h| h.2).map(|h| (h.0, h.2)) {
        Some(f) => Some(f),
        None => danbooru_japanese(phrase).ok()?,
    };
    crate::tagcache::put("pix:jp", &key, serde_json::json!(found));
    cache.lock().ok()?.insert(key, found.clone());
    found
}

/// The typed words with each English tag searched together with its Japanese equivalent:
/// "holo" becomes "(holo OR ホロ)", and "spice and wolf" becomes its Japanese tag.
/// Excluded words ("-holo") exclude both.
pub fn bilingual(typed: &str) -> String {
    // Someone who writes OR or brackets is building the search by hand.
    if typed.contains(['(', ')']) || typed.split_whitespace().any(|w| w == "OR") { return typed.to_string(); }
    let words: Vec<&str> = typed.split_whitespace().collect();
    let (mut out, mut i) = (vec![], 0);
    'next: while i < words.len() {
        let op = if words[i].starts_with('-') { "-" } else { "" };
        for len in (1..=4.min(words.len() - i)).rev() {
            let bare: Vec<&str> = words[i..i + len].iter().enumerate().map(|(k, w)| if k == 0 { &w[op.len()..] } else { *w }).collect();
            // Only plain English words are looked up.
            if !bare.iter().all(|w| w.is_ascii() && w.chars().any(|c| c.is_ascii_alphabetic()) && !w.contains([':', '-', '*'])) { continue; }
            let phrase = bare.join(" ");
            let Some(jp) = japanese_tag(&phrase) else { continue };
            out.push(match (op, len) {
                ("", 1) => format!("({phrase} OR {jp})"),
                ("", _) => jp,
                (_, 1) => format!("-{phrase} -{jp}"),
                _ => format!("-{jp}"),
            });
            i += len;
            continue 'next;
        }
        out.push(words[i].to_string());
        i += 1;
    }
    out.join(" ")
}

// ---- The site ----

fn encode(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// A GET on the web API; the answer's "body".
fn web(path: &str, query: &[(&str, &str)], cookie: &str) -> Result<Value, String> {
    let origin = site()?;
    let mut request = client().get(&format!("{origin}{path}")).timeout(Duration::from_secs(20))
        .set("Cookie", cookie).set("User-Agent", &user_agent(cookie)).set("Referer", &format!("{origin}/")).set("Accept", "application/json");
    for (k, v) in query { request = request.query(k, v); }
    let answer: Value = serde_json::from_reader(LIMIT.run(|| request.call())?.into_reader()).map_err(|e| e.to_string())?;
    if answer["error"].as_bool() == Some(true) {
        return Err(answer["message"].as_str().filter(|m| !m.is_empty()).unwrap_or("Pixiv refused the request").to_string());
    }
    Ok(answer["body"].clone())
}

/// The token that writes need, read from the home page's embedded data.
static TOKEN: std::sync::Mutex<Option<(String, String)>> = std::sync::Mutex::new(None);

fn csrf_token(id: u64, cookie: &str) -> Result<String, String> {
    let origin = site()?;
    if let Some((owner, token)) = TOKEN.lock().ok().and_then(|t| t.clone()) {
        if owner == cookie { return Ok(token); }
    }
    // Pixiv's bot protection can refuse one page and allow another, so both are tried, asked for as a browser would.
    let fetch = |path: &str| -> Result<String, String> {
        let request = client().get(&format!("{origin}{path}")).timeout(Duration::from_secs(20)).set("Cookie", cookie)
            .set("User-Agent", &user_agent(cookie))
            .set("Accept", "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8").set("Accept-Language", "en-US,en;q=0.5")
            .set("Sec-Fetch-Dest", "document").set("Sec-Fetch-Mode", "navigate").set("Sec-Fetch-Site", "none").set("Upgrade-Insecure-Requests", "1");
        let html = LIMIT.run(|| request.call())?.into_string().map_err(|e| e.to_string())?;
        find_token(&html).ok_or_else(|| "Pixiv's page gave no token".to_string())
    };
    let token = fetch("/en/").or_else(|_| fetch(&format!("/en/artworks/{id}")))
        .map_err(|e| format!("{e}. You can paste the token in Settings, Pixiv login"))?;
    if let Ok(mut t) = TOKEN.lock() { *t = Some((cookie.to_string(), token.clone())); }
    Ok(token)
}

/// The 32 character token after a `token` key, whether or not the JSON around it is escaped.
fn find_token(html: &str) -> Option<String> {
    html.match_indices("token").find_map(|(at, key)| {
        let rest = &html[at + key.len()..];
        let value = rest.trim_start_matches(['\\', '"', ':']);
        let token: String = value.chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
        (rest.len() > value.len() && token.len() == 32).then_some(token)
    })
}

/// A write to the web API, with the token it needs; the answer's "body". `id` is an artwork to read the token from.
fn post(path: &str, id: u64, kind: &str, body: &str, cookie: &str, pasted: &str) -> Result<Value, String> {
    let origin = site()?;
    // A token pasted in Settings is used as it is.
    let token = match pasted.trim() { "" => csrf_token(id, cookie)?, t => t.to_string() };
    let request = client().post(&format!("{origin}{path}")).timeout(Duration::from_secs(20))
        .set("Cookie", cookie).set("User-Agent", &user_agent(cookie)).set("x-csrf-token", &token).set("Origin", &origin)
        .set("Referer", &format!("{origin}/artworks/{id}")).set("Accept", "application/json").set("Content-Type", kind);
    // A refused token is asked for again next time.
    let forget = |e: String| { if let Ok(mut t) = TOKEN.lock() { *t = None; } e };
    let answer: Value = serde_json::from_reader(LIMIT.run(|| request.send_string(body)).map_err(forget)?.into_reader()).map_err(|e| e.to_string())?;
    if answer["error"].as_bool() == Some(true) {
        return Err(forget(answer["message"].as_str().filter(|m| !m.is_empty()).unwrap_or("Pixiv refused the request").to_string()));
    }
    Ok(answer["body"].clone())
}

/// Hearts (bookmarks) an artwork publicly, as in Pixiv-API's bookmark-web. Returns the bookmark's ID,
/// which removing it needs; empty when Pixiv gives none.
pub fn heart(id: u64, cookie: &str, pasted: &str) -> Result<String, String> {
    let body = serde_json::json!({ "illust_id": id.to_string(), "restrict": 0, "comment": "", "tags": [] }).to_string();
    let answer = post("/ajax/illusts/bookmarks/add", id, "application/json; charset=utf-8", &body, cookie, pasted)?;
    Ok(answer["last_bookmark_id"].as_str().unwrap_or("").to_string())
}

/// Removes a Heart, by its bookmark ID.
pub fn unheart(id: u64, bookmark: &str, cookie: &str, pasted: &str) -> Result<(), String> {
    let body = format!("bookmark_id={}", encode(bookmark));
    post("/ajax/illusts/bookmarks/delete", id, "application/x-www-form-urlencoded; charset=utf-8", &body, cookie, pasted).map(|_| ())
}

/// How many people bookmarked an artwork. The search results do not say, and the "users入り" tags are
/// missing from many works, so this is the only reliable count.
pub fn bookmark_count(id: u64, cookie: &str) -> Result<u64, String> {
    let body = web(&format!("/ajax/illust/{id}"), &[("lang", "en")], cookie)?;
    body["bookmarkCount"].as_u64().ok_or_else(|| "Pixiv gave no bookmark count".into())
}

/// Pixiv's own English translations of an artwork's tags, as (tag, English). The search results have none.
pub fn tag_translations(id: u64, cookie: &str) -> Result<Vec<(String, String)>, String> {
    let body = web(&format!("/ajax/illust/{id}"), &[("lang", "en")], cookie)?;
    Ok(body["tags"]["tags"].as_array().into_iter().flatten()
        .filter_map(|t| Some((t["tag"].as_str()?.to_string(), t["translation"]["en"].as_str().filter(|e| !e.is_empty())?.to_string())))
        .collect())
}

/// One page of artwork search results; AI-generated works are left out.
pub fn search(words: &str, page: u32, order: &str, safe_only: bool, cookie: &str) -> Result<Vec<Value>, String> {
    let page = page.to_string();
    let body = web(&format!("/ajax/search/artworks/{}", encode(words)), &[
        ("word", words), ("order", order), ("mode", if safe_only { "safe" } else { "all" }),
        ("s_mode", "s_tag"), ("type", "all"), ("ai_type", "1"), ("p", &page), ("lang", "en"),
    ], cookie)?;
    let items = body["illustManga"]["data"].as_array().ok_or("Unexpected answer from Pixiv")?;
    // Entries without a numeric ID (ads and the like) are not artworks.
    Ok(items.iter().filter(|p| p["id"].as_str().is_some_and(|id| id.parse::<u64>().is_ok())).cloned().collect())
}

/// What the Recommended tab has in place of search words.
pub const FEED: &str = "recommended";

/// A batch of the site's discovery recommendations. There are no page numbers: each call gives new ones.
pub fn discovery(safe_only: bool, cookie: &str) -> Result<Vec<Value>, String> {
    let body = web("/ajax/discovery/artworks", &[("mode", if safe_only { "safe" } else { "all" }), ("limit", "60"), ("lang", "en")], cookie)?;
    let items = body["thumbnails"]["illust"].as_array().ok_or("Unexpected answer from Pixiv")?;
    Ok(items.iter().filter(|p| p["id"].as_str().is_some_and(|id| id.parse::<u64>().is_ok())).cloned().collect())
}

/// The search word for works related to one artwork: `similar:123`.
pub fn similar_word(id: u64) -> String { format!("similar:{id}") }

/// The artwork of a `similar:` search.
pub fn parse_similar(typed: &str) -> Option<u64> { typed.split_whitespace().find_map(|w| w.strip_prefix("similar:")?.parse().ok()) }

/// How many related works are asked for by ID at a time.
const SIMILAR_PAGE: usize = 18;

/// One page of the works Pixiv shows as related to an artwork, as in Pixiv-API's illust-web `recommend`.
/// The first answer also lists the IDs the later pages are asked by. An empty page means there are no more.
pub fn similar(id: u64, page: u32, cookie: &str) -> Result<Vec<Value>, String> {
    static NEXT: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<u64, Vec<u64>>>> = std::sync::OnceLock::new();
    let cache = NEXT.get_or_init(Default::default);
    let kept = cache.lock().ok().and_then(|c| c.get(&id).cloned());
    let works = |v: &Value| -> Vec<Value> {
        // A list, or a map keyed by ID. Ads and the like have no numeric ID.
        let all: Vec<&Value> = match v { Value::Array(a) => a.iter().collect(), Value::Object(o) => o.values().collect(), _ => vec![] };
        all.into_iter().filter(|p| p["id"].as_str().is_some_and(|id| id.parse::<u64>().is_ok())).cloned().collect()
    };
    let next = match kept {
        Some(next) if page > 1 => next,
        _ => {
            let body = web(&format!("/ajax/illust/{id}/recommend/init"), &[("limit", "48"), ("lang", "en")], cookie)?;
            let next: Vec<u64> = body["nextIds"].as_array().into_iter().flatten().filter_map(|n| n.as_u64().or_else(|| n.as_str()?.parse().ok())).collect();
            if let Ok(mut c) = cache.lock() { c.insert(id, next.clone()); }
            if page <= 1 { return Ok(works(&body["illusts"])); }
            next
        }
    };
    let ids: Vec<String> = next.iter().skip((page as usize - 2) * SIMILAR_PAGE).take(SIMILAR_PAGE).map(u64::to_string).collect();
    if ids.is_empty() { return Ok(vec![]); }
    let mut query: Vec<(&str, &str)> = ids.iter().map(|i| ("illust_ids[]", i.as_str())).collect();
    query.push(("lang", "en"));
    let body = web("/ajax/illust/recommend/illusts", &query, cookie)?;
    Ok(works(if body["illusts"].is_null() { &body } else { &body["illusts"] }))
}

/// The larger preview of a search thumbnail, whatever kind of thumbnail it is (custom, square or master):
/// every one of them names the same file under /img/, and that file has a 480x960 master version.
/// None when the address has a shape this does not know.
pub fn preview_url(thumb: &str) -> Option<String> {
    let (host, tail) = master_parts(thumb)?;
    Some(format!("https://{host}/c/480x960/img-master/img/{tail}"))
}

/// A very small (240x480) preview of another picture of a multi-picture artwork, counted from 0. Its files
/// differ from the first only in the `_p0` of their name. None for an address without that.
pub fn preview_page(thumb: &str, page: usize) -> Option<String> {
    let (host, tail) = master_parts(thumb)?;
    let url = format!("https://{host}/c/240x480/img-master/img/{tail}");
    url.contains("_p0_").then(|| url.replacen("_p0_", &format!("_p{page}_"), 1))
}

/// The 1200 pixel master of a search thumbnail: the largest picture Pixiv shows on its pages.
pub fn master_url(thumb: &str) -> Option<String> {
    let (host, tail) = master_parts(thumb)?;
    Some(format!("https://{host}/img-master/img/{tail}"))
}

/// The image host and the master file's path under /img/, for any kind of search thumbnail.
fn master_parts(thumb: &str) -> Option<(&str, String)> {
    let (host, rest) = thumb.split_once("://")?.1.split_once('/')?;
    let tail = &rest[rest.find("/img/")? + "/img/".len()..];
    let tail = ["_custom1200", "_square1200", "_master1200"].iter().fold(tail.to_string(), |t, k| t.replace(k, "_master1200"));
    // Masters are always JPEG.
    let tail = tail.rsplit_once('.').map_or(tail.clone(), |(name, _)| format!("{name}.jpg"));
    Some((host, tail))
}

/// An image from Pixiv's image host, which wants the site as referrer.
pub fn image(url: &str, limit: u64) -> Result<Vec<u8>, String> {
    let origin = site()?;
    let mut bytes = vec![];
    LIMIT.run(|| client().get(url).set("Referer", &format!("{origin}/")).call())?
        .into_reader().take(limit).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    Ok(bytes)
}

/// `image` for something large enough to show how far it has got.
pub fn download(url: &str, limit: u64, progress: &crate::player::Progress) -> Result<Vec<u8>, String> {
    let origin = site()?;
    let response = LIMIT.run(|| client().get(url).set("Referer", &format!("{origin}/")).call())?;
    let mut bytes = vec![];
    crate::player::copy(response, &mut bytes, limit, progress)?;
    Ok(bytes)
}

/// The original file of an artwork's first page.
pub fn original_url(id: u64, cookie: &str) -> Result<String, String> { page_url(id, 0, cookie) }

/// The original file of one page of an artwork, counted from 0.
pub fn page_url(id: u64, page: usize, cookie: &str) -> Result<String, String> {
    let pages = web(&format!("/ajax/illust/{id}/pages"), &[("lang", "en")], cookie)?;
    pages[page]["urls"]["original"].as_str().map(String::from).ok_or_else(|| "Pixiv gave no original file".into())
}

/// One picture of an artwork: its original file and size.
pub struct Page { pub url: String, pub small: String, pub width: u64, pub height: u64 }

/// Every picture of an artwork, in order.
pub fn pages(id: u64, cookie: &str) -> Result<Vec<Page>, String> {
    let body = web(&format!("/ajax/illust/{id}/pages"), &[("lang", "en")], cookie)?;
    let pages: Option<Vec<Page>> = body.as_array().ok_or("Pixiv gave no pages")?.iter().map(|p| Some(Page {
        url: p["urls"]["original"].as_str()?.to_string(), small: p["urls"]["small"].as_str().unwrap_or("").to_string(), width: p["width"].as_u64()?, height: p["height"].as_u64()?,
    })).collect();
    pages.filter(|p| !p.is_empty()).ok_or_else(|| "Pixiv's page list was incomplete".into())
}

/// An ugoira: the address of its zip of frames (the large one if given, unless `small`), and each frame's
/// file name and delay in milliseconds, as in Pixiv-API's illust-web `ugoira_meta`.
pub fn ugoira(id: u64, small: bool, cookie: &str) -> Result<(String, Vec<(String, u64)>), String> {
    let body = web(&format!("/ajax/illust/{id}/ugoira_meta"), &[("lang", "en")], cookie)?;
    let (first, second) = if small { ("src", "originalSrc") } else { ("originalSrc", "src") };
    let url = body[first].as_str().or(body[second].as_str()).ok_or("Pixiv gave no ugoira file")?;
    let frames = body["frames"].as_array().ok_or("Pixiv gave no ugoira frames")?.iter()
        .filter_map(|f| Some((f["file"].as_str()?.to_string(), f["delay"].as_u64()?))).collect();
    Ok((url.to_string(), frames))
}

// ---- Artists ----

/// An artist as typed after `artist:` (or `user:`): a Pixiv user ID, a profile link or a name.
#[derive(Clone, Debug, PartialEq)]
pub enum Artist { Id(u64), Name(String) }

/// The artist for the text after `artist:`. Underscores stand for spaces in a name.
fn artist_ref(v: &str) -> Artist {
    if !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()) {
        if let Ok(n) = v.parse() { return Artist::Id(n); }
    }
    // Profile links: .../users/123, .../en/users/123 and the old member.php?id=123.
    for marker in ["/users/", "member.php?id="] {
        if let Some((_, tail)) = v.split_once(marker) {
            let digits: String = tail.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(n) = digits.parse() { return Artist::Id(n); }
        }
    }
    Artist::Name(v.replace('_', " "))
}

/// A search word that names an artist, such as `artist:123456` or `user:name`.
pub fn is_artist_word(word: &str) -> bool {
    let w = word.to_lowercase();
    w.starts_with("artist:") || w.starts_with("user:")
}

/// The artist a search is for and the other words typed with it (a tag to look for among their works),
/// when the search has an `artist:` word. Only the first one counts.
pub fn parse_artist(typed: &str) -> Option<(Artist, String)> {
    let (mut found, mut rest) = (None, vec![]);
    for w in typed.split_whitespace() {
        let value = if found.is_none() && is_artist_word(w) { w.split_once(':').map(|x| x.1).filter(|v| !v.is_empty()) } else { None };
        match value {
            Some(v) => found = Some(artist_ref(v)),
            None => rest.push(w),
        }
    }
    found.map(|a| (a, rest.join(" ")))
}

/// Pasted text made ready to search: a link to an artist's page becomes `artist:<user ID>`, so copying the
/// address of a profile is enough. Everything else stays as typed.
pub fn normalize_paste(text: &str) -> String {
    text.split_whitespace().map(|w| match artist_ref(w) {
        Artist::Id(n) if domains::name_of(w) == "pixiv" => format!("artist:{n}"),
        _ => w.to_string(),
    }).collect::<Vec<_>>().join(" ")
}

/// An artist's name by their user ID.
pub fn artist_name(id: u64, cookie: &str) -> Result<String, String> {
    let body = web(&format!("/ajax/user/{id}"), &[("lang", "en")], cookie)?;
    body["name"].as_str().map(String::from).ok_or_else(|| "Pixiv gave no artist name".into())
}

/// The user ID of an artwork's artist.
pub fn user_of_work(id: u64, cookie: &str) -> Option<String> {
    web(&format!("/ajax/illust/{id}"), &[("lang", "en")], cookie).ok()?["userId"].as_str().map(String::from)
}

/// One artwork by its ID, from its own details, put in the shape the search gives.
pub fn work(id: u64, cookie: &str) -> Result<Vec<Value>, String> {
    let mut work = web(&format!("/ajax/illust/{id}"), &[("lang", "en")], cookie)?;
    let id = id.to_string();
    // A list's small thumbnail, else one of the details' own sizes.
    let thumb = [&work["userIllusts"][id.as_str()]["url"], &work["urls"]["thumb"], &work["urls"]["small"], &work["urls"]["regular"]]
        .into_iter().find_map(|u| u.as_str()).map(String::from).ok_or("Pixiv gave no picture for this artwork. Check the login")?;
    let tags: Vec<Value> = work["tags"]["tags"].as_array().into_iter().flatten().filter_map(|t| t["tag"].as_str()).map(Value::from).collect();
    let title = work["illustTitle"].clone();
    let fields = work.as_object_mut().ok_or("Unexpected answer from Pixiv")?;
    fields.insert("id".into(), id.into());
    fields.insert("url".into(), thumb.into());
    fields.insert("tags".into(), tags.into());
    if !fields.contains_key("title") { fields.insert("title".into(), title); }
    Ok(vec![work])
}

/// The sites whose addresses are taken from a profile's free text. Its link fields are taken whole.
const BIO_SITES: [&str; 13] = ["fanbox", "patreon", "fantia", "subscribestar", "boosty", "gumroad",
    "dlsite", "booth", "skeb", "ko-fi", "twitter", "x", "linktr"];

/// The web addresses written in a text. Each ends at the first character that cannot be part of one.
fn addresses(text: &str) -> Vec<&str> {
    text.match_indices("http").filter_map(|(at, _)| {
        let rest = &text[at..];
        if !rest.starts_with("https://") && !rest.starts_with("http://") { return None; }
        let end = rest.find(|c: char| !c.is_ascii_graphic() || "\"'<>()[]{}|".contains(c)).unwrap_or(rest.len());
        Some(rest[..end].trim_end_matches(['.', ',', ';', '!']))
    }).collect()
}

/// A Pixiv user's account: the profile, its website and social links, the links in its text, and its Fanbox.
/// Each part that cannot be read is left out; the warning says that the profile itself could not be.
pub fn account(user: &str, cookie: &str) -> (crate::artist_links::Account, Option<String>) {
    use crate::artist_links::{link, merge, Account};
    if user.is_empty() || !user.bytes().all(|b| b.is_ascii_digit()) { return (Account::default(), None); }
    let home = site().map(|s| format!("{s}/users/{user}")).unwrap_or_default();
    let mut links: Vec<Value> = (!home.is_empty()).then(|| link(&home)).into_iter().collect();
    let mut warning = None;
    match web(&format!("/ajax/user/{user}"), &[("full", "1"), ("lang", "en")], cookie) {
        Ok(body) => {
            let mut found: Vec<&str> = body["webpage"].as_str().into_iter().collect();
            // An object keyed by site name, or an empty list when there are none.
            found.extend(body["social"].as_object().into_iter().flatten().filter_map(|(_, v)| v["url"].as_str()));
            found.extend(addresses(body["comment"].as_str().unwrap_or("")).into_iter().filter(|u| BIO_SITES.iter().any(|s| {
                let k = crate::artist_links::key(u);
                let host = k.split(['/', '?']).next().unwrap_or("");
                let name = domains::split(host).1;
                // Pixiv's own address counts only when it leads to Fanbox.
                name == *s || (*s == "fanbox" && name == "pixiv" && k[host.len()..].starts_with("/fanbox"))
            })));
            merge(&mut links, &found.iter().map(|u| link(u)).collect::<Vec<_>>());
        }
        Err(e) => warning = Some(format!("the links on the Pixiv profile could not be read: {e}")),
    }
    // The profile's front page shows its Fanbox, which the profile fields do not name.
    if let Ok(top) = web(&format!("/ajax/user/{user}/profile/top"), &[("lang", "en")], cookie) {
        let fanbox: Vec<_> = top["pickup"].as_array().into_iter().flatten().filter(|p| p["type"] == "fanbox")
            .filter_map(|p| p["contentUrl"].as_str()).map(|u| link(u.split('?').next().unwrap_or(u))).collect();
        merge(&mut links, &fanbox);
    }
    (Account { home, links }, warning)
}

/// The Pixiv user an address is of. Only Pixiv's own user addresses count.
fn pixiv_user(url: &str) -> Option<u64> {
    // Also turns member.php?id= into users/, and drops "www." and "en/".
    let page = crate::artist_links::key(url);
    let (host, rest) = page.split_once('/')?;
    if domains::split(host).1 != "pixiv" { return None; }
    ["users/", "fanbox/creator/", "member_illust.php?id="].iter()
        .find_map(|start| rest.strip_prefix(start)?.split(['/', '?', '&']).next()?.parse().ok())
}

/// A name as compared with Danbooru's, which writes spaces as underscores.
fn plain(name: &str) -> String { name.trim().to_lowercase().replace('_', " ") }

/// Whether a Pixiv name is this name. Pixiv names often carry news after an "@".
fn same_name(shown: &str, wanted: &str) -> bool {
    let wanted = squash(wanted);
    !wanted.is_empty() && (squash(shown) == wanted || squash(shown.split(['@', '＠']).next().unwrap_or("")) == wanted)
}

fn danbooru_artists(key: &str, value: &str) -> Result<Vec<Value>, String> {
    // The addresses come only when asked for.
    let found = crate::browser::api("artists.json", &[(key, value), ("search[is_deleted]", "false"),
        ("only", "name,other_names,urls[url,is_active]"), ("limit", "20")])?;
    found.as_array().cloned().ok_or_else(|| "Unexpected answer from Danbooru's artist list".into())
}

/// The Pixiv users a Danbooru artist lists, the ones still in use first.
fn listed_users(artist: &Value) -> Vec<u64> {
    let mut found: Vec<(bool, u64)> = artist["urls"].as_array().into_iter().flatten()
        .filter_map(|u| Some((u["is_active"].as_bool() == Some(false), pixiv_user(u["url"].as_str()?)?))).collect();
    found.sort_by_key(|u| u.0);
    let mut users = vec![];
    for (_, id) in found { if !users.contains(&id) { users.push(id); } }
    users
}

/// The Danbooru artists for a name: the one with that tag, else those with it among their other names.
fn danbooru_matches(name: &str) -> Result<Vec<Value>, String> {
    let tag = name.trim().to_lowercase().replace(' ', "_");
    let wanted = plain(name);
    let is = |v: &Value| v.as_str().is_some_and(|n| plain(n) == wanted);
    let exact: Vec<Value> = danbooru_artists("search[name]", &tag)?.into_iter().filter(|a| is(&a["name"])).collect();
    if !exact.is_empty() { return Ok(exact); }
    Ok(danbooru_artists("search[any_name_matches]", &tag)?.into_iter()
        .filter(|a| is(&a["name"]) || a["other_names"].as_array().is_some_and(|o| o.iter().any(is))).collect())
}

/// The Pixiv user most of a Danbooru artist's pictures came from, for one whose entry lists none.
fn user_from_posts(tag: &str, cookie: &str) -> Option<u64> {
    let posts = crate::browser::api("posts.json", &[("tags", tag), ("limit", "40"), ("only", "pixiv_id")]).ok()?;
    let mut works: Vec<u64> = posts.as_array()?.iter().filter_map(|p| p["pixiv_id"].as_u64()).collect();
    works.dedup();
    let mut seen: Vec<(u64, u32)> = vec![];
    // Deleted works name nobody, so a few are asked; two that agree are enough.
    for work in works.into_iter().take(6) {
        let Some(user) = user_of_work(work, cookie).and_then(|u| u.parse::<u64>().ok()) else { continue };
        match seen.iter_mut().find(|s| s.0 == user) {
            Some(s) => s.1 += 1,
            None => seen.push((user, 1)),
        }
        if seen.iter().any(|s| s.1 >= 2) { break; }
    }
    seen.into_iter().max_by_key(|s| s.1).map(|s| s.0)
}

/// Pixiv's own user search. Its page links other accounts too, so only one that has exactly this name is taken.
fn pixiv_named(name: &str, cookie: &str) -> Result<Option<(u64, String)>, String> {
    let origin = site()?;
    let request = client().get(&format!("{origin}/search_user.php")).query("nick", name).query("s_mode", "s_usr")
        .timeout(Duration::from_secs(20)).set("Cookie", cookie).set("User-Agent", &user_agent(cookie)).set("Referer", &format!("{origin}/"));
    let html = LIMIT.run(|| request.call())?.into_string().map_err(|e| e.to_string())?;
    // The page also links the logged-in user's own profile.
    let own: Option<u64> = cookie.split("; ").find_map(|c| c.strip_prefix("PHPSESSID=")).and_then(|v| v.split('_').next()).and_then(|n| n.parse().ok());
    let mut ids: Vec<u64> = vec![];
    for (at, m) in html.match_indices("/users/") {
        let digits: String = html[at + m.len()..].chars().take_while(|c| c.is_ascii_digit()).collect();
        let Ok(id) = digits.parse::<u64>() else { continue };
        if Some(id) != own && !ids.contains(&id) { ids.push(id); }
        if ids.len() == 5 { break; }
    }
    Ok(ids.into_iter().find_map(|id| artist_name(id, cookie).ok().filter(|shown| same_name(shown, name)).map(|shown| (id, shown))))
}

/// The Pixiv artist for a name, as a user ID and the name Pixiv shows. Danbooru's artist entry comes first
/// (its Pixiv address, else where its pictures came from), then a Pixiv account of exactly that name.
/// Rather than guess at somebody else, it fails.
pub fn find_artist(name: &str, cookie: &str) -> Result<(u64, String), String> {
    static CACHE: std::sync::Mutex<Vec<(String, (u64, String))>> = std::sync::Mutex::new(Vec::new());
    // Each page of an artist's works asks again.
    let key = plain(name);
    if let Some(found) = CACHE.lock().ok().and_then(|c| c.iter().find(|e| e.0 == key).map(|e| e.1.clone())) { return Ok(found); }
    let keep = |found: (u64, String)| { if let Ok(mut c) = CACHE.lock() { c.push((key.clone(), found.clone())); } Ok(found) };

    let (matches, failed) = match danbooru_matches(name) { Ok(m) => (m, None), Err(e) => (vec![], Some(e)) };
    // Several artists can share another name. Those with a Pixiv account are the ones that matter here.
    let linked: Vec<&Value> = matches.iter().filter(|a| !listed_users(a).is_empty()).collect();
    let choices: Vec<&Value> = if linked.is_empty() { matches.iter().collect() } else { linked };
    if choices.len() > 1 {
        let tags: Vec<String> = choices.iter().filter_map(|a| a["name"].as_str()).map(|n| format!("artist:{n}")).collect();
        return Err(format!("Several artists go by \"{name}\". Search for one of: {}", tags.join(", ")));
    }
    let artist = choices.first().copied();
    if let Some(artist) = artist {
        for id in listed_users(artist) {
            if let Ok(shown) = artist_name(id, cookie) { return keep((id, shown)); }
        }
        if let Some(id) = artist["name"].as_str().and_then(|tag| user_from_posts(tag, cookie)) {
            return keep((id, artist_name(id, cookie)?));
        }
    }
    // The other names Danbooru has may be the one used on Pixiv.
    let mut names = vec![name.to_string()];
    if let Some(others) = artist.and_then(|a| a["other_names"].as_array()) {
        names.extend(others.iter().filter_map(Value::as_str).take(3).map(|n| n.replace('_', " ")));
    }
    for n in &names {
        if let Some(found) = pixiv_named(n, cookie)? { return keep(found); }
    }
    let why = failed.map_or_else(String::new, |e| format!(" (Danbooru could not be asked: {e})"));
    Err(format!("Could not find the Pixiv account of \"{name}\"{why}. Search with their ID or profile link instead: artist:123456"))
}

/// How many of an artist's works one page holds, as on the site.
const ARTIST_PAGE: usize = 48;

fn work_id(p: &Value) -> u64 { p["id"].as_str().and_then(|s| s.parse().ok()).unwrap_or(0) }

/// The IDs of all of an artist's illustrations and manga, newest first. Kept for the session, and asked
/// again when `fresh`, so new uploads show up when a search starts.
fn artist_ids(id: u64, fresh: bool, cookie: &str) -> Result<Vec<u64>, String> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<u64, Vec<u64>>>> = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if !fresh {
        if let Some(ids) = cache.lock().ok().and_then(|c| c.get(&id).cloned()) { return Ok(ids); }
    }
    let body = web(&format!("/ajax/user/{id}/profile/all"), &[("lang", "en")], cookie)?;
    // Each kind is an object with the IDs as keys (an empty one comes as an empty array).
    let mut ids: Vec<u64> = ["illusts", "manga"].iter()
        .flat_map(|kind| body[*kind].as_object().into_iter().flatten().filter_map(|(k, _)| k.parse().ok()))
        .collect();
    ids.sort_unstable_by(|a, b| b.cmp(a));
    ids.dedup();
    if let Ok(mut c) = cache.lock() { c.insert(id, ids.clone()); }
    Ok(ids)
}

/// One page of an artist's works, in the shape the search gives them. With a `tag`, only works that carry it.
/// An empty page means there are no more.
pub fn artist_works(id: u64, tag: Option<&str>, page: u32, oldest_first: bool, fresh: bool, cookie: &str) -> Result<Vec<Value>, String> {
    let start = (page.max(1) - 1) as usize * ARTIST_PAGE;
    let mut works: Vec<Value> = vec![];
    if let Some(tag) = tag {
        // The site filters by tag per kind of work, so both are asked and put together.
        let (offset, limit) = (start.to_string(), ARTIST_PAGE.to_string());
        for kind in ["illusts", "manga"] {
            let body = web(&format!("/ajax/user/{id}/{kind}/tag"), &[("tag", tag), ("offset", &offset), ("limit", &limit), ("lang", "en")], cookie)?;
            works.extend(body["works"].as_array().into_iter().flatten().cloned());
        }
        works.sort_by_key(|w| std::cmp::Reverse(work_id(w)));
        works.dedup_by_key(|w| work_id(w));
    } else {
        let mut ids = artist_ids(id, fresh && page <= 1, cookie)?;
        if oldest_first { ids.reverse(); }
        let ids: Vec<String> = ids.into_iter().skip(start).take(ARTIST_PAGE).map(|i| i.to_string()).collect();
        if ids.is_empty() { return Ok(vec![]); }
        let mut query: Vec<(&str, &str)> = ids.iter().map(|i| ("ids[]", i.as_str())).collect();
        query.extend([("work_category", "illustManga"), ("is_first_page", "0"), ("lang", "en")]);
        let body = web(&format!("/ajax/user/{id}/profile/illusts"), &query, cookie)?;
        let found = if body["works"].is_object() { &body["works"] } else { &body };
        // In the order asked for, not the order of the answer.
        works = ids.iter().filter_map(|i| found[i.as_str()].as_object().map(|_| found[i.as_str()].clone())).collect();
    }
    if tag.is_some() && oldest_first { works.reverse(); }
    Ok(works)
}

// ---- Danbooru ----

/// Just the ID of the Danbooru post for a Pixiv ID, or None when Danbooru does not have it.
/// A light version of `danbooru_post`, for checking many artworks.
pub fn danbooru_id(pixiv_id: u64) -> Result<Option<u64>, String> {
    let found = crate::browser::api("posts.json", &[("tags", &format!("pixiv:{pixiv_id}")), ("limit", "1"), ("only", "id")])?;
    Ok(found.as_array().ok_or("Unexpected answer from the site")?.first().and_then(|p| p["id"].as_u64()))
}

/// The page of the artwork a Danbooru post was taken from, going by its source address.
fn source_page(post: &Value) -> usize {
    post["source"].as_str().and_then(|s| s.rsplit('/').next()).and_then(|f| f.split_once("_p"))
        .and_then(|(_, rest)| rest.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()).unwrap_or(0)
}

/// The Danbooru post for a Pixiv ID and which page of the artwork it shows, or None when Danbooru
/// does not have it. Of several pages there, the first one is preferred, as the viewer shows that.
pub fn danbooru_post(pixiv_id: u64) -> Result<Option<(Value, usize)>, String> {
    let found = crate::browser::api("posts.json", &[("tags", &format!("pixiv:{pixiv_id}")), ("limit", "100")])?;
    let posts = found.as_array().ok_or("Unexpected answer from the site")?;
    Ok(posts.iter().find(|p| source_page(p) == 0).or(posts.first()).map(|p| (p.clone(), source_page(p))))
}
