//! The Pixiv add-on's cards on the Settings page: the login, and the tag model that saves artworks Danbooru lacks.
use crate::*;
use crate::settings::card;
use super::{api, tab::PIXIV_BLUE};

impl App {
    /// The Pixiv cards, one after the other.
    pub fn pixiv_cards(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        card(ui, "Pixiv login", |ui| self.login_settings(ui));
        self.tagger_card(ctx, ui, PIXIV_BLUE);
    }

    fn login_settings(&mut self, ui: &mut Ui) {
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.label("Browser");
            for (n, name) in api::BROWSERS.iter().enumerate() {
                changed |= ui.selectable_value(&mut self.pixiv_browser, n, *name).changed();
            }
        });
        let note = ["Uses the Firefox login, or the Chrome session below when Firefox has none.", "Reads the login from Firefox by itself.", "Uses the session below."];
        ui.label(RichText::new(note[self.pixiv_browser]).color(MUTED));
        if self.pixiv_browser != 1 {
            ui.label("Chrome keeps other programs out of its cookies, so copy yours: on pixiv.net press F12, open Network, reload, click the first www.pixiv.net request and copy the whole Cookie request header. PHPSESSID alone also works, but Pixiv limits it sooner.");
            ui.horizontal(|ui| {
                changed |= ui.add(egui::TextEdit::singleline(&mut self.chrome_session).password(true).hint_text("Cookie header or PHPSESSID").desired_width(320.0)).changed();
                if ui.add_enabled(!self.chrome_session.is_empty(), egui::Button::new("Forget")).clicked() { self.chrome_session.clear(); changed = true; }
            });
            if !self.chrome_session.is_empty() && api::pasted_session(&self.chrome_session).is_none() {
                ui.label(RichText::new("No login in that: it needs a PHPSESSID, which is digits, an underscore, then letters and digits.").color(Color32::LIGHT_RED));
            }
            ui.label("User-Agent of that Chrome (copy it from the same request):");
            if ui.add(egui::TextEdit::singleline(&mut self.chrome_agent).hint_text("Mozilla/5.0 …").desired_width(420.0)).changed() {
                api::set_chrome_agent(&self.chrome_agent);
                if let Err(e) = save_config(serde_json::json!({ "pixiv_chrome_agent": self.chrome_agent })) { self.status = e.to_string(); }
            }
            ui.label(RichText::new("It signs in as you, and is kept unencrypted in this app's settings file. Do not share it.").color(MUTED));
        }
        ui.label("Only if Heart fails to get a token: on pixiv.net press F12, open Network, Heart any artwork, and copy the request's x-csrf-token header. Clear this after logging in again.");
        if ui.add(egui::TextEdit::singleline(&mut self.pixiv_token).password(true).hint_text("x-csrf-token (optional)").desired_width(320.0)).changed() {
            if let Err(e) = save_config(serde_json::json!({ "pixiv_csrf_token": self.pixiv_token })) { self.status = e.to_string(); }
        }
        if changed {
            if let Err(e) = save_config(serde_json::json!({ "pixiv_browser": self.pixiv_browser, "pixiv_chrome_session": self.chrome_session })) { self.status = e.to_string(); }
            self.reset_pixiv_login();
        }
    }
}
