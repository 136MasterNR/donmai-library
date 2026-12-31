//! Short messages at the bottom centre. They only inform: each slides in, waits long enough to be read, and
//! leaves by itself. The rest of the app sends one by setting `App::status`.
use super::*;
use egui::{epaint::Shadow, text::LayoutJob, Id, Stroke};
use egui_phosphor::regular as icon;

/// The most shown at once; an older one leaves to make room.
const SHOWN: usize = 3;
const ENTER: f64 = 0.24;
const LEAVE: f64 = 0.18;
const TEXT_WIDTH: f32 = 420.0;
const GAP: f32 = 8.0;
/// How far up they sit, and how far while a viewer's controls are along the bottom.
const LOW: f32 = 24.0;
const CLEAR_OF_CONTROLS: f32 = 204.0;

#[derive(Clone, Copy, PartialEq)]
enum Kind { Info, Success, Warning, Error, Busy }

impl Kind {
    /// Told by the words, as the app's messages are plain text.
    fn of(text: &str) -> Kind {
        let t = text.lines().next().unwrap_or_default().to_lowercase();
        let has = |words: &[&str]| words.iter().any(|w| t.contains(w));
        if t.ends_with('…') { Kind::Busy }
        else if has(&["could not", "failed", "not updated", "error", "refused"]) { Kind::Error }
        else if has(&["is down", "skipped", "limiting", "hidden", "left out", "needs", "not installed", "turned off", "check it", "type ", "no longer"]) { Kind::Warning }
        else if has(&["copied", "saved", "added", "removed", "imported", "is back"]) { Kind::Success }
        else { Kind::Info }
    }

    fn look(self) -> (&'static str, Color32) {
        match self {
            Kind::Info => (icon::INFO, Color32::from_rgb(150, 138, 255)),
            Kind::Success => (icon::CHECK_CIRCLE, Color32::from_rgb(92, 214, 150)),
            Kind::Warning => (icon::WARNING, chrome::GOLD),
            Kind::Error => (icon::WARNING_CIRCLE, Color32::from_rgb(255, 118, 128)),
            Kind::Busy => ("", ACCENT),
        }
    }

    /// Seconds on screen: longer for trouble and for long messages.
    fn lasts(self, text: &str) -> f32 {
        let base = match self { Kind::Success => 3.0, Kind::Info => 4.0, Kind::Warning => 6.0, Kind::Error => 8.0, Kind::Busy => 30.0 };
        let long = text.chars().count().saturating_sub(60) as f32 * 0.04;
        base + long.min(6.0)
    }
}

struct Toast {
    id: u64,
    text: String,
    kind: Kind,
    /// Seconds left and in all.
    left: f32, total: f32,
    /// Set on the first frame it is drawn.
    born: Option<f64>,
    leaving: Option<f64>,
}

#[derive(Default)]
pub struct Toasts {
    list: Vec<Toast>,
    made: u64,
    /// The time of the last frame drawn with a message up.
    then: Option<f64>,
}

impl Toasts {
    pub fn push(&mut self, text: String) {
        let kind = Kind::of(&text);
        let total = kind.lasts(&text);
        // The outcome takes the place of "…ing".
        self.list.retain(|t| t.kind != Kind::Busy);
        // Said again: it stays longer rather than showing twice.
        if let Some(t) = self.list.iter_mut().find(|t| t.text == text && t.leaving.is_none()) {
            t.left = t.total;
            return;
        }
        self.made += 1;
        self.list.push(Toast { id: self.made, text, kind, left: total, total, born: None, leaving: None });
    }
}

/// Fast at first, then settling.
fn ease(t: f64) -> f32 { 1.0 - (1.0 - t.clamp(0.0, 1.0) as f32).powi(3) }

