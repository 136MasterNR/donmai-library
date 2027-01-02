//! The chapter panel: square cards, two in a row, under volume headings, with a number jump and the language.
//! The online viewer and the library viewer show the same one.
use crate::{*, reader::READER_BLUE};
use egui::{Key, Stroke, Align2, pos2, vec2};
use std::collections::HashSet;
use super::{chapters::{self, Slot}, pictures::{Pictures, Want}, save::{Queue, State}};

pub const WIDTH: f32 = 290.0;

pub enum Act {
    Open(String),
    Save(String),
    Read(String, bool),
    Remove(String),
    Language(String),
}

#[derive(Default)]
pub struct Panel {
    go: String,
    /// The chapter it was last scrolled to.
    scrolled: String,
    /// A removal asked for once; the second click does it.
    confirm: Option<String>,
}

pub struct Data<'a> {
    pub slots: &'a [Slot],
    pub lang: &'a str,
    pub open: &'a str,
    pub group: &'a str,
    pub saved: &'a HashSet<String>,
    pub done: &'a HashSet<String>,
    /// Chapters beyond the count seen before are new.
    pub seen: usize,
}

/// The picture cropped to a square.
fn square(ui: &Ui, bytes: &std::sync::Arc<[u8]>, uri: String, at: Rect) {
    let aspect = view::real_aspect(bytes, 0.7);
    egui::Image::from_bytes(uri, bytes.clone()).uv(view::fill_uv(aspect, 1.0)).rounding(8.0).paint_at(ui, at);
}

fn save_look(state: Option<State>, saved: bool) -> (&'static str, String, bool) {
    use egui_phosphor::regular as icon;
    match state {
        _ if saved => (icon::CHECK, "Saved".into(), false),
        Some(State::Queued) => (icon::CLOCK, "Queued".into(), false),
        Some(State::Busy(p)) => (icon::CIRCLE_NOTCH, p.fraction().map_or_else(|| "Saving…".into(), |f| format!("Saving {:.0}%", f * 100.0)), false),
        Some(State::Done) => (icon::CLOCK, "Waiting for the import".into(), false),
        Some(State::Missing) if !tagger::ready() => (icon::WRENCH, "Install the tag model to save".into(), true),
        Some(State::Failed(e)) => (icon::ARROW_CLOCKWISE, format!("Retry: {e}"), true),
        _ => (icon::DOWNLOAD_SIMPLE, "Save chapter".into(), true),
    }
}

