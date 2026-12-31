//! An artist's external links (Fanbox, Patreon, SubscribeStar, Pixiv and so on). A record keeps them beside the
//! artist's tag, in `artists[].urls`, and the import files them under that tag in the database.
use crate::{browser, tagcache};
use serde_json::{json, Value};

/// The account a picture was saved from, such as a Pixiv profile, with the links its owner lists there.
#[derive(Default)]
pub struct Account {
    /// The account's own address, which tells whose it is when a picture has several artists.
    pub home: String,
    /// Every link of it, `home` among them, as entries of a record's `urls`.
    pub links: Vec<Value>,
}

/// An entry of a record's `urls`.
pub fn link(url: &str) -> Value { json!({ "url": url, "active": true }) }

/// The same page written differently gives the same key.
pub fn key(url: &str) -> String {
    let url = url.trim().to_lowercase();
    let url = url.split_once("://").map_or(url.as_str(), |x| x.1);
    let url = url.split('#').next().unwrap_or("");
    let (path, query) = url.split_once('?').unwrap_or((url, ""));
    let mut path = path.trim_start_matches("www.").trim_end_matches('/').to_string();
    if let Some(rest) = path.strip_prefix("twitter.com/") { path = format!("x.com/{rest}"); }
    if let Some((host, rest)) = path.split_once('/').filter(|(host, _)| crate::domains::split(host).1 == "pixiv") {
        let rest = rest.strip_prefix("en/").unwrap_or(rest);
        if rest == "member.php" {
            if let Some(id) = query.split('&').find_map(|p| p.strip_prefix("id=")) { return format!("{host}/users/{id}"); }
        }
        path = format!("{host}/{rest}");
    }
    let query: Vec<&str> = query.split('&').filter(|p| !p.is_empty() && !p.starts_with("utm_")).collect();
    if query.is_empty() { path } else { format!("{path}?{}", query.join("&")) }
}

/// Adds the links that are not there yet. The first spelling of a page, and its `active` mark, are kept.
pub fn merge(into: &mut Vec<Value>, more: &[Value]) {
    let mut have: std::collections::HashSet<String> = into.iter().filter_map(|u| u["url"].as_str()).map(key).collect();
    for u in more {
        let Some(url) = u["url"].as_str().filter(|u| u.starts_with("http://") || u.starts_with("https://")) else { continue };
        if have.insert(key(url)) { into.push(u.clone()); }
    }
}

/// What Danbooru has on the artist with exactly this tag: `name`, `other_names` and `urls`. Null when it has none.
/// Kept for a week, as many pictures saved in a row are by one artist.
pub fn danbooru_artist(name: &str) -> Result<Value, String> {
    if let Some(known) = tagcache::get("dan:artist", name) { return Ok(known); }
    let found = browser::api("artists.json", &[("search[name]", name), ("search[is_deleted]", "false"), ("only", "name,other_names,urls[url,is_active]")])?;
    let found = found.as_array().ok_or("Unexpected answer from the artist list")?;
    let entry = found.iter().find(|a| a["name"].as_str() == Some(name)).cloned().unwrap_or(Value::Null);
    tagcache::put("dan:artist", name, entry.clone());
    Ok(entry)
}

/// The links of a Danbooru artist's entry, as entries of a record's `urls`.
pub fn urls_of(artist: &Value) -> Vec<Value> {
    artist["urls"].as_array().into_iter().flatten()
        .filter_map(|u| Some(json!({ "url": u["url"].as_str()?, "active": u["is_active"].as_bool().unwrap_or(true) })))
        .collect()
}

/// Adds an account's links to the artist who owns it: the only artist, else the one who already lists it.
/// With several artists and none of them listing it, nobody is given the links.
pub fn attach(artists: &mut [Value], account: &Account) {
    let home = key(&account.home);
    let owner = if artists.len() == 1 { Some(0) } else {
        artists.iter().position(|a| a["urls"].as_array().into_iter().flatten().any(|u| u["url"].as_str().is_some_and(|u| key(u) == home)))
    };
    let Some(artist) = owner.and_then(|n| artists.get_mut(n)) else { return };
    let mut urls = artist["urls"].as_array().cloned().unwrap_or_default();
    merge(&mut urls, &account.links);
    artist["urls"] = urls.into();
}

/// The `artists` of a record: each tag with Danbooru's links for it, and the account's links on its owner.
/// A failed lookup only leaves links out, and is returned as a warning.
pub fn records<'a>(names: impl Iterator<Item = &'a str>, account: Option<&Account>) -> (Vec<Value>, Option<String>) {
    let mut warning = None;
    let mut artists: Vec<Value> = names.map(|name| {
        let urls = match danbooru_artist(name) {
            Ok(a) => urls_of(&a),
            Err(e) => { warning = Some(format!("the links of {name} could not be read from Danbooru: {e}")); vec![] }
        };
        json!({ "name": name, "urls": urls })
    }).collect();
    if let Some(account) = account { attach(&mut artists, account); }
    (artists, warning)
}
