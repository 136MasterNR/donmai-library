//! The Artists tab: creators alone, shown as cards, and clicking one shows their posts on the Browser tab. A search
//! is a name, a pasted address, or `find:tag`; without one, every creator is listed, the most favorited first.
//!
//! "Find artist" (`find:tag`): the Pawchive creators that an artist tag's links and names lead to. Besides the tag, the artist is looked for under their other names on Danbooru, their nickname on Pixiv
//! and the @names in their links. Creators found by a link come first; those that only share a name are marked so.
use crate::domains::{self, Site};
use crate::*;
use crate::view::{fill_uv, tile_shadow};
use serde_json::Value;
use egui::{Key, Modifiers};
use std::{collections::{HashMap, HashSet}, sync::{Arc, Mutex}};
use super::{api, tab::{date_of, normalize}};

/// The most creators listed for a shared name alone: for one name, and in all.
const PER_NAME: usize = 4;
const NAMESAKES: usize = 16;
/// How many cards one load of a name search looks for.
const BATCH: usize = 24;

type Picture = Option<(String, Arc<[u8]>, f32)>;

pub struct Card {
    service: String, id: String, name: String, favorited: u64, updated: String,
    /// Why they are listed, and whether a link says so.
    note: String, linked: bool,
    banner: Picture, icon: Picture,
}

