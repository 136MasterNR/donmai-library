//! Main screen: folders on the left, search on top, mosaic in the middle, quick tags on the right.
use super::*;
use super::extras::pretty;
use egui::Stroke;

const MIN_SIDE: f32 = 300.0; // no tile is ever narrower or shorter than this
const ROW: f32 = 480.0; // preferred row height
const GAP: f32 = 12.0;
pub const AHEAD: f32 = 900.0; // how far beyond the screen thumbnails are loaded

#[derive(Clone)]
pub struct Folder { pub query: String, pub count: usize, pub covers: Vec<usize>, pub auto: bool, pub artist: bool, pub tint: Option<Color32> }

/// A ring of every hue, clockwise from red at the top. Returns the hue under a
/// press or drag, and whether it has just been let go.
fn hue_wheel(ui: &mut Ui, current: Option<Color32>) -> (Option<f32>, bool) {
    const N: u32 = 90;
    let (r, resp) = ui.allocate_exact_size(vec2(150.0, 150.0), Sense::click_and_drag());
    let point = |turn: f32, radius: f32| {
        let angle = std::f32::consts::TAU * turn;
        r.center() + radius * vec2(angle.sin(), -angle.cos())
    };
    let mut mesh = egui::Mesh::default();
    for k in 0..=N {
        let turn = k as f32 / N as f32;
        let color = style::soften(style::hue_rgb(turn * 360.0));
        mesh.colored_vertex(point(turn, 72.0), color);
        mesh.colored_vertex(point(turn, 50.0), color);
        if k > 0 {
            let i = k * 2;
            mesh.add_triangle(i - 2, i - 1, i);
            mesh.add_triangle(i - 1, i + 1, i);
        }
    }
    ui.painter().add(mesh);
    if let Some(c) = current {
        let mark = point(style::hue_of(c) / 360.0, 61.0);
        ui.painter().circle(mark, 9.0, c, Stroke::new(2.5_f32, Color32::WHITE));
        ui.painter().circle_filled(r.center(), 28.0, c);
    }
    let held = resp.is_pointer_button_down_on() || resp.clicked() || resp.drag_stopped();
    let hue = resp.interact_pointer_pos().filter(|p| held && p.distance(r.center()) > 20.0)
        .map(|p| { let d = p - r.center(); d.x.atan2(-d.y).to_degrees().rem_euclid(360.0) });
    (hue, resp.clicked() || resp.drag_stopped())
}

/// Justified rows: every tile keeps its picture's proportions, so nothing is cropped.
/// A picture that would push a row below the minimum size waits for a later row.
/// Takes (image, width / height) and returns [image, x, y, width, height].
pub fn pack(mut queue: Vec<(usize, f32)>, width: f32, scale: f32) -> Vec<[usize; 5]> {
    let (mut out, mut y) = (vec![], 0.0);
    let width = width.max(MIN_SIDE * SCALES.0);
    // Large tiles still have to fit a narrow window.
    let (min, row_height) = ((MIN_SIDE * scale).min(width), ROW * scale);
    while !queue.is_empty() {
        let mut row = vec![queue.remove(0)];
        let (mut sum, mut thinnest) = (row[0].1, row[0].1);
        let height = |sum: f32, len: usize| (width - GAP * (len - 1) as f32) / sum;
        let mut k = 0;
        while k < queue.len().min(12) && height(sum, row.len()) > row_height {
            let a = queue[k].1;
            let h = height(sum + a, row.len() + 1);
            if h >= min && h * thinnest.min(a) >= min {
                sum += a;
                thinnest = thinnest.min(a);
                row.push(queue.remove(k));
            } else {
                k += 1;
            }
        }
        // A short last row is not blown up to fill the width.
        let mut h = height(sum, row.len()).min(row_height * 1.25).max(min);
        // A very tall picture alone in its row is made taller, so that the minimum width does not change its
        // shape. Past twice the usual row height it is cropped instead (`tile_uv`).
        if row.len() == 1 { h = h.max((min / thinnest).min(row_height * 2.0)); }
        let mut x = 0.0;
        for (n, a) in row {
            let w = (a * h).clamp(min, width);
            out.push([n, x as usize, y as usize, w as usize, h as usize]);
            x += w + GAP;
        }
        y += h + GAP;
    }
    out
}

