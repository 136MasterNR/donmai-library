//! Completing a manga that is only partly in the library: the remaining pictures are downloaded from Pixiv and
//! merged into one of the pictures already saved, which becomes the manga's post. The result goes through the
//! inbox like any save, under the same ID, so the import keeps what the user added to it.
use crate::{artist_links, library::{extra_pages, image_path, write_pages, Item}, player};
use super::api;
use serde_json::{json, Value};
use std::{collections::{HashMap, HashSet}, path::Path};

/// The Pixiv artwork a library picture came from, and which of its pictures it is, counted from 0.
fn origin_of(i: &Item) -> (Option<u64>, usize) {
    let source = i.s("source");
    let name = source.rsplit('/').next().unwrap_or("");
    let digits = |s: &str| s.chars().take_while(char::is_ascii_digit).collect::<String>().parse::<u64>().ok();
    let page = name.split_once("_p").and_then(|(_, rest)| digits(rest)).map_or(0, |n| n as usize);
    let linked = |address: &str| ["/artworks/", "illust_id="].iter().find_map(|m| address.split_once(*m).and_then(|x| digits(x.1)));
    let from_source = if source.contains("/img-original/") || source.contains("/img-master/") { digits(name) }
        // Fanbox posts live under Pixiv's domain too, and their numbers are not artworks.
        else if crate::domains::name_of(source) == "pixiv" && !source.contains("fanbox") { linked(source).or_else(|| digits(name)) }
        else { None };
    // A save from the Pixiv tab with Danbooru's details keeps Danbooru's source, which can be anywhere:
    // the artwork it was saved from is only in `saved_from`.
    let saved_from = Some(i.s("saved_from")).filter(|s| crate::domains::name_of(s) == "pixiv").and_then(linked);
    let recorded = i.meta["pixiv_id"].as_u64().or_else(|| i.meta["origin"]["id"].as_u64().filter(|_| i.meta["origin"]["site"] == "pixiv")).or(saved_from);
    (recorded.or(from_source), page)
}

/// Which library pictures belong to which Pixiv artwork.
#[derive(Default)]
pub struct Works {
    by_artwork: HashMap<u64, Vec<u64>>,
    /// Each picture's number of pages, and which page of its artwork its first one is.
    items: HashMap<u64, (usize, usize)>,
    /// The videos of each artwork.
    videos: HashMap<u64, Vec<u64>>,
}

impl Works {
    pub fn new<'a>(library: impl Iterator<Item = &'a Item>) -> Self {
        let mut works = Works::default();
        for i in library {
            let (artwork, page) = origin_of(i);
            // Videos (animations) have no pages.
            if player::is_video(i.s("file")) {
                if let Some(a) = artwork { works.videos.entry(a).or_default().push(i.id); }
                continue;
            }
            if let Some(a) = artwork { works.by_artwork.entry(a).or_default().push(i.id); }
            works.items.insert(i.id, (i.pages().len() + 1, page));
        }
        works
    }

    /// The library pictures of an artwork. `also` are IDs known to be of it, whatever their record says.
    pub fn of(&self, artwork: u64, also: [Option<u64>; 2], gone: &HashSet<u64>) -> Vec<u64> {
        let mut ids: Vec<u64> = self.by_artwork.get(&artwork).into_iter().flatten().copied().chain(also.into_iter().flatten())
            .filter(|id| self.items.contains_key(id) && !gone.contains(id)).collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    /// Whether the library has all of an artwork of `count` pictures, `ids` being its saved ones.
    pub fn complete(&self, artwork: u64, ids: &[u64], count: usize, gone: &HashSet<u64>) -> bool {
        ids.iter().any(|id| self.items[id].0 >= count) || self.videos.get(&artwork).into_iter().flatten().any(|id| !gone.contains(id))
    }

    /// The picture to complete, when the artwork has `count` pictures, some are saved, and none of those
    /// saved holds them all: the one with the most pages, then the earliest page.
    pub fn partial(&self, ids: &[u64], count: usize) -> Option<u64> {
        if ids.iter().any(|id| self.items[id].0 >= count) { return None; }
        ids.iter().copied().max_by_key(|id| (self.items[id].0, std::cmp::Reverse(self.items[id].1)))
    }
}

