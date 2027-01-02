//! The Settings tab: a sidebar of sections, and the chosen section beside it.
use super::*;

/// The sections of the Settings tab.
#[derive(Default, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Section { #[default] General, Viewer, Tools, Data, /// An add-on's, by its ID.
    Addon(&'static str), About }

/// A switch.
fn switch(ui: &mut Ui, on: bool) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(vec2(40.0, 22.0), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let fill = if on { ACCENT } else { Color32::from_white_alpha(46) };
    ui.painter().rect_filled(r, 11.0, fill);
    let x = if on { r.right() - 11.0 } else { r.left() + 11.0 };
    ui.painter().circle_filled(pos2(x, r.center().y), 8.0, Color32::WHITE);
    resp
}

/// One setting: its name and a line about it on the left, its control on the right. A control of several
/// widgets is added from the right.
pub(crate) fn row<R>(ui: &mut Ui, name: &str, about: &str, control: impl FnOnce(&mut Ui) -> R) -> R {
    let size = vec2(ui.available_width(), 40.0);
    ui.allocate_ui_with_layout(size, egui::Layout::right_to_left(egui::Align::Center), |ui| {
        let out = control(ui);
        ui.add_space(8.0);
        ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.add(egui::Label::new(name).truncate());
            ui.add(egui::Label::new(RichText::new(about).color(MUTED).size(12.0)).truncate());
        });
        out
    }).inner
}

/// A row that is on or off. Returns whether it changed.
pub(crate) fn toggle_row(ui: &mut Ui, name: &str, about: &str, on: &mut bool) -> bool {
    let clicked = row(ui, name, about, |ui| switch(ui, *on).clicked());
    if clicked { *on = !*on; }
    clicked
}

/// The width of the sidebar, and the gap between it and the section.
const NAV: f32 = 230.0;
const GAP: f32 = 16.0;

pub struct Logs { pub quiet: bool, pub notify: bool, pub keep: bool, pub lines: Vec<String> }