/// The smallest and largest tile scale.
pub const SCALES: (f32, f32) = (0.5, 2.0);

/// How far the mouse moved sideways this frame while dragging `resp`. It is read from the mouse
/// itself, so it goes on counting when the pointer is stopped by the edge of the screen.
fn drag_x(ui: &Ui, resp: &egui::Response) -> f32 {
    let key = resp.id.with("raw_motion");
    let moved: Vec<f32> = ui.input(|i| i.events.iter().filter_map(|e| match e { egui::Event::MouseMoved(d) => Some(d.x), _ => None }).collect());
    let mut raw = !resp.drag_started() && ui.data(|d| d.get_temp::<bool>(key)).unwrap_or(false);
    raw |= !moved.is_empty();
    ui.data_mut(|d| d.insert_temp(key, raw));
    ui.ctx().request_repaint();
    // The pointer's own movement only stands in where the mouse reports none, never on top of it.
    if raw { moved.iter().sum::<f32>() / ui.ctx().pixels_per_point() } else { resp.drag_delta().x }
}

/// Left-dragging the start page of an online search. `before` is the page ahead of this frame,
/// which this replaces the number box's own dragging from. True when a drag ends on a new page.
pub fn page_drag(ui: &Ui, resp: &egui::Response, page: &mut u32, before: u32, last: u32) -> bool {
    const STEP: f32 = 10.0; // points of movement for one page
    let key = resp.id.with("page_drag");
    if resp.drag_started() { ui.data_mut(|d| d.insert_temp(key, (before, 0.0_f32))); }
    if !resp.dragged() && !resp.drag_stopped() { return false; }
    let Some((from, mut moved)) = ui.data(|d| d.get_temp::<(u32, f32)>(key)) else { return false };
    if resp.dragged_by(egui::PointerButton::Primary) { moved += drag_x(ui, resp); }
    // Held at the ends, so that turning back takes effect at once.
    moved = moved.clamp((1.0 - from as f32) * STEP, (last as f32 - from as f32) * STEP);
    ui.data_mut(|d| d.insert_temp(key, (from, moved)));
    *page = (from as f32 + moved / STEP).round() as u32;
    resp.drag_stopped() && *page != from
}

/// The tile scale at the end of a search bar: drag sideways with the left button to change it,
/// right-click for the normal size. Returns true when it has changed.
pub fn tile_scale(ui: &mut Ui, scale: &mut f32) -> bool {
    let before = *scale;
    let text = format!("{}  {:.0}%", egui_phosphor::regular::SQUARES_FOUR, *scale * 100.0);
    let button = egui::Button::new(RichText::new(text).size(15.0)).frame(false)
        .sense(Sense::click_and_drag()).min_size(vec2(82.0, 36.0));
    let resp = ui.add(button).on_hover_cursor(egui::CursorIcon::ResizeHorizontal)
        .on_hover_text("Tile size. Drag to change, right-click to reset");
    if resp.dragged_by(egui::PointerButton::Primary) {
        *scale = (*scale + drag_x(ui, &resp) * 0.005).clamp(SCALES.0, SCALES.1);
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }
    if resp.secondary_clicked() { *scale = 1.0; }
    // Saved once the drag ends, not at every step of it.
    if resp.drag_stopped() || resp.secondary_clicked() { let _ = save_config(serde_json::json!({ "tile_scale": *scale })); }
    // A right-click here must not also clear the search. This button is the first in every search bar,
    // so it starts the flag afresh each frame; `reset_click` only ever raises it.
    let over = resp.hovered();
    ui.data_mut(|d| d.insert_temp(egui::Id::new("over_reset_button"), over));
    *scale != before
}

/// For a search bar button that a right-click sets back to its default: true on that click, and the bar
/// is told not to clear the search for it.
pub fn reset_click(ui: &Ui, resp: &egui::Response) -> bool {
    if resp.hovered() { ui.data_mut(|d| d.insert_temp(egui::Id::new("over_reset_button"), true)); }
    resp.secondary_clicked()
}

/// Whether the pointer is over a search bar button that takes right-clicks for itself.
pub fn over_reset_button(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp(egui::Id::new("over_reset_button"))).unwrap_or(false)
}

