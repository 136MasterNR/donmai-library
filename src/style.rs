//! Theme, frosted-glass blur and motion.
use super::*;
use egui::{epaint::Shadow, FontData, FontFamily, LayerId, Response, Stroke};

pub fn theme(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    // Use the system UI font where there is one; egui's own font is the fallback.
    for p in ["C:/Windows/Fonts/segoeui.ttf", "/System/Library/Fonts/SFNS.ttf", "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf"] {
        if let Ok(b) = std::fs::read(p) {
            fonts.font_data.insert("system".into(), FontData::from_owned(b));
            fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "system".into());
            break;
        }
    }
    // Titles are often Japanese, Chinese or Korean: add those as fallbacks.
    for (name, p) in [("zh", "C:/Windows/Fonts/msyh.ttc"), ("ko", "C:/Windows/Fonts/malgun.ttf")] {
        if let Ok(b) = std::fs::read(p) {
            fonts.font_data.insert(name.into(), FontData::from_owned(b));
            fonts.families.entry(FontFamily::Proportional).or_default().push(name.into());
        }
    }
    egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);
    // Titles mix digits, Chinese and Japanese. egui does not line up baselines across
    // fonts, so titles use YaHei, which has all three, ahead of everything else.
    let mut title = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    if let Some(at) = title.iter().position(|n| n == "zh") {
        let zh = title.remove(at);
        title.insert(0, zh);
    }
    fonts.families.insert(FontFamily::Name("title".into()), title);
    ctx.set_fonts(fonts);

    let white = |a| Color32::from_white_alpha(a);
    let mut v = egui::Visuals::dark();
    v.panel_fill = Color32::from_rgba_unmultiplied(12, 12, 20, 120);
    v.window_fill = Color32::from_rgba_unmultiplied(24, 24, 30, 240);
    v.window_rounding = 16.0.into();
    v.window_stroke = Stroke::new(1.0_f32, white(25));
    v.extreme_bg_color = Color32::from_black_alpha(120);
    v.selection.bg_fill = ACCENT;
    v.selection.stroke = Stroke::new(1.0_f32, Color32::WHITE);
    v.hyperlink_color = Color32::from_rgb(168, 156, 255);
    v.widgets.noninteractive.fg_stroke.color = Color32::from_gray(214);
    v.widgets.inactive.fg_stroke.color = Color32::from_gray(232);
    for (w, fill) in [(&mut v.widgets.inactive, 14), (&mut v.widgets.hovered, 32), (&mut v.widgets.active, 48), (&mut v.widgets.open, 24)] {
        w.weak_bg_fill = white(fill);
        w.bg_fill = white(fill);
        w.bg_stroke = Stroke::NONE;
        w.rounding = 10.0.into();
    }
    v.widgets.hovered.weak_bg_fill = ACCENT.gamma_multiply(0.45);
    v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, ACCENT);
    v.widgets.active.weak_bg_fill = ACCENT;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, white(18));
    // Tiles show a plain panel while they load, not a spinner.
    v.image_loading_spinners = false;
    ctx.set_visuals(v);
    ctx.style_mut(|s| {
        s.spacing.item_spacing = vec2(10.0, 10.0);
        s.spacing.button_padding = vec2(14.0, 7.0);
        s.animation_time = 0.14;
    });
}

/// The "lines to scroll" value from the Windows mouse settings.
#[cfg(windows)]
fn wheel_lines() -> u32 {
    #[link(name = "user32")]
    extern "system" {
        fn SystemParametersInfoW(action: u32, param: u32, data: *mut std::ffi::c_void, flags: u32) -> i32;
    }
    const GET_WHEEL_SCROLL_LINES: u32 = 0x0068;
    let mut lines = 3_u32;
    // SAFETY: this action writes one u32 through the pointer.
    unsafe { SystemParametersInfoW(GET_WHEEL_SCROLL_LINES, 0, std::ptr::from_mut(&mut lines).cast(), 0) };
    lines
}

#[cfg(not(windows))]
fn wheel_lines() -> u32 { 3 }

/// Scrolls as far per wheel notch as a browser does with the same Windows setting.
/// Read every frame, so a change in Settings applies straight away.
pub fn follow_wheel_setting(ctx: &egui::Context) {
    let lines = wheel_lines();
    // The largest value means "one screen at a time".
    let speed = if lines == u32::MAX { ctx.screen_rect().height() * 0.9 } else { lines as f32 * 100.0 / 3.0 };
    ctx.options_mut(|o| o.line_scroll_speed = speed);
}

