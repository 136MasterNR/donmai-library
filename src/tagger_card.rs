//! The "Tag model" card on the Settings page, shared by the add-ons that save pictures Danbooru does not have.
use crate::*;
use crate::settings::card;

impl App {
    /// The card; after "Install Tagger" it comes into view and flashes in `colour`.
    pub fn tagger_card(&mut self, ctx: &egui::Context, ui: &mut Ui, colour: Color32) {
        const SHOWN: f64 = 1.8;
        let card = card(ui, "Tag model", |ui| self.tagger_settings(ctx, ui));
        let Some(start) = self.flash_tagger else { return };
        let age = ui.input(|i| i.time) - start;
        if age >= SHOWN { self.flash_tagger = None; return; }
        // Only at first, so the page can be scrolled away while it is still flashing.
        if age < 0.3 { card.scroll_to_me(Some(egui::Align::Center)); }
        let glow = (age / SHOWN * 3.0 * std::f64::consts::PI).sin().abs() as f32;
        ui.painter().rect_filled(card.rect, 14.0, colour.gamma_multiply(0.25 * glow));
        ui.painter().rect_stroke(card.rect, 14.0, egui::Stroke::new(2.5_f32, colour.gamma_multiply(glow)));
        ui.ctx().request_repaint();
    }

    fn tagger_settings(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        ui.label("Pictures from add-ons that Danbooru does not have can only be saved with this model. It runs on this computer and names the tags; only tags Danbooru already has are kept, apart from the artist.");
        match tagger::fetch_state() {
            tagger::Fetch::Busy(progress) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(progress.fraction().map_or_else(|| "Downloading…".to_string(), |f| format!("Downloading… {:.0}%", f * 100.0)));
                    if ui.button("Cancel").clicked() { progress.cancel(); }
                });
                ctx.request_repaint_after(std::time::Duration::from_millis(200));
            }
            state => {
                let here = tagger::ready();
                ui.horizontal(|ui| {
                    if ui.button(if here { "Download again" } else { "Download the model" }).clicked() { tagger::start_download(ctx); }
                    ui.label(RichText::new(if here { "Ready." } else { "Not downloaded yet. It is a few hundred megabytes." }).color(MUTED));
                });
                if let tagger::Fetch::Failed(e) = state { ui.label(RichText::new(e).color(Color32::LIGHT_RED)); }
            }
        }
        ui.add(egui::Label::new(RichText::new(format!("Kept in {}", tagger::dir().display())).color(MUTED)).wrap());
        if ui.checkbox(&mut self.hide_install, "Hide the \"Install Tagger\" button").changed() {
            if let Err(e) = save_config(serde_json::json!({ "hide_install_tagger": self.hide_install })) { self.status = e.to_string(); }
        }
    }
}