impl Panel {
    pub fn show(&mut self, ui: &mut Ui, app_visible: &mut HashSet<String>, pictures: &mut Pictures, queue: &Queue, d: &Data) -> Vec<Act> {
        let mut acts = vec![];
        let langs = chapters::languages(d.slots);
        let open = d.slots.iter().position(|s| s.has(d.open));
        // G jumps, [ and ] step.
        let go_id = egui::Id::new("mangadex_go");
        if !ui.ctx().wants_keyboard_input() {
            let (g, back, on) = ui.input(|i| (i.key_pressed(Key::G), i.key_pressed(Key::OpenBracket), i.key_pressed(Key::CloseBracket)));
            if g {
                ui.memory_mut(|m| m.request_focus(go_id));
                // The "g" itself must not land in the box.
                ui.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Text(_))));
            }
            if back || on {
                if let Some(k) = open.and_then(|k| chapters::step(d.slots, k, d.lang, on)) {
                    if let Some(c) = d.slots[k].pick(d.lang, d.group, &|id| d.saved.contains(id)) { acts.push(Act::Open(c.id.clone())); }
                }
            }
        }
        let r = ui.add(egui::TextEdit::singleline(&mut self.go).id(go_id).hint_text("Go to chapter (G)").desired_width(f32::INFINITY));
        if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            if let Some(k) = chapters::jump(d.slots, &self.go, d.lang) {
                if let Some(c) = d.slots[k].pick(d.lang, d.group, &|id| d.saved.contains(id)) { acts.push(Act::Open(c.id.clone())); }
            }
            self.go.clear();
        }
        egui::ComboBox::from_id_salt("mangadex_language").selected_text(format!("{}  {}", egui_phosphor::regular::TRANSLATE, d.lang.to_uppercase()))
            .show_ui(ui, |ui| for l in &langs {
                if ui.selectable_label(l == d.lang, l.to_uppercase()).clicked() { acts.push(Act::Language(l.clone())); }
            });
        ui.separator();
        let scroll = d.open != self.scrolled;
        if scroll { self.scrolled = d.open.to_string(); }
        egui::ScrollArea::vertical().id_salt("mangadex_chapters").auto_shrink(false).show(ui, |ui| {
            let side = ((ui.available_width() - 8.0) / 2.0).floor();
            let mut from = 0;
            while from < d.slots.len() {
                let volume = &d.slots[from].volume;
                let count = d.slots[from..].iter().take_while(|s| &s.volume == volume).count();
                ui.label(RichText::new(volume.as_ref().map_or_else(|| "No volume".into(), |v| format!("Volume {v}"))).size(12.0).color(MUTED));
                for row in (from..from + count).collect::<Vec<_>>().chunks(2) {
                    let (area, _) = ui.allocate_exact_size(vec2(side * 2.0 + 8.0, side), Sense::hover());
                    for (col, &k) in row.iter().enumerate() {
                        let at = Rect::from_min_size(area.min + vec2(col as f32 * (side + 8.0), 0.0), vec2(side, side));
                        if scroll && open == Some(k) { ui.scroll_to_rect(at, Some(egui::Align::Center)); }
                        if ui.is_rect_visible(at) { self.card(ui, at, k, app_visible, pictures, queue, d, &mut acts); }
                    }
                }
                from += count;
            }
        });
        acts
    }

    #[allow(clippy::too_many_arguments)]
    fn card(&mut self, ui: &mut Ui, at: Rect, k: usize, visible: &mut HashSet<String>, pictures: &mut Pictures, queue: &Queue, d: &Data, acts: &mut Vec<Act>) {
        let slot = &d.slots[k];
        let chapter = slot.pick(d.lang, d.group, &|id| d.saved.contains(id));
        let resp = ui.interact(at, ui.id().with(("mangadex_card", k)), Sense::click());
        ui.painter().rect_filled(at, 8.0, PANEL);
        let Some(c) = chapter else {
            // Not in this language: dim, not clickable, and nothing fetched.
            ui.painter().text(at.center(), Align2::CENTER_CENTER, slot.label(), FontId::proportional(15.0), Color32::from_gray(90));
            resp.on_hover_text(format!("Only in {}", slot.languages().join(", ").to_uppercase()));
            return;
        };
        let front = if c.pages > 1 { at.shrink2(vec2(5.0, 5.0)).translate(vec2(-5.0, 5.0)) } else { at };
        for (n, r) in [(1, Rect::from_min_size(pos2(at.left() + 10.0, at.top()), at.size() - vec2(10.0, 10.0))), (0, front)] {
            if n == 1 && c.pages < 2 { continue; }
            if let Some(bytes) = pictures.get(ui.ctx(), Want::Card(c.id.clone(), n)).and_then(|g| g.picture) {
                let uri = format!("bytes://mangadex/{}-{n}.jpg", c.id);
                visible.insert(uri.clone());
                square(ui, &bytes, uri, r);
            }
        }
        ui.painter().rect_filled(front, 8.0, Color32::from_black_alpha(150));
        let name = if c.title.is_empty() { slot.label().replace("Ch.", "Chapter") } else { c.title.clone() };
        let write = |text: String, size: f32, rows: usize| {
            let mut job = egui::text::LayoutJob::simple(text, FontId::proportional(size), Color32::WHITE, front.width() - 12.0);
            job.wrap.max_rows = rows;
            job.halign = egui::Align::Center;
            ui.fonts(|f| f.layout_job(job))
        };
        let (number, name_text) = (write(slot.label(), 17.0, 1), write(name, 12.0, 3));
        let top = front.center().y - (number.size().y + name_text.size().y) / 2.0;
        for (galley, y) in [(number.clone(), top), (name_text, top + number.size().y)] {
            let p = pos2(front.center().x, y);
            ui.painter().galley_with_override_text_color(p + vec2(1.0, 1.0), galley.clone(), Color32::from_black_alpha(160));
            ui.painter().galley(p, galley, Color32::WHITE);
        }
        if d.open == c.id { ui.painter().rect_stroke(front, 8.0, Stroke::new(2.5_f32, READER_BLUE)); }
        // Read at the bottom left, new at the top left, other groups at the bottom right.
        if d.done.contains(&c.id) { ui.painter().text(front.left_bottom() + vec2(7.0, -6.0), Align2::LEFT_BOTTOM, egui_phosphor::regular::EYE, FontId::proportional(14.0), Color32::from_gray(190)); }
        if d.seen > 0 && k >= d.seen { ui.painter().circle_filled(front.left_top() + vec2(10.0, 10.0), 4.0, super::ORANGE); }
        let groups: Vec<_> = slot.variants.iter().filter(|v| v.lang == d.lang).collect();
        if groups.len() > 1 { ui.painter().text(front.right_bottom() + vec2(-7.0, -6.0), Align2::RIGHT_BOTTOM, format!("{} groups", groups.len()), FontId::proportional(11.0), Color32::from_gray(210)); }

        let saved = d.saved.contains(&c.id);
        let (glyph, tip, ready) = save_look(queue.state(&c.id), saved);
        let button = Rect::from_min_size(front.right_top() + vec2(-30.0, 4.0), vec2(26.0, 26.0));
        let pressed = ui.interact(button, ui.id().with(("mangadex_card_save", k)), Sense::click()).on_hover_text(tip);
        ui.painter().circle_filled(button.center(), 13.0, Color32::from_black_alpha(if pressed.hovered() && ready { 240 } else { 190 }));
        ui.painter().text(button.center(), Align2::CENTER_CENTER, glyph, FontId::proportional(15.0), if saved { READER_BLUE } else { Color32::WHITE });
        if pressed.clicked() && ready { acts.push(Act::Save(c.id.clone())); }
        else if resp.clicked() && !pressed.clicked() { acts.push(Act::Open(c.id.clone())); }

        let full = format!("{}  {}\n{}", slot.label(), c.title, c.group);
        resp.on_hover_text(full).context_menu(|ui| {
            let read = d.done.contains(&c.id);
            if ui.button(if read { "Mark unread" } else { "Mark read" }).clicked() { acts.push(Act::Read(c.id.clone(), !read)); ui.close_menu(); }
            if groups.len() > 1 {
                ui.separator();
                for g in &groups {
                    let name = if g.group.is_empty() { "No group" } else { &g.group };
                    if ui.selectable_label(g.id == c.id, name).clicked() { acts.push(Act::Open(g.id.clone())); ui.close_menu(); }
                }
            }
            if saved {
                ui.separator();
                let sure = self.confirm.as_deref() == Some(c.id.as_str());
                if ui.button(if sure { "Click again to remove" } else { "Remove saved chapter" }).clicked() {
                    if sure { acts.push(Act::Remove(c.id.clone())); self.confirm = None; ui.close_menu(); } else { self.confirm = Some(c.id.clone()); }
                }
            }
        });
    }
}