/// Which part of a picture of shape `picture` fills a card of shape `card` without squashing it. Shapes are width
/// over height.
pub fn fill_uv(picture: f32, card: f32) -> Rect {
    if picture > card {
        let w = card / picture;
        Rect::from_min_max(pos2((1.0 - w) / 2.0, 0.0), pos2((1.0 + w) / 2.0, 1.0))
    } else {
        let h = picture / card;
        Rect::from_min_max(pos2(0.0, (1.0 - h) / 2.0), pos2(1.0, (1.0 + h) / 2.0))
    }
}

/// The part of a picture of shape `picture` (width over height) to paint on the tile `r`, enlarged by `zoom`.
/// A tile cannot always have its picture's shape (see `pack`), so what does not fit is cropped, never stretched.
/// A picture too tall for its tile is cropped from nearer the top, so faces stay in frame.
pub fn tile_uv(picture: f32, r: Rect, zoom: f32) -> Rect {
    let mut uv = fill_uv(picture, r.width() / r.height().max(1.0));
    let above = (1.0 - uv.height()) * 0.2;
    uv = Rect::from_min_size(pos2(uv.left(), above), uv.size());
    Rect::from_center_size(uv.center(), uv.size() / zoom)
}

/// A work of several pictures is shown as two cards: this draws the second, peeking out up and to the right of where
/// the first goes, and returns that place. Both cards keep the shape of the tile `r`, only smaller.
pub fn stack_back(ui: &Ui, r: Rect, second: egui::Image, uv: Rect, tiles: &denoise::Denoise) -> Rect {
    let step = (r.width().min(r.height()) * 0.07).clamp(8.0, 20.0);
    let size = r.size() * ((r.width() - step) / r.width());
    let back = Rect::from_min_size(pos2(r.right() - size.x, r.top()), size);
    ui.painter().rect_filled(back, 10.0, PANEL);
    tiles.tile(ui, second, uv, back);
    // Dimmed, so the first picture reads as the one on top.
    ui.painter().rect_filled(back, 10.0, Color32::from_black_alpha(90));
    ui.painter().rect_stroke(back, 10.0, egui::Stroke::new(1.0_f32, Color32::from_white_alpha(40)));
    Rect::from_min_size(pos2(r.left(), r.bottom() - size.y), size)
}

/// Drawn over the first card once its picture is in: its edge, and at `badge` how many pictures there are.
pub fn stack_front(ui: &Ui, front: Rect, badge: egui::Pos2, count: u64) {
    ui.painter().rect_stroke(front, 10.0, egui::Stroke::new(1.5_f32, Color32::from_black_alpha(170)));
    // A count of 0 is one that is not known.
    if count == 0 { return; }
    let badge = Rect::from_min_size(badge, vec2(44.0, 22.0));
    ui.painter().rect_filled(badge, 11.0, Color32::from_black_alpha(175));
    ui.painter().text(badge.center(), Align2::CENTER_CENTER, format!("{} {count}", egui_phosphor::regular::COPY), FontId::proportional(13.0), Color32::WHITE);
}

/// The shadow under a mosaic tile; it deepens on hover. Shared with the Browser tab.
pub fn tile_shadow(ui: &Ui, r: Rect, hover: f32) {
    let shadow = egui::epaint::Shadow { offset: vec2(0.0, 6.0), blur: 16.0 + 12.0 * hover, spread: 0.0, color: Color32::from_black_alpha(150) };
    ui.painter().add(shadow.as_shape(r, 10.0));
}

/// Title, score and date along the bottom of a tile, sliding away while it is hovered.
pub fn tile_strip(ui: &Ui, r: Rect, hover: f32, title: String, score: Option<i64>, posted: &str) { tile_strip_from(ui, r, hover, title, score, posted, None) }

