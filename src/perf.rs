//! Frame timing: an on-screen readout (F3) and perf.log in the library, which
//! records slow frames, slow tasks and a summary each minute.
use super::*;
use std::{collections::VecDeque, io::Write, sync::Mutex, time::{Duration, Instant}};

/// Anything slower than this is logged. 25 ms is a visible hitch.
const SLOW_MS: f32 = 25.0;
const MAX_LOG: u64 = 1_000_000;

/// Lines waiting to be written. Background threads add to it too.
static PENDING: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn push(line: String) {
    if let Ok(mut p) = PENDING.lock() { p.push(format!("{}  {line}", settings::stamp())); }
}

pub fn note(label: &str, took: Duration) {
    let ms = took.as_secs_f32() * 1000.0;
    if ms >= SLOW_MS { push(format!("slow task   {ms:.0} ms  {label}")); }
}

/// Times the work from here until the value is dropped.
pub struct Timer(String, Instant);
impl Drop for Timer { fn drop(&mut self) { note(&self.0, self.1.elapsed()); } }
pub fn time(label: impl Into<String>) -> Timer { Timer(label.into(), Instant::now()) }

pub struct Perf {
    shown: bool,
    mark: Instant,
    parts: Vec<(&'static str, f32)>,
    /// The frame before: its total time is only known one frame later.
    last_parts: Vec<(&'static str, f32)>,
    last_view: String,
    recent: VecDeque<f32>,
    minute: Vec<f32>,
    since: Instant,
    slow: u32,
    worst_part: String,
}

impl Default for Perf {
    fn default() -> Self {
        Perf { shown: false, mark: Instant::now(), parts: vec![], last_parts: vec![], last_view: String::new(), recent: VecDeque::new(), minute: vec![], since: Instant::now(), slow: 0, worst_part: "none yet".into() }
    }
}

impl Perf {
    /// Call first in each frame, with eframe's time for the frame before.
    pub fn begin(&mut self, previous: Option<f32>) {
        if let Some(total) = previous.map(|s| s * 1000.0) {
            self.recent.push_back(total);
            if self.recent.len() > 240 { self.recent.pop_front(); }
            self.minute.push(total);
            if total >= SLOW_MS {
                self.slow += 1;
                let measured: f32 = self.last_parts.iter().map(|p| p.1).sum();
                let mut parts = self.last_parts.clone();
                // What is left over is egui drawing and sending textures to the graphics card.
                parts.push(("drawing and upload", (total - measured).max(0.0)));
                parts.sort_by(|a, b| b.1.total_cmp(&a.1));
                self.worst_part = format!("{total:.0} ms, mostly {}", parts[0].0);
                let list: Vec<String> = parts.iter().filter(|p| p.1 >= 1.0).map(|(n, ms)| format!("{n} {ms:.0}")).collect();
                push(format!("slow frame  {total:.0} ms  [{}]  {}", list.join(", "), self.last_view));
            }
        }
        self.parts.clear();
        self.mark = Instant::now();
    }

    /// Books the time since the previous mark under `name`.
    pub fn mark(&mut self, name: &'static str) {
        self.parts.push((name, self.mark.elapsed().as_secs_f32() * 1000.0));
        self.mark = Instant::now();
    }
}

/// Average, 95th percentile and worst.
fn stats<'a>(times: impl Iterator<Item = &'a f32>) -> (f32, f32, f32) {
    let mut v: Vec<f32> = times.copied().collect();
    if v.is_empty() { return (0.0, 0.0, 0.0); }
    v.sort_by(f32::total_cmp);
    (v.iter().sum::<f32>() / v.len() as f32, v[(v.len() - 1) * 95 / 100], v[v.len() - 1])
}

impl App {
    /// Call last in each frame: writes the log and draws the readout.
    pub fn perf_end(&mut self, ctx: &egui::Context) {
        let view = format!("{} shown={} of {}", self.open.as_ref().map_or("library".into(), |i| format!("preview #{} {}x{}", i.id, i.n("width"), i.n("height"))), self.shown.len(), self.items.len());
        let p = &mut self.perf;
        p.last_view = view;
        std::mem::swap(&mut p.parts, &mut p.last_parts);
        if p.since.elapsed() >= Duration::from_secs(60) && !p.minute.is_empty() {
            let (avg, high, worst) = stats(p.minute.iter());
            push(format!("minute      {} frames, average {avg:.1} ms, 95% under {high:.1} ms, worst {worst:.0} ms", p.minute.len()));
            p.minute.clear();
            p.since = Instant::now();
        }

        let lines = PENDING.lock().map(|mut l| std::mem::take(&mut *l)).unwrap_or_default();
        if !lines.is_empty() {
            let path = self.lib.join("perf.log");
            // One older file is kept, so the log cannot grow without limit.
            if std::fs::metadata(&path).is_ok_and(|m| m.len() > MAX_LOG) { let _ = std::fs::rename(&path, self.lib.join("perf.old.log")); }
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                for line in lines { let _ = writeln!(f, "{line}"); }
            }
        }

        if ctx.input(|x| x.key_pressed(egui::Key::F3)) { self.perf.shown = !self.perf.shown; }
        if !self.perf.shown { return; }
        let p = &self.perf;
        let (avg, high, worst) = stats(p.recent.iter());
        // How long frames take to make, not how often they are drawn: an idle app barely draws.
        let text = format!("frame {avg:.1} ms average, {high:.1} ms 95%, {worst:.0} ms worst\nroom for about {:.0} fps\n{} slow frames, last: {}", 1000.0 / avg.max(0.1), p.slow, p.worst_part);
        egui::Area::new(egui::Id::new("perf")).anchor(Align2::LEFT_BOTTOM, vec2(12.0, -12.0)).order(egui::Order::Foreground).interactable(false).show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| ui.add(egui::Label::new(RichText::new(text).monospace().size(12.0)).extend()));
        });
    }
}