/// Letters and digits only, lower case. Full-width Latin, common in Japanese names, counts as the usual letters.
fn squash(s: &str) -> String {
    s.chars().map(|c| match c { '\u{ff01}'..='\u{ff5e}' => char::from_u32(c as u32 - 0xfee0).unwrap_or(c), c => c })
        .filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// The Pixiv user ID, which Pawchive files a Fanbox creator under, for the name in a creator's own Fanbox address.
/// Fanbox is asked, so it works whatever the creator calls themselves. A failed lookup is not remembered.
fn fanbox_user(name: &str) -> Option<String> {
    if !api::safe(name) { return None; }
    if let Some(known) = tagcache::get("fanbox:user", name) { return known.as_str().map(String::from); }
    let fanbox = domains::get(Site::Fanbox);
    if fanbox.is_empty() { return None; }
    let response = browser::agent().get(&format!("https://api.{fanbox}/creator.get")).query("creatorId", name)
        .timeout(std::time::Duration::from_secs(20)).set("Origin", &format!("https://www.{fanbox}")).set("Accept", "application/json").call().ok()?;
    let answer: Value = serde_json::from_reader(response.into_reader()).ok()?;
    let id = answer["body"]["user"]["userId"].as_str().map(String::from)?;
    tagcache::put("fanbox:user", name, Value::from(id.clone()));
    Some(id)
}

/// The Pawchive service and ID or public name that an address points to.
fn account_of(url: &str) -> Option<(&'static str, String)> {
    let key = artist_links::key(url);
    let (path, query) = key.split_once('?').unwrap_or((&key, ""));
    let parts: Vec<&str> = path.split('/').collect();
    let (host, rest) = parts.split_first()?;
    let (sub, site) = domains::split(host);
    let found = match (site, rest) {
        ("patreon", ["user", ..]) => ("patreon", query.split('&').find_map(|p| p.strip_prefix("u="))?),
        ("patreon", ["c" | "cw", name, ..]) => ("patreon", *name),
        ("patreon", [name, ..]) if !["posts", "join", "home", "bepatron"].contains(name) => ("patreon", *name),
        // A Fanbox creator's ID is their Pixiv user ID.
        ("pixiv", ["users", id, ..]) | ("pixiv", ["fanbox", "creator", id, ..]) => ("fanbox", *id),
        ("fanbox", [name, ..]) if sub.is_empty() => ("fanbox", name.strip_prefix('@')?),
        ("fantia", ["fanclubs", id, ..]) => ("fantia", *id),
        ("boosty", [name, ..]) => ("boosty", *name),
        ("gumroad", [name, ..]) if sub.is_empty() => ("gumroad", *name),
        ("subscribestar", [name, ..]) => ("subscribestar", *name),
        ("dlsite", rest) => ("dlsite", rest.iter().skip_while(|p| **p != "maker_id").nth(1)?.trim_end_matches(".html")),
        ("fanbox", _) if !sub.is_empty() => ("fanbox", sub),
        ("gumroad", _) if !sub.is_empty() => ("gumroad", sub),
        _ => return None,
    };
    (!found.1.is_empty()).then(|| (found.0, found.1.to_string()))
}

/// The name in an address on a site that is not on Pawchive, or in one of Pixiv's addresses by account name.
fn handle_of(url: &str) -> Option<String> {
    let key = artist_links::key(url);
    let path = key.split('?').next().unwrap_or("");
    let parts: Vec<&str> = path.split('/').collect();
    let (host, rest) = parts.split_first()?;
    let (sub, site) = domains::split(host);
    let name = match (site, rest) {
        ("x", [name, ..]) if !["i", "intent", "home", "search", "hashtag"].contains(name) => *name,
        ("pixiv", ["stacc", name, ..]) => *name,
        ("pixiv", [name, ..]) if host.ends_with(".me") => *name,
        ("skeb" | "youtube", [name, ..]) => name.strip_prefix('@')?,
        ("bsky", ["profile", name, ..]) if !name.starts_with("did:") => name.split_once(".bsky.").map_or(*name, |x| x.0),
        ("instagram" | "twitch" | "ko-fi" | "linktr" | "deviantart", [name, ..]) if !["p", "profile.php"].contains(name) => *name,
        ("booth" | "tumblr", _) if !sub.is_empty() => sub,
        _ => return None,
    };
    Some(name.to_string())
}

/// A name without what is often hung on it, such as "name@C105" or "name｜commissions open".
fn base(name: &str) -> &str {
    let name = name.trim().trim_start_matches(['@', '＠']);
    name.split(['@', '＠', '|', '｜', '/', '／', '(', '（', '【']).next().unwrap_or("").trim()
}

/// A name as it is compared, if it is long enough to tell anyone apart.
fn term(name: &str) -> Option<String> {
    let t = squash(name);
    let enough = if t.is_ascii() { 3 } else { 2 };
    (t.chars().count() >= enough && !t.bytes().all(|b| b.is_ascii_digit())).then_some(t)
}

/// The addresses a Pixiv profile lists.
#[cfg(addon_pixiv)]
fn profile_links(id: u64) -> Vec<String> { crate::addons::pixiv::profile_links(id) }
#[cfg(not(addon_pixiv))]
fn profile_links(_id: u64) -> Vec<String> { vec![] }

/// The user ID of a search for a Pixiv artist, `pixiv#<ID>`. No tag holds a "#".
fn pixiv_user(query: &str) -> Option<u64> { query.strip_prefix("pixiv#")?.parse().ok() }

/// The Danbooru artist a search means: for a Pixiv user, the one listing their profile; else the one tagged so, or
/// the only one with it as another name. nhentai writes some as "name | other name", so each part is tried.
fn danbooru_tag(query: &str) -> Result<Option<String>, String> {
    let first = |found: &Value| found[0]["name"].as_str().map(String::from);
    if let Some(id) = pixiv_user(query) {
        let url = format!("*pixiv*/users/{id}");
        return Ok(first(&browser::api("artists.json", &[("search[url_matches]", &url), ("search[is_deleted]", "false"), ("only", "name"), ("limit", "1")])?));
    }
    let names: Vec<&str> = query.split('|').map(|n| n.trim_matches('_')).filter(|n| !n.is_empty()).collect();
    for name in &names {
        if artist_links::danbooru_artist(name)?["name"].is_string() { return Ok(Some(name.to_string())); }
    }
    for name in &names {
        let found = browser::api("artists.json", &[("search[any_name_matches]", *name), ("search[is_deleted]", "false"), ("only", "name,other_names"), ("limit", "5")])?;
        let same = |v: &Value| v.as_str().is_some_and(|v| v.eq_ignore_ascii_case(name));
        let exact: Vec<&Value> = found.as_array().into_iter().flatten().filter(|a| a["other_names"].as_array().is_some_and(|o| o.iter().any(same))).collect();
        // Only one artist of that name is sure enough.
        if let [one] = exact.as_slice() { return Ok(one["name"].as_str().map(String::from)); }
    }
    Ok(None)
}

/// What the library and the app know about an artist tag, for `find`.
#[derive(Default)]
pub(super) struct Saved {
    pub links: Vec<String>,
    /// Names the sites showed for them when their pictures were saved.
    pub names: Vec<String>,
    /// The Pixiv add-on is on, so Pixiv may be asked for their nickname.
    pub pixiv: bool,
}

/// The nicknames Pixiv shows for the accounts among the links.
#[cfg(addon_pixiv)]
fn nicknames(links: &[Value]) -> Vec<String> {
    let mut ids: Vec<u64> = links.iter().filter_map(|u| account_of(u["url"].as_str()?))
        // A Fanbox creator's number is their Pixiv user ID.
        .filter(|a| a.0 == "fanbox").filter_map(|a| a.1.parse().ok()).collect();
    ids.sort_unstable();
    ids.dedup();
    ids.into_iter().take(3).filter_map(crate::addons::pixiv::nickname).collect()
}
#[cfg(not(addon_pixiv))]
fn nicknames(_links: &[Value]) -> Vec<String> { vec![] }

/// A creator list's time as "2026-12-27".
fn day(v: &Value) -> String {
    if let Some(seconds) = v.as_f64() {
        let (y, m, d) = date_of(seconds as i64 / 86_400);
        return format!("{y:04}-{m:02}-{d:02}");
    }
    v.as_str().and_then(|s| s.get(..10)).unwrap_or("").to_string()
}

fn picture(kind: &str, service: &str, id: &str) -> Picture {
    let bytes = api::fetch(&format!("{}/{kind}/{service}/{id}", api::site()), &player::Progress::default()).ok()?;
    let format = image::guess_format(&bytes).ok()?;
    let (w, h) = image::ImageReader::with_format(std::io::Cursor::new(&bytes), format).into_dimensions().ok()?;
    let uri = format!("bytes://pawchive/{kind}-{service}-{id}.{}", format.extensions_str().first()?);
    Some((uri, bytes.into(), w.max(1) as f32 / h.max(1) as f32))
}

fn card(c: api::Creator, note: String, linked: bool) -> Card {
    Card {
        banner: picture("banners", &c.service, &c.id), icon: picture("icons", &c.service, &c.id),
        updated: day(&c.updated), service: c.service, id: c.id, name: c.name, favorited: c.favorited, note, linked,
    }
}

type Found = Vec<(api::Creator, String, bool)>;

/// Lists a creator once, with the first reason given, unless a later one is a link and that one was not.
fn add(found: &mut Found, seen: &mut HashSet<(String, String)>, c: &api::Creator, note: String, linked: bool) {
    if !api::safe(&c.service) || !api::safe(&c.id) { return; }
    if seen.insert((c.service.clone(), c.id.clone())) {
        found.push((c.clone(), note, linked));
    } else if let Some(f) = found.iter_mut().find(|f| linked && !f.2 && f.0.service == c.service && f.0.id == c.id) {
        (f.1, f.2) = (note, true);
    }
}

/// Looks up the creators of the artist tagged `tag`, handing over a card at a time; `send` returns false once
/// nobody is listening. Returns something to tell the user, if anything.
pub(super) fn find(tag: &str, saved: Saved, least: u64, mut send: impl FnMut(Card) -> bool) -> Result<Option<String>, String> {
    let mut links: Vec<Value> = saved.links.iter().map(|u| artist_links::link(u)).collect();
    let user = pixiv_user(tag);
    // A Pixiv user has no name to search until Danbooru or Pixiv gives one.
    let mut names: Vec<String> = if user.is_some() { vec![] } else { tag.split('|').map(menu::plain_name).collect() };
    names.extend(saved.names);
    let mut note = None;
    if let Some(id) = user {
        let domain = domains::get(Site::Pixiv);
        let mut own: Vec<Value> = (!domain.is_empty()).then(|| artist_links::link(&format!("https://www.{domain}/users/{id}"))).into_iter().collect();
        if saved.pixiv { own.extend(profile_links(id).iter().map(|u| artist_links::link(u))); }
        artist_links::merge(&mut links, &own);
    }
    // Pictures saved before links were kept have none, so Danbooru is asked too.
    let entry = danbooru_tag(tag).and_then(|found| match found {
        Some(name) => Ok(Some((artist_links::danbooru_artist(&name)?, name))),
        None => Ok(None),
    });
    match entry {
        Ok(Some((artist, name))) => {
            artist_links::merge(&mut links, &artist_links::urls_of(&artist));
            names.push(menu::plain_name(&name));
            names.extend(artist["other_names"].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from));
        }
        Ok(None) => {}
        Err(e) => note = Some(format!("The artist's links could not be read from Danbooru: {e}")),
    }
    if saved.pixiv { names.extend(nicknames(&links)); }
    // The @names: of their accounts on Pawchive's services, then of those elsewhere.
    for url in links.iter().filter_map(|u| u["url"].as_str()) {
        names.extend(account_of(url).map(|a| a.1).into_iter().chain(handle_of(url)));
    }
    let all = api::creators()?;
    let mut found: Found = vec![];
    let mut seen = HashSet::new();

    for url in links.iter().filter_map(|u| u["url"].as_str()) {
        let Some((service, mut handle)) = account_of(url) else { continue };
        if service == "fanbox" && !handle.bytes().all(|b| b.is_ascii_digit()) {
            if let Some(id) = fanbox_user(&handle) { handle = id; }
        }
        let of_service = || all.iter().filter(|c| c.service == service);
        if let Some(c) = of_service().find(|c| c.id.eq_ignore_ascii_case(&handle)) {
            add(&mut found, &mut seen, c, format!("Linked: {}", artist_links::key(url)), true);
            continue;
        }
        // A public name, which the creator list does not have: the profiles of those so called are asked.
        let wanted = squash(&handle);
        for c in of_service().filter(|c| squash(&c.name) == wanted).take(3) {
            let public = api::safe(&c.id) && api::profile(&c.service, &c.id).is_ok_and(|p| p["public_id"].as_str().is_some_and(|p| p.eq_ignore_ascii_case(&handle)));
            if public { add(&mut found, &mut seen, c, format!("Linked: {}", artist_links::key(url)), true); } else { add(&mut found, &mut seen, c, format!("Named like {handle}: check it"), false); }
        }
    }

    // Every creator under each name they are called, and under their ID where that is a name.
    let mut called: HashMap<String, Vec<&api::Creator>> = HashMap::new();
    for c in all.iter() {
        let mut keys: Vec<String> = [c.name.as_str(), base(&c.name), c.id.as_str()].iter().filter_map(|n| term(n)).collect();
        keys.sort_unstable();
        keys.dedup();
        for k in keys { called.entry(k).or_default().push(c); }
    }
    // One search for each name, all into the same list.
    let (mut tried, mut searched, mut namesakes) = (HashSet::new(), vec![], 0);
    for name in &names {
        let name = base(name);
        let Some(wanted) = term(name) else { continue };
        if !tried.insert(wanted.clone()) { continue; }
        searched.push(name.to_string());
        let mut same = called.get(&wanted).cloned().unwrap_or_default();
        same.sort_by(|a, b| b.favorited.cmp(&a.favorited));
        for c in same.into_iter().take(PER_NAME) {
            if namesakes >= NAMESAKES { break; }
            let before = found.len();
            add(&mut found, &mut seen, c, format!("Same name as \u{201c}{name}\u{201d}: check it"), false);
            namesakes += found.len() - before;
        }
    }
    // A creator found by another of their names may still have the public name a link gives, which only their
    // profile tells. That makes it the linked account.
    let handles: Vec<(&str, String)> = links.iter().filter_map(|u| account_of(u["url"].as_str()?)).collect();
    for f in found.iter_mut().filter(|f| !f.2) {
        if !handles.iter().any(|h| h.0 == f.0.service) { continue; }
        let Ok(profile) = api::profile(&f.0.service, &f.0.id) else { continue };
        let Some(public) = profile["public_id"].as_str() else { continue };
        if handles.iter().any(|h| h.0 == f.0.service && h.1.eq_ignore_ascii_case(public)) {
            (f.1, f.2) = (format!("Linked: its public name is {public}"), true);
        }
    }

    // Their accounts on other services, as Pawchive connects them. Only for those a link led to: a namesake's
    // other accounts would be guesses on a guess.
    let sure: Vec<(String, String)> = found.iter().filter(|f| f.2).map(|f| (f.0.service.clone(), f.0.id.clone())).collect();
    for (service, id) in sure {
        for l in api::links(&service, &id).unwrap_or_default() {
            if let Some(c) = all.iter().find(|c| Some(c.service.as_str()) == l["service"].as_str() && Some(c.id.as_str()) == l["id"].as_str()) {
                add(&mut found, &mut seen, c, "Connected on Pawchive".into(), true);
            }
        }
    }

    if found.is_empty() { note = Some(format!("No creator found. Names searched: {}", searched.join(", "))); }

    // Stable, so each group keeps its order.
    found.sort_by_key(|f| !f.2);
    let mut few = 0;
    for (c, why, linked) in found {
        if c.favorited < least { few += 1; continue; }
        // As everywhere on the tab, a creator tagged as AI is left out, and so is one that cannot be checked.
        if !api::creator_is_ai(&c.service, &c.id).is_ok_and(|ai| !ai) { continue; }
        if !send(card(c, why, linked)) { break; }
    }
    if few > 0 { note = Some(format!("{few} creators have fewer favorites than your minimum of {least}")); }
    Ok(note)
}