/// `tile_strip`, with the icon of the Browser tab the picture was downloaded in ("danbooru" or "pixiv") before the title.
pub fn tile_strip_from(ui: &Ui, r: Rect, hover: f32, title: String, score: Option<i64>, posted: &str, from: Option<&str>) {
    if hover >= 1.0 { return; }
    let strip = Rect::from_min_max(pos2(r.left(), r.bottom() - 30.0), r.max).translate(vec2(0.0, 30.0 * hover));
    let clip = ui.painter().with_clip_rect(r.intersect(ui.clip_rect()));
    let shade = Color32::from_black_alpha((165.0 * (1.0 - hover)) as u8);
    clip.rect_filled(strip, egui::Rounding { nw: 0.0, ne: 0.0, sw: 10.0, se: 10.0 }, shade);
    let mut details: Vec<String> = score.map(|n| format!("{} {n}", egui_phosphor::regular::ARROW_FAT_UP)).into_iter().collect();
    details.extend(short_date(posted).map(|d| format!("{} {d}", egui_phosphor::regular::CALENDAR_BLANK)));
    // The details keep their full width on the right; the title gets the rest.
    let right = clip.text(strip.right_center() - vec2(10.0, 0.0), Align2::RIGHT_CENTER, details.join("   "),
        FontId::proportional(12.0), Color32::from_white_alpha(205).gamma_multiply(1.0 - hover));
    let icon = match from {
        Some("danbooru") => Some(egui::include_image!("../assets/donmai.png")),
        Some("x") => Some(egui::include_image!("../assets/x.png")),
        // An add-on's site, such as Pixiv.
        Some(site) => addons::origin_icon(site),
        None => None,
    };
    // The title makes room for the icon.
    let shift = if icon.is_some() { 22.0 } else { 0.0 };
    if let Some(source) = icon {
        let at = Rect::from_center_size(pos2(strip.left() + 17.0, strip.center().y), vec2(14.0, 14.0));
        // The X logo is black, so it gets a light backing on the dark strip.
        if from == Some("x") { clip.rect_filled(at.expand(2.0), 4.0, Color32::from_white_alpha(230).gamma_multiply(1.0 - hover)); }
        if let Ok(egui::load::TexturePoll::Ready { texture }) = egui::Image::new(source).load_for_size(ui.ctx(), at.size()) {
            clip.image(texture.id, at, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE.gamma_multiply(1.0 - hover));
        }
    }
    let mut title = egui::text::LayoutJob::simple_singleline(title, style::title_font(13.5), Color32::WHITE.gamma_multiply(1.0 - hover));
    title.wrap = egui::text::TextWrapping::truncate_at_width((right.left() - strip.left() - 22.0 - shift).max(0.0));
    let title = clip.layout_job(title);
    clip.galley(pos2(strip.left() + 10.0 + shift, strip.center().y - title.size().y / 2.0), title, Color32::WHITE);
}

/// A rounded panel with a top-to-bottom gradient. With `tab` > 0 the right part of
/// the top edge steps down in a smooth curve, which makes the folder shape.
fn slab(ui: &Ui, r: Rect, radius: f32, tab: f32, top: Color32, bottom: Color32, edge: Stroke) {
    const N: u32 = 48;
    let mut mesh = egui::Mesh::default();
    let (mut upper, mut lower) = (vec![], vec![]);
    for k in 0..=N {
        // Samples bunch up at both ends so the corners stay round.
        let x = r.left() + r.width() * (1.0 - (std::f32::consts::PI * k as f32 / N as f32).cos()) / 2.0;
        let d = (x - r.left()).min(r.right() - x).clamp(0.0, radius);
        let inset = radius - (radius * radius - (radius - d).powi(2)).max(0.0).sqrt();
        let t = ((x - r.left() - r.width() * 0.40) / (r.width() * 0.18)).clamp(0.0, 1.0);
        let a = pos2(x, r.top() + inset + tab * t * t * (3.0 - 2.0 * t));
        let b = pos2(x, r.bottom() - inset);
        for p in [a, b] {
            let mix = (p.y - r.top()) / r.height();
            let ch = |i: usize| (top[i] as f32 + (bottom[i] as f32 - top[i] as f32) * mix) as u8;
            mesh.colored_vertex(p, Color32::from_rgba_premultiplied(ch(0), ch(1), ch(2), ch(3)));
        }
        if k > 0 {
            let i = k * 2;
            mesh.add_triangle(i - 2, i - 1, i);
            mesh.add_triangle(i - 1, i + 1, i);
        }
        upper.push(a);
        lower.push(b);
    }
    ui.painter().add(mesh);
    upper.extend(lower.into_iter().rev());
    ui.painter().add(egui::Shape::closed_line(upper, edge));
}

