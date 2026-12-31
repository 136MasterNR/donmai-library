//! The manga reader's page keys, controls and thumbnails, for the Library's viewer and for any add-on that
//! turns the pages of an online work (the Pixiv add-on does).
use super::*;
use std::collections::HashMap;
use egui::Key;
use egui_phosphor::regular as icon;

/// The colour of the open page's frame and of the progress line.
pub const READER_BLUE: Color32 = Color32::from_rgb(0, 150, 250);

/// Turning the pages of a work of several pictures: shared by the Library's viewer and by add-ons that read manga online.
/// The page asked for with the keyboard. Read right to left, the left arrow goes on.
pub fn page_keys(ctx: &egui::Context, page: usize, count: usize, right_to_left: bool) -> Option<usize> {
    // Alt with an arrow is history's Back and Forward.
    if ctx.wants_keyboard_input() || !ctx.input(|i| i.modifiers.is_none()) { return None; }
    let (on, back) = if right_to_left { (Key::ArrowLeft, Key::ArrowRight) } else { (Key::ArrowRight, Key::ArrowLeft) };
    ctx.input_mut(|i| {
        let mut hit = |key| i.consume_key(egui::Modifiers::NONE, key);
        if hit(on) || hit(Key::PageDown) || hit(Key::Space) { Some(page + 1) }
        else if hit(back) || hit(Key::PageUp) { Some(page.saturating_sub(1)) }
        else if hit(Key::Home) { Some(0) }
        else if hit(Key::End) { Some(count - 1) }
        else { None }
    })
}

/// The edge areas' width in pixels, unless set otherwise in Settings, and the range it can be set within.
pub const EDGE_WIDTH: f32 = 80.0;
pub const EDGE_WIDTHS: std::ops::RangeInclusive<f32> = 30.0..=300.0;

/// Set while the pointer is on an edge area, so that the wheel still zooms the picture under it.
pub fn edge_arrow_id() -> egui::Id { egui::Id::new("reader_edge_arrow") }

