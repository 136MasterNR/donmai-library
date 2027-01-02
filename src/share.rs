//! Links to posts: the app's own `donmai://` form, the sites' post addresses, post numbers typed into a
//! search box, and opening a link pasted with Ctrl+V.
use super::*;
use crate::domains::Site;
use std::ops::RangeInclusive;

/// How many digits a bare number needs to be searched as a post ID, per site. Outside this it is an
/// ordinary search word, so that years and counts in tags are left alone.
pub const DANBOORU_DIGITS: RangeInclusive<usize> = 5..=9;
pub const PIXIV_DIGITS: RangeInclusive<usize> = 6..=10;
pub const NHENTAI_DIGITS: RangeInclusive<usize> = 5..=7;
pub const PAWCHIVE_DIGITS: RangeInclusive<usize> = 6..=12;

/// The post a whole search asks for by number: a bare number of a fitting length, or `id:N` of any.
pub fn post_id(search: &str, digits: RangeInclusive<usize>) -> Option<u64> {
    let search = search.trim();
    let (number, fits) = match search.strip_prefix("id:") {
        Some(n) => (n, !n.is_empty()),
        None => (search, digits.contains(&search.len())),
    };
    if !fits || !number.bytes().all(|b| b.is_ascii_digit()) { return None; }
    number.parse().ok().filter(|&n| n > 0)
}

#[derive(Debug, PartialEq)]
pub enum Link {
    Danbooru(u64),
    Pixiv(u64),
    Nhentai(u64),
    /// Service, creator and post.
    Pawchive(String, String, String),
    /// A title's UUID.
    Mangadex(String),
}

impl Link {
    /// The add-on that opens it; None for Danbooru.
    fn site(&self) -> Option<&'static str> {
        match self { Link::Danbooru(_) => None, Link::Pixiv(_) => Some("pixiv"), Link::Nhentai(_) => Some("nhentai"), Link::Pawchive(..) => Some("pawchive"), Link::Mangadex(_) => Some("mangadex") }
    }

    /// The app's own form, for sharing.
    pub fn app(&self) -> String {
        match self {
            Link::Danbooru(id) => format!("donmai://danbooru/{id}"),
            Link::Pixiv(id) => format!("donmai://pixiv/{id}"),
            Link::Nhentai(id) => format!("donmai://nhentai/{id}"),
            Link::Pawchive(s, c, p) => format!("donmai://pawchive/{s}/{c}/{p}"),
            Link::Mangadex(id) => format!("donmai://mangadex/{id}"),
        }
    }

    /// The search that shows the post in its tab.
    fn query(&self) -> String {
        match self {
            Link::Danbooru(id) | Link::Pixiv(id) | Link::Nhentai(id) => format!("id:{id}"),
            Link::Pawchive(s, c, p) => format!("post:{s}/{c}/{p}"),
            Link::Mangadex(id) => format!("id:{id}"),
        }
    }
}

/// A number made of digits only.
fn number(text: &str) -> Option<u64> {
    if !text.bytes().all(|b| b.is_ascii_digit()) { return None; }
    text.parse().ok().filter(|&n| n > 0)
}

fn pawchive(service: &str, creator: &str, post: &str) -> Option<Link> {
    let safe = |p: &str| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    [service, creator, post].into_iter().all(safe).then(|| Link::Pawchive(service.into(), creator.into(), post.into()))
}

fn mangadex(id: &str) -> Option<Link> {
    let uuid = id.len() == 36 && id.chars().enumerate().all(|(n, c)| if matches!(n, 8 | 13 | 18 | 23) { c == '-' } else { c.is_ascii_hexdigit() });
    uuid.then(|| Link::Mangadex(id.to_ascii_lowercase()))
}

/// The one post link in a text. Words around it, as in a site's share text, are passed over; a text with two
/// links is not one. Only the typed domains are known. A link never changes which server is asked.
pub fn parse(text: &str) -> Option<Link> {
    if text.len() > 1000 { return None; }
    let mut found = text.split_whitespace().filter_map(parse_word);
    let first = found.next()?;
    found.next().is_none().then_some(first)
}

/// One word as a link. A site's address may be written without its `https://`.
fn parse_word(word: &str) -> Option<Link> {
    let word = word.trim_start_matches(['<', '(']).trim_end_matches(['>', ')', ',', '.']);
    let (scheme, rest) = word.split_once("://").unwrap_or(("https", word));
    let rest = rest.split('#').next().unwrap_or("");
    let (rest, query) = rest.split_once('?').unwrap_or((rest, ""));
    let parts: Vec<&str> = rest.split('/').filter(|p| !p.is_empty()).collect();
    if scheme.eq_ignore_ascii_case("donmai") {
        return match parts.as_slice() {
            ["danbooru", id] => number(id).map(Link::Danbooru),
            ["pixiv", id] => number(id).map(Link::Pixiv),
            ["nhentai", id] => number(id).map(Link::Nhentai),
            ["pawchive", s, c, p] => pawchive(s, c, p),
            ["mangadex", id] => mangadex(id),
            _ => None,
        };
    }
    if !scheme.eq_ignore_ascii_case("https") && !scheme.eq_ignore_ascii_case("http") { return None; }
    let (host, path) = parts.split_first()?;
    let host = host.to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let typed = |site| { let own = domains::get(site); !own.is_empty() && own == host };
    match (host, path) {
        ("danbooru.donmai.us" | "safebooru.donmai.us", ["posts", id]) => number(id).map(Link::Danbooru),
        (_, ["artworks" | "i", id, ..] | [_, "artworks", id, ..]) if typed(Site::Pixiv) => number(id).map(Link::Pixiv),
        (_, ["member_illust.php"]) if typed(Site::Pixiv) => query.split('&').find_map(|q| q.strip_prefix("illust_id=")).and_then(number).map(Link::Pixiv),
        (_, ["img-original" | "img-master", .., file] | ["c", _, "img-master", .., file]) => image_id(file).map(Link::Pixiv),
        (_, ["g", id, ..]) if typed(Site::Nhentai) => number(id).map(Link::Nhentai),
        (_, [s, "user", c, "post", p, ..]) if typed(Site::Pawchive) => pawchive(s, c, p),
        (_, ["title", id, ..]) if typed(Site::Mangadex) => mangadex(id),
        _ => None,
    }
}