/// Sorts general tags into groups by their wording.
fn group(t: &str) -> &'static str {
    let any = |k: &[&str]| k.iter().any(|k| t.ends_with(k));
    if any(&["hair", "ponytail", "twintails", "braid", "bangs", "ahoge"]) { "Hair" }
    else if any(&["eyes", "smile", "blush", "mouth", "glasses"]) { "Face" }
    else if any(&["shirt", "skirt", "dress", "uniform", "jacket", "hat", "ribbon", "bow", "gloves", "boots", "thighhighs", "kimono"]) { "Clothing" }
    else if any(&["background", "sky", "outdoors", "indoors", "night", "day", "water", "cloud", "flower"]) { "Scene" }
    else if any(&["girl", "girls", "boy", "boys", "solo"]) { "People" }
    else { "Other" }
}

impl App {
    pub fn browse(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("folders").exact_width(264.0).resizable(false).show_separator_line(false).show(ctx, |ui| self.folder_panel(ui));
        egui::SidePanel::right("quick").exact_width(250.0).resizable(false).show_separator_line(false).show(ctx, |ui| self.quick_tags(ui));
        egui::TopBottomPanel::top("search").show(ctx, |ui| {
            self.search_bar(ui);
        });
        egui::CentralPanel::default().show(ctx, |ui| self.mosaic(ui));
    }

    /// In place of the grid: why it is empty, and the way out of that.
    fn nothing_shown(&mut self, ui: &mut Ui) {
        use egui_phosphor::regular as icon;
        let searching = !self.search.trim().is_empty();
        if searching || self.folder.is_some() {
            let title = if searching { format!("No matches for “{}”", self.search.trim()) } else { "This folder is empty".to_string() };
            let detail = if searching && self.folder.is_some() { "Only the open folder was searched." }
                else if searching { "Check the spelling or use fewer tags." } else { "Pictures that belong to it will show up here." };
            let mut buttons = vec![];
            if searching { buttons.push("Clear search"); }
            if self.folder.is_some() { buttons.push("Show the whole library"); }
            if let Some(n) = recent::nothing(ui, icon::MAGNIFYING_GLASS, &title, detail, &buttons) {
                if buttons[n] == "Clear search" { self.search.clear(); } else { self.folder = None; }
                self.filter();
            }
        } else if !self.over_rating.is_empty() {
            recent::nothing(ui, icon::EYE_SLASH, "Hidden by the rating limit", "Raise the rating limit to see your pictures.", &[]);
        } else if self.job.is_some() {
            ui.spinner();
        } else if recent::nothing(ui, icon::IMAGES, "Your library is empty", "Save pictures from a Browser tab, or put files in the inbox.", &["Rescan the inbox"]).is_some() {
            self.scan(ui.ctx(), false);
        }
    }

