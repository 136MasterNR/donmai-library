//! The nhentai add-on's cards on the Settings page.
use crate::*;
use crate::settings::card;
use super::api;

impl App {
    pub fn nhentai_cards(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        card(ui, "nhentai", |ui| self.nhentai_server_settings(ui));
        // The Pixiv add-on shows the same card; it is only needed here without it.
        if !(cfg!(addon_pixiv) && self.addons.is_on("pixiv")) { self.tagger_card(ctx, ui, Color32::from_gray(150)); }
    }

    fn nhentai_server_settings(&mut self, ui: &mut Ui) {
        ui.label("Address");
        let changed = ui.add(egui::TextEdit::singleline(&mut self.nhentai_url).hint_text(api::DEFAULT_URL).desired_width(320.0)).changed();
        ui.label(RichText::new("No account or login is needed.").color(MUTED));
        if changed {
            api::configure(&self.nhentai_url);
            if let Err(e) = save_config(serde_json::json!({ "nhentai_url": self.nhentai_url })) { self.status = e.to_string(); }
        }
    }
}
