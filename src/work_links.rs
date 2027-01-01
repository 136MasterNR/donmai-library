//! Where one artwork is found, for the browsers' side panels: the list of its links, and copying them as
//! Markdown, `[site/artist](address) / [site/artist](address)`.
use super::*;
use crate::domains::{self, Site};
use std::sync::{Arc, OnceLock};

/// The artwork to look up.
pub enum Work {
    /// A Danbooru post, as the API gave it.
    Danbooru(serde_json::Value),
    /// A Pixiv artwork and its artist's user ID and name.
    Pixiv { id: u64, artist: Option<(u64, String)> },
}

/// One address, named `site/artist`.
pub struct Row { name: String, url: String }

/// What was found. `error` is set when a site could not be asked, so the list may be short.
pub struct Found { rows: Vec<Row>, error: Option<String> }

/// Filled in by the thread that looks.
pub type Lookup = Arc<OnceLock<Found>>;

const DANBOORU: &str = "https://danbooru.donmai.us";

fn pixiv_artwork(id: u64) -> Option<String> {
    let own = domains::get(Site::Pixiv);
    (!own.is_empty()).then(|| format!("https://www.{own}/en/artworks/{id}"))
}

fn named(site: &str, artist: &str) -> String {
    if artist.is_empty() { site.to_string() } else { format!("{site}/{artist}") }
}

/// The artist tags of a post, as names.
fn artists(post: &serde_json::Value) -> String {
    post["tag_string_artist"].as_str().unwrap_or("").split_whitespace().map(|t| t.replace('_', " ")).collect::<Vec<_>>().join(", ")
}

/// `ask_pixiv` is false while the Pixiv add-on is off, and then Pixiv is not contacted.
fn of_post(post: &serde_json::Value, ask_pixiv: bool) -> Found {
    let artist = artists(post);
    let source = post["source"].as_str().unwrap_or("");
    let web = source.starts_with("https://") || source.starts_with("http://");
    let host = source.split_once("://").map_or("", |x| x.1).split('/').next().unwrap_or("");
    let site = domains::split(host).1.to_string();
    let from_pixiv = site == "pixiv" || site == "pximg";
    let mut rows = vec![];
    // Without a typed Pixiv domain, only a source that is already the artwork's page will do.
    let pixiv = post["pixiv_id"].as_u64();
    let page = pixiv.and_then(pixiv_artwork).or_else(|| (site == "pixiv" && source.contains("/artworks/")).then(|| source.to_string()));
    if let Some(url) = page {
        let user = pixiv.filter(|_| ask_pixiv).and_then(|id| addons::all().iter().find_map(|a| a.work_author(id)));
        rows.push(Row { name: named("pixiv", user.as_deref().unwrap_or(&artist)), url });
    }
    // Any other site the picture came from. Image files on Pixiv's own server are not pages to share.
    if web && !from_pixiv && !site.is_empty() && site != "donmai" {
        rows.push(Row { name: named(&site, &artist), url: source.to_string() });
    }
    if let Some(id) = post["id"].as_u64() {
        rows.push(Row { name: named("danbooru", &artist), url: format!("{DANBOORU}/posts/{id}") });
    }
    Found { rows, error: None }
}

/// The Danbooru post of a Pixiv artwork, else the artist's page there. None when Danbooru has neither.
fn on_danbooru(id: u64, user: Option<u64>) -> Result<Option<Row>, String> {
    let posts = browser::api("posts.json", &[("tags", &format!("pixiv:{id}")), ("limit", "1"), ("only", "id,tag_string_artist")])?;
    if let Some(post) = posts.as_array().and_then(|p| p.first()) {
        if let Some(post_id) = post["id"].as_u64() {
            return Ok(Some(Row { name: named("danbooru", &artists(post)), url: format!("{DANBOORU}/posts/{post_id}") }));
        }
    }
    let own = domains::get(Site::Pixiv);
    let Some(user) = user.filter(|_| !own.is_empty()) else { return Ok(None) };
    let found = browser::api("artists.json", &[("search[url_matches]", &format!("https://www.{own}/users/{user}")), ("search[is_deleted]", "false"), ("only", "id,name")])?;
    Ok(found.as_array().and_then(|a| a.first()).and_then(|a| Some(Row {
        name: named("danbooru", &a["name"].as_str()?.replace('_', " ")),
        url: format!("{DANBOORU}/artists/{}", a["id"].as_u64()?),
    })))
}

fn find(work: Work, ask_pixiv: bool) -> Found {
    match work {
        Work::Danbooru(post) => of_post(&post, ask_pixiv),
        Work::Pixiv { id, artist } => {
            let (user, name) = artist.map_or((None, String::new()), |(u, n)| (Some(u), n));
            let mut rows: Vec<Row> = pixiv_artwork(id).map(|url| Row { name: named("pixiv", &name), url }).into_iter().collect();
            let error = match on_danbooru(id, user) {
                Ok(row) => { rows.extend(row); None }
                Err(e) => Some(e),
            };
            Found { rows, error }
        }
    }
}

/// The line that is copied.
fn markdown(rows: &[Row]) -> String {
    rows.iter().map(|r| {
        let name = r.name.replace('\\', "\\\\").replace('[', "\\[").replace(']', "\\]");
        let url = r.url.replace('(', "%28").replace(')', "%29").replace(' ', "%20");
        format!("[{name}]({url})")
    }).collect::<Vec<_>>().join(" / ")
}

impl App {
    /// The links of an artwork and the button that copies them. `key` is the site and the post's ID.
    pub fn work_links_section(&mut self, ui: &mut Ui, key: (&'static str, u64), work: impl FnOnce() -> Work) {
        let ask_pixiv = self.addons.is_on("pixiv");
        let lookup = self.work_links.entry(key).or_insert_with(|| {
            let (lookup, work, ctx) = (Lookup::default(), work(), ui.ctx().clone());
            let filled = lookup.clone();
            std::thread::spawn(move || {
                let _ = filled.set(find(work, ask_pixiv));
                ctx.request_repaint();
            });
            lookup
        }).clone();
        ui.label(RichText::new("Links").size(12.0).color(MUTED));
        let Some(found) = lookup.get() else {
            ui.horizontal(|ui| { ui.spinner(); ui.label(RichText::new("Looking for links…").color(MUTED)); });
            return;
        };
        for row in &found.rows {
            ui.add(egui::Hyperlink::from_label_and_url(&row.name, &row.url)).on_hover_text(&row.url);
        }
        if let Some(e) = &found.error {
            ui.label(RichText::new(format!("Danbooru could not be asked: {e}")).color(Color32::LIGHT_RED));
            if ui.button("Try again").clicked() { self.work_links.remove(&key); }
        }
        if !found.rows.is_empty() && ui.button(format!("{}  Copy links", egui_phosphor::regular::COPY)).clicked() {
            ui.ctx().copy_text(markdown(&found.rows));
            self.status = "Links copied".into();
        }
        ui.separator();
    }
}
