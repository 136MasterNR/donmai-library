//! Custom window frame (title bar, window buttons, resize edges), and tag chips.
use super::*;
use egui::{viewport::ResizeDirection as Dir, CursorIcon, Stroke, ViewportCommand as Cmd};
use egui_phosphor::regular as icon;

pub const GOLD: Color32 = Color32::from_rgb(255, 200, 87);

pub fn tint(cat: &str) -> Color32 {
    match cat {
        "artist" => Color32::from_rgb(255, 128, 140),
        "character" => Color32::from_rgb(92, 214, 150),
        "copyright" => Color32::from_rgb(190, 140, 255),
        "meta" => GOLD,
        "favorite" => Color32::from_rgb(255, 110, 170),
        _ => Color32::from_rgb(112, 164, 255),
    }
}

pub fn chip(ui: &mut Ui, label: &str, c: Color32, on: bool) -> egui::Response {
    ui.add(egui::Button::new(RichText::new(label).color(if on { Color32::WHITE } else { c }))
        .fill(c.gamma_multiply(if on { 0.55 } else { 0.13 }))
        .stroke(Stroke::new(1.0_f32, c.gamma_multiply(if on { 1.0 } else { 0.3 })))
        .rounding(14.0)
        .wrap_mode(egui::TextWrapMode::Extend))
}

/// A `chip` with the tag's English name small above it. The line is kept when there is none, so that rows stay even.
pub fn chip_translated(ui: &mut Ui, english: &str, label: &str, c: Color32) -> egui::Response {
    let room = (ui.max_rect().width() - 24.0).max(40.0);
    let line = |ui: &Ui, text: &str, size: f32, color: Color32| {
        let mut job = egui::text::LayoutJob::simple_singleline(text.to_string(), FontId::proportional(size), color);
        job.wrap = egui::text::TextWrapping::truncate_at_width(room);
        ui.fonts(|f| f.layout_job(job))
    };
    let main = line(ui, label, 14.0, c);
    let top = line(ui, english, 10.5, MUTED);
    let pill = vec2(main.size().x + 20.0, 26.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(pill.x.max(top.size().x + 8.0), 14.0 + pill.y), Sense::click());
    let body = Rect::from_min_size(pos2(rect.left(), rect.bottom() - pill.y), pill);
    ui.painter().galley(pos2(rect.left() + 8.0, rect.top()), top, MUTED);
    ui.painter().rect(body, 13.0, c.gamma_multiply(if resp.hovered() { 0.28 } else { 0.13 }), Stroke::new(1.0_f32, c.gamma_multiply(0.3)));
    ui.painter().galley(pos2(body.left() + 10.0, body.center().y - main.size().y / 2.0), main, c);
    resp
}

/// Focuses a search box when it is next drawn. Asking for focus directly from a place where the box is not drawn
/// that frame (Back from Settings) leaves egui's focus on a widget that does not exist, and the accessibility
/// tree panics on that. `search_caret`, called where each box is drawn, does the focusing.
pub fn focus_when_drawn(ctx: &egui::Context, id: egui::Id) { ctx.data_mut(|d| d.insert_temp(id.with("focus"), true)); }

/// Stands between what has been entered and what is only being offered.
/// Call just before a search box is added. egui times the caret's blink from the last edit, so a click
/// could land while it was hidden. Here it is timed from the latest focus, click or key press instead.
pub fn search_caret(ui: &mut Ui, id: egui::Id) {
    if ui.data_mut(|d| d.remove_temp::<bool>(id.with("focus"))).is_some() { ui.memory_mut(|m| m.request_focus(id)); }
    let key = id.with("caret");
    let focused = ui.memory(|m| m.has_focus(id));
    let (now, acted) = ui.input(|i| (i.time, i.pointer.any_pressed()
        || i.events.iter().any(|e| matches!(e, egui::Event::Key { pressed: true, .. } | egui::Event::Text(_) | egui::Event::Paste(_)))));
    let (was, mut since): (bool, f64) = ui.data(|d| d.get_temp(key)).unwrap_or((false, now));
    if acted || (focused && !was) { since = now; }
    ui.data_mut(|d| d.insert_temp(key, (focused, since)));
    let cursor = &mut ui.visuals_mut().text_cursor;
    cursor.blink = false;
    if !focused { return; }
    let (on, off) = (f64::from(cursor.on_duration), f64::from(cursor.off_duration));
    let phase = (now - since) % (on + off);
    if phase >= on { cursor.stroke.color = Color32::TRANSPARENT; }
    let next = if phase < on { on - phase } else { on + off - phase };
    ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(next));
}