impl Logs {
    pub fn load() -> Self {
        let cfg: serde_json::Value = std::fs::read(config()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Logs { quiet: cfg["hide_messages"].as_bool().unwrap_or(false), notify: cfg["notify"].as_bool().unwrap_or(true), keep: cfg["keep_log"].as_bool().unwrap_or(true), lines: vec![] }
    }
}

/// "YYYY-MM-DD HH:MM:SS UTC", without pulling in a date library.
pub fn stamp() -> String {
    let s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let z = (s / 86400) as i64 + 719468;
    let (era, doe) = (z / 146097, z % 146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    format!("{}-{m:02}-{d:02} {:02}:{:02}:{:02} UTC", yoe + era * 400 + i64::from(m <= 2), s / 3600 % 24, s / 60 % 60, s % 60)
}

impl App {
    fn log_path(&self) -> PathBuf { self.lib.join("import.log") }

    /// Records a scan result. Only problems are worth a popup.
    pub fn record(&mut self, report: &str) {
        if report.starts_with("0 imported, 0 skipped") { return; }
        let line = format!("{}  {}", stamp(), report.trim());
        if self.logs.keep {
            use std::io::Write;
            let written = std::fs::OpenOptions::new().create(true).append(true).open(self.log_path())
                .and_then(|mut f| writeln!(f, "{line}"));
            if let Err(e) = written { self.status = format!("Could not write the log: {e}"); }
        }
        self.logs.lines.push(line);
        let problem = !report.lines().next().unwrap_or("").ends_with(", 0 skipped");
        if problem && self.logs.notify { self.status = report.to_string(); }
    }

    /// The Settings tab's page.
    pub fn settings_page(&mut self, ctx: &egui::Context) {
        if ctx.input(|x| x.key_pressed(egui::Key::Escape)) { self.leave_settings(ctx); }
        // "Install Tagger" asks for the tag model's card.
        #[cfg(any(addon_pixiv, addon_nhentai, addon_pawchive, addon_mangadex))]
        if self.flash_tagger.is_some() { self.settings_section = Section::Tools; }
        let section = self.settings_section;
        egui::CentralPanel::default().show(ctx, |ui| {
            // The sidebar and the section, centred together.
            let full = ui.available_rect_before_wrap();
            let width = (full.width() - NAV - GAP - 40.0).min(760.0).max(0.0);
            let left = full.left() + ((full.width() - NAV - GAP - width) / 2.0).max(0.0);
            let top = full.top() + 18.0;
            let nav = Rect::from_min_max(pos2(left, top), pos2(left + NAV, full.bottom()));
            let body = Rect::from_min_max(pos2(nav.right() + GAP, top), pos2(nav.right() + GAP + width, full.bottom()));
            ui.allocate_new_ui(egui::UiBuilder::new().max_rect(nav), |ui| {
                egui::Frame::none().fill(Color32::from_black_alpha(150)).rounding(14.0).inner_margin(8.0).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    self.settings_nav(ui);
                });
            });
            ui.allocate_new_ui(egui::UiBuilder::new().max_rect(body), |ui| {
                // Each section keeps its own scroll position.
                egui::ScrollArea::vertical().id_salt(section).auto_shrink(false).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 10.0;
                    self.settings_content(ctx, ui, section);
                    ui.add_space(18.0);
                });
            });
        });
    }

    /// Goes to the last place that was not Settings.
    fn leave_settings(&mut self, ctx: &egui::Context) {
        let back = self.history.last_outside_settings();
        self.settings = false;
        if let Some((tab, online)) = back { self.go_to_tab(ctx, tab, online); }
    }

    fn settings_nav(&mut self, ui: &mut Ui) {
        use egui_phosphor::regular as icon;
        ui.spacing_mut().item_spacing.y = 2.0;
        let tagger_missing = self.active_addons().iter().any(|a| a.tagger_colour().is_some()) && !crate::tagger::ready();
        self.nav_item(ui, Section::General, "General", Err(icon::GEAR), false);
        self.nav_item(ui, Section::Viewer, "Viewer", Err(icon::IMAGE), false);
        self.nav_item(ui, Section::Tools, "Tools", Err(icon::WRENCH), tagger_missing);
        self.nav_item(ui, Section::Data, "Library data", Err(icon::DATABASE), false);
        // Release builds have no add-ons, and then no group for them.
        if !addons::all().is_empty() {
            ui.add_space(10.0);
            ui.label(RichText::new("   ADD-ONS").color(MUTED).size(11.0));
            for a in addons::all() {
                let missing = self.addons.is_on(a.id()) && a.needs_setup();
                let mark = a.origin_icon(a.id()).ok_or(icon::PUZZLE_PIECE);
                self.nav_item(ui, Section::Addon(a.id()), a.name(), mark, missing);
            }
        }
        ui.add_space(10.0);
        self.nav_item(ui, Section::About, "About", Err(icon::INFO), false);
    }

    /// One line of the sidebar: a site's picture or a glyph, the name, and a dot if something needs setting up.
    fn nav_item(&mut self, ui: &mut Ui, section: Section, name: &str, mark: Result<egui::ImageSource<'static>, &str>, dot: bool) {
        let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 36.0), Sense::click());
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        if self.settings_section == section {
            ui.painter().rect_filled(r, 10.0, ACCENT);
        } else if resp.hovered() {
            ui.painter().rect_filled(r, 10.0, Color32::from_white_alpha(20));
        }
        let at = pos2(r.left() + 20.0, r.center().y);
        match mark {
            Ok(source) => egui::Image::new(source).paint_at(ui, Rect::from_center_size(at, vec2(18.0, 18.0))),
            Err(glyph) => { ui.painter().text(at, Align2::CENTER_CENTER, glyph, FontId::proportional(18.0), Color32::WHITE); }
        }
        ui.painter().text(pos2(r.left() + 40.0, r.center().y), Align2::LEFT_CENTER, name, FontId::proportional(14.0), Color32::WHITE);
        if dot { ui.painter().circle_filled(pos2(r.right() - 12.0, r.center().y), 4.0, Color32::from_rgb(255, 190, 60)); }
        let resp = if dot { resp.on_hover_text("Needs setting up") } else { resp };
        if resp.clicked() {
            self.settings_section = section;
            // A flashing tag model card would otherwise bring Tools straight back.
            #[cfg(any(addon_pixiv, addon_nhentai, addon_pawchive, addon_mangadex))]
            { self.flash_tagger = None; }
        }
    }

    fn settings_content(&mut self, ctx: &egui::Context, ui: &mut Ui, section: Section) {
        match section {
            Section::General => {
                card(ui, "Folders", |ui| self.folder_settings(ctx, ui));
                card(ui, "Messages", |ui| self.message_settings(ui));
            }
            Section::Viewer => {
                card(ui, "Image viewer", |ui| self.viewer_settings(ui));
            }
            Section::Tools => {
                card(ui, "Video (ffmpeg)", ffmpeg_setup::settings);
                card(ui, "Manga translator", |ui| self.translate_settings(ui));
                // One card for every add-on that uses the model, in the first one's colour.
                #[cfg(any(addon_pixiv, addon_nhentai, addon_pawchive, addon_mangadex))]
                if let Some(colour) = self.active_addons().iter().find_map(|a| a.tagger_colour()) { self.tagger_card(ctx, ui, colour); }
            }
            Section::Data => {
                card(ui, "Sync with the site", |ui| {
                    ui.label(RichText::new("Not automatic. On the site, click \"Sync library\" and pick this file.").color(MUTED).size(12.0));
                    let file = index_path(&self.inbox);
                    let ready = file.parent().is_some_and(std::path::Path::is_dir);
                    let can = self.job.is_none() && ready;
                    let clicked = row(ui, "Index file", &file.display().to_string(), |ui| {
                        ui.add_enabled(can, egui::Button::new("Rewrite now"))
                            .on_disabled_hover_text(if ready { "Wait for the import to finish" } else { "The folder appears with the first download from the site" })
                            .clicked()
                    });
                    if clicked { self.sync_index(); }
                });
                card(ui, "Database", |ui| {
                    let idle = self.job.is_none();
                    let note = if idle { "Recreates it from the files in your library." } else { "Working…" };
                    if row(ui, "Rebuild database", note, |ui| ui.add_enabled(idle, egui::Button::new("Rebuild")).clicked()) { self.scan(ctx, true); }
                });
                card(ui, "Import log", |ui| self.import_log(ui));
            }
            Section::Addon(id) => {
                let Some(addon) = addons::all().iter().copied().find(|a| a.id() == id) else { return };
                let mut on = self.addons.is_on(id);
                card(ui, "Add-on", |ui| {
                    if toggle_row(ui, "Enabled", addon.name(), &mut on) { self.set_addon(ctx, addon, on); }
                    ui.add(egui::Label::new(RichText::new(addon.about()).color(MUTED).size(12.0)).wrap());
                });
                if self.addons.is_on(id) { addon.settings_cards(self, ctx, ui); }
            }
            Section::About => {
                // The version in Cargo.toml, set when the app is built.
                card(ui, "Donmai Library", |ui| { ui.label(concat!("Version ", env!("CARGO_PKG_VERSION"))); });
            }
        }
    }

    fn viewer_settings(&mut self, ui: &mut Ui) {
        if toggle_row(ui, "Denoise while viewing", "On the graphics card. D in the viewer.", &mut self.denoise.on) {
            if let Err(e) = save_config(serde_json::json!({ "denoise": self.denoise.on })) { self.status = e.to_string(); }
        }
        ui.separator();
        if toggle_row(ui, "Anti-aliasing", "P in the viewer switches to sharp pixels.", &mut self.denoise.smooth) {
            if let Err(e) = save_config(serde_json::json!({ "anti_aliasing": self.denoise.smooth })) { self.status = e.to_string(); }
        }
        ui.separator();
        let slider = egui::Slider::new(&mut self.reader_edge, reader::EDGE_WIDTHS).step_by(5.0).suffix(" px");
        let r = ui.horizontal(|ui| {
            ui.label("Page-turn area width");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.add(slider)).inner
        }).inner;
        // Saved once the slider is let go, not at every step of a drag.
        if r.drag_stopped() || (r.changed() && !r.dragged()) {
            if let Err(e) = save_config(serde_json::json!({ "reader_edge_width": self.reader_edge })) { self.status = e.to_string(); }
        }
        ui.label(RichText::new("The invisible previous and next areas at the sides of a manga page. Smaller pages get narrower ones.").color(MUTED));
    }

    fn folder_settings(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let mut changed = false;
        for (name, path) in [("Inbox", &mut self.inbox), ("Library", &mut self.lib)] {
            let shown = path.display().to_string();
            if row(ui, name, &shown, |ui| ui.button("Change").clicked()) {
                if let Some(p) = rfd::FileDialog::new().set_directory(path.as_path()).pick_folder() { *path = p; changed = true; }
            }
        }
        if changed {
            if let Err(e) = save_config(serde_json::json!({"inbox": self.inbox, "library": self.lib})) { self.status = e.to_string(); }
            self.open = None;
            self.folder = None;
            self.scan(ctx, false);
            self.reload();
        }
    }

    fn message_settings(&mut self, ui: &mut Ui) {
        let mut toggled = toggle_row(ui, "Hide all messages", "At the bottom of the window, errors too.", &mut self.logs.quiet);
        ui.separator();
        let notify = &mut self.logs.notify;
        let quiet = self.logs.quiet;
        toggled |= ui.add_enabled_ui(!quiet, |ui| toggle_row(ui, "Skipped files popup", "Shown when an import skips files.", notify)).inner;
        ui.separator();
        toggled |= toggle_row(ui, "Save the import log", "Writes import.log in the library.", &mut self.logs.keep);
        if toggled {
            if let Err(e) = save_config(serde_json::json!({"hide_messages": self.logs.quiet, "notify": self.logs.notify, "keep_log": self.logs.keep})) { self.status = e.to_string(); }
        }
    }

    fn import_log(&mut self, ui: &mut Ui) {
        egui::ScrollArea::vertical().max_height((ui.ctx().screen_rect().height() * 0.4).max(180.0)).auto_shrink([false, true]).stick_to_bottom(true).show(ui, |ui| {
            if self.logs.lines.is_empty() { ui.label(RichText::new("Nothing imported since the app opened.").color(MUTED)); }
            for line in &self.logs.lines { ui.label(RichText::new(line).monospace().size(12.0)); }
        });
        ui.horizontal(|ui| {
            if ui.add_enabled(self.log_path().exists(), egui::Button::new("Open log file")).clicked() {
                let opener = if cfg!(windows) { "explorer" } else if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
                if let Err(e) = std::process::Command::new(opener).arg(self.log_path()).spawn() { self.status = e.to_string(); }
            }
            if ui.button("Clear log").clicked() {
                self.logs.lines.clear();
                if self.log_path().exists() { if let Err(e) = std::fs::remove_file(self.log_path()) { self.status = e.to_string(); } }
            }
        });
    }
}

/// A titled panel on the settings page.
pub(crate) fn card(ui: &mut Ui, title: &str, body: impl FnOnce(&mut Ui)) -> egui::Response {
    egui::Frame::none().fill(Color32::from_black_alpha(150)).rounding(14.0).inner_margin(20.0).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(title).strong().size(16.0));
        body(ui);
    }).response
}

/// The page of a tab whose site has no address yet. Returns whether Settings was asked for.
pub(crate) fn no_domain(ctx: &egui::Context) -> bool {
    let mut open = false;
    egui::CentralPanel::default().show(ctx, |ui| {
        ui.add_space((ui.available_height() * 0.3).max(40.0));
        ui.vertical_centered(|ui| {
            ui.label(RichText::new(egui_phosphor::regular::GLOBE).size(64.0).color(MUTED));
            ui.label(RichText::new(crate::domains::NOT_FOUND).size(28.0).strong());
            ui.label(RichText::new("Type this site's domain in Settings.").size(16.0).color(MUTED));
            ui.add_space(8.0);
            open = ui.button("Settings").clicked();
        });
    });
    open
}
