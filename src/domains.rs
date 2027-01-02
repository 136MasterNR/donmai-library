//! The addresses of the add-ons' sites. None is built in: each is the one typed in Settings, and until then
//! nothing is asked of the site. Kept here, outside the add-ons, because links and saved records are read
//! whether an add-on is on or off.
use std::sync::RwLock;

/// What a tab says, and a request fails with, when its address has not been typed.
pub const NOT_FOUND: &str = "Domain not found";

#[derive(Clone, Copy)]
pub enum Site { Pixiv, Nhentai, Pawchive, Fanbox, Mangadex }

static TYPED: RwLock<[String; 5]> = RwLock::new([String::new(), String::new(), String::new(), String::new(), String::new()]);

/// A typed domain or address as a bare host name; empty for an unusable one.
pub fn clean(text: &str) -> String {
    let text = text.trim().to_ascii_lowercase();
    let text = text.split_once("://").map_or(text.as_str(), |x| x.1);
    let host = text.split(['/', '?', '#']).next().unwrap_or("").trim_matches('.');
    let host = host.strip_prefix("www.").unwrap_or(host);
    let usable = host.contains(['.', ':']) && host.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':'));
    if usable { host.to_string() } else { String::new() }
}

pub fn set(site: Site, text: &str) {
    if let Ok(mut all) = TYPED.write() { all[site as usize] = clean(text); }
}

/// The host name typed for a site; empty for none.
pub fn get(site: Site) -> String { TYPED.read().map(|all| all[site as usize].clone()).unwrap_or_default() }

/// Takes the addresses saved in the config file.
pub fn load(cfg: &serde_json::Value) {
    for (site, key) in [(Site::Pixiv, "pixiv_domain"), (Site::Nhentai, "nhentai_url"), (Site::Pawchive, "pawchive_domain"), (Site::Fanbox, "fanbox_domain"), (Site::Mangadex, "mangadex_domain")] {
        set(site, cfg[key].as_str().unwrap_or_default());
    }
}

/// A host name as what comes before the site's name, and that name: the label before the last one.
pub fn split(host: &str) -> (&str, &str) {
    let Some((rest, _)) = host.rsplit_once('.') else { return ("", host) };
    rest.rsplit_once('.').unwrap_or(("", rest))
}

/// The site's name in an address, such as the middle of "www.example.com".
pub fn name_of(address: &str) -> &str {
    let address = address.split_once("://").map_or(address, |x| x.1);
    split(address.split(['/', '?', '#']).next().unwrap_or("")).1
}