/// Outlines a search bar in purple while its box has the keyboard.
pub fn search_outline(ui: &Ui, bar: Rect, id: egui::Id) {
    if ui.memory(|m| m.has_focus(id)) { ui.painter().rect_stroke(bar, 14.0, Stroke::new(1.5_f32, ACCENT)); }
}

pub fn suggestion_divider(ui: &mut Ui) {
    ui.add_space(6.0);
    ui.separator();
    ui.label(RichText::new("Suggestions").size(11.0).color(MUTED));
}

/// A suggested tag: grey, with only a dot for its category, so it cannot be taken
/// for an entered one, which is filled with its colour. `next` is the one Tab takes.
pub fn suggestion(ui: &mut Ui, label: &str, c: Color32, next: bool) -> egui::Response {
    let r = ui.add(egui::Button::new(RichText::new(format!("     {label}")).size(15.0).color(Color32::from_gray(if next { 215 } else { 155 })))
        .fill(Color32::TRANSPARENT)
        .stroke(Stroke::new(1.0_f32, Color32::from_white_alpha(if next { 60 } else { 0 })))
        .rounding(8.0).min_size(vec2(0.0, 30.0)).wrap_mode(egui::TextWrapMode::Extend));
    ui.painter().circle_filled(pos2(r.rect.left() + 11.0, r.rect.center().y), 3.0, c);
    r
}

/// A suggestion with its English version small on top, for a tag written in another language.
/// With none, the tag stands alone on a centred line.
pub fn suggestion_stacked(ui: &mut Ui, english: &str, label: &str, c: Color32, next: bool) -> egui::Response {
    let grey = Color32::from_gray(if next { 215 } else { 155 });
    let main = ui.painter().layout_no_wrap(label.to_string(), FontId::proportional(14.0), grey);
    let top = (!english.is_empty()).then(|| ui.painter().layout_no_wrap(english.to_string(), FontId::proportional(10.5), Color32::from_gray(if next { 175 } else { 120 })));
    let width = main.size().x.max(top.as_ref().map_or(0.0, |t| t.size().x)) + 30.0;
    let (rect, r) = ui.allocate_exact_size(vec2(width, 34.0), Sense::click());
    if next || r.hovered() { ui.painter().rect_stroke(rect, 8.0, Stroke::new(1.0_f32, Color32::from_white_alpha(if next { 60 } else { 30 }))); }
    ui.painter().circle_filled(pos2(rect.left() + 11.0, rect.center().y), 3.0, c);
    let x = rect.left() + 22.0;
    match top {
        Some(t) => {
            let (th, mh) = (t.size().y, main.size().y);
            let y = rect.center().y - (th + mh) / 2.0;
            ui.painter().galley(pos2(x, y), t, grey);
            ui.painter().galley(pos2(x, y + th), main, grey);
        }
        None => {
            let y = rect.center().y - main.size().y / 2.0;
            ui.painter().galley(pos2(x, y), main, grey);
        }
    }
    r
}

fn window_button(ui: &mut Ui, glyph: &str, tip: &str, hover: Color32) -> bool {
    let (r, resp) = ui.allocate_exact_size(vec2(46.0, 40.0), Sense::click());
    if resp.hovered() { ui.painter().rect_filled(r, 0.0, hover); }
    ui.painter().text(r.center(), Align2::CENTER_CENTER, glyph, FontId::proportional(16.0), Color32::WHITE);
    resp.on_hover_text(tip).clicked()
}

impl App {
    /// Opens maximized on the monitor used last time, remembers it, and handles F11.
    pub fn window(&mut self, ctx: &egui::Context) {
        let ppp = ctx.pixels_per_point();
        let (rect, max, full, min, closing, f11) = ctx.input(|i| {
            let v = i.viewport();
            (v.outer_rect, v.maximized.unwrap_or(false), v.fullscreen.unwrap_or(false), v.minimized.unwrap_or(false), v.close_requested(), i.key_pressed(egui::Key::F11))
        });
        match self.frames {
            0 => {
                // The position is kept in screen pixels, so mixed display scales don't move it.
                let saved: Option<[f32; 2]> = std::fs::read(config()).ok()
                    .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
                    .and_then(|v| serde_json::from_value(v["window"].clone()).ok());
                // Centre on the saved monitor, or on the current one the first time.
                let screen = ctx.input(|i| i.viewport().monitor_size);
                let centre = saved.map(|[x, y]| pos2(x / ppp, y / ppp)).or_else(|| screen.map(|m| pos2(m.x / 2.0, m.y / 2.0)));
                if let Some(c) = centre { ctx.send_viewport_cmd(Cmd::OuterPosition(c - ctx.screen_rect().size() / 2.0)); }
                ctx.request_repaint();
            }
            1 => ctx.send_viewport_cmd(Cmd::Maximized(true)),
            _ => {
                // The window's centre says which monitor it is on.
                if let (false, Some(r)) = (min, rect) { self.place = Some([r.center().x * ppp, r.center().y * ppp]); }
            }
        }
        if self.frames < 2 { self.frames += 1; ctx.request_repaint(); }
        if closing {
            tagcache::flush();
            if let Some(p) = self.place { let _ = save_config(serde_json::json!({ "window": p })); }
        }
        if f11 { ctx.send_viewport_cmd(Cmd::Fullscreen(!full)); }
        // In fullscreen the title bar appears when the pointer touches the top edge.
        let y = ctx.input(|i| i.pointer.hover_pos()).map_or(f32::MAX, |p| p.y);
        self.reveal = !full || y < 3.0 || (self.reveal && y < 40.0);
        if !max && !full { resize_edges(ctx); }
    }