/// Raises a hovered card and gives it a soft shadow.
pub fn lift(ui: &Ui, resp: &Response, r: Rect) -> Rect {
    let t = ui.ctx().animate_bool(resp.id, resp.hovered());
    let r = r.translate(vec2(0.0, -6.0 * t));
    let shadow = Shadow { offset: vec2(0.0, 6.0 + 8.0 * t), blur: 16.0 + 18.0 * t, spread: 0.0, color: Color32::from_black_alpha(150) };
    ui.painter().add(shadow.as_shape(r, 10.0));
    r
}

impl App {
    /// A small blurred copy of a thumbnail, made once and cached on disk.
    pub fn blurred(&mut self, n: usize) -> PathBuf {
        let src = thumb_path(&self.lib, self.items[n].id);
        let dst = src.with_extension("blur.jpg");
        if !dst.exists() {
            let _t = perf::time("make blurred thumbnail");
            if let Ok(img) = image::open(&src) { let _ = img.thumbnail(96, 96).blur(3.5).to_rgb8().save(&dst); }
        }
        self.visible.insert(format!("file://{}", dst.display()));
        dst
    }

    /// Folder covers use their own small copy, so they are not jagged from shrinking.
    pub fn small_thumb(&mut self, ui: &Ui, n: usize, r: Rect) {
        let src = thumb_path(&self.lib, self.items[n].id);
        let dst = src.with_extension("small.jpg");
        if !dst.exists() {
            let _t = perf::time("make folder cover");
            if let Ok(img) = image::open(&src) { let _ = img.resize(200, 260, image::imageops::FilterType::Lanczos3).to_rgb8().save(&dst); }
        }
        self.visible.insert(format!("file://{}", dst.display()));
        cover(ui, dst, &self.items[n], r);
    }

    pub fn frost(&mut self, ui: &Ui, n: usize, r: Rect) {
        let p = self.blurred(n);
        if p.exists() { egui::Image::from_uri(format!("file://{}", p.display())).rounding(18.0).paint_at(ui, r); }
    }

    /// Blurred art behind the whole window, so translucent panels read as glass.
    pub fn backdrop(&mut self, ctx: &egui::Context) {
        let screen = ctx.screen_rect();
        let painter = ctx.layer_painter(LayerId::background());
        painter.rect_filled(screen, 0.0, BG);
        let open = self.open.as_ref().and_then(|o| self.items.iter().position(|i| i.id == o.id));
        let Some(n) = open.or_else(|| self.shown.first().copied()) else { return };
        let p = self.blurred(n);
        if !p.exists() { return; }
        let side = screen.width().max(screen.height());
        let img = egui::Image::from_uri(format!("file://{}", p.display()));
        if let Ok(egui::load::TexturePoll::Ready { texture }) = img.load_for_size(ctx, screen.size()) {
            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            painter.image(texture.id, Rect::from_center_size(screen.center(), vec2(side, side)), uv, Color32::from_gray(80));
        }
    }
}

/// Every folder tint is made here: saturation and brightness are limited so
/// that none of them is too vivid.
pub fn soften(rgb: [u8; 3]) -> Color32 {
    let c = rgb.map(f32::from);
    let max = c[0].max(c[1]).max(c[2]).max(1.0);
    let saturation = (max - c[0].min(c[1]).min(c[2])) / max;
    let pull = (0.45 / saturation.max(0.001)).min(1.0);
    let dim = max.clamp(120.0, 200.0) / max;
    let [r, g, b] = c.map(|v| ((max - (max - v) * pull) * dim) as u8);
    Color32::from_rgb(r, g, b)
}

/// A hue in degrees at one fixed strength, so only the hue ever differs.
pub fn hue_rgb(hue: f32) -> [u8; 3] {
    let ramp = |n: f32| { let k = (n + hue.rem_euclid(360.0) / 60.0) % 6.0; (200.0 - 200.0 * k.min(4.0 - k).clamp(0.0, 1.0)) as u8 };
    [ramp(5.0), ramp(3.0), ramp(1.0)]
}

/// The hue of a colour, in degrees.
pub fn hue_of(c: Color32) -> f32 {
    let [r, g, b] = [c.r(), c.g(), c.b()].map(f32::from);
    let max = r.max(g).max(b);
    let d = (max - r.min(g).min(b)).max(1.0);
    let sixth = if max == r { ((g - b) / d).rem_euclid(6.0) } else if max == g { (b - r) / d + 2.0 } else { (r - g) / d + 4.0 };
    sixth * 60.0
}

/// A colour picked from the name, so a folder keeps it from one run to the next.
pub fn auto_tint(name: &str) -> Color32 {
    let hash = name.bytes().fold(2166136261_u32, |h, b| (h ^ u32::from(b)).wrapping_mul(16777619));
    soften(hue_rgb((hash % 360) as f32))
}

/// The font for image titles.
pub fn title_font(size: f32) -> FontId { FontId::new(size, egui::FontFamily::Name("title".into())) }