    fn mosaic(&mut self, ui: &mut Ui) {
        if self.shown.is_empty() { self.nothing_shown(ui); return; }
        let mut pick = None;
        let sites = self.active_addons();
        egui::ScrollArea::vertical().auto_shrink(false).show_viewport(ui, |ui, vp| {
            let w = ui.available_width() - 16.0;
            if self.layout.0 != w as usize {
                let shapes = self.shown.iter().map(|&n| (n, self.items[n].n("width").max(1) as f32 / self.items[n].n("height").max(1) as f32)).collect();
                self.layout = (w as usize, pack(shapes, w, self.tile_scale));
            }
            let total = self.layout.1.last().map_or(0, |t| t[2] + t[4]);
            let o = ui.cursor().min;
            ui.allocate_space(vec2(w, total as f32));
            for k in 0..self.layout.1.len() {
                let [n, x, y, tw, th] = self.layout.1[k];
                let (top, size) = (y as f32, vec2(tw as f32, th as f32));
                if top > vp.max.y || top + size.y < vp.min.y {
                    // Get tiles that are nearly in view ready before they are scrolled to.
                    if top < vp.max.y + AHEAD && top + size.y > vp.min.y - AHEAD {
                        let uri = format!("file://{}", thumb_path(&self.lib, self.items[n].id).display());
                        let _ = egui::Image::from_uri(uri.clone()).load_for_size(ui.ctx(), size);
                        self.visible.insert(uri);
                        if !self.items[n].pages().is_empty() {
                            let uri = format!("file://{}", page_thumb_path(&self.lib, self.items[n].id).display());
                            let _ = egui::Image::from_uri(uri.clone()).load_for_size(ui.ctx(), size);
                            self.visible.insert(uri);
                        }
                        self.sharp_tile(ui.ctx(), n, Rect::from_min_size(o + vec2(x as f32, top), size));
                    }
                    continue;
                }
                let r = Rect::from_min_size(o + vec2(x as f32, top), size);
                let resp = ui.interact(r, ui.id().with(("tile", n)), Sense::click());
                let gone = self.doomed.contains(&self.items[n].id);
                let hover = ui.ctx().animate_bool(resp.id, resp.hovered() && !gone);
                tile_shadow(ui, r, hover);
                let path = thumb_path(&self.lib, self.items[n].id);
                self.visible.insert(format!("file://{}", path.display()));
                // A work of several pictures is a stack of two cards, as in the Pixiv browser.
                let i = &self.items[n];
                let count = i.pages().len() as u64 + 1;
                let second = page_thumb_path(&self.lib, i.id);
                // Without the second thumbnail (not made yet, or its file is gone) the tile is plain, with the count.
                let front = if count > 1 && second.exists() {
                    let uri = format!("file://{}", second.display());
                    self.visible.insert(uri.clone());
                    let size = i.meta["page_sizes"][0].as_array().and_then(|s| Some((s.first()?.as_f64()?, s.get(1)?.as_f64()?)));
                    let (w, h) = size.unwrap_or((i.n("width") as f64, i.n("height") as f64));
                    let uv = fill_uv((w.max(1.0) / h.max(1.0)) as f32, r.width() / r.height());
                    stack_back(ui, r, egui::Image::from_uri(uri), uv, &self.denoise)
                } else { r };
                cover_zoomed(ui, path, &self.items[n], front, 1.0 + 0.05 * hover, Some(&self.denoise));
                if let Some(sharp) = self.sharp_tile(ui.ctx(), n, r) {
                    // The same crop as the thumbnail under it.
                    let i = &self.items[n];
                    let uv = tile_uv(i.n("width").max(1) as f32 / i.n("height").max(1) as f32, front, 1.0 + 0.05 * hover);
                    self.denoise.tile(ui, egui::Image::from_texture(sharp), uv, front);
                }
                // The count sits at the top right, clear of the heart.
                if count > 1 { stack_front(ui, front, pos2(r.right() - 52.0, r.top() + 8.0), count); }
                let i = &self.items[n];
                if i.fav() {
                    let b = Rect::from_min_size(r.left_top() + vec2(8.0, 8.0), vec2(26.0, 22.0));
                    ui.painter().rect_filled(b, 8.0, Color32::from_black_alpha(170));
                    ui.painter().text(b.center(), Align2::CENTER_CENTER, "♥", FontId::proportional(13.0), Color32::WHITE);
                }
                let i = &self.items[n];
                if !gone && player::is_video(i.s("file")) {
                    let file = image_path(&self.lib, i);
                    let key = file.display().to_string();
                    if !player::preview(&mut self.preview, self.open.is_none(), ui, key, r, move |_| Ok(std::sync::Arc::new(player::Media::file(file)))) { player::badge(ui, r); }
                }
                tile_strip_from(ui, r, hover, i.title(), i.score(), i.s("posted_at"), i.downloaded_from());
                if gone {
                    // Greyed out, with nothing to do but take it back.
                    ui.painter().rect_filled(r, 10.0, Color32::from_rgba_unmultiplied(28, 28, 32, 215));
                    ui.painter().text(r.center() - vec2(0.0, 22.0), Align2::CENTER_CENTER, format!("{}  Deleted", egui_phosphor::regular::TRASH),
                        FontId::proportional(18.0), Color32::from_white_alpha(170));
                    let at = Rect::from_center_size(r.center() + vec2(0.0, 18.0), vec2(96.0, 32.0));
                    let undo = egui::Button::new(RichText::new(format!("{}  Undo", egui_phosphor::regular::ARROW_COUNTER_CLOCKWISE)).color(Color32::WHITE)).fill(ACCENT);
                    // In a child of its own, so it does not move the layout.
                    if ui.new_child(egui::UiBuilder::new().max_rect(at)).add_sized(at.size(), undo).clicked() {
                        pick = Some(menu::Pick::Undo(self.items[n].id));
                    }
                } else {
                    if resp.clicked() { self.show(self.items[n].clone()); self.origin = Some(r); }
                    resp.context_menu(|ui| menu::library_menu(ui, &self.lib, &self.items[n], &sites, &mut pick));
                }
            }
        });
        if let Some(pick) = pick { self.picked(ui.ctx(), pick); }
    }