impl App {
    /// Unmarked areas along the left and right edges of the page, zoomed or not, told apart by the cursor, that
    /// turn the page. While zoomed they stay at the edges of the part on screen. Read right to left, the left one
    /// goes on. `size` and `stage` are the viewer's. Returns the page asked for.
    pub fn edge_arrows(&mut self, ui: &mut Ui, size: egui::Vec2, stage: Rect, t: f32, page: usize, count: usize, close: &mut bool) -> Option<usize> {
        ui.ctx().data_mut(|d| d.insert_temp(edge_arrow_id(), false));
        if count < 2 || t < 1.0 { return None; }
        let fit = (stage.width() / size.x).min(stage.height() / size.y);
        // Where the viewer draws the picture, kept clear of the sidebar's handle.
        // The sidebar handle occupies only the right edge, and only while it is shown. Keeping
        // the left edge clear lets the left page-turn area reach the screen edge as well.
        let usable = Rect::from_min_max(stage.min, pos2(stage.right() - if self.side_open { viewer::HANDLE } else { 0.0 }, stage.bottom()));
        let picture = Rect::from_min_size(stage.center() - size * fit / 2.0 + self.pan, size * fit * self.zoom).intersect(usable);
        if !picture.is_positive() { return None; }
        // As wide as set on a page of 500 pixels or more, and narrower on a smaller one. The middle is always
        // left free, so that the picture can still be clicked.
        let set = self.reader_edge;
        // Grow the hit area with the zoom, but never beyond three times its fitted width.
        let width = (picture.width() * set / 500.0).clamp(set * 0.4, set * 3.0).min(picture.width() * 0.4);
        let mut to = None;
        for left in [true, false] {
            let forward = left == self.reader_rtl;
            if (forward && page + 1 >= count) || (!forward && page == 0) { continue; }
            let x = if left { picture.left() } else { picture.right() - width };
            let area = Rect::from_min_size(pos2(x, picture.top()), vec2(width, picture.height()));
            let resp = ui.interact(area, ui.id().with(("edge_arrow", left)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            if resp.hovered() { ui.ctx().data_mut(|d| d.insert_temp(edge_arrow_id(), true)); }
            if resp.clicked() {
                to = Some(if forward { page + 1 } else { page - 1 });
                // The next page may be narrower: a quick second click beside it must not close the viewer.
                self.tapped = Some(ui.input(|i| i.time));
            }
            // The other buttons do what they do anywhere on the picture.
            if resp.secondary_clicked() { self.back_out(close); }
            if resp.middle_clicked() { self.flip = !self.flip; }
        }
        to
    }
}

/// The progress bar and, under it, the previous, open and next pages as square thumbnails. The previous and next
/// ones fade outwards and, with their arrows, are one large button each. Read right to left, next is on the left.
/// `lift` is the space left under the thumbnails. `thumb` gives a page's square picture, once it is there.
/// Returns the page asked for.
pub fn page_controls(ui: &mut Ui, stage: Rect, lift: f32, seen: f32, on: bool, page: usize, count: usize, right_to_left: &mut bool,
    thumb: &mut dyn FnMut(&egui::Context, usize) -> Option<egui::load::SizedTexture>) -> Option<usize> {
    page_controls_marked(ui, stage, lift, seen, on, page, count, right_to_left, thumb, &|_| None)
}

/// `page_controls`, where `mark` gives the words of a page that has no picture to show, such as a zip
/// not yet extracted. They are drawn in place of its thumbnail.
pub fn page_controls_marked(ui: &mut Ui, stage: Rect, lift: f32, seen: f32, on: bool, page: usize, count: usize, right_to_left: &mut bool,
    thumb: &mut dyn FnMut(&egui::Context, usize) -> Option<egui::load::SizedTexture>, mark: &dyn Fn(usize) -> Option<&'static str>) -> Option<usize> {
    if seen <= 0.0 { return None; }
    let mut to = None;
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(stage));
    child.multiply_opacity(seen);
    let ui = &mut child;
    let last = count - 1;
    let sense = |drag: bool| match (on, drag) { (false, _) => Sense::hover(), (true, false) => Sense::click(), (true, true) => Sense::click_and_drag() };

    // Sizes of the open page's square, its neighbours', the arrows and the space between; smaller in a narrow window.
    let k = ((stage.width() - 40.0) / 416.0).clamp(0.5, 1.0);
    let (big, small, arrow, gap) = (104.0 * k, 88.0 * k, 52.0 * k, 8.0 * k);
    let middle = pos2(stage.center().x, stage.bottom() - lift - big / 2.0 - 8.0);
    let strip = Rect::from_center_size(middle, vec2(big + 2.0 * (small + arrow + 2.0 * gap) + 16.0, big + 16.0));
    // Takes the clicks between the pictures, so that they neither hide the controls nor close the viewer.
    ui.interact(strip, ui.id().with("reader_strip"), sense(false));
    ui.painter().rect_filled(strip, 16.0, Color32::from_black_alpha(165));

    let current = Rect::from_center_size(middle, vec2(big, big));
    let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    ui.painter().rect_filled(current, 8.0, PANEL);
    if let Some(words) = mark(page) { marked(ui, current, words, k); }
    else if let Some(t) = thumb(ui.ctx(), page) { egui::Image::from_texture(t).rounding(8.0).paint_at(ui, current); }
    ui.painter().rect_stroke(current, 8.0, egui::Stroke::new(2.0_f32, READER_BLUE));

    for (side, glyph, forward) in [(-1.0_f32, icon::CARET_LEFT, *right_to_left), (1.0, icon::CARET_RIGHT, !*right_to_left)] {
        if (forward && page >= last) || (!forward && page == 0) { continue; }
        let target = if forward { page + 1 } else { page - 1 };
        let picture = Rect::from_center_size(middle + vec2(side * (big / 2.0 + gap + small / 2.0), 0.0), vec2(small, small));
        let button = Rect::from_center_size(middle + vec2(side * (big / 2.0 + 2.0 * gap + small + arrow / 2.0), 0.0), vec2(arrow, small));
        let resp = ui.interact(picture.union(button), ui.id().with(("reader", glyph)), sense(false)).on_hover_cursor(egui::CursorIcon::PointingHand);
        let hot = resp.hovered();
        ui.painter().rect_filled(button, 12.0, Color32::from_white_alpha(if hot { 55 } else { 22 }));
        ui.painter().text(button.center(), Align2::CENTER_CENTER, glyph, FontId::proportional(30.0 * k), Color32::WHITE);
        if let Some(words) = mark(target) { marked(ui, picture, words, k); }
        else if let Some(t) = thumb(ui.ctx(), target) {
            // Full beside the open page, fading to almost nothing away from it.
            let (near, far) = (Color32::from_white_alpha(if hot { 255 } else { 215 }), Color32::from_white_alpha(if hot { 110 } else { 30 }));
            let (left, right) = if side < 0.0 { (far, near) } else { (near, far) };
            let mut mesh = egui::Mesh::with_texture(t.id);
            for (pos, uv, color) in [(picture.left_top(), whole.left_top(), left), (picture.right_top(), whole.right_top(), right),
                (picture.right_bottom(), whole.right_bottom(), right), (picture.left_bottom(), whole.left_bottom(), left)] {
                mesh.vertices.push(egui::epaint::Vertex { pos, uv, color });
            }
            mesh.add_triangle(0, 1, 2);
            mesh.add_triangle(0, 2, 3);
            ui.painter().add(egui::Shape::mesh(mesh));
        }
        if resp.clicked() { to = Some(target); }
    }

    let bar = Rect::from_center_size(pos2(stage.center().x, strip.top() - 26.0), vec2(380.0_f32.min(stage.width() - 40.0), 36.0));
    ui.interact(bar, ui.id().with("reader_bar"), sense(false));
    ui.painter().rect_filled(bar, 18.0, Color32::from_black_alpha(205));
    let number = format!("{} / {}", page + 1, count);
    ui.painter().text(pos2(bar.left() + 44.0, bar.center().y), Align2::CENTER_CENTER, number, FontId::proportional(13.0), Color32::WHITE);

    let flip = Rect::from_min_max(pos2(bar.right() - 76.0, bar.top() + 4.0), pos2(bar.right() - 6.0, bar.bottom() - 4.0));
    let resp = ui.interact(flip, ui.id().with("reader_direction"), sense(false))
        .on_hover_text("Reading direction");
    ui.painter().rect_filled(flip, 14.0, Color32::from_white_alpha(if resp.hovered() { 40 } else { 16 }));
    let direction = if *right_to_left { format!("{}  RTL", icon::ARROW_LEFT) } else { format!("LTR  {}", icon::ARROW_RIGHT) };
    ui.painter().text(flip.center(), Align2::CENTER_CENTER, direction, FontId::proportional(12.0), Color32::WHITE);
    if resp.clicked() { *right_to_left = !*right_to_left; }

    // The progress line fills in the reading direction; a click on it jumps there.
    let line = Rect::from_min_max(pos2(bar.left() + 86.0, bar.center().y - 2.0), pos2(flip.left() - 12.0, bar.center().y + 2.0));
    let resp = ui.interact(line.expand2(vec2(0.0, 10.0)), ui.id().with("reader_line"), sense(true));
    ui.painter().rect_filled(line, 2.0, Color32::from_white_alpha(40));
    let part = (page + 1) as f32 / count as f32 * line.width();
    let (a, b) = if *right_to_left { (line.right() - part, line.right()) } else { (line.left(), line.left() + part) };
    ui.painter().rect_filled(Rect::from_min_max(pos2(a, line.top()), pos2(b, line.bottom())), 2.0, READER_BLUE);
    if let Some(p) = resp.interact_pointer_pos().filter(|_| resp.clicked() || resp.dragged()) {
        let along = ((p.x - line.left()) / line.width()).clamp(0.0, 1.0);
        let along = if *right_to_left { 1.0 - along } else { along };
        to = Some(((along * count as f32) as usize).min(last));
    }
    to
}

/// A square that says what a page is, in place of its picture.
fn marked(ui: &Ui, at: Rect, words: &str, k: f32) {
    ui.painter().rect_filled(at, 8.0, Color32::from_rgb(60, 48, 12));
    ui.painter().rect_stroke(at.shrink(2.0), 7.0, egui::Stroke::new(1.0_f32, Color32::from_rgb(255, 208, 0)));
    ui.painter().text(at.center() - egui::vec2(0.0, 16.0 * k), Align2::CENTER_CENTER, icon::FILE_ZIP, FontId::proportional(30.0 * k), Color32::WHITE);
    ui.painter().text(at.center() + egui::vec2(0.0, 18.0 * k), Align2::CENTER_CENTER, words, FontId::proportional(11.0 * k.max(0.8)), Color32::WHITE);
}

/// The square thumbnails of a work's pages, made away from the drawing thread.
#[derive(Default)]
pub struct Thumbs(HashMap<usize, (mpsc::Receiver<egui::ColorImage>, Option<egui::TextureHandle>)>);

impl Thumbs {
    /// Page `n`'s thumbnail, once it is ready. `load` gives the bytes of a picture of the page, and is asked once.
    pub fn get(&mut self, ctx: &egui::Context, n: usize, load: impl FnOnce() -> Option<Vec<u8>> + Send + 'static) -> Option<egui::load::SizedTexture> {
        // Only those around the open page are kept.
        self.0.retain(|&k, _| k.abs_diff(n) <= 3);
        let (receive, texture) = self.0.entry(n).or_insert_with(|| {
            let (send, receive) = mpsc::channel();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let Some(img) = load().and_then(|b| image::load_from_memory(&b).ok()) else { return };
                // Cropped to the middle square.
                let square = img.resize_to_fill(256, 256, image::imageops::FilterType::Triangle).into_rgba8();
                let _ = send.send(egui::ColorImage::from_rgba_unmultiplied([256, 256], square.as_raw()));
                ctx.request_repaint();
            });
            (receive, None)
        });
        if texture.is_none() {
            if let Ok(img) = receive.try_recv() { *texture = Some(ctx.load_texture("page_thumb", img, egui::TextureOptions::LINEAR)); }
        }
        texture.as_ref().map(egui::load::SizedTexture::from_handle)
    }
}