/// "Find artist" chosen in a menu: whether anyone is found is learnt while the menu stays open.
struct Probe { tag: String, phase: Phase, unseen: u8 }

#[derive(Clone)]
enum Phase {
    /// Just clicked: the search needs the app, so it is started at the end of the frame.
    Wanted,
    Searching,
    Found,
    Nothing(String),
}

type Shared = Arc<Mutex<Probe>>;

fn probe_id() -> egui::Id { egui::Id::new("pawchive_find_probe") }

fn current(ctx: &egui::Context) -> Option<Shared> { ctx.data(|d| d.get_temp(probe_id())) }

/// The "Find artist" entry of a menu. Returns the search, for `browse`, once a creator is found.
pub(super) fn menu_entry(ui: &mut Ui, artists: &[(String, String)]) -> Option<String> {
    // What this menu's search is doing, if it has one.
    let mine = current(ui.ctx()).and_then(|shared| {
        let mut p = shared.lock().ok()?;
        if !artists.iter().any(|a| a.1 == p.tag) { return None; }
        p.unseen = 0;
        Some((p.tag.clone(), p.phase.clone()))
    });
    if let Some((tag, Phase::Found)) = &mine {
        ui.ctx().data_mut(|d| d.remove::<Shared>(probe_id()));
        ui.close_menu();
        return Some(format!("find:{tag}"));
    }
    let busy = matches!(mine, Some((_, Phase::Wanted | Phase::Searching)));
    let title = "      Find artist";
    let mut clicked = None;
    let button = match artists {
        [] => ui.add_enabled(false, egui::Button::new(title)),
        [(shown, tag)] => {
            let button = ui.add_enabled(!busy, egui::Button::new(title)).on_hover_text(shown.as_str());
            if button.clicked() { clicked = Some(tag.clone()); }
            button
        }
        _ => ui.menu_button(title, |ui| {
            menu::roomy(ui, 180.0);
            for (shown, tag) in artists {
                if ui.add_enabled(!busy, egui::Button::new(shown.as_str())).clicked() { clicked = Some(tag.clone()); }
            }
        }).response,
    };
    menu::paint_logo(ui, &button, super::logo());
    match mine {
        Some((_, Phase::Wanted | Phase::Searching)) => { ui.horizontal(|ui| { ui.spinner(); ui.label(RichText::new("Searching Pawchive…").color(MUTED)); }); }
        Some((_, Phase::Nothing(why))) => {
            ui.scope(|ui| {
                ui.set_max_width(240.0);
                ui.add(egui::Label::new(RichText::new(why).size(12.0).color(Color32::from_rgb(230, 190, 100))).wrap());
            });
        }
        _ => {}
    }
    if let Some(tag) = clicked {
        let shared: Shared = Arc::new(Mutex::new(Probe { tag, phase: Phase::Wanted, unseen: 0 }));
        ui.ctx().data_mut(|d| d.insert_temp(probe_id(), shared));
        ui.ctx().request_repaint();
    }
    None
}