    /// The sharper picture for a library tile larger than its thumbnail.
    fn sharp_tile(&mut self, ctx: &egui::Context, n: usize, r: Rect) -> Option<egui::load::SizedTexture> {
        let i = &self.items[n];
        // A video has only its thumbnail.
        if player::is_video(i.s("file")) { return None; }
        let (w, h) = (i.n("width").max(1) as f32, i.n("height").max(1) as f32);
        // The thumbnail fits within 1280 x 960.
        let has = w.max(h) * (1280.0 / w).min(960.0 / h).min(1.0);
        let side = sharp::wanted(ctx, r, has, w.max(h))?;
        let file = image_path(&self.lib, i);
        self.sharp.get(ctx, &file.display().to_string(), side, || menu::Source::File(file.clone()))
    }

    fn folder_panel(&mut self, ui: &mut Ui) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            for (auto, artist, title) in [(false, false, "Saved folders"), (true, false, "Characters"), (true, true, "Artists")] {
                let list: Vec<Folder> = self.folders.iter().filter(|f| f.auto == auto && f.artist == artist).cloned().collect();
                if list.is_empty() { continue; }
                ui.heading(title);
                for pair in list.chunks(2) {
                    ui.horizontal(|ui| for f in pair { self.folder(ui, f); });
                }
            }
        });
    }

    fn folder(&mut self, ui: &mut Ui, f: &Folder) {
        let (r, resp) = ui.allocate_exact_size(vec2(116.0, 116.0), Sense::click());
        if !ui.is_rect_visible(r) { return; }
        let resp = resp.on_hover_text(format!("{} ({})", pretty(&f.query), f.count));
        let white = |a| Color32::from_white_alpha(a);
        let glow = ui.ctx().animate_bool(resp.id.with("glow"), resp.hovered());
        let r = style::lift(ui, &resp, r);
        let edge = Stroke::new(1.0_f32, white(30 + (50.0 * glow) as u8));
        let lit = (14.0 * glow) as u8;
        // Translucent smoke, so whatever is behind shows through.
        let smoke = |v: u8, a: u8| {
            let [r, g, b] = match f.tint {
                Some(c) => [c.r(), c.g(), c.b()].map(|t| (u16::from(t) * u16::from(v) / 120).min(235) as u8 + lit),
                None => [v + lit, v + lit, v + lit + 6],
            };
            Color32::from_rgba_unmultiplied(r, g, b, a)
        };
        // Back: one silhouette whose tab flows into the body.
        slab(ui, r, 16.0, 11.0, smoke(100, 150), smoke(30, 175), edge);
        for (k, &n) in f.covers.iter().enumerate().rev() {
            let p = Rect::from_min_size(r.min + vec2(10.0 + k as f32 * 23.0, 18.0 + k as f32 * 3.0), vec2(50.0, 66.0));
            self.small_thumb(ui, n, p);
            ui.painter().rect_stroke(p, 10.0, Stroke::new(1.0_f32, white(60)));
        }
        // Front: a padded matte panel with a soft shadow above it and a lit rim.
        let pocket = Rect::from_min_max(pos2(r.left(), r.bottom() - 60.0), r.max);
        for k in 1..=4 { ui.painter().hline(pocket.x_range().shrink(12.0), pocket.top() - k as f32, Stroke::new(1.0_f32, Color32::from_black_alpha(70 - k * 15))); }
        // Frost: the blurred cover, then a thin tint and a gloss along the top.
        if let Some(&n) = f.covers.first() { self.frost(ui, n, pocket); }
        slab(ui, pocket, 18.0, 0.0, smoke(120, 115), smoke(14, 165), edge);
        ui.painter().hline(pocket.x_range().shrink(17.0), pocket.top() + 1.0, Stroke::new(1.0_f32, white(95)));
        ui.painter().rect_stroke(pocket.shrink(2.5), 15.5, Stroke::new(1.0_f32, white(14)));
        let dot = if let Some(c) = f.tint { c } else if f.artist { chrome::tint("artist") } else if f.auto { chrome::tint("character") } else { chrome::GOLD };
        ui.painter().circle_filled(pocket.right_bottom() - vec2(14.0, 14.0), 3.0, dot);
        let clip = ui.painter().with_clip_rect(pocket.shrink2(vec2(10.0, 4.0)).intersect(ui.clip_rect()));
        clip.text(pocket.min + vec2(12.0, 17.0), Align2::LEFT_TOP, pretty(&f.query), FontId::proportional(13.5), Color32::WHITE);
        clip.text(pocket.min + vec2(12.0, 36.0), Align2::LEFT_TOP, format!("{} image{}", f.count, if f.count == 1 { "" } else { "s" }), FontId::proportional(11.0), white(140));
        // Opening a folder is going somewhere, not typing a search.
        if self.folder.as_ref() == Some(&f.query) { ui.painter().rect_stroke(r.expand(3.0), 20.0, Stroke::new(1.5_f32, ACCENT)); }
        if resp.clicked() { self.folder = Some(f.query.clone()); self.search.clear(); self.filter(); }
        if !f.auto && f.query != extras::FAVS {
            resp.context_menu(|ui| {
                ui.label("Tint");
                let (hue, released) = hue_wheel(ui, f.tint);
                // The folder follows the drag; the choice is written when let go.
                if let Some(hue) = hue {
                    let rgb = style::hue_rgb(hue);
                    self.prefs.tints.insert(f.query.clone(), rgb);
                    if let Some(x) = self.folders.iter_mut().find(|x| x.query == f.query) { x.tint = Some(style::soften(rgb)); }
                }
                if released { self.persist(); }
                if ui.button("No tint").clicked() {
                    self.prefs.tints.remove(&f.query);
                    self.persist();
                    ui.close_menu();
                }
                ui.separator();
                if ui.button("Remove folder (keeps images)").clicked() {
                    self.prefs.folders.retain(|q| *q != f.query);
                    self.prefs.tints.remove(&f.query);
                    if self.folder.as_ref() == Some(&f.query) { self.folder = None; self.filter(); }
                    self.persist();
                    ui.close_menu();
                }
            });
        }
    }

    /// Tags found in the current results, grouped. Clicking one adds it to the search bar.
    fn quick_tags(&mut self, ui: &mut Ui) {
        let mut groups: Vec<(&str, &str, Vec<String>)> = vec![("Favourites", "favorite", self.prefs.tags.iter().filter(|t| !self.is_hidden(t)).cloned().collect())];
        for (title, cat) in [("Series", "copyright"), ("Characters", "character"), ("Artists", "artist")] {
            groups.push((title, cat, self.top_tags(cat, 12).into_iter().map(|t| t.0).collect()));
        }
        let general = self.top_tags("general", 80);
        for g in ["People", "Hair", "Face", "Clothing", "Scene", "Other"] {
            groups.push((g, "general", general.iter().filter(|t| group(&t.0) == g).take(12).map(|t| t.0.clone()).collect()));
        }
        ui.heading("Quick tags");
        let (mut clicked, mut pinned) = (None, None);
        egui::ScrollArea::vertical().show(ui, |ui| for (title, cat, tags) in groups {
            if tags.is_empty() { continue; }
            egui::CollapsingHeader::new(title).default_open(title != "Other").show(ui, |ui| ui.horizontal_wrapped(|ui| {
                for t in tags {
                    let on = self.search.split_whitespace().any(|x| x == t);
                    let chip = chrome::chip(ui, &pretty(&t), chrome::tint(cat), on).on_hover_text("Right-click to favourite");
                    if chip.clicked() { clicked = Some(t.clone()); }
                    if chip.secondary_clicked() { pinned = Some(t); }
                }
            }));
        });
        if let Some(t) = clicked { self.toggle(&t); }
        if let Some(t) = pinned { self.pin(&t); }
    }
}

/// The width over height of a downloaded picture, read from the file itself. The size the site
/// reports can differ from the picture that was downloaded (a small thumbnail, a cropped one),
/// and a tile shaped by the wrong ratio stretches it. `fallback` is used if the file will not say.
pub fn real_aspect(bytes: &[u8], fallback: f32) -> f32 {
    let size = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok().and_then(|r| r.into_dimensions().ok());
    match size { Some((w, h)) if w > 0 && h > 0 => w as f32 / h as f32, _ => fallback }
}
