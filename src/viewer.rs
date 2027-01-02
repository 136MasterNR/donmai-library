//! The preview overlay: the picture grows out of the grid over a blurred backdrop,
//! with a sidebar that slides out from a handle on the right.
use super::*;
use std::sync::Arc;
use egui::{CursorIcon, PointerButton, Stroke};
use egui_phosphor::regular as icon;

const SIDE: f32 = 340.0;
pub const HANDLE: f32 = 26.0;
/// How far a picture can be zoomed in, as a multiple of its fitted size.
pub const MAX_ZOOM: f32 = 8.0;

/// Folder membership is stored as a "folder:name" user tag, so it lives in the image's JSON.
pub fn set_tags(meta: &mut serde_json::Value, typed: &str) {
    let mut all: Vec<String> = meta["user"]["tags"].as_array().into_iter().flatten()
        .filter_map(|v| v.as_str()).filter(|t| t.starts_with("folder:")).map(String::from).collect();
    all.extend(typed.split_whitespace().filter(|t| !t.starts_with("folder:")).map(String::from));
    meta["user"]["tags"] = all.into();
}

fn in_folder(i: &Item, q: &str) -> bool {
    i.meta["user"]["tags"].as_array().into_iter().flatten().any(|t| *t == q)
}

/// The full picture of an online post on its way. The preview stays dark and lights up from
/// the top as the file downloads, then the full picture takes its place.
pub struct Reveal {
    progress: Arc<player::Progress>,
    full: mpsc::Receiver<egui::ColorImage>,
    texture: Option<egui::TextureHandle>,
    /// Nothing is coming, so the preview is shown as it is.
    none: bool,
}

/// A download nobody is waiting for any more is stopped.
impl Drop for Reveal { fn drop(&mut self) { self.progress.cancel(); } }

impl Reveal {
    pub fn new(progress: Arc<player::Progress>, full: mpsc::Receiver<egui::ColorImage>, none: bool) -> Self {
        Reveal { progress, full, texture: None, none }
    }

    /// Nothing is coming: the download or the decoding failed.
    pub fn failed(&self) -> bool { self.none }