    pub fn title_bar(&mut self, ctx: &egui::Context) {
        if !self.reveal { return; }
        let (max, full) = ctx.input(|i| (i.viewport().maximized.unwrap_or(false), i.viewport().fullscreen.unwrap_or(false)));
        let frame = egui::Frame::none().fill(Color32::from_black_alpha(140));
        egui::TopBottomPanel::top("title").exact_height(40.0).frame(frame).show_separator_line(false).show(ctx, |ui| {
            // Registered first, so the buttons drawn over it still receive clicks.
            let drag = ui.interact(ui.max_rect(), ui.id().with("drag"), Sense::click_and_drag());
            if drag.drag_started() { ctx.send_viewport_cmd(Cmd::StartDrag); }
            if drag.double_clicked() { toggle_max(ctx, max); }
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.add_space(14.0);
                // Not interactive, so that dragging on it still moves the window.
                ui.add(egui::Image::new(egui::include_image!("../assets/icon-small.png")).fit_to_exact_size(vec2(24.0, 24.0)));
                ui.add_space(4.0);
                ui.label(RichText::new("Donmai library").strong());
                ui.add_space(18.0);
                let arrow = |ui: &mut Ui, on: bool, glyph: &str, tip: &str| ui.add_enabled(on, egui::Button::new(glyph).frame(false)).on_hover_text(tip).clicked();
                if arrow(ui, !self.history.past.is_empty(), icon::ARROW_LEFT, "Back (Alt+Left)") { self.history.request = Some(true); }
                if arrow(ui, !self.history.future.is_empty(), icon::ARROW_RIGHT, "Forward (Alt+Right)") { self.history.request = Some(false); }
                ui.add_space(10.0);
                if self.open.is_none() {
                    self.donmai_tabs(ctx, ui);
                    self.addon_title_tabs(ctx, ui);
                    ui.add_space(10.0);
                    if ui.selectable_label(self.settings, icon::GEAR).on_hover_text("Settings").clicked() { self.settings = self.browser.on || self.addon_tab_on() || !self.settings; self.browser.on = false; self.leave_addon_tabs(); }
                    self.addons_button(ui);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    if window_button(ui, icon::X, "Close", Color32::from_rgb(216, 52, 66)) { ctx.send_viewport_cmd(Cmd::Close); }
                    let glyph = if max { icon::COPY } else { icon::SQUARE };
                    if window_button(ui, glyph, if max { "Restore" } else { "Maximize" }, Color32::from_white_alpha(28)) { toggle_max(ctx, max); }
                    if window_button(ui, icon::MINUS, "Minimize", Color32::from_white_alpha(28)) { ctx.send_viewport_cmd(Cmd::Minimized(true)); }
                    let glyph = if full { icon::CORNERS_IN } else { icon::CORNERS_OUT };
                    if window_button(ui, glyph, "Fullscreen (F11)", Color32::from_white_alpha(28)) { ctx.send_viewport_cmd(Cmd::Fullscreen(!full)); }
                });
            });
        });
    }

    /// Library and Browser, held in one Donmai-coloured capsule behind the site's icon.
    fn donmai_tabs(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let tabs = [
            (format!("{}  Library", icon::IMAGES), !self.browser.on && !self.addon_tab_on()),
            (format!("{}  Browser", icon::GLOBE), self.browser.on),
        ];
        // On orange, the chosen tab is the icon's dark outline colour, not the accent.
        match tab_capsule(ui, egui::include_image!("../assets/donmai.png"), donmai_shade(), Color32::from_rgba_unmultiplied(40, 17, 2, 215), &tabs, "donmai", (0.0, 7.0)) {
            Some(0) => { self.browser.on = false; self.leave_addon_tabs(); self.settings = false; }
            Some(_) => self.open_browser(ctx),
            None => {}
        }
    }

}