impl App {
    /// Run at the end of every frame: starts the search a menu asked for, and forgets it once the menu is closed.
    pub(super) fn tend_artist_probe(&mut self, ctx: &egui::Context) {
        let Some(shared) = current(ctx) else { return };
        let (tag, wanted) = {
            let Ok(mut p) = shared.lock() else { return };
            p.unseen = p.unseen.saturating_add(1);
            // Not drawn for a whole frame: the menu is gone, and nothing should switch tabs later.
            if p.unseen > 1 {
                ctx.data_mut(|d| d.remove::<Shared>(probe_id()));
                return;
            }
            let wanted = matches!(p.phase, Phase::Wanted);
            if wanted {
                p.phase = if self.max_rating < 3 { Phase::Nothing("Pawchive's posts are shown only when the rating includes Explicit".into()) } else { Phase::Searching };
            }
            (p.tag.clone(), wanted && matches!(p.phase, Phase::Searching))
        };
        if !wanted { return; }
        let saved = self.saved_artist(tag.trim());
        let (least, ctx) = (self.pawchive.least(), ctx.clone());
        std::thread::spawn(move || {
            let mut found = false;
            // The first creator is enough: the tab then searches for them all.
            let result = find(tag.trim(), saved, least, |_| { found = true; false });
            if let Ok(mut p) = shared.lock() {
                p.phase = if found { Phase::Found } else {
                    Phase::Nothing(match result {
                        Ok(note) => note.unwrap_or_else(|| "No creator found".into()),
                        Err(e) => format!("The search failed: {e}"),
                    })
                };
            }
            ctx.request_repaint();
        });
    }
}