    /// The full picture once it is here; until then, how far down the preview is lit.
    /// It is only handed to the screen once `ready`, after the opening motion.
    pub fn step(&mut self, ctx: &egui::Context, ready: bool) -> (Option<egui::load::SizedTexture>, Option<f32>) {
        if ready && self.texture.is_none() && !self.none {
            match self.full.try_recv() {
                Ok(img) => self.texture = Some(ctx.load_texture("full", img, egui::TextureOptions::LINEAR)),
                Err(mpsc::TryRecvError::Disconnected) => self.none = true,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if let Some(t) = &self.texture { return (Some(egui::load::SizedTexture::from_handle(t)), None); }
        if self.none { return (None, None); }
        ctx.request_repaint_after(std::time::Duration::from_millis(50));
        (None, Some(self.progress.fraction().unwrap_or(0.0)))
    }
}

/// A picture at full size, decoded away from the drawing thread. The open one is kept, and the pages beside it.
pub struct Original { path: PathBuf, decoded: mpsc::Receiver<egui::ColorImage>, texture: Option<egui::TextureHandle>, failed: bool }

impl Original {
    fn decode(ctx: &egui::Context, path: PathBuf) -> Self {
        let (send, decoded) = mpsc::channel();
        let (ctx, file) = (ctx.clone(), path.clone());
        let limit = ctx.input(|x| x.max_texture_side) as u32;
        std::thread::spawn(move || {
            let _t = perf::time(format!("decode full image (background) {}", file.display()));
            let read = image::ImageReader::open(file).and_then(|r| r.with_guessed_format()).ok().and_then(|r| r.decode().ok());
            // Dropping the sender says that it failed.
            let Some(mut img) = read else { drop(send); ctx.request_repaint(); return };
            // The graphics card cannot take anything larger than this.
            if img.width() > limit || img.height() > limit { img = img.resize(limit, limit, image::imageops::FilterType::Triangle); }
            let rgba = img.into_rgba8();
            let size = [rgba.width() as usize, rgba.height() as usize];
            let _ = send.send(egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()));
            ctx.request_repaint();
        });
        Original { path, decoded, texture: None, failed: false }
    }
}

/// How long a right click takes to fit a zoomed picture again, in seconds.
const ZOOM_OUT: f32 = 0.08;

impl App {
    /// Decodes each of `paths` that is not held yet, and drops all others. Those decoded
    /// are handed to the graphics card once they may be shown.
    fn keep_originals(&mut self, ctx: &egui::Context, paths: &[&PathBuf], show: bool) {
        self.originals.retain(|o| paths.contains(&&o.path));
        for &path in paths {
            if !self.originals.iter().any(|o| o.path == *path) { self.originals.push(Original::decode(ctx, path.clone())); }
        }
        if !show { return; }
        for o in self.originals.iter_mut().filter(|o| o.texture.is_none() && !o.failed) {
            match o.decoded.try_recv() {
                Ok(img) => o.texture = Some(ctx.load_texture("original", img, egui::TextureOptions::LINEAR)),
                Err(mpsc::TryRecvError::Disconnected) => o.failed = true,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
    }

    /// The full-size texture of `path`, if it is ready.
    fn original(&self, path: &PathBuf) -> Option<egui::load::SizedTexture> {
        self.originals.iter().find(|o| o.path == *path)?.texture.as_ref().map(egui::load::SizedTexture::from_handle)
    }

    /// Brings back what a click on the picture hid, the sidebar included if it was out.
    pub fn unbare(&mut self) {
        if self.bare && !self.ui_locked { (self.bare, self.side_open) = (false, self.bare_side); }
    }

    /// Hides what is around the picture, or shows it again. `locked` keeps it hidden through zooming out.
    fn toggle_bare(&mut self, locked: bool) {
        (self.bare, self.ui_locked) = (!self.bare, locked);
        if self.bare { (self.bare_side, self.side_open) = (self.side_open, false); } else { self.side_open = self.bare_side; }
    }

    /// Goes to a page of the open work, or as near as there is. A new page starts upright, at the same zoom.
    fn lib_turn(&mut self, ctx: &egui::Context, page: usize, count: usize) {
        let page = page.min(count - 1);
        if page == self.lib_page.1 { return; }
        self.lib_page.1 = page;
        self.new_page();
        ctx.request_repaint();
    }

    /// Zoom carries over to the next page, and while zoomed in so does the place looked at.
    pub fn new_page(&mut self) {
        if self.zoom <= 1.0 { self.pan = Default::default(); }
        (self.flip, self.tapped) = (false, None);
    }

    /// Takes a picture of the library before the preview covers it, and blurs that.
    /// Returns true once the preview can be drawn.
    pub fn blur_behind(&mut self, ctx: &egui::Context) -> bool {
        if self.shot.is_some() { return true; }
        let now = ctx.input(|x| x.time);
        let Some(asked) = self.shot_asked else {
            self.shot_asked = Some(now);
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot);
            ctx.request_repaint();
            return false;
        };
        let screen = ctx.input(|x| x.events.iter().find_map(|e| match e {
            egui::Event::Screenshot { image, .. } => Some(image.clone()),
            _ => None,
        }));
        let Some(full) = screen else {
            ctx.request_repaint();
            // Do not wait forever if no picture arrives.
            return now - asked > 0.3;
        };
        // Half-strength blur: sample every 3rd pixel, then soften.
        let [w, h] = full.size;
        let small = image::RgbaImage::from_fn((w / 3).max(1) as u32, (h / 3).max(1) as u32, |x, y| {
            image::Rgba(full.pixels[(y as usize * 3).min(h - 1) * w + (x as usize * 3).min(w - 1)].to_array())
        });
        let soft = image::imageops::blur(&small, 3.0);
        let pixels = egui::ColorImage::from_rgba_unmultiplied([soft.width() as usize, soft.height() as usize], soft.as_raw());
        perf::note("waiting for the preview background", std::time::Duration::from_secs_f64((now - asked).max(0.0)));
        self.shot = Some(ctx.load_texture("behind", pixels, egui::TextureOptions::LINEAR));
        true
    }

    pub fn overlay(&mut self, ctx: &egui::Context) {
        let Some(mut i) = self.open.take() else { return };
        // Esc first puts a zoomed, moved or flipped picture back; pressed again it closes.
        let esc = ctx.input(|x| x.key_pressed(egui::Key::Escape));
        let changed = self.zoom > 1.0 || self.pan != egui::Vec2::ZERO || self.flip;
        if esc && changed { if self.zoom > 1.0 { self.unbare(); } (self.zoom, self.pan, self.flip) = (1.0, Default::default(), false); }
        let (mut close, mut dirty, mut search) = (esc && !changed, false, None);

        // A work of several pictures (a manga) is read page by page. The first is the item's own file.
        let pages: Vec<String> = i.pages().into_iter().map(String::from).collect();
        let count = pages.len() + 1;
        if self.lib_page.0 != i.id { (self.lib_page, self.lib_drawn) = ((i.id, 0), 0); }
        // On a video, Space plays and pauses instead of turning the page.
        let on_video = self.lib_page.1.checked_sub(1).map_or_else(|| player::is_video(i.s("file")), |n| pages.get(n).is_some_and(|p| player::is_video(p)));
        if count > 1 && !(on_video && ctx.input(|x| x.key_pressed(egui::Key::Space))) {
            if let Some(p) = reader::page_keys(ctx, self.lib_page.1, count, self.reader_rtl) { self.lib_turn(ctx, p, count); }
        }
        let page = self.lib_page.1.min(count - 1);
        let mut to = None;
        if self.lib_thumbs.0 != i.id { self.lib_thumbs = (i.id, Default::default()); }
        let files: Vec<PathBuf> = std::iter::once(image_path(&self.lib, &i)).chain(pages.iter().map(|p| self.lib.join("images").join(p))).collect();

        let now = ctx.input(|x| x.time);
        let t = ((now - *self.opened.get_or_insert(now)) / 0.28).clamp(0.0, 1.0) as f32;
        let t = 1.0 - (1.0 - t).powi(3);
        if t < 1.0 { ctx.request_repaint(); }

        let all = ctx.screen_rect(); // covers the title bar too
        let slide = ctx.animate_bool_with_time(egui::Id::new("side"), self.side_open, 0.22) * SIDE;
        let edge = all.right() - slide;
        // A title saved by chapter has its panel on the left.
        #[cfg(addon_mangadex)]
        let (left, jump, changed_pages) = self.mangadex_shelf(ctx, &i, self.lib_page.1.min(count - 1));
        #[cfg(not(addon_mangadex))]
        let (left, jump, changed_pages) = (0.0, None::<usize>, false);
        if let Some(p) = jump { self.lib_turn(ctx, p, count); }
        close |= changed_pages;
        let stage = Rect::from_min_max(pos2(all.left() + left, all.top()), pos2(edge, all.bottom()));

        // The pages beside the open one are decoded ahead. Until the open one is ready, the
        // page last drawn stays up, so that turning does not blink.
        let moving = |n: usize| player::is_video(&files[n].to_string_lossy());
        if moving(page) {
            self.lib_drawn = page;
        } else {
            self.lib_drawn = self.lib_drawn.min(count - 1);
            let near = [Some(page), Some(self.lib_drawn), (page + 1 < count).then_some(page + 1), page.checked_sub(1)];
            let near: Vec<&PathBuf> = near.into_iter().flatten().filter(|&n| !moving(n)).map(|n| &files[n]).collect();
            self.keep_originals(ctx, &near, t >= 1.0);
            if self.originals.iter().any(|o| o.path == files[page] && (o.texture.is_some() || o.failed)) { self.lib_drawn = page; }
        }
        let page = self.lib_drawn;

        // A video gets a player, kept for as long as the same file stays open.
        let path = if page == 0 { image_path(&self.lib, &i) } else { self.lib.join("images").join(&pages[page - 1]) };
        let shown = path.clone();
        let still = !moving(page);
        // A Danbooru post's notes belong to the first picture, which videos may come before.
        let post = ((0..count).find(|&n| !moving(n)) == Some(page)).then(|| crate::translate::danbooru(i.id)).flatten();
        if !moving(page) {
            self.player = None;
        } else if !matches!(&self.player, Some((p, _)) if *p == path) {
            let file = path.clone();
            self.player = Some((path, player::Player::new(ctx, move |_| Ok(std::sync::Arc::new(player::Media::file(file))))));
        }

        egui::Area::new(egui::Id::new("viewer")).order(egui::Order::Middle).fixed_pos(all.min).show(ctx, |ui| {
            ui.set_clip_rect(all);
            // Swallows clicks and scrolling so the grid underneath stays still.
            ui.allocate_rect(all, Sense::click_and_drag());
            // The library at full opacity, blurred. A plain fill stands in if there is no picture.
            match &self.shot {
                Some(shot) => {
                    let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                    ui.painter().image(shot.id(), all, uv, Color32::from_white_alpha((255.0 * t) as u8));
                }
                None => { ui.painter().rect_filled(all, 0.0, BG.gamma_multiply(t)); }
            }
            // A slight dark tint sets the picture apart from what is behind it.
            ui.painter().rect_filled(all, 0.0, Color32::from_black_alpha((80.0 * t) as u8));
            // Another page has its own size in the record; without it the first page's size is borrowed.
            let own = (page > 0).then(|| i.meta["page_sizes"][page - 1].as_array().and_then(|s| Some(vec2(s.first()?.as_f64()? as f32, s.get(1)?.as_f64()? as f32)))).flatten();
            let size = own.unwrap_or_else(|| vec2(i.n("width").max(1) as f32, i.n("height").max(1) as f32));
            self.viewer(ui, size, stage, t, &mut close, |app, ui, at| {
                if still {
                    app.translator.show(crate::translate::Pic::file(shown.clone(), post));
                    app.translator.ahead(files.iter().skip(page + 1).filter(|f| !player::is_video(&f.to_string_lossy())).take(2).map(|f| crate::translate::Pic::file(f.clone(), None)));
                }
                // The thumbnail is already loaded and stands in until the original is ready.
                // The original is handed to the screen only after the opening motion, so that
                // sending a large picture to the graphics card cannot make it stutter.
                let original = match &mut app.player {
                    Some((_, player)) => player.frame(ui.ctx()),
                    None => app.original(&shown),
                };
                original.or_else(|| {
                    // The thumbnail is of the first page only.
                    if page > 0 { return None; }
                    let uri = format!("file://{}", thumb_path(&app.lib, i.id).display());
                    app.visible.insert(uri.clone());
                    match egui::Image::from_uri(uri).load_for_size(ui.ctx(), at.size()) {
                        Ok(egui::load::TexturePoll::Ready { texture }) => Some(texture),
                        _ => None,
                    }
                })
            });
            to = self.edge_arrows(ui, size, stage, t, self.lib_page.1.min(count - 1), count, &mut close).or(to);

            let (seen, on) = self.side_handle(ui, all, edge);
            if count > 1 {
                let before = self.reader_rtl;
                let thumbs = &mut self.lib_thumbs.1;
                to = reader::page_controls(ui, stage, 16.0, seen, on, self.lib_page.1.min(count - 1), count, &mut self.reader_rtl, &mut |ctx, n| {
                    let file = files.get(n)?.clone();
                    thumbs.get(ctx, n, move || if player::is_video(&file.to_string_lossy()) { player::still(&file) } else { std::fs::read(file).ok() })
                }).or(to);
                if self.reader_rtl != before {
                    if let Err(e) = save_config(serde_json::json!({ "reader_right_to_left": self.reader_rtl })) { self.status = e.to_string(); }
                }
            }
            if let Some((_, player)) = &mut self.player {
                // Above the page strip when there is one.
                let lift = if count > 1 { 210.0 } else { 44.0 };
                let at = Rect::from_center_size(pos2(stage.center().x, stage.bottom() - lift), vec2(440.0_f32.min(stage.width() - 60.0), 40.0));
                player.controls(ui, at, seen, on);
            }

            if slide > 1.0 {
                let panel = Rect::from_min_size(pos2(edge, all.top()), vec2(SIDE, all.height()));
                ui.painter().rect_filled(panel, 0.0, Color32::from_rgba_unmultiplied(12, 12, 18, 215));
                let mut side = ui.new_child(egui::UiBuilder::new().max_rect(panel.shrink(16.0))).tap_clip(panel);
                self.details(&mut side, &mut i, &mut close, &mut dirty, &mut search);
            }
        });

        if let Some(p) = to { self.lib_turn(ctx, p, count); }

        if dirty || close {
            if let Err(e) = library::open(&self.lib).and_then(|mut db| save(&self.lib, &mut db, &i)) { self.status = e.to_string(); }
            self.reload();
        }
        if let Some(q) = search { self.search = format!("{q} "); self.folder = None; self.filter(); return; }
        if !close { self.open = Some(i); }
    }

    /// Zooming in with the sidebar shut clears the picture, the same as clicking it, so
    /// that one click brings everything back.
    fn bare_for_zoom(&mut self) {
        if !self.side_open && !self.bare { (self.bare, self.bare_side) = (true, false); }
    }

    /// The sidebar's handle: a straight line with an arrow in the middle. While the picture
    /// is bare it slides off the edge. Returns how far the controls laid over
    /// the picture are showing, from 0 to 1, and whether they can be used.
    pub fn side_handle(&mut self, ui: &mut Ui, all: Rect, edge: f32) -> (f32, bool) { self.handle_at(ui, all, edge, false) }

    /// The same handle for a panel on the left, whose right edge is `edge`. It opens and closes both sides.
    #[cfg(addon_mangadex)]
    pub fn left_side_handle(&mut self, ui: &mut Ui, all: Rect, edge: f32) { self.handle_at(ui, all, edge, true); }

    fn handle_at(&mut self, ui: &mut Ui, all: Rect, edge: f32, left: bool) -> (f32, bool) {
        // Everything laid over the picture goes while it is bare: the handle, and the buttons that follow `seen`.
        let on = !self.bare;
        let seen = ui.ctx().animate_bool_with_time(egui::Id::new("viewer_controls"), on, 0.2);
        if seen > 0.0 {
            let from = if left { edge } else { edge - HANDLE };
            let bar = Rect::from_min_max(pos2(from, all.top()), pos2(from + HANDLE, all.bottom()));
            // Only listens while wanted, so a fading handle never takes a drag.
            let resp = on.then(|| ui.interact(bar, ui.id().with(("handle", left)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand));
            let ink = Color32::from_white_alpha(if resp.as_ref().is_some_and(|r| r.hovered()) { 210 } else { 80 });
            let mut painter = ui.painter().clone();
            painter.multiply_opacity(seen);
            let bar = bar.translate(vec2(HANDLE * (1.0 - seen) * if left { -1.0 } else { 1.0 }, 0.0));
            painter.vline(bar.center().x, bar.y_range().shrink(16.0), Stroke::new(1.0_f32, ink));
            painter.circle(bar.center(), 12.0, PANEL, Stroke::new(1.0_f32, ink));
            let arrow = if self.side_open != left { icon::CARET_RIGHT } else { icon::CARET_LEFT };
            painter.text(bar.center(), Align2::CENTER_CENTER, arrow, FontId::proportional(14.0), Color32::WHITE);
            if resp.is_some_and(|r| r.clicked()) {
                self.side_open = !self.side_open;
                if self.zoom > 1.0 { self.bare_for_zoom(); }
            }
        }
        (seen, on)
    }

    /// The "copy image" button on the left of an online viewer's Save button. `copy` is false where there is no
    /// still picture. It comes and goes with the other controls. Returns whether it was pressed.
    pub fn copy_button(&mut self, ui: &mut Ui, stage: Rect, seen: f32, on: bool, copy: bool) -> bool {
        if seen <= 0.0 || !copy { return false; }
        let at = Rect::from_center_size(pos2(stage.center().x - 121.0, stage.bottom() - 44.0 + 90.0 * (1.0 - seen)), vec2(46.0, 46.0));
        let button = egui::Button::new(RichText::new(icon::COPY).size(20.0).color(Color32::WHITE))
            .fill(Color32::from_black_alpha(215)).rounding(23.0).sense(if on { Sense::click() } else { Sense::hover() });
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(at));
        child.multiply_opacity(seen);
        child.add_sized(at.size(), button).on_hover_text("Copy image").clicked()
    }

    /// The "Share" button of an online viewer, left of "copy image". Its outline tells the two apart.
    /// Returns whether it was pressed.
    pub fn share_button(&mut self, ui: &mut Ui, stage: Rect, seen: f32, on: bool) -> bool {
        if seen <= 0.0 { return false; }
        let at = Rect::from_center_size(pos2(stage.center().x - 175.0, stage.bottom() - 44.0 + 90.0 * (1.0 - seen)), vec2(46.0, 46.0));
        let text = RichText::new(icon::SHARE_NETWORK).size(20.0).color(Color32::WHITE);
        let button = egui::Button::new(text).fill(Color32::from_black_alpha(215)).stroke(Stroke::new(1.5_f32, ACCENT))
            .rounding(23.0).sense(if on { Sense::click() } else { Sense::hover() });
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(at));
        child.multiply_opacity(seen);
        child.add_sized(at.size(), button).on_hover_text("Copy a link that opens this post in Donmai Library").clicked()
    }