/// A site's icon and its tabs in one gradient capsule (`shade` is left, right and rim colours).
/// The open tab is a dark pill (`chosen`) inside it.
/// The whole capsule is one click target that fills the title bar from its top edge to its bottom edge, and
/// reaches `grow` further to the left and right. Every point of it belongs to a tab: the tab under the pointer,
/// the first tab for the icon, the last tab past its end. Returns the tab that was clicked.
pub(crate) fn tab_capsule(ui: &mut Ui, logo: egui::ImageSource<'static>, shade: [Color32; 3], chosen: Color32, tabs: &[(String, bool)], salt: &str, grow: (f32, f32)) -> Option<usize> {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let widths: Vec<f32> = tabs.iter().map(|(label, _)| ui.painter().layout_no_wrap(label.clone(), font.clone(), Color32::WHITE).size().x + 24.0).collect();
    let (rect, _) = ui.allocate_exact_size(vec2(5.0 + 26.0 + 3.0 + widths.iter().sum::<f32>() + 4.0, 34.0), Sense::hover());
    let bar = ui.max_rect();
    let hit = Rect::from_min_max(pos2(rect.left() - grow.0, bar.top().min(rect.top())), pos2(rect.right() + grow.1, bar.bottom().max(rect.bottom())));
    // Registered after the bar's drag area, so it is on top of it.
    let resp = ui.interact(hit, ui.id().with(("tabs", salt)), Sense::click());

    ui.painter().add(gradient_capsule(rect, shade[0], shade[1], shade[2]));
    egui::Image::new(logo).fit_to_exact_size(vec2(26.0, 26.0)).paint_at(ui, Rect::from_center_size(pos2(rect.left() + 18.0, rect.center().y), vec2(26.0, 26.0)));

    let mut x = rect.left() + 34.0;
    let slots: Vec<Rect> = widths.iter().map(|w| {
        let slot = Rect::from_min_max(pos2(x, rect.top() + 3.0), pos2(x + w, rect.bottom() - 3.0));
        x += w;
        slot
    }).collect();
    let n = tabs.len();
    let under = |p: egui::Pos2| if p.x < slots[0].left() { 0 } else { slots.iter().position(|s| p.x < s.right()).unwrap_or(n - 1) };
    let hovered = if resp.hovered() { resp.hover_pos().map(under) } else { None };
    for (k, (slot, (label, on))) in slots.iter().zip(tabs).enumerate() {
        // Only the open tab, or the one under the pointer, has a pill; the rest is the capsule itself.
        let radius = slot.height() / 2.0;
        if *on {
            ui.painter().rect_filled(*slot, radius, chosen);
            ui.painter().rect_stroke(*slot, radius, Stroke::new(1.0_f32, Color32::from_white_alpha(40)));
        }
        if hovered == Some(k) {
            ui.painter().rect_filled(*slot, radius, if resp.is_pointer_button_down_on() { Color32::from_black_alpha(60) } else { Color32::from_white_alpha(16) });
        }
        let ink = if *on || hovered == Some(k) { Color32::WHITE } else { Color32::from_white_alpha(170) };
        ui.painter().text(slot.center(), Align2::CENTER_CENTER, label, font.clone(), ink);
    }
    if resp.clicked() { Some(resp.interact_pointer_pos().map_or(0, under)) } else { None }
}

/// Donmai's orange to brown, and the rim around it.
fn donmai_shade() -> [Color32; 3] {
    [Color32::from_rgb(244, 122, 24), Color32::from_rgb(122, 78, 46), Color32::from_rgba_unmultiplied(255, 170, 90, 150)]
}

