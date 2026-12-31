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
        let path = format!("Kept in {}", tagger::dir().display());
        match tagger::fetch_state() {
            tagger::Fetch::Busy(progress) => {
                let done = progress.fraction().map_or_else(|| "Downloading…".to_string(), |f| format!("Downloading… {:.0}%", f * 100.0));
                if crate::settings::row(ui, &done, &path, |ui| ui.button("Cancel").clicked()) { progress.cancel(); }
                ctx.request_repaint_after(std::time::Duration::from_millis(200));
            }
            state => {
                let here = tagger::ready();
                let name = if here { "Ready" } else { "Not downloaded (a few hundred MB)" };
                let button = if here { "Download again" } else { "Download" };
                if crate::settings::row(ui, name, &path, |ui| ui.button(button).clicked()) { tagger::start_download(ctx); }
                if let tagger::Fetch::Failed(e) = state { ui.label(RichText::new(e).color(Color32::LIGHT_RED)); }
            }
        }
        ui.add(egui::Label::new(RichText::new("Add-on pictures that Danbooru does not have can only be saved with this model. It runs on this computer; only tags Danbooru already has are kept, apart from the artist.").color(MUTED).size(12.0)).wrap());
        ui.separator();
        if crate::settings::toggle_row(ui, "Hide the \"Install Tagger\" button", "On pictures that need the model.", &mut self.hide_install) {
            if let Err(e) = save_config(serde_json::json!({ "hide_install_tagger": self.hide_install })) { self.status = e.to_string(); }
        }
    }
}
