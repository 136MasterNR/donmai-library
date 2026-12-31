//! The cookies sent to Pawchive: Firefox's own for the site, or a Cookie header copied from Chrome. Reading the
//! site needs no login; the cookies are for favorites and for the checks in front of the site.
use std::{path::{Path, PathBuf}, sync::Mutex, time::{Duration, Instant, SystemTime, UNIX_EPOCH}};

/// The choices of where the cookies come from; the setting is a position in this list.
pub const BROWSERS: [&str; 3] = ["Auto", "Firefox", "Chrome"];
const FIREFOX_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:128.0) Gecko/20100101 Firefox/128.0";
const CHROME_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/146.0.0.0 Safari/537.36";
/// Firefox's cookie file is read again after this long, so that a new login is picked up.
const KEPT: Duration = Duration::from_secs(120);

/// A Cookie header, if there is one, and the User-Agent that goes with it.
#[derive(Clone)]
pub struct Login { pub cookie: Option<String>, pub agent: String }

#[derive(Default)]
struct State {
    browser: usize,
    /// The pasted Cookie header and User-Agent, and the domain the header was pasted for.
    pasted: String, agent: String, pasted_for: String,
    read: Option<(Instant, String, Login)>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

pub fn configure(browser: usize, pasted: &str, agent: &str, pasted_for: &str) {
    let agent = agent.trim().chars().filter(|c| c.is_ascii_graphic() || *c == ' ').collect();
    if let Ok(mut s) = STATE.lock() {
        *s = Some(State { browser, pasted: pasted.into(), agent, pasted_for: pasted_for.into(), read: None });
    }
}

pub fn forget() {
    if let Ok(mut s) = STATE.lock() { *s = None; }
}

/// What was pasted, as a Cookie header.
pub fn pasted_header(text: &str) -> Option<String> {
    let text = text.trim();
    let text = text.strip_prefix("Cookie:").or_else(|| text.strip_prefix("cookie:")).unwrap_or(text).trim();
    if !text.bytes().all(|b| b == b' ' || b.is_ascii_graphic()) { return None; }
    let parts: Vec<&str> = text.split(';').map(str::trim).filter(|p| p.split_once('=').is_some_and(|(n, _)| !n.is_empty())).collect();
    (!parts.is_empty()).then(|| parts.join("; "))
}

/// The cookies for `domain`. None of them is not an error: the site is read without.
pub fn login(domain: &str) -> Login {
    let nobody = Login { cookie: None, agent: FIREFOX_AGENT.into() };
    // Held while the file is read, so that tiles loading side by side read it once.
    let Ok(mut state) = STATE.lock() else { return nobody };
    let Some(s) = state.as_mut() else { return nobody };
    if let Some((at, host, login)) = &s.read { if host == domain && at.elapsed() < KEPT { return login.clone(); } }
    // A pasted header is only ever sent to the domain it was pasted for.
    let chrome = || pasted_header(&s.pasted).filter(|_| s.pasted_for == domain)
        .map(|c| Login { cookie: Some(c), agent: if s.agent.is_empty() { CHROME_AGENT.into() } else { s.agent.clone() } });
    let found = match s.browser { 1 => firefox(domain), 2 => chrome(), _ => firefox(domain).or_else(chrome) }.unwrap_or(nobody);
    s.read = Some((Instant::now(), domain.into(), found.clone()));
    found
}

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

fn user_agent(profile: &Path) -> Option<String> {
    let ini = std::fs::read_to_string(profile.join("compatibility.ini")).ok()?;
    let major: u32 = ini.lines().find_map(|l| l.strip_prefix("LastVersion="))?.split('.').next()?.parse().ok()?;
    let system = if cfg!(windows) { "Windows NT 10.0; Win64; x64" } else if cfg!(target_os = "macos") { "Macintosh; Intel Mac OS X 10.15" } else { "X11; Linux x86_64" };
    Some(format!("Mozilla/5.0 ({system}; rv:{major}.0) Gecko/20100101 Firefox/{major}.0"))
}

/// The site's cookies in one profile, and whether there is a login among them.
fn read_profile(db: &Path, domain: &str) -> Option<(String, bool)> {
    // Firefox keeps the file open and its newest writes in the -wal file, so copies of both are read.
    let tmp = std::env::temp_dir().join(format!("donmai-pawchive-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).ok()?;
    let copy = tmp.join("cookies.sqlite");
    let result = (|| {
        std::fs::copy(db, &copy).ok()?;
        let wal = db.with_file_name("cookies.sqlite-wal");
        if wal.exists() { let _ = std::fs::copy(&wal, tmp.join("cookies.sqlite-wal")); }
        let conn = rusqlite::Connection::open(&copy).ok()?;
        let mut q = conn.prepare("SELECT name, value, expiry FROM moz_cookies WHERE host = ?1 OR host = '.' || ?1 OR host LIKE '%.' || ?1").ok()?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs() as i64;
        let rows = q.query_map([domain], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2).unwrap_or(0)))).ok()?;
        let (mut parts, mut logged_in) = (vec![], false);
        for (name, value, expiry) in rows.flatten() {
            // Some Firefox versions store milliseconds.
            let expiry = if expiry > 100_000_000_000 { expiry / 1000 } else { expiry };
            if expiry != 0 && expiry <= now { continue; }
            if name.is_empty() || !name.bytes().chain(value.bytes()).all(|b| b == b' ' || b.is_ascii_graphic()) { continue; }
            logged_in |= name == "session";
            parts.push(format!("{name}={value}"));
        }
        (!parts.is_empty()).then(|| (parts.join("; "), logged_in))
    })();
    let _ = std::fs::remove_dir_all(&tmp);
    result
}

/// The most recently used profile with a login, else the most recent one with any cookie for the site.
fn firefox(domain: &str) -> Option<Login> {
    let mut best: Option<((bool, SystemTime), String, PathBuf)> = None;
    for root in profile_roots() {
        for entry in std::fs::read_dir(&root).into_iter().flatten().flatten() {
            let db = entry.path().join("cookies.sqlite");
            let Ok(modified) = std::fs::metadata(&db).and_then(|m| m.modified()) else { continue };
            let Some((cookie, logged_in)) = read_profile(&db, domain) else { continue };
            let rank = (logged_in, modified);
            if best.as_ref().map_or(true, |b| rank > b.0) { best = Some((rank, cookie, entry.path())); }
        }
    }
    let (_, cookie, profile) = best?;
    Some(Login { cookie: Some(cookie), agent: user_agent(&profile).unwrap_or_else(|| FIREFOX_AGENT.into()) })
}
