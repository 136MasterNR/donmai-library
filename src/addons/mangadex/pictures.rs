//! Small pictures for tiles and chapter cards, fetched by a few workers. Only what was on screen in the last
//! frame drawn is fetched, in the order it was drawn. Shrunk and kept on disk, so each is fetched once.
use eframe::egui;
use std::{collections::{HashMap, HashSet}, path::PathBuf, sync::{atomic::{AtomicBool, Ordering}, Arc, Mutex}, time::{Duration, Instant}};
use super::{api, chapters::{self, Chapter}};

const WORKERS: usize = 3;
const TRIES: u32 = 4;

#[derive(Clone, PartialEq, Eq, Hash)]
pub enum Want {
    /// A title's chapter list, and page 1 of its first chapter, for its tile.
    Back(String),
    /// Page `n` of a chapter, for its card.
    Card(String, usize),
}

#[derive(Clone)]
pub struct Got {
    pub picture: Option<Arc<[u8]>>,
    /// The chapter list, for a tile.
    pub feed: Option<Arc<Vec<Chapter>>>,
}

struct Job { want: Want, stamp: f64, tries: u32, after: Instant }

#[derive(Default)]
struct Shared {
    /// The time of the last frame that asked for anything.
    now: f64,
    jobs: Vec<Job>,
    busy: HashSet<Want>,
    got: HashMap<Want, Got>,
    /// Fetched, or given up on.
    done: HashSet<Want>,
}

#[derive(Default)]
pub struct Pictures {
    shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
    started: bool,
}

impl Drop for Pictures {
    fn drop(&mut self) { self.stop.store(true, Ordering::Relaxed); }
}

fn path(chapter: &str, n: usize) -> PathBuf { dirs::cache_dir().unwrap_or_default().join("donmai-library-mangadex").join(format!("{chapter}-{n}.jpg")) }

/// MangaDex has no page thumbnails, so the data-saver page is shrunk here.
fn shrink(data: &[u8]) -> Option<Vec<u8>> {
    let small = image::load_from_memory(data).ok()?.thumbnail(720, 720).into_rgb8();
    let mut out = vec![];
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85).encode_image(&small).ok()?;
    Some(out)
}

fn card(chapter: &str, n: usize) -> Option<Arc<[u8]>> {
    let file = path(chapter, n);
    if let Ok(b) = std::fs::read(&file) { return Some(b.into()); }
    let (_, small) = api::pages_background(chapter).ok()?;
    let data = api::file(small.get(n)?).ok()?;
    let data = shrink(&data).unwrap_or(data);
    if let Some(dir) = file.parent() { let _ = std::fs::create_dir_all(dir); }
    let _ = std::fs::write(file, &data);
    Some(data.into())
}

/// What was found, and whether that is all there is to find.
fn fetch(want: &Want) -> (Got, bool) {
    match want {
        Want::Card(chapter, n) => {
            let picture = card(chapter, *n);
            let ok = picture.is_some();
            (Got { picture, feed: None }, ok)
        }
        Want::Back(manga) => {
            let Ok(feed) = api::feed(manga) else { return (Got { picture: None, feed: None }, false) };
            let slots = chapters::slots(feed.clone());
            let lang = chapters::language(&slots, "en", "");
            let first = slots.iter().find_map(|s| s.pick(&lang, "", &|_| false));
            let picture = first.and_then(|c| card(&c.id, 0));
            let ok = first.is_none() || picture.is_some();
            (Got { picture, feed: Some(Arc::new(feed)) }, ok)
        }
    }
}

fn work(shared: Arc<Mutex<Shared>>, stop: Arc<AtomicBool>, ctx: egui::Context) {
    while !stop.load(Ordering::Relaxed) {
        let next = if api::busy().is_some() { None } else {
            shared.lock().ok().and_then(|mut s| {
                let now = s.now;
                let k = s.jobs.iter().position(|j| j.stamp >= now && j.after <= Instant::now())?;
                let job = s.jobs.remove(k);
                s.busy.insert(job.want.clone());
                Some(job)
            })
        };
        let Some(mut job) = next else { std::thread::sleep(Duration::from_millis(100)); continue };
        let (mut found, ok) = fetch(&job.want);
        if let Ok(mut s) = shared.lock() {
            s.busy.remove(&job.want);
            if found.feed.is_none() { found.feed = s.got.get(&job.want).and_then(|g| g.feed.clone()); }
            s.got.insert(job.want.clone(), found);
            if ok || job.tries + 1 >= TRIES {
                s.done.insert(job.want);
            } else {
                job.tries += 1;
                job.after = Instant::now() + Duration::from_secs(5 * u64::from(job.tries));
                s.jobs.push(job);
            }
        }
        ctx.request_repaint();
    }
}

impl Pictures {
    /// Call only for what is on screen.
    pub fn get(&mut self, ctx: &egui::Context, want: Want) -> Option<Got> {
        if !self.started {
            self.started = true;
            for _ in 0..WORKERS {
                let (shared, stop, ctx) = (self.shared.clone(), self.stop.clone(), ctx.clone());
                std::thread::spawn(move || work(shared, stop, ctx));
            }
        }
        let now = ctx.input(|i| i.time);
        let mut guard = self.shared.lock().ok()?;
        let s = &mut *guard;
        s.now = now;
        if !s.done.contains(&want) {
            match s.jobs.iter_mut().find(|j| j.want == want) {
                Some(job) => job.stamp = now,
                None => if !s.busy.contains(&want) { s.jobs.push(Job { want: want.clone(), stamp: now, tries: 0, after: Instant::now() }); },
            }
        }
        s.got.get(&want).cloned()
    }
}
