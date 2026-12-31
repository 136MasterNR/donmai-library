//! The settings page: folders, database maintenance and the import log.
use super::*;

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

    /// Takes the place of the library while open.
    pub fn settings_page(&mut self, ctx: &egui::Context) {
        if ctx.input(|x| x.key_pressed(egui::Key::Escape)) { self.settings = false; }
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                // One readable column in the middle of the window.
                let width = (ui.available_width() - 40.0).min(820.0);
                let margin = (ui.available_width() - width) / 2.0;
                ui.horizontal(|ui| {
                    ui.add_space(margin);
                    ui.vertical(|ui| {
                        ui.set_width(width);
                        ui.spacing_mut().item_spacing.y = 12.0;
                        ui.add_space(18.0);
                        ui.horizontal(|ui| {
                            if ui.button(format!("{}  Back", egui_phosphor::regular::ARROW_LEFT)).clicked() { self.settings = false; }
                            ui.heading("Settings");
                        });
                        self.addon_settings(ctx, ui);
                        card(ui, "Sync with the site", |ui| {
                            ui.label("This is not automatic. On the site, click \"Sync library\" and pick this file:");
                            ui.add(egui::Label::new(RichText::new(index_path(&self.inbox).display().to_string()).monospace()).wrap());
                            let ready = index_path(&self.inbox).parent().is_some_and(std::path::Path::is_dir);
                            if ui.add_enabled(self.job.is_none() && ready, egui::Button::new("Check files and rewrite now"))
                                .on_disabled_hover_text(if ready { "Wait for the import to finish" } else { "The folder appears with the first download from the site" })
                                .clicked() { self.sync_index(); }
                        });
                        card(ui, "Database", |ui| {
                            ui.horizontal(|ui| {
                                if ui.add_enabled(self.job.is_none(), egui::Button::new("Rebuild database")).clicked() { self.scan(ctx, true); }
                                let note = if self.job.is_some() { "Working…" } else { "Recreates it from the files in your library." };
                                ui.label(RichText::new(note).color(MUTED));
                            });
                        });
                        card(ui, "Messages and logs", |ui| self.log_settings(ui));
                        card(ui, "Folders", |ui| self.folder_settings(ctx, ui));
                        card(ui, "Image viewer", |ui| self.viewer_settings(ui));
                        // One card for every add-on that uses the model, in the first one's colour.
                        #[cfg(any(addon_pixiv, addon_nhentai, addon_pawchive))]
                        if let Some(colour) = self.active_addons().iter().find_map(|a| a.tagger_colour()) { self.tagger_card(ctx, ui, colour); }
                        card(ui, "Video (ffmpeg)", ffmpeg_setup::settings);
                        // The version in Cargo.toml, set when the app is built.
                        ui.vertical_centered(|ui| ui.label(RichText::new(concat!("Donmai Library v", env!("CARGO_PKG_VERSION"))).color(MUTED).size(12.0)));
                        ui.add_space(18.0);
                    });
                });
            });
        });
    }

    fn viewer_settings(&mut self, ui: &mut Ui) {
        if ui.checkbox(&mut self.denoise.on, "Denoise pictures, videos and animations while viewing (D in the viewer)").changed() {
            if let Err(e) = save_config(serde_json::json!({ "denoise": self.denoise.on })) { self.status = e.to_string(); }
        }
        ui.label(RichText::new("Runs on the graphics card. Files are not changed.").color(MUTED));
        if ui.checkbox(&mut self.denoise.smooth, "Anti-aliasing, on the image tiles and in the viewer").changed() {
            if let Err(e) = save_config(serde_json::json!({ "anti_aliasing": self.denoise.smooth })) { self.status = e.to_string(); }
        }
        ui.label(RichText::new("P in the viewer switches between sharp pixels (pixel art) and smooth ones (high resolution pictures).").color(MUTED));
        let slider = egui::Slider::new(&mut self.reader_edge, reader::EDGE_WIDTHS).step_by(5.0).suffix(" px").text("Page-turn area width");
        let r = ui.add(slider);
        // Saved once the slider is let go, not at every step of a drag.
        if r.drag_stopped() || (r.changed() && !r.dragged()) {
            if let Err(e) = save_config(serde_json::json!({ "reader_edge_width": self.reader_edge })) { self.status = e.to_string(); }
        }
        ui.label(RichText::new("The invisible previous and next areas at the sides of a manga page. Smaller pages get narrower ones.").color(MUTED));
    }

    fn folder_settings(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let mut changed = false;
        for (name, path) in [("Inbox", &mut self.inbox), ("Library", &mut self.lib)] {
            ui.horizontal(|ui| {
                if ui.button("Change").clicked() {
                    if let Some(p) = rfd::FileDialog::new().set_directory(path.as_path()).pick_folder() { *path = p; changed = true; }
                }
                ui.label(name);
                ui.add(egui::Label::new(RichText::new(path.display().to_string()).color(MUTED)).truncate());
            });
        }
        if changed {
            if let Err(e) = save_config(serde_json::json!({"inbox": self.inbox, "library": self.lib})) { self.status = e.to_string(); }
            self.open = None;
            self.folder = None;
            self.scan(ctx, false);
            self.reload();
        }
    }

    fn log_settings(&mut self, ui: &mut Ui) {
        let mut toggled = ui.checkbox(&mut self.logs.quiet, "Hide all messages at the bottom of the window, errors included").changed();
        toggled |= ui.add_enabled(!self.logs.quiet, egui::Checkbox::new(&mut self.logs.notify, "Show a popup when files are skipped")).changed();
        toggled |= ui.checkbox(&mut self.logs.keep, "Save the log to import.log in the library").changed();
        if toggled {
            if let Err(e) = save_config(serde_json::json!({"hide_messages": self.logs.quiet, "notify": self.logs.notify, "keep_log": self.logs.keep})) { self.status = e.to_string(); }
        }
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
