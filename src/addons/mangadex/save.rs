//! Save Chapter: one worker downloads the queued chapters one after another, tags them and leaves each in
//! `inbox/mangadex/`, where `store::import` takes it.
use eframe::egui;
use crate::{player, tagger};
use serde_json::{json, Value};
use std::{collections::HashMap, path::{Path, PathBuf}, sync::{atomic::{AtomicBool, Ordering}, mpsc, Arc, Mutex}, time::Duration};
use super::{api::{self, Title}, chapters::Chapter, store};

#[derive(Clone)]
pub enum State {
    Queued,
    Busy(Arc<player::Progress>),
    /// In the inbox, waiting for the import.
    Done,
    Missing,
    Failed(String),
}

struct Job { title: Title, chapter: Chapter, inbox: PathBuf, lib: PathBuf }

#[derive(Default)]
pub struct Queue {
    send: Option<mpsc::Sender<Job>>,
    pub states: Arc<Mutex<HashMap<String, State>>>,
    stop: Arc<AtomicBool>,
    /// Set by the worker when the inbox has something new.
    pub arrived: Arc<AtomicBool>,
}

impl Drop for Queue {
    fn drop(&mut self) { self.stop.store(true, Ordering::Relaxed); }
}

impl Queue {
    pub fn state(&self, chapter: &str) -> Option<State> { self.states.lock().ok()?.get(chapter).cloned() }

    fn set(states: &Mutex<HashMap<String, State>>, id: &str, state: State) {
        if let Ok(mut s) = states.lock() { s.insert(id.to_string(), state); }
    }

    pub fn add(&mut self, ctx: &egui::Context, title: &Title, chapter: &Chapter, inbox: &Path, lib: &Path) {
        if matches!(self.state(&chapter.id), Some(State::Queued | State::Busy(_) | State::Done)) { return; }
        Self::set(&self.states, &chapter.id, State::Queued);
        let job = Job { title: title.clone(), chapter: chapter.clone(), inbox: inbox.into(), lib: lib.into() };
        let (states, stop, arrived, ctx) = (self.states.clone(), self.stop.clone(), self.arrived.clone(), ctx.clone());
        let send = self.send.get_or_insert_with(|| {
            let (send, receive) = mpsc::channel::<Job>();
            std::thread::spawn(move || {
                let mut first = true;
                for job in receive {
                    // A pause between two chapters.
                    if !first { std::thread::sleep(Duration::from_secs(5)); }
                    first = false;
                    if stop.load(Ordering::Relaxed) { return; }
                    let progress = Arc::new(player::Progress::default());
                    Queue::set(&states, &job.chapter.id, State::Busy(progress.clone()));
                    ctx.request_repaint();
                    let state = match save(&job, &progress, &stop) {
                        Ok(true) => { arrived.store(true, Ordering::Relaxed); State::Done }
                        Ok(false) => State::Missing,
                        Err(e) => State::Failed(e),
                    };
                    Queue::set(&states, &job.chapter.id, state);
                    ctx.request_repaint();
                }
            });
            send
        });
        let _ = send.send(job);
    }
}

/// A file written into the inbox folder, as (name, md5, width, height).
fn put(folder: &Path, stem: String, url: &str, data: &[u8]) -> Result<Value, String> {
    let ext = url.rsplit_once('.').map(|x| x.1.to_lowercase()).filter(|e| matches!(e.as_str(), "jpg" | "jpeg" | "png" | "gif" | "webp")).ok_or("A page is not a picture")?;
    let (w, h) = image::ImageReader::new(std::io::Cursor::new(data)).with_guessed_format().ok().and_then(|r| r.into_dimensions().ok()).ok_or("A page is not a picture")?;
    let name = format!("{stem}.{ext}");
    std::fs::write(folder.join(&name), data).map_err(|e| format!("Could not write to the inbox: {e}"))?;
    Ok(json!([name, format!("{:x}", md5::compute(data)), w, h]))
}

/// Ok(false) when the tag model is needed and missing.
fn save(job: &Job, progress: &player::Progress, stop: &AtomicBool) -> Result<bool, String> {
    if !tagger::ready() { return Ok(false); }
    let (t, c) = (&job.title, &job.chapter);
    let id = store::item_id(&t.id);
    let folder = job.inbox.join("mangadex").join(format!("{}-{}", t.id, c.id));
    std::fs::create_dir_all(&folder).map_err(|e| format!("Could not write to the inbox: {e}"))?;
    let (urls, _) = api::pages(&c.id)?;
    if urls.len() < c.pages as usize { return Err("MangaDex did not list every page".into()); }
    let (mut pages, mut bytes) = (vec![], vec![]);
    for (n, url) in urls.iter().enumerate() {
        if stop.load(Ordering::Relaxed) { return Err("Cancelled".into()); }
        progress.set(n as u64, urls.len() as u64);
        std::thread::sleep(Duration::from_millis(300));
        // One more try with fresh addresses: they last only 15 minutes.
        let data = match api::file(url) {
            Ok(d) => d,
            Err(_) => { let fresh = api::pages(&c.id)?.0; api::file(fresh.get(n).ok_or("A page is gone")?)? }
        };
        pages.push(put(&folder, format!("{id}_c{}_p{}", c.id, n + 1), url, &data)?);
        bytes.push(data);
    }
    let cover_url = api::cover_url(&t.id, &t.cover, None)?;
    let cover_data = api::file(&cover_url)?;
    let cover = put(&folder, format!("{id}_cover"), &cover_url, &cover_data)?;

    let mut seen: Vec<&[u8]> = tagger::quarters(bytes.len()).into_iter().map(|n| bytes[n].as_slice()).collect();
    if store::chapters(&job.lib, &t.id).is_empty() { seen.push(&cover_data); }
    let guess = tagger::predict_all(&seen)?;
    let form = |n: &str| n.trim().to_lowercase().split_whitespace().collect::<Vec<_>>().join("_");
    let artists: Vec<String> = t.authors.iter().map(|a| form(a)).filter(|a| !a.is_empty()).collect();
    let ask: Vec<String> = guess.tags.iter().map(|t| t.0.clone()).collect();
    // Waits on Danbooru: without its answer nothing is saved.
    let known = tagger::known(&ask).map_err(|e| format!("Could not check the tags with Danbooru: {e}"))?;
    let tags: Vec<Value> = guess.tags.iter().filter_map(|(name, p, _)| {
        let cat = known.get(name).filter(|c| !matches!(**c, "artist" | "meta"))?;
        Some(json!([name, cat, (p * 100.0).round()]))
    }).collect();
    let theirs = match t.rating.as_str() { "safe" => "g", "suggestive" => "s", "erotica" => "q", _ => "e" };

    let record = json!({
        "title": { "manga": t.id, "name": t.name, "artists": artists, "rating": theirs, "source": format!("{}/title/{}", api::site(), t.id), "cover": cover },
        "chapter": { "id": c.id, "number": c.number, "volume": c.volume, "title": c.title, "lang": c.lang, "group": c.group, "published": c.published,
            "pages": pages, "tags": tags, "rating": guess.rating },
    });
    // Written last and all at once, so the import never sees half a folder.
    let write = || -> std::io::Result<()> {
        std::fs::write(folder.join("chapter.tmp"), serde_json::to_vec_pretty(&record)?)?;
        std::fs::rename(folder.join("chapter.tmp"), folder.join("chapter.json"))
    };
    write().map_err(|e| format!("Could not write to the inbox: {e}"))?;
    progress.complete();
    Ok(true)
}