    /// A right click: fits a zoomed picture again, and brings back what was hidden to look closer. What a click
    /// hid stays hidden. On a fitted picture it returns.
    pub fn back_out(&mut self, close: &mut bool) {
        if self.zoom > 1.0 {
            (self.zoom, self.pan) = (1.0, Default::default());
            self.unbare();
        } else {
            *close = true;
        }
    }

    /// Zoom at the cursor, drag to move, middle-click to flip. Right-click to fit a zoomed picture again, and
    /// right-click a fitted one, or click outside it, to return.
    pub fn viewer(&mut self, ui: &mut Ui, size: egui::Vec2, stage: Rect, t: f32, close: &mut bool,
        picture: impl FnOnce(&mut Self, &mut Ui, Rect) -> Option<egui::load::SizedTexture>) {
        let resp = ui.interact(stage, ui.id().with("stage"), Sense::click_and_drag());
        // A picture that is opening always starts with its controls.
        if t < 1.0 { self.ui_locked = false; self.unbare(); }
        let area = stage;
        // As large as the window allows, keeping its proportions.
        let fit = (area.width() / size.x).min(area.height() / size.y);
        let base = Rect::from_center_size(area.center(), size * fit);
        let shown = |zoom: f32, pan: egui::Vec2| Rect::from_min_size(base.min + pan, base.size() * zoom);

        let (pointer, wheel) = ui.input(|x| {
            // Raw wheel steps (100 per notch, as in a browser), without egui's smoothing.
            let wheel: f32 = x.events.iter().map(|e| match e {
                egui::Event::MouseWheel { unit, delta, modifiers } if !modifiers.ctrl => match unit {
                    egui::MouseWheelUnit::Point => delta.y,
                    _ => delta.y * 100.0,
                },
                _ => 0.0,
            }).sum();
            (x.pointer.latest_pos(), wheel)
        });
        let r = shown(self.zoom, self.pan);
        // An edge arrow lies over the stage and takes its hover.
        let on_arrow = ui.ctx().data(|d| d.get_temp::<bool>(reader::edge_arrow_id())) == Some(true);
        if let Some(p) = pointer {
            // Scrolling out on a fitted picture does nothing, so it stays where it was put.
            if wheel != 0.0 && (wheel > 0.0 || self.zoom > 1.0) && (resp.hovered() || on_arrow) && r.contains(p) {
                let next = (self.zoom * (wheel * 0.0015).exp()).clamp(1.0, MAX_ZOOM);
                // Snap rounding leftovers to exactly fitted.
                let next = if next < 1.01 { 1.0 } else { next };
                self.pan += (p - r.min) * (1.0 - next / self.zoom);
                // Zoomed all the way back out: whatever a click hid while looking closer comes back.
                if next == 1.0 && self.zoom > 1.0 { self.unbare(); }
                if next > 1.0 && self.zoom == 1.0 { self.bare_for_zoom(); }
                self.zoom = next;
                if next == 1.0 { self.pan = Default::default(); }
            }
        }
        if resp.dragged_by(PointerButton::Primary) {
            self.pan += resp.drag_delta();
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        } else if resp.hovered() && (self.zoom > 1.0 || pointer.is_some_and(|p| shown(self.zoom, self.pan).contains(p))) {
            ui.ctx().set_cursor_icon(CursorIcon::Grab);
        }
        // Keep part of the picture on screen, so it cannot be lost: by dragging, or by turning
        // to a page of another shape while zoomed in.
        if self.zoom > 1.0 || resp.dragged_by(PointerButton::Primary) {
            let (now, keep) = (shown(self.zoom, self.pan), 80.0);
            self.pan.x += (area.left() + keep - now.right()).max(0.0) - (now.left() - area.right() + keep).max(0.0);
            self.pan.y += (area.top() + keep - now.bottom()).max(0.0) - (now.top() - area.bottom() + keep).max(0.0);
        }
        if resp.middle_clicked() { self.flip = !self.flip; }
        // A click outside the picture returns, except while zoomed, and a right click anywhere over the stage fits a
        // zoomed picture or returns from a fitted one. A click on the picture only hides or shows what is around it,
        // however quickly it is repeated.
        let on_picture = resp.interact_pointer_pos().is_some_and(|p| shown(self.zoom, self.pan).contains(p));
        let now = ui.input(|x| x.time);
        if on_picture && resp.clicked() { self.tapped = Some(now); }
        // Hiding the sidebar moves the picture, so the second click of a double click can miss it: that is not a way out.
        let leave = !on_picture && resp.clicked() && self.zoom == 1.0 && self.tapped.map_or(true, |last| now - last > 0.5);
        if leave { *close = true; }
        // A right button that moved while held counts as a drag to egui, not a click. It does the same all the same.
        if resp.secondary_clicked() || resp.drag_stopped_by(PointerButton::Secondary) {
            let was_zoomed = self.zoom > 1.0;
            self.back_out(close);
            if was_zoomed {
                ui.ctx().data_mut(|d| d.insert_temp(ui.id().with("zoom_out_until"), now + f64::from(ZOOM_OUT)));
            }
        }
        // A wheel event always takes precedence over the right-click animation. This keeps
        // scroll zoom immediate even if it happens during the short zoom-out transition.
        if wheel != 0.0 {
            ui.ctx().data_mut(|d| d.insert_temp(ui.id().with("zoom_out_until"), now - 1.0));
        }
        // One click on the picture hides the sidebar and the buttons around it, and only the next click brings them
        // back: zooming out leaves them hidden.
        if on_picture && resp.clicked() && t >= 1.0 { self.toggle_bare(!self.bare); }

        // Keep ordinary wheel zoom immediate. Only a right-click zoom-out uses the short
        // easing transition; sync the animation while idle so it starts at the current view.
        let zoom_out_until = ui.ctx().data(|d| d.get_temp::<f64>(ui.id().with("zoom_out_until")));
        let zoom_out_active = zoom_out_until.is_some_and(|until| now <= until);
        let duration = if zoom_out_active { ZOOM_OUT } else { 0.0 };
        let display_zoom = ui.ctx().animate_value_with_time(ui.id().with("zoom_out"), self.zoom, duration);
        let display_pan = egui::vec2(
            ui.ctx().animate_value_with_time(ui.id().with("zoom_out_x"), self.pan.x, duration),
            ui.ctx().animate_value_with_time(ui.id().with("zoom_out_y"), self.pan.y, duration),
        );
        // Grow from the clicked tile to the middle of the screen.
        let to = if zoom_out_active { shown(display_zoom, display_pan) } else { shown(self.zoom, self.pan) };
        let from = self.origin.unwrap_or_else(|| Rect::from_center_size(to.center(), to.size() * 0.9));
        let at = Rect::from_min_max(from.min.lerp(to.min, t), from.max.lerp(to.max, t));
        let mut clipped = ui.new_child(egui::UiBuilder::new().max_rect(stage));
        // While opening, the picture may start outside the stage (under the sidebar).
        if t >= 1.0 { clipped = clipped.tap_clip(stage); }
        self.translator.begin();
        let texture = picture(self, ui, at);
        // A translated page is the same shape as its original, so it follows zoom, pan and flip by itself.
        let texture = self.translator.replace(ui.ctx()).or(texture);
        let lit = self.lit.take();
        if let Some(texture) = texture {
            // Videos and animations too, but not while growing from the tile.
            let cleaned = (t >= 1.0)
                .then(|| self.denoise.shape(ui.ctx(), texture, at, stage, self.flip)).flatten();
            if let Some(shape) = cleaned {
                clipped.painter().add(shape);
            } else {
                // egui draws nothing for a rounded or plain image with reversed coordinates,
                // so the upside-down picture is painted as a mesh instead.
                if self.flip {
                    let upside_down = Rect::from_min_max(pos2(0.0, 1.0), pos2(1.0, 0.0));
                    clipped.painter().image(texture.id, at, upside_down, Color32::WHITE);
                } else {
                    egui::Image::from_texture(texture).rounding(10.0 * (1.0 - t)).paint_at(&clipped, at);
                }
            }
            // Dark below the part downloaded so far, with a line at its edge.
            if let Some(lit) = lit {
                let painter = clipped.painter();
                let edge = at.top() + at.height() * lit.clamp(0.0, 1.0);
                if lit < 1.0 { painter.rect_filled(Rect::from_min_max(pos2(at.left(), edge), at.max), 0.0, Color32::from_black_alpha((130.0 * t) as u8)); }
                if lit > 0.0 && lit < 1.0 { painter.hline(at.x_range(), edge, Stroke::new(1.5_f32, Color32::from_white_alpha(170))); }
            }
            if t >= 1.0 { self.translator.draw_notes(clipped.painter(), at, self.flip); }
        }
        self.denoise.hotkey(&clipped, stage);
        if t >= 1.0 { self.translator.controls(ui, stage, !self.bare); }
    }