/// Another site's colour and icon, for its save buttons (an add-on's).
pub struct Brand { pub colour: Color32, pub icon: egui::ImageSource<'static> }

/// A save button in Donmai's icon and colours, or with a `brand` in that site's. `label` may start with a glyph
/// and two spaces, which the icon replaces. The colours show only while there is something to do.
pub fn site_button(ui: &mut Ui, size: egui::Vec2, text: f32, label: &str, ready: bool, clickable: bool, brand: Option<Brand>) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(size, if clickable { Sense::click() } else { Sense::hover() });
    let [left, right, rim] = match &brand { Some(b) => [b.colour; 3], None => donmai_shade() };
    if ready {
        ui.painter().add(gradient_capsule(r, left, right, rim));
    } else {
        ui.painter().rect_filled(r, r.height() / 2.0, Color32::from_black_alpha(215));
        ui.painter().rect_stroke(r, r.height() / 2.0, Stroke::new(1.0_f32, rim.gamma_multiply(0.5)));
    }
    if clickable && resp.hovered() {
        let shade = if resp.is_pointer_button_down_on() { Color32::from_black_alpha(80) } else { Color32::from_white_alpha(32) };
        ui.painter().rect_filled(r, r.height() / 2.0, shade);
    }
    let word = label.split_once("  ").map_or(label, |x| x.1);
    let word = ui.painter().layout_no_wrap(word.to_string(), FontId::proportional(text), Color32::WHITE);
    // The icon and the word are centred as one.
    let side = r.height() * 0.68;
    let start = r.center().x - (side + 6.0 + word.size().x) / 2.0;
    let logo = Rect::from_center_size(pos2(start + side / 2.0, r.center().y), vec2(side, side));
    let source = match brand { Some(b) => b.icon, None => egui::include_image!("../assets/donmai.png") };
    egui::Image::new(source).paint_at(ui, logo);
    ui.painter().galley(pos2(logo.right() + 6.0, r.center().y - word.size().y / 2.0), word, Color32::WHITE);
    if clickable { resp.on_hover_cursor(CursorIcon::PointingHand) } else { resp }
}

/// A pill shaded from `left` to `right`.
fn gradient_capsule(r: Rect, left: Color32, right: Color32, rim: Color32) -> egui::Shape {
    let radius = r.height() / 2.0;
    let mut points = vec![];
    // The two round ends; the straight edges are what joins them.
    for (cx, start) in [(r.right() - radius, -90.0_f32), (r.left() + radius, 90.0)] {
        for step in 0..=12 {
            let a = (start + step as f32 * 15.0).to_radians();
            points.push(pos2(cx + radius * a.cos(), r.center().y + radius * a.sin()));
        }
    }
    let shade = |x: f32| {
        let t = ((x - r.left()) / r.width()).clamp(0.0, 1.0);
        let mix = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * t).round() as u8;
        Color32::from_rgb(mix(left.r(), right.r()), mix(left.g(), right.g()), mix(left.b(), right.b()))
    };
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(r.center(), shade(r.center().x));
    for p in &points { mesh.colored_vertex(*p, shade(p.x)); }
    let n = points.len() as u32;
    for k in 0..n { mesh.add_triangle(0, 1 + k, 1 + (k + 1) % n); }
    // A mesh has no smoothing of its own, so a thin rim softens its edge.
    let rim = egui::Shape::closed_line(points, Stroke::new(1.0_f32, rim));
    egui::Shape::Vec(vec![egui::Shape::mesh(mesh), rim])
}

/// Restoring from maximized puts the window in the middle of its monitor.
fn toggle_max(ctx: &egui::Context, max: bool) {
    let rect = ctx.input(|i| i.viewport().outer_rect);
    ctx.send_viewport_cmd(Cmd::Maximized(!max));
    if let (true, Some(r)) = (max, rect) {
        let size = vec2(1400.0, 880.0).min(r.size() * 0.9);
        ctx.send_viewport_cmd(Cmd::InnerSize(size));
        ctx.send_viewport_cmd(Cmd::OuterPosition(r.center() - size / 2.0));
    }
}

/// Without the Windows frame, the edges have to start a resize themselves.
fn resize_edges(ctx: &egui::Context) {
    let Some(p) = ctx.input(|i| i.pointer.hover_pos()) else { return };
    let s = ctx.screen_rect();
    let (l, r, t, b) = (p.x < s.left() + 5.0, p.x > s.right() - 5.0, p.y < s.top() + 5.0, p.y > s.bottom() - 5.0);
    let (dir, cursor) = match (l, r, t, b) {
        (true, _, true, _) => (Dir::NorthWest, CursorIcon::ResizeNwSe),
        (_, true, _, true) => (Dir::SouthEast, CursorIcon::ResizeNwSe),
        (_, true, true, _) => (Dir::NorthEast, CursorIcon::ResizeNeSw),
        (true, _, _, true) => (Dir::SouthWest, CursorIcon::ResizeNeSw),
        (true, ..) => (Dir::West, CursorIcon::ResizeHorizontal),
        (_, true, ..) => (Dir::East, CursorIcon::ResizeHorizontal),
        (_, _, true, _) => (Dir::North, CursorIcon::ResizeVertical),
        (_, _, _, true) => (Dir::South, CursorIcon::ResizeVertical),
        _ => return,
    };
    ctx.set_cursor_icon(cursor);
    if ctx.input(|i| i.pointer.primary_pressed()) { ctx.send_viewport_cmd(Cmd::BeginResize(dir)); }
}