/// The cards in rows. Returns the search for the creator clicked. The pictures on screen are noted in `visible`,
/// so that the app can let go of the others.
fn list(ui: &mut Ui, cards: &[Card], scale: f32, visible: &mut HashSet<String>) -> Option<String> {
    use egui_phosphor::regular as icon;
    if cards.is_empty() { return None; }
    let mut chosen = None;
    let gap = 14.0;
    let width = ui.available_width() - 24.0;
    let columns = ((width + gap) / (360.0 * scale + gap)).floor().max(1.0);
    let w = ((width - gap * (columns - 1.0)) / columns).min(520.0);
    let columns = columns as usize;
    let h = 190.0;
    let rows = cards.len().div_ceil(columns);
    ui.add_space(10.0);
    let o = ui.cursor().min + vec2(12.0, 0.0);
    ui.allocate_space(vec2(width, rows as f32 * (h + gap)));
    for (n, c) in cards.iter().enumerate() {
        let r = Rect::from_min_size(o + vec2((n % columns) as f32 * (w + gap), (n / columns) as f32 * (h + gap)), vec2(w, h));
        if !ui.is_rect_visible(r) { continue; }
        visible.extend([&c.banner, &c.icon].into_iter().flatten().map(|p| p.0.clone()));
        let resp = ui.interact(r, ui.id().with(("pawchive_artist", &c.service, &c.id)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        let hover = ui.ctx().animate_bool(resp.id, resp.hovered());
        tile_shadow(ui, r, hover);
        ui.painter().rect_filled(r, 14.0, PANEL);
        let banner = Rect::from_min_size(r.min, vec2(w, 96.0));
        let top = egui::Rounding { nw: 14.0, ne: 14.0, sw: 0.0, se: 0.0 };
        match &c.banner {
            Some((uri, bytes, aspect)) => egui::Image::from_bytes(uri.clone(), bytes.clone()).uv(fill_uv(*aspect, banner.width() / banner.height())).rounding(top).paint_at(ui, banner),
            None => { ui.painter().rect_filled(banner, top, Color32::from_rgb(0x46, 0x18, 0x28)); }
        }
        let face = Rect::from_min_size(pos2(r.left() + 16.0, banner.bottom() - 36.0), vec2(72.0, 72.0));
        ui.painter().rect_filled(face.expand(3.0), 39.0, PANEL);
        match &c.icon {
            Some((uri, bytes, aspect)) => egui::Image::from_bytes(uri.clone(), bytes.clone()).uv(fill_uv(*aspect, 1.0)).rounding(36.0).paint_at(ui, face),
            None => {
                ui.painter().rect_filled(face, 36.0, Color32::from_rgb(38, 38, 44));
                ui.painter().text(face.center(), Align2::CENTER_CENTER, icon::USER, FontId::proportional(30.0), MUTED);
            }
        }
        let clip = ui.painter().with_clip_rect(r.shrink2(vec2(12.0, 0.0)).intersect(ui.clip_rect()));
        let x = face.right() + 14.0;
        clip.text(pos2(x, banner.bottom() + 8.0), Align2::LEFT_TOP, &c.name, FontId::proportional(19.0), Color32::WHITE);
        let mut facts = format!("{}  ·  {} {}", c.service, icon::HEART, c.favorited);
        if !c.updated.is_empty() { facts = format!("{facts}  ·  {}", c.updated); }
        clip.text(pos2(x, banner.bottom() + 34.0), Align2::LEFT_TOP, facts, FontId::proportional(12.5), MUTED);
        let (mark, color) = if c.linked { (icon::LINK, Color32::from_rgb(130, 210, 150)) } else { (icon::QUESTION, Color32::from_rgb(230, 190, 100)) };
        // Only "Find artist" has reasons to give.
        if !c.note.is_empty() { clip.text(pos2(r.left() + 16.0, r.bottom() - 14.0), Align2::LEFT_BOTTOM, format!("{mark}  {}", c.note), FontId::proportional(12.0), color); }
        ui.painter().rect_stroke(r, 14.0, egui::Stroke::new(1.0_f32, Color32::from_white_alpha(22 + (60.0 * hover) as u8)));
        if resp.clicked() { chosen = Some(format!("artist:{}/{}", c.service, c.id)); }
        resp.context_menu(|ui| {
            menu::roomy(ui, 190.0);
            let page = format!("{}/{}/user/{}", api::site(), c.service, c.id);
            if ui.button(format!("{}  Open on the site", icon::ARROW_SQUARE_OUT)).clicked() { ui.ctx().open_url(egui::OpenUrl::new_tab(&page)); ui.close_menu(); }
            if ui.button(format!("{}  Copy address", icon::COPY)).clicked() { ui.ctx().copy_text(page); ui.close_menu(); }
        });
    }
    chosen
}

impl App {
    /// What the library's records hold for an artist tag, hidden pictures included.
    pub(super) fn saved_artist(&self, tag: &str) -> Saved {
        let mut saved = Saved { pixiv: cfg!(addon_pixiv) && self.addons.is_on("pixiv"), ..Default::default() };
        let mut seen = HashSet::new();
        // A Pixiv user is known by the artists whose links hold their profile.
        let profile = pixiv_user(tag).map(|id| ("fanbox", id.to_string()));
        let meant = |a: &Value| a["name"] == tag || profile.as_ref().is_some_and(|p| a["urls"].as_array().into_iter().flatten()
            .filter_map(|u| u["url"].as_str()).any(|u| account_of(u).as_ref() == Some(p)));
        for i in self.items.iter().chain(&self.over_rating) {
            for a in i.meta["artists"].as_array().into_iter().flatten().filter(|a| meant(a)) {
                for u in a["urls"].as_array().into_iter().flatten().filter_map(|u| u["url"].as_str()) {
                    if seen.insert(artist_links::key(u)) { saved.links.push(u.to_string()); }
                }
                // The account a picture came from names this artist only when it has no other.
                if i.meta["artists"].as_array().is_some_and(|all| all.len() == 1) {
                    for key in ["user_name", "handle"] {
                        if let Some(n) = i.meta["origin"][key].as_str().map(String::from) {
                            if !saved.names.contains(&n) { saved.names.push(n); }
                        }
                    }
                }
            }
        }
        saved
    }
}

/// Every creator, the most favorited first, as the site's own list has them.
fn popular(all: &[api::Creator]) -> Vec<&api::Creator> {
    let mut found: Vec<&api::Creator> = all.iter().filter(|c| api::safe(&c.service) && api::safe(&c.id)).collect();
    found.sort_by(|a, b| b.favorited.cmp(&a.favorited));
    found
}

/// The creators with the name in theirs: those called exactly that first, then the most favorited.
fn matching<'a>(all: &'a [api::Creator], name: &str) -> Vec<&'a api::Creator> {
    let wanted = squash(name);
    if wanted.is_empty() { return vec![]; }
    let mut found: Vec<(bool, &api::Creator)> = all.iter().filter_map(|c| {
        let called = squash(&c.name);
        (called.contains(&wanted) && api::safe(&c.service) && api::safe(&c.id)).then(|| (called != wanted, c))
    }).collect();
    found.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.favorited.cmp(&a.1.favorited)));
    found.into_iter().map(|f| f.1).collect()
}