    /// The sidebar. Only the tag list scrolls.
    fn details(&mut self, ui: &mut Ui, i: &mut Item, close: &mut bool, dirty: &mut bool, search: &mut Option<String>) {
        ui.horizontal(|ui| {
            if ui.button(format!("{}  Back", icon::ARROW_LEFT)).clicked() { *close = true; }
            ui.menu_button(format!("{}  Save to folder", icon::FOLDER_PLUS), |ui| self.folder_menu(ui, i, dirty));
            // The heart sits at the far right of the row.
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // Pink outline when not a favourite; a filled square when it is. The heart stays hollow.
                let pink = chrome::tint("favorite");
                let heart = egui::Button::new(RichText::new(icon::HEART).size(20.0).color(if i.fav() { Color32::WHITE } else { pink }))
                    .fill(if i.fav() { pink } else { Color32::TRANSPARENT })
                    .stroke(Stroke::new(1.5_f32, pink))
                    .rounding(9.0)
                    .min_size(vec2(36.0, 36.0));
                if ui.add(heart).on_hover_text("Favourite").clicked() { i.meta["user"]["favorite"] = (!i.fav()).into(); *dirty = true; }
            });
        });
        ui.add(egui::Label::new(RichText::new(i.title()).font(style::title_font(20.0))).truncate());
        let w = ui.available_width();
        if ui.add(egui::TextEdit::singleline(&mut self.tags_buf).hint_text("Your tags").desired_width(w)).lost_focus() {
            set_tags(&mut i.meta, &self.tags_buf);
            *dirty = true;
        }
        let mut note = i.meta["user"]["note"].as_str().unwrap_or("").to_string();
        let r = ui.add(egui::TextEdit::multiline(&mut note).hint_text("Note").desired_rows(2).desired_width(w));
        if r.changed() { i.meta["user"]["note"] = note.into(); }
        *dirty |= r.lost_focus();
        ui.label(RichText::new(format!("{} × {}  ·  {} KB  ·  #{}", i.n("width"), i.n("height"), i.n("file_size") / 1000, i.id)).color(MUTED));
        let more = i.pages().len();
        if more > 0 { ui.label(RichText::new(format!("Page {} of {}  ·  the first page holds the tags", self.lib_page.1.min(more) + 1, more + 1)).color(MUTED)); }
        ui.separator();
        ui.label(RichText::new("Tags").strong());
        // Leave room underneath for the delete button.
        let height = (ui.available_height() - 52.0).max(60.0);
        egui::ScrollArea::vertical().max_height(height).auto_shrink(false).show(ui, |ui| {
            for c in CATS {
                if i.tags(c).next().is_none() { continue; }
                ui.label(RichText::new(c).color(chrome::tint(c)));
                ui.horizontal_wrapped(|ui| for t in i.tags(c) {
                    if chrome::chip(ui, &t.replace('_', " "), chrome::tint(c), false).clicked() { *search = Some(t.to_string()); }
                });
            }
            ui.separator();
            ui.label(RichText::new(format!("Posted {}\nSaved {}", i.s("posted_at"), i.s("saved_at"))).color(MUTED));
            link(ui, i.s("source"));
            for a in i.meta["artists"].as_array().into_iter().flatten() {
                ui.label(RichText::new(a["name"].as_str().unwrap_or("artist")).color(chrome::tint("artist")));
                for u in a["urls"].as_array().into_iter().flatten() { link(ui, u["url"].as_str().unwrap_or("")); }
            }
        });
        ui.add_space(6.0);
        let red = Color32::from_rgb(200, 48, 62);
        let button = |text: String, fill: Color32| egui::Button::new(RichText::new(text).color(Color32::WHITE)).fill(fill).min_size(vec2(0.0, 36.0));
        if !self.confirm {
            let delete = button(format!("{}  Delete", icon::TRASH), red).min_size(vec2(ui.available_width(), 36.0));
            if ui.add(delete).clicked() { self.confirm = true; }
        } else {
            ui.horizontal(|ui| {
                if ui.add(button("Delete".into(), red)).clicked() {
                    // Closing as usual keeps any edits, should the deletion be undone.
                    self.mark_deleted(i.id);
                    *close = true;
                }
                if ui.add(button("Cancel".into(), Color32::from_white_alpha(24))).clicked() { self.confirm = false; }
            });
        }
    }

    fn folder_menu(&mut self, ui: &mut Ui, i: &mut Item, dirty: &mut bool) {
        let folders: Vec<String> = self.prefs.folders.iter().filter(|q| q.starts_with("folder:") && !q.contains(' ') && !self.is_hidden(q)).cloned().collect();
        let mut toggle = None;
        for q in folders {
            let mut on = in_folder(i, &q);
            if ui.checkbox(&mut on, extras::pretty(&q)).changed() { toggle = Some(q); }
        }
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.new_folder).hint_text("New folder").desired_width(150.0));
            let name = self.new_folder.trim().to_lowercase().replace(char::is_whitespace, "_");
            if ui.button("Add").clicked() && !name.is_empty() {
                let q = format!("folder:{name}");
                if !self.prefs.folders.contains(&q) { self.prefs.folders.push(q.clone()); self.persist(); }
                if !in_folder(i, &q) { toggle = Some(q); }
                self.new_folder.clear();
            }
        });
        if let Some(q) = toggle {
            let mut tags = i.meta["user"]["tags"].as_array().cloned().unwrap_or_default();
            if in_folder(i, &q) { tags.retain(|t| *t != q.as_str()); } else { tags.push(q.into()); }
            i.meta["user"]["tags"] = tags.into();
            *dirty = true;
        }
    }
}