/// Downloads the artwork and writes the completed manga into the inbox. `target` is the saved picture it grows
/// from, which stays the first page and keeps the tags. `others` are further saved pictures of the artwork;
/// those that are exact copies of a page are folded into the manga by the import.
pub fn run(pixiv_id: u64, target: Item, others: Vec<Item>, lib: &Path, inbox: &Path, cookie: &str, progress: &player::Progress) -> Result<String, String> {
    let first = std::fs::read(image_path(lib, &target)).map_err(|e| format!("Could not read the saved picture: {e}"))?;
    let md5 = format!("{:x}", md5::compute(&first));
    let mut all = vec![];
    for page in api::pages(pixiv_id, cookie)? {
        let ext = page.url.rsplit_once('.').ok_or("The file has no extension")?.1.to_string();
        all.push((api::download(&page.url, crate::browser::MAX_FILE + 1, progress)?, ext));
    }
    if all.len() < 2 { return Err("Pixiv lists only one picture".into()); }
    let sums: Vec<String> = all.iter().map(|p| format!("{:x}", md5::compute(&p.0))).collect();
    // The page the saved picture is: the same file, else what its source says.
    let own = sums.iter().position(|s| *s == md5).unwrap_or_else(|| origin_of(&target).1.min(all.len() - 1));
    all.remove(own);
    let absorb: Vec<u64> = others.iter().filter(|o| o.id != target.id && o.pages().is_empty()
        && sums.iter().enumerate().any(|(n, s)| n != own && s.eq_ignore_ascii_case(o.s("md5")))).map(|o| o.id).collect();
    let added = (all.len() + 1).saturating_sub(target.pages().len() + 1);
    let (files, page_meta) = extra_pages(target.id, all)?;
    let file = target.s("file").to_string();
    let mut meta: Value = target.meta.clone();
    meta["post_id"] = json!(target.id);
    meta["md5"] = json!(md5);
    meta["pixiv_id"] = json!(pixiv_id);
    meta["absorb"] = json!(absorb);
    // Pictures saved before links were kept get them now.
    let mut artists = meta["artists"].as_array().cloned().unwrap_or_default();
    let names: Vec<String> = artists.iter().filter_map(|a| a["name"].as_str().map(String::from)).collect();
    let user = api::user_of_work(pixiv_id, cookie).unwrap_or_default();
    let (account, _) = api::account(&user, cookie);
    // Only Danbooru's artists are looked up there; a name taken from Pixiv could be someone else's.
    let looked_up = meta["origin"]["artist_from"] != "pixiv";
    let (linked, _) = if looked_up { artist_links::records(names.iter().map(String::as_str), None) } else { (vec![], None) };
    for artist in &mut artists {
        let mut urls = artist["urls"].as_array().cloned().unwrap_or_default();
        if let Some(found) = linked.iter().find(|l| l["name"] == artist["name"]) {
            artist_links::merge(&mut urls, found["urls"].as_array().map_or(&[][..], Vec::as_slice));
        }
        artist["urls"] = urls.into();
    }
    artist_links::attach(&mut artists, &account);
    meta["artists"] = json!(artists);
    if let (Some(m), Some(x)) = (meta.as_object_mut(), page_meta.as_object()) { m.extend(x.clone()); }

    let write = || -> std::io::Result<()> {
        std::fs::create_dir_all(inbox)?;
        write_pages(inbox, &files)?;
        std::fs::write(inbox.join(&file), &first)?;
        // Last and all at once, as in every save.
        let tmp = inbox.join(format!("{}.json.tmp", target.id));
        std::fs::write(&tmp, serde_json::to_vec_pretty(&meta)?)?;
        std::fs::rename(tmp, inbox.join(format!("{}.json", target.id)))
    };
    write().map_err(|e| format!("Could not write to the inbox: {e}"))?;
    let merged = match absorb.len() { 0 => String::new(), n => format!("; {n} separately saved page(s) are merged into it and marked deleted") };
    Ok(format!("Updating Pixiv #{pixiv_id}: {added} more page(s){merged}"))
}