enum Msg { Card(Card), Note(String), Next(usize), Failed(String) }

/// Runs a search of the Artists tab. A name search, or the list of everyone, gives a batch of cards, starting at
/// number `skip`.
fn run(asked: &str, skip: usize, least: u64, saved: Saved, tx: &mpsc::Sender<Msg>, ctx: &egui::Context) -> Result<(), String> {
    let send = |card: Card| {
        let sent = tx.send(Msg::Card(card)).is_ok();
        ctx.request_repaint();
        sent
    };
    if let Some(tag) = asked.strip_prefix("find:") {
        if let Some(note) = find(tag.trim(), saved, least, send)? { let _ = tx.send(Msg::Note(note)); }
        return Ok(());
    }
    // A pasted address of a creator, or of one of their posts, means that creator alone.
    let typed = normalize(asked);
    let address = typed.strip_prefix("artist:").filter(|a| a.contains('/')).or_else(|| typed.strip_prefix("post:"));
    let name = typed.strip_prefix("artist:").unwrap_or(&typed);
    let all = api::creators()?;
    let mut list = match address {
        Some(address) => {
            let mut part = address.split('/');
            let (service, id) = (part.next().unwrap_or(""), part.next().unwrap_or(""));
            let found: Vec<&api::Creator> = all.iter().filter(|c| c.service == service && c.id == id && api::safe(service) && api::safe(id)).collect();
            if found.is_empty() { return Err("No creator was found at that address".into()); }
            found
        }
        None if asked.is_empty() => popular(&all),
        None => matching(&all, name),
    };
    let matched = list.len();
    list.retain(|c| c.favorited >= least);
    if list.is_empty() && matched > 0 {
        let _ = tx.send(Msg::Note(format!("{matched} creators have fewer favorites than your minimum of {least}")));
    }
    let (mut at, mut shown, mut unchecked) = (skip.min(list.len()), 0, 0);
    while shown < BATCH && at < list.len() {
        // A few at a time, handed over in order.
        let batch = &list[at..(at + 4).min(list.len())];
        let jobs: Vec<_> = batch.iter().map(|c| {
            let c = (*c).clone();
            // As everywhere on the tab, a creator tagged as AI is left out, and so is one that cannot be checked.
            std::thread::spawn(move || api::creator_is_ai(&c.service, &c.id).map(|ai| (!ai).then(|| card(c, String::new(), false))))
        }).collect();
        for job in jobs {
            match job.join() {
                Ok(Ok(Some(card))) => {
                    if !send(card) { return Ok(()); }
                    shown += 1;
                }
                Ok(Err(_)) => unchecked += 1,
                _ => {}
            }
        }
        at += batch.len();
        if let Some(message) = api::busy() { return Err(message); }
    }
    if unchecked > 0 { let _ = tx.send(Msg::Note(format!("{unchecked} creators are hidden: they could not be checked for AI tags"))); }
    if at < list.len() { let _ = tx.send(Msg::Next(at)); }
    Ok(())
}

/// A suggestion for the search bar: what is shown, and the search it stands for.
type Hint = (String, String);

/// What the Artists tab has searched for and found.
#[derive(Default)]
pub(super) struct Finder {
    typed: String,
    asked: String,
    cards: Vec<Card>,
    rx: Option<mpsc::Receiver<Msg>>,
    error: String,
    note: String,
    /// The search has been sent; it waits while the rating limit hides Pawchive.
    started: bool,
    /// Where the next batch starts, if there is more.
    next: Option<usize>,
    /// The minimum of favorites the results were asked with.
    applied: u64,
    loaded_at: f32,
    round: u64,
    /// The text the suggestions are for.
    word: String,
    hinting: Option<mpsc::Receiver<Result<Vec<Hint>, String>>>,
    hints: Vec<Hint>,
    picked: Option<usize>,
}

impl Finder {
    pub(super) fn searched(&self) -> &str { &self.asked }
}

impl App {
    pub fn open_pawchive_artists(&mut self, ctx: &egui::Context) {
        self.leave_addon_tabs();
        (self.pawchive.on, self.pawchive.artists_on) = (true, true);
        (self.browser.on, self.settings) = (false, false);
        self.pawchive.view = None;
        if self.pawchive.finder.asked.is_empty() { chrome::focus_when_drawn(ctx, egui::Id::new("pawchive_artist_search")); }
    }

    pub(super) fn clear_pawchive_artists(&mut self, ctx: &egui::Context) {
        let f = &mut self.pawchive.finder;
        for c in f.cards.drain(..) {
            for (uri, ..) in [c.banner, c.icon].into_iter().flatten() { ctx.forget_image(&uri); }
        }
        // Dropping the receivers ends the workers.
        *f = Finder { round: f.round + 1, ..Default::default() };
    }

    pub(super) fn search_pawchive_artists(&mut self, ctx: &egui::Context, words: String) {
        let words = words.trim().to_string();
        self.clear_pawchive_artists(ctx);
        let f = &mut self.pawchive.finder;
        (f.typed, f.word, f.asked) = (words.clone(), words.clone(), words);
        self.load_pawchive_artists(ctx, 0);
    }

