//! The full-size files of the online tabs' posts, one store per search. Those of the tiles on screen are
//! fetched ahead, a few at a time, and dropped half-way when scrolled past. The viewer and Save ask the
//! same store, so a file that is here or on its way is never requested twice. What has arrived is kept.
use super::*;
use std::{collections::{HashMap, HashSet}, sync::{Arc, Condvar, Mutex, MutexGuard}, time::{Duration, Instant}};

/// Background downloads at the same time. Low, so that they stay out of the way of everything else.
const AT_ONCE: usize = 2;
/// How long a tile is on screen before its file is asked for, so that scrolling by starts nothing.
const DWELL: Duration = Duration::from_millis(250);

/// Fetches one file, giving up when its progress is cancelled.
pub type Download = Box<dyn FnOnce(&player::Progress) -> Result<Vec<u8>, String> + Send>;

struct Job {
    progress: Arc<player::Progress>,
    /// How many viewers or saves are waiting for it. While any is, scrolling does not stop it.
    waiting: usize,
}

#[derive(Default)]
struct State {
    done: HashMap<u64, Arc<[u8]>>,
    loading: HashMap<u64, Job>,
    /// Not fetched ahead again; the viewer still tries.
    failed: HashSet<u64>,
    /// What the tiles on screen asked for in this frame, top first.
    wanted: Vec<(u64, Download)>,
    /// Since when each of those has been on screen.
    seen: HashMap<u64, Instant>,
    ctx: Option<egui::Context>,
}

#[derive(Clone, Default)]
pub struct Kept(Arc<(Mutex<State>, Condvar)>);

impl Kept {
    fn lock(&self) -> MutexGuard<'_, State> { self.0.0.lock().unwrap_or_else(|e| e.into_inner()) }

    pub fn get(&self, id: u64) -> Option<Arc<[u8]>> { self.lock().done.get(&id).cloned() }

    pub fn failed(&self, id: u64) -> bool { self.lock().failed.contains(&id) }

    /// Drops a file that turned out not to decode.
    pub fn forget(&self, id: u64) {
        let mut state = self.lock();
        state.done.remove(&id);
        state.failed.insert(id);
    }

    /// Asks for a tile's file to be fetched ahead. Call every frame the tile is on screen.
    pub fn want(&self, id: u64, download: impl FnOnce() -> Download) {
        let mut state = self.lock();
        // Listed even when here or loading, so that a running download is known to be on screen.
        let download = if state.done.contains_key(&id) || state.loading.contains_key(&id) || state.failed.contains(&id) {
            Box::new(|_: &player::Progress| Err(String::new())) as Download
        } else {
            download()
        };
        state.wanted.push((id, download));
    }

    /// After the tiles are drawn: stops what was scrolled past and starts what is next.
    /// `hold` starts nothing new, while the tab has more pressing things to load.
    pub fn end_frame(&self, ctx: &egui::Context, hold: bool) {
        let mut state = self.lock();
        state.ctx = Some(ctx.clone());
        let wanted = std::mem::take(&mut state.wanted);
        let State { loading, seen, .. } = &mut *state;
        let on: HashSet<u64> = wanted.iter().map(|w| w.0).collect();
        seen.retain(|id, _| on.contains(id));
        for &id in &on { seen.entry(id).or_insert_with(Instant::now); }
        loading.retain(|id, job| {
            let keep = job.waiting > 0 || on.contains(id);
            if !keep { job.progress.cancel(); }
            keep
        });
        // The picture someone is waiting for goes first.
        if hold || state.loading.values().any(|j| j.waiting > 0) { return; }
        for (id, download) in wanted {
            if state.loading.len() >= AT_ONCE { break; }
            if state.done.contains_key(&id) || state.loading.contains_key(&id) || state.failed.contains(&id) { continue; }
            let left = state.seen.get(&id).map_or(DWELL, |since| DWELL.saturating_sub(since.elapsed()));
            if !left.is_zero() { ctx.request_repaint_after(left); continue; }
            self.start(&mut state, id, download);
        }
    }

    /// The tab is dropping this store: nothing more is fetched ahead into it.
    pub fn leave(&self) {
        let mut state = self.lock();
        state.wanted.clear();
        state.seen.clear();
        state.loading.retain(|_, job| {
            if job.waiting == 0 { job.progress.cancel(); }
            job.waiting > 0
        });
    }

    fn start(&self, state: &mut State, id: u64, download: Download) {
        let progress = Arc::new(player::Progress::default());
        state.loading.insert(id, Job { progress: progress.clone(), waiting: 0 });
        let (kept, ctx) = (self.clone(), state.ctx.clone());
        std::thread::spawn(move || {
            let result = download(&progress);
            // Only a whole picture is kept, as Save uses it too.
            let good = result.ok().filter(|b| b.len() as u64 <= browser::MAX_FILE
                && image::ImageReader::new(std::io::Cursor::new(b)).with_guessed_format().ok().and_then(|r| r.into_dimensions().ok()).is_some());
            let mut state = kept.lock();
            // A cancelled job may already have been replaced by a new one.
            let own = state.loading.get(&id).is_some_and(|j| Arc::ptr_eq(&j.progress, &progress));
            if own { state.loading.remove(&id); }
            match good {
                Some(bytes) => { state.done.insert(id, bytes.into()); }
                None if own && !progress.cancelled() => { state.failed.insert(id); }
                None => {}
            }
            drop(state);
            kept.0.1.notify_all();
            if let Some(ctx) = ctx { ctx.request_repaint(); }
        });
    }

    /// The file, waiting for it (not for the drawing thread). Joins a download already running, else starts
    /// `download`. None if it failed, or `waiter` was cancelled.
    pub fn wait(&self, id: u64, waiter: &player::Progress, download: Download) -> Option<Arc<[u8]>> {
        let mut download = Some(download);
        let mut joined: Option<Arc<player::Progress>> = None;
        let mut state = self.lock();
        state.failed.remove(&id);
        loop {
            if let Some(bytes) = state.done.get(&id) {
                waiter.complete();
                return Some(bytes.clone());
            }
            let on_screen = state.seen.contains_key(&id);
            if waiter.cancelled() {
                if let Some(job) = state.loading.get_mut(&id).filter(|j| joined.as_ref().is_some_and(|p| Arc::ptr_eq(p, &j.progress))) {
                    job.waiting -= 1;
                    if job.waiting == 0 && !on_screen {
                        job.progress.cancel();
                        state.loading.remove(&id);
                    }
                }
                return None;
            }
            if let Some(job) = state.loading.get_mut(&id) {
                if !joined.as_ref().is_some_and(|p| Arc::ptr_eq(p, &job.progress)) {
                    job.waiting += 1;
                    joined = Some(job.progress.clone());
                }
                waiter.follow(&job.progress);
            } else if state.failed.contains(&id) {
                return None;
            } else {
                self.start(&mut state, id, download.take()?);
                continue;
            }
            state = self.0.1.wait_timeout(state, Duration::from_millis(50)).unwrap_or_else(|e| e.into_inner()).0;
        }
    }
}
