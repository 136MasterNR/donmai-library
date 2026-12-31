//! Whether Pawchive's image hosts (n1, n2, ...), which hold the full-size files, are answering. One post can
//! have files on several of them, so each is told apart. Asking never holds up the screen, except through
//! `verify` and `explain`, which are for background threads.
use std::{collections::BTreeMap, sync::{Mutex, OnceLock}, time::{Duration, Instant}};
use eframe::egui;
use super::api;

/// The hosts asked about as soon as Pawchive is on show. Others are asked about when a file names them.
const KNOWN: [&str; 2] = ["n1", "n2"];
/// How long an answer is trusted.
const UP_FOR: Duration = Duration::from_secs(300);
const DOWN_FOR: Duration = Duration::from_secs(30);
const PATIENCE: Duration = Duration::from_secs(8);

#[derive(Clone, Default)]
pub struct Host {
    /// Why it is taken to be down.
    pub down: Option<String>,
    pub checked: Option<Instant>,
    pub checking: bool,
}

impl Host {
    fn stale(&self) -> bool { self.checked.is_none_or(|at| at.elapsed() >= if self.down.is_some() { DOWN_FOR } else { UP_FOR }) }
}

static HOSTS: Mutex<BTreeMap<String, Host>> = Mutex::new(BTreeMap::new());
/// Hosts that have gone down or come back since last asked.
static NEWS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// The image host an address is on: `n` and a number, under the configured domain.
pub fn host_of(url: &str) -> Option<String> {
    let host = url.strip_prefix("https://")?.split(['/', '?', '#']).next()?;
    let name = host.strip_suffix(&api::domain())?.strip_suffix('.')?;
    let number = name.strip_prefix('n')?;
    (!number.is_empty() && number.chars().all(|c| c.is_ascii_digit())).then(|| host.to_string())
}

pub fn known() -> Vec<String> {
    let domain = api::domain();
    if domain.is_empty() { return vec![]; }
    KNOWN.iter().map(|n| format!("{n}.{domain}")).collect()
}

pub fn state(host: &str) -> Host { HOSTS.lock().ok().and_then(|h| h.get(host).cloned()).unwrap_or_default() }

pub fn forget() {
    if let Ok(mut h) = HOSTS.lock() { h.clear(); }
    if let Ok(mut n) = NEWS.lock() { n.clear(); }
}

pub fn take_news() -> Vec<String> { NEWS.lock().map(|mut n| std::mem::take(&mut *n)).unwrap_or_default() }

/// Any answer short of a server error shows the host is there: it has no page at its root.
fn ask(host: &str) -> Result<(), String> {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    let agent = AGENT.get_or_init(|| ureq::AgentBuilder::new().timeout(PATIENCE).redirects(0).user_agent("donmai-library/0.1").build());
    match agent.get(&format!("https://{host}/")).call() {
        // A browser check in front of a working server is not the server being down.
        Err(ureq::Error::Status(code, r)) if code >= 500 && r.header("cf-mitigated").is_none() => Err(format!("it answers with error {code}")),
        Ok(_) | Err(ureq::Error::Status(..)) => Ok(()),
        Err(ureq::Error::Transport(t)) => Err(t.kind().to_string()),
    }
}

/// Asks the host, twice before calling it down, and keeps the answer.
fn probe(host: &str) -> Result<(), String> {
    let answer = ask(host).or_else(|_| { std::thread::sleep(Duration::from_millis(700)); ask(host) });
    if let Ok(mut hosts) = HOSTS.lock() {
        let kept = hosts.entry(host.to_string()).or_default();
        let was_down = kept.down.is_some();
        kept.down = answer.clone().err();
        (kept.checked, kept.checking) = (Some(Instant::now()), false);
        if was_down != kept.down.is_some() {
            if let Ok(mut news) = NEWS.lock() {
                news.push(if was_down { format!("Pawchive image host {host} is back") } else { format!("Pawchive image host {host} is down. Full-size files on it cannot be loaded") });
            }
        }
    }
    answer
}

/// Asks in the background, when the answer is old or `now` is set.
pub fn refresh(host: &str, ctx: &egui::Context, now: bool) {
    let due = HOSTS.lock().is_ok_and(|mut hosts| {
        let kept = hosts.entry(host.to_string()).or_default();
        let due = !kept.checking && (now || kept.stale());
        kept.checking |= due;
        due
    });
    if !due { return; }
    let (host, ctx) = (host.to_string(), ctx.clone());
    std::thread::spawn(move || {
        let _ = probe(&host);
        ctx.request_repaint();
    });
}

/// The host of `url` and why, if it was last found down. Until it has been asked, it is taken to be up.
pub fn down(url: &str, ctx: &egui::Context) -> Option<(String, String)> {
    let host = host_of(url)?;
    refresh(&host, ctx, false);
    let why = state(&host).down?;
    // Wake to ask again, so that it comes back without the user doing anything.
    ctx.request_repaint_after(DOWN_FOR);
    Some((host, why))
}

fn message(host: &str, why: &str) -> String { format!("{host} is down ({why}), so the full-size file cannot be fetched") }

/// An error if `url` is on a host that is down. Waits for the answer.
pub fn verify(url: &str) -> Result<(), String> {
    let Some(host) = host_of(url) else { return Ok(()) };
    let kept = state(&host);
    let answer = if kept.stale() { probe(&host) } else { kept.down.map_or(Ok(()), Err) };
    answer.map_err(|why| message(&host, &why))
}

/// A failed download's error, replaced by the reason when its host turns out to be down.
pub fn explain(url: &str, error: String) -> String {
    let Some(host) = host_of(url) else { return error };
    match probe(&host) { Ok(()) => error, Err(why) => message(&host, &why) }
}