    fn load_pawchive_artists(&mut self, ctx: &egui::Context, skip: usize) {
        let least = self.pawchive.least;
        self.pawchive.finder.applied = least;
        // Pawchive is shown only when the rating includes Explicit.
        if self.max_rating < 3 { return; }
        let asked = self.pawchive.finder.asked.clone();
        let saved = asked.strip_prefix("find:").map_or_else(Default::default, |tag| self.saved_artist(tag.trim()));
        let (tx, rx) = mpsc::channel();
        let f = &mut self.pawchive.finder;
        (f.rx, f.started, f.next) = (Some(rx), true, None);
        f.error.clear();
        f.note.clear();
        // So that the spinner shows before the first answer.
        ctx.request_repaint();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            if let Err(e) = run(&asked, skip, least, saved, &tx, &ctx) {
                // A retry starts where this batch did.
                let _ = tx.send(Msg::Next(skip));
                let _ = tx.send(Msg::Failed(e));
            }
            drop(tx);
            ctx.request_repaint();
        });
    }

    fn poll_pawchive_artists(&mut self) {
        let f = &mut self.pawchive.finder;
        while let Some(rx) = &f.rx {
            match rx.try_recv() {
                // A retry may send a card again.
                Ok(Msg::Card(card)) => if !f.cards.iter().any(|c| c.service == card.service && c.id == card.id) { f.cards.push(card); },
                Ok(Msg::Note(note)) => f.note = note,
                Ok(Msg::Next(at)) => f.next = Some(at),
                Ok(Msg::Failed(e)) => f.error = e,
                Err(mpsc::TryRecvError::Disconnected) => f.rx = None,
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
        if let Some(answer) = f.hinting.as_ref().and_then(|r| r.try_recv().ok()) {
            f.hinting = None;
            match answer {
                Ok(found) => (f.hints, f.picked) = (found, None),
                Err(e) => self.status = format!("Creator suggestions failed: {e}"),
            }
        }
    }

    /// The search bar of the Artists tab. Returns the search asked for, if one was.
    fn pawchive_artist_bar(&mut self, ui: &mut Ui) -> Option<String> {
        use egui_phosphor::regular as icon;
        let id = egui::Id::new("pawchive_artist_search");
        let f = &mut self.pawchive.finder;
        let mut take = None;
        if ui.memory(|m| m.has_focus(id)) && !f.hints.is_empty() {
            let n = f.hints.len();
            ui.input_mut(|i| {
                if i.consume_key(Modifiers::NONE, Key::ArrowDown) { f.picked = Some(f.picked.map_or(0, |k| (k + 1) % n)); }
                if i.consume_key(Modifiers::NONE, Key::ArrowUp) { f.picked = Some(f.picked.map_or(n - 1, |k| (k + n - 1) % n)); }
                if i.consume_key(Modifiers::NONE, Key::Tab) { take = Some(f.picked.unwrap_or(0)); }
                if f.picked.is_some() && i.consume_key(Modifiers::NONE, Key::Enter) { take = f.picked; }
            });
        }
        let (mut search, mut clear, mut again) = (false, false, false);
        let paste = ui.input(|i| i.events.iter().find_map(|e| if let egui::Event::Paste(t) = e { Some(t.clone()) } else { None })).filter(|t| !t.trim().is_empty());
        let focused = ui.memory(|m| m.has_focus(id));
        let loose_paste = paste.clone().filter(|_| !focused && !ui.ctx().wants_keyboard_input());
        let pasted = paste.is_some() && focused;

        ui.add_space(14.0);
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            let width = ui.available_width() - 8.0;
            let bar = egui::Frame::none()
                .fill(Color32::from_rgba_unmultiplied(10, 10, 14, 225))
                .stroke(egui::Stroke::new(1.0_f32, Color32::from_white_alpha(22)))
                .rounding(14.0)
                .inner_margin(egui::Margin::symmetric(16.0, 8.0))
                .show(ui, |ui| ui.allocate_ui_with_layout(vec2(width - 32.0, 36.0), egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.set_min_width(width - 32.0);
                    ui.spacing_mut().interact_size.y = 36.0;
                    view::tile_scale(ui, &mut self.tile_scale);
                    ui.separator();
                    ui.scope(|ui| {
                        ui.visuals_mut().widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
                        let least = ui.add(egui::DragValue::new(&mut self.pawchive.least).range(0..=1_000_000u64).speed(10.0)
                            .prefix(format!("{}  ", icon::HEART)).suffix("+"))
                            .on_hover_text("Only creators with at least this many favorites. Drag or click to type; right-click for any");
                        if view::reset_click(ui, &least) { self.pawchive.least = 0; }
                        // Searched again once the number is settled, not at every step of a drag.
                        let f = &self.pawchive.finder;
                        if !least.dragged() && !least.has_focus() && f.started && self.pawchive.least != f.applied { again = true; }
                    });
                    ui.separator();
                    let f = &mut self.pawchive.finder;
                    if (!f.typed.is_empty() || !f.asked.is_empty()) && ui.add(egui::Button::new(RichText::new(icon::X).size(19.0)).frame(false).min_size(vec2(36.0, 36.0))).on_hover_text("Clear search (or right-click the bar)").clicked() {
                        clear = true;
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.label(RichText::new(icon::MAGNIFYING_GLASS).size(22.0));
                        let typed = ui.fonts(|fonts| fonts.layout_no_wrap(f.typed.clone(), FontId::proportional(18.0), Color32::WHITE).size().x);
                        let room = if f.hints.is_empty() { ui.available_width() } else { (typed + 14.0).min(ui.available_width() * 0.6) };
                        chrome::search_caret(ui, id);
                        let r = ui.add(egui::TextEdit::singleline(&mut f.typed).id(id).lock_focus(true).frame(false)
                            .font(FontId::proportional(18.0)).hint_text("Search Pawchive artists by name, or paste a creator address").desired_width(room).min_size(vec2(room, 36.0))
                            .vertical_align(egui::Align::Center));
                        if take.is_none() && r.lost_focus() && ui.input(|x| x.key_pressed(Key::Enter)) { search = true; }
                        if !f.hints.is_empty() { chrome::suggestion_divider(ui); }
                        ui.spacing_mut().item_spacing.x = 4.0;
                        for (k, (shown, _)) in f.hints.iter().enumerate() {
                            if k > 0 && ui.available_width() < 170.0 { break; }
                            let next = k == f.picked.unwrap_or(0);
                            if chrome::suggestion(ui, shown, chrome::tint("artist"), next).clicked() { take = Some(k); }
                            if next { ui.label(RichText::new("Tab").size(11.0).color(MUTED)); ui.add_space(8.0); }
                        }
                    });
                }));
            chrome::search_outline(ui, bar.response.rect, id);
            clear |= ui.rect_contains_pointer(bar.response.rect) && !view::over_reset_button(ui.ctx()) && ui.input(|i| i.pointer.secondary_clicked());
        });
        ui.add_space(6.0);
        if clear {
            // With nothing searched for, the list stays as it is.
            let f = &self.pawchive.finder;
            if !f.typed.is_empty() || !f.asked.is_empty() { self.clear_pawchive_artists(ui.ctx()); }
            ui.memory_mut(|m| m.request_focus(id));
            return None;
        }
        let f = &mut self.pawchive.finder;
        if let Some(text) = loose_paste {
            f.typed = text.trim().to_string();
            ui.memory_mut(|m| m.request_focus(id));
            search = true;
        } else if pasted {
            search = true;
        }
        if let Some((_, word)) = take.and_then(|k| f.hints.get(k)) {
            f.typed = word.clone();
            search = true;
        }

        let word = f.typed.trim().to_string();
        if word != f.word {
            (f.word, f.hinting, f.picked) = (word, None, None);
            f.hints.clear();
            let name = f.word.strip_prefix("artist:").unwrap_or(&f.word).to_string();
            if name.chars().count() >= 2 && !name.contains('/') && !name.starts_with("find:") {
                // The creator list is fetched once, so asking at each letter is only the first time a request.
                let (tx, rx) = mpsc::channel();
                let ctx = ui.ctx().clone();
                f.hinting = Some(rx);
                std::thread::spawn(move || {
                    let found: Result<Vec<Hint>, String> = api::creators().map(|all| matching(&all, &name).into_iter().take(5)
                        .map(|c| (format!("{} ({})", c.name, c.service), format!("artist:{}/{}", c.service, c.id))).collect());
                    let _ = tx.send(found);
                    ctx.request_repaint();
                });
            }
        }
        if search { Some(f.typed.clone()) } else { again.then(|| f.asked.clone()) }
    }

    pub fn pawchive_artists_page(&mut self, ctx: &egui::Context) {
        if api::domain().is_empty() {
            if crate::settings::no_domain(ctx) { (self.settings, self.browser.on, self.pawchive.on) = (true, false, false); self.settings_section = crate::settings::Section::Addon("pawchive"); }
            return;
        }
        self.poll_pawchive_artists();
        egui::CentralPanel::default().show(ctx, |ui| {
            let go = self.pawchive_artist_bar(ui);
            let (mut chosen, mut more, mut empty) = (None, false, None);
            let out = egui::ScrollArea::vertical().id_salt(("pawchive_artists", self.pawchive.finder.round)).auto_shrink(false).show(ui, |ui| {
                if self.max_rating < 3 {
                    ui.add_space(60.0);
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new("Pawchive posts are unrated, so they show only when the rating limit is Explicit.").size(18.0));
                        if ui.button("Settings").clicked() { (self.settings, self.browser.on, self.pawchive.on) = (true, false, false); self.settings_section = crate::settings::Section::Addon("pawchive"); }
                    });
                    return;
                }
                let f = &self.pawchive.finder;
                chosen = list(ui, &f.cards, self.tile_scale, &mut self.visible);
                if !f.note.is_empty() { ui.label(RichText::new(&f.note).color(MUTED)); }
                if !f.error.is_empty() {
                    ui.colored_label(Color32::LIGHT_RED, format!("Could not search: {}.", f.error));
                    if ui.button("Retry").clicked() { more = true; }
                } else if f.rx.is_some() {
                    ui.spinner();
                } else if f.next.is_some() {
                    if ui.button("Load more").clicked() { more = true; }
                } else if f.started && f.cards.is_empty() {
                    let (heading, detail, buttons): (_, _, &[&str]) = if f.asked.is_empty() {
                        ("No artists to show".to_string(), "Try a lower minimum of favorites.", &[])
                    } else {
                        (format!("No artists for “{}”", f.asked), "Check the spelling or use fewer words.", &["Edit search", "Clear search"])
                    };
                    empty = recent::nothing(ui, egui_phosphor::regular::MAGNIFYING_GLASS, &heading, detail, buttons);
                }
            });

            let f = &self.pawchive.finder;
            let at = out.state.offset.y;
            let bottom = at + out.inner_rect.height() >= out.content_size.y - 200.0;
            if bottom && at > f.loaded_at + 1.0 && f.rx.is_none() && f.error.is_empty() && f.next.is_some() { more = true; }
            // The list of everyone when the tab is first shown, or a search the rating limit held back.
            let waiting = !f.started && self.max_rating >= 3;
            if waiting || (more && f.rx.is_none()) {
                let skip = f.next.unwrap_or(0);
                self.pawchive.finder.loaded_at = at;
                self.load_pawchive_artists(ui.ctx(), skip);
            }
            if let Some(button) = empty {
                if button == 1 { self.clear_pawchive_artists(ui.ctx()); }
                ui.memory_mut(|m| m.request_focus(egui::Id::new("pawchive_artist_search")));
            }
            if let Some(words) = go { self.search_pawchive_artists(ui.ctx(), words); }
            // An artist's posts are on the Browser tab.
            if let Some(search) = chosen {
                self.pawchive.artists_on = false;
                self.pawchive_search_again(ui.ctx(), search);
            }
        });
    }
}
