//! The nhentai add-on's cards on the Settings page.
use crate::*;
use crate::settings::card;
use crate::domains::{self, Site};
use super::api;

impl App {
    pub fn nhentai_cards(&mut self, ui: &mut Ui) {
        card(ui, "nhentai", |ui| self.nhentai_server_settings(ui));
    }

    fn nhentai_server_settings(&mut self, ui: &mut Ui) {
        ui.label("Domain");
        let changed = ui.add(egui::TextEdit::singleline(&mut self.nhentai_url).desired_width(320.0)).changed();
        ui.label(RichText::new("No account or login is needed.").color(MUTED));
        if self.nhentai_url.trim().is_empty() { ui.label(RichText::new(domains::NOT_FOUND).color(Color32::LIGHT_RED)); }
        if changed {
            // What is on the tab came from the old domain.
            self.clear_nhentai(ui.ctx());
            self.nhentai.view = None;
            domains::set(Site::Nhentai, &self.nhentai_url);
            api::configure(&self.nhentai_url);
            if let Err(e) = save_config(serde_json::json!({ "nhentai_url": self.nhentai_url })) { self.status = e.to_string(); }
        }
    }
}