/// The artwork of one of Pixiv's image files, which are named `<artwork>_p0...` or `<artwork>_ugoira...`.
fn image_id(file: &str) -> Option<u64> {
    let (id, rest) = file.split_once('_')?;
    (rest.starts_with('p') || rest.starts_with("ugoira")).then(|| number(id)).flatten()
}

/// An artwork's page, once the Pixiv domain is typed.
fn artwork(id: u64) -> Option<String> {
    let own = domains::get(Site::Pixiv);
    (!own.is_empty()).then(|| format!("https://www.{own}/artworks/{id}"))
}

/// Where a library item was saved from, as an address.
pub fn saved_link(i: &Item) -> Option<String> {
    let web = |s: &str| (s.starts_with("https://") || s.starts_with("http://")).then(|| s.to_string());
    // Written by saves whose picture was found on Danbooru but fetched elsewhere.
    if let Some(from) = web(i.meta["saved_from"].as_str().unwrap_or("")) { return Some(from); }
    let origin = &i.meta["origin"];
    match origin["site"].as_str() {
        Some("pixiv") => if let Some(url) = origin["id"].as_u64().and_then(artwork) { return Some(url); },
        Some("pawchive") => {
            if let [s, c, p] = origin["id"].as_str().unwrap_or("").split('/').collect::<Vec<_>>().as_slice() {
                let own = domains::get(Site::Pawchive);
                if !own.is_empty() { return Some(format!("https://{own}/{s}/user/{c}/post/{p}")); }
            }
        }
        _ => {}
    }
    // IDs from 2^40 up are this app's own, not Danbooru posts.
    let danbooru = (i.id < 1 << 40).then(|| format!("https://danbooru.donmai.us/posts/{}", i.id));
    match i.downloaded_from() {
        None | Some("danbooru") => danbooru,
        // Danbooru often names Pixiv's image file as the source: the artwork's page is the address to share.
        Some("pixiv") => match parse(i.s("source")) {
            Some(Link::Pixiv(id)) => artwork(id).or_else(|| web(i.s("source"))).or(danbooru),
            _ => web(i.s("source")).or(danbooru),
        },
        _ => web(i.s("source")).or(danbooru),
    }
}

/// A "Copy link" entry of a tile's menu.
pub fn copy_link_entry(ui: &mut Ui, url: &str) {
    if ui.button(format!("{}  Copy link", egui_phosphor::regular::LINK)).clicked() {
        ui.ctx().copy_text(url.to_string());
        ui.close_menu();
    }
}

/// The boxes a pasted link may be taken from. In any other text field it is pasted as text.
const SEARCH_BOXES: [&str; 7] = ["search_box", "browser_search", "pixiv_search", "nhentai_search", "pawchive_search", "pawchive_artist_search", "mangadex_search"];

impl App {
    /// Copies the app link of a post, for the viewer's Share button.
    pub fn share_link(&mut self, ctx: &egui::Context, link: Link) {
        ctx.copy_text(link.app());
        self.status = "Share link copied. Paste it in Donmai Library with Ctrl+V".into();
    }

    /// Runs before anything is drawn: a pasted link opens its post, and no search box sees the paste.
    pub fn paste_link(&mut self, ctx: &egui::Context) {
        let Some(text) = ctx.input(|i| i.events.iter().find_map(|e| if let egui::Event::Paste(t) = e { Some(t.clone()) } else { None })) else { return };
        let Some(link) = self.link_in(&text) else { return };
        let focused = ctx.memory(|m| m.focused());
        if focused.is_some_and(|f| !SEARCH_BOXES.iter().any(|b| f == egui::Id::new(*b))) { return; }
        ctx.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Paste(_))));
        self.open_link(ctx, link);
    }

    /// For a search that is about to run: a link in the box opens its post instead. Returns whether it was one.
    pub fn search_link(&mut self, ctx: &egui::Context, search: &str) -> bool {
        let Some(link) = self.link_in(search) else { return false };
        self.open_link(ctx, link);
        true
    }

    fn link_in(&self, text: &str) -> Option<Link> {
        parse(text)
    }

    fn open_link(&mut self, ctx: &egui::Context, link: Link) {
        let site = link.site();
        if let Some(id) = site {
            let Some(addon) = addons::all().iter().find(|a| a.id() == id) else {
                self.status = format!("This link needs the {id} add-on, which is not installed");
                return;
            };
            if !self.addons.is_on(id) {
                self.status = format!("This link needs the {} add-on, which is turned off", addon.name());
                return;
            }
            // These sites have no ratings, so their posts show only at Explicit.
            if !matches!(id, "pixiv" | "mangadex") && self.max_rating < 3 {
                self.status = format!("{} posts show only when the rating limit is Explicit", addon.name());
                return;
            }
        }
        if self.open.is_some() { self.keep_edits(); }
        self.browser.view = None;
        self.close_addon_views();
        self.settings = false;
        self.browse_on(ctx, site, link.query());
    }
}