impl App {
    pub fn toast(&mut self, ctx: &egui::Context) {
        let said = std::mem::take(&mut self.status);
        // Dropped rather than kept, so old messages don't turn up when they are allowed again.
        if self.logs.quiet { self.toasts.list.clear(); return; }
        if !said.is_empty() { self.toasts.push(said); }
        if self.toasts.list.is_empty() { self.toasts.then = None; return; }

        let now = ctx.input(|i| i.time);
        let passed = self.toasts.then.map_or(0.0, |then| (now - then).max(0.0)) as f32;
        self.toasts.then = Some(now);

        let mut staying = 0;
        for t in self.toasts.list.iter_mut().rev().filter(|t| t.leaving.is_none()) {
            staying += 1;
            if staying > SHOWN { t.leaving = Some(now); }
        }
        self.toasts.list.retain(|t| t.leaving.is_none_or(|at| now - at < LEAVE));

        // Centred under the picture while a viewer is open, not under its sidebar.
        let viewing = self.open.is_some() || self.browser.view.is_some() || self.addon_viewing();
        let screen = ctx.screen_rect();
        let side = if viewing { ctx.animate_bool_with_time(Id::new("side"), self.side_open, 0.22) * 340.0 } else { 0.0 };
        let lift = ctx.animate_value_with_time(Id::new("toast_lift"), if viewing && !self.bare { CLEAR_OF_CONTROLS } else { LOW }, 0.2);
        let centre = screen.center().x - side / 2.0;

        let mut height = 0.0;
        // The newest is at the bottom.
        for t in self.toasts.list.iter_mut().rev() {
            let born = *t.born.get_or_insert(now);
            let came = ease((now - born) / ENTER);
            let went = t.leaving.map_or(0.0, |at| ease((now - at) / LEAVE));
            let (glyph, colour) = t.kind.look();

            // Only the summary shows; the full list appears on hover.
            let first = t.text.lines().next().unwrap_or_default();
            let mut job = LayoutJob::simple(first.to_string(), FontId::proportional(14.0), Color32::from_gray(236), TEXT_WIDTH);
            job.wrap.max_rows = 3;
            let words = ctx.fonts(|f| f.layout_job(job));
            let more = words.elided || t.text.trim_end().contains('\n');
            let size = vec2(words.size().x + 92.0, (words.size().y + 24.0).max(44.0));

            let up = ctx.animate_value_with_time(Id::new(("toast_y", t.id)), height, 0.18);
            // One on its way out no longer holds a place, so the others close up.
            if t.leaving.is_none() { height += size.y + GAP; }
            let slide = (1.0 - came) * 28.0 + went * 14.0;
            let at = pos2((centre - size.x / 2.0).round(), (screen.bottom() - lift - up - size.y + slide).round());

            let mut dismissed = false;
            let mut hovered = false;
            egui::Area::new(Id::new(("toast", t.id))).order(egui::Order::Foreground).fixed_pos(at).show(ctx, |ui| {
                ui.multiply_opacity(came * (1.0 - went));
                let (r, resp) = ui.allocate_exact_size(size, Sense::hover());
                hovered = resp.contains_pointer();
                let shadow = Shadow { offset: vec2(0.0, 8.0), blur: 24.0, spread: 0.0, color: Color32::from_black_alpha(130) };
                ui.painter().add(shadow.as_shape(r, 14.0));
                ui.painter().rect_filled(r, 14.0, Color32::from_rgba_unmultiplied(26, 26, 33, 246));
                ui.painter().rect_stroke(r, 14.0, Stroke::new(1.0_f32, colour.gamma_multiply(0.45)));

                let mark = Rect::from_center_size(pos2(r.left() + 26.0, r.center().y), vec2(18.0, 18.0));
                if t.kind == Kind::Busy { egui::Spinner::new().color(colour).paint_at(ui, mark); }
                else { ui.painter().text(mark.center(), Align2::CENTER_CENTER, glyph, FontId::proportional(20.0), colour); }
                ui.painter().galley(pos2(r.left() + 46.0, r.center().y - words.size().y / 2.0), words.clone(), Color32::WHITE);

                let close = Rect::from_center_size(pos2(r.right() - 22.0, r.center().y), vec2(24.0, 24.0));
                let x = ui.interact(close, ui.id().with("close"), Sense::click());
                if x.hovered() { ui.painter().circle_filled(close.center(), 12.0, Color32::from_white_alpha(24)); }
                ui.painter().text(close.center(), Align2::CENTER_CENTER, icon::X, FontId::proportional(13.0), Color32::from_gray(if x.hovered() { 240 } else { 140 }));
                dismissed = x.clicked();

                // The time left, running down along the bottom edge.
                if t.kind != Kind::Busy {
                    let full = r.width() - 28.0;
                    let width = full * (t.left / t.total).clamp(0.0, 1.0);
                    let line = Rect::from_min_size(pos2(r.center().x - width / 2.0, r.bottom() - 3.0), vec2(width, 2.0));
                    ui.painter().rect_filled(line, 1.0, colour.gamma_multiply(0.8));
                }
                if more { resp.on_hover_text(&t.text); }
            });

            // It waits while the pointer is on it.
            if !hovered { t.left -= passed; }
            if t.leaving.is_none() && (dismissed || t.left <= 0.0) { t.leaving = Some(now); }
        }
        ctx.request_repaint();
    }
}
