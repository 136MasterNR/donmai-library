//! The Pawchive add-on's cards on the Settings page.
use crate::*;
use crate::settings::card;
use crate::domains::{self, Site};
use super::{api, cookies, hosts};

impl App {
    /// Hands the saved cookie settings to the part that sends them.
    pub(super) fn configure_pawchive_cookies(&self) {
        cookies::configure(self.pawchive_browser, &self.pawchive_session, &self.pawchive_agent, &self.pawchive_session_domain);
    }

    pub fn pawchive_cards(&mut self, ui: &mut Ui) {
        card(ui, "Pawchive", |ui| self.pawchive_settings(ui));
    }

    fn pawchive_settings(&mut self, ui: &mut Ui) {
        ui.label("Domain");
        if ui.add(egui::TextEdit::singleline(&mut self.pawchive_domain).desired_width(320.0)).changed() {
            if domains::clean(&self.pawchive_domain) != api::domain() {
                // What is on the tab came from the old domain.
                self.clear_pawchive(ui.ctx());
                self.clear_pawchive_artists(ui.ctx());
                self.pawchive.view = None;
                domains::set(Site::Pawchive, &self.pawchive_domain);
                api::configure(&self.pawchive_domain);
            }
            if let Err(e) = save_config(serde_json::json!({ "pawchive_domain": self.pawchive_domain })) { self.status = e.to_string(); }
        }
        if api::domain().is_empty() { ui.label(RichText::new(domains::NOT_FOUND).color(Color32::LIGHT_RED)); }
        else { ui.label(RichText::new(format!("Using {}", api::site())).color(MUTED)); }
        ui.label("Fanbox domain (optional, for Fanbox's own files)");
        if ui.add(egui::TextEdit::singleline(&mut self.fanbox_domain).desired_width(320.0)).changed() {
            domains::set(Site::Fanbox, &self.fanbox_domain);
            if let Err(e) = save_config(serde_json::json!({ "fanbox_domain": self.fanbox_domain })) { self.status = e.to_string(); }
        }
        ui.add_space(8.0);
        ui.label("Image hosts");
        for host in hosts::known() {
            hosts::refresh(&host, ui.ctx(), false);
            let state = hosts::state(&host);
            ui.horizontal(|ui| {
                let (words, colour) = match &state.down {
                    _ if state.checking => ("checking…".to_string(), MUTED),
                    Some(why) => (format!("down: {why}"), Color32::LIGHT_RED),
                    None if state.checked.is_some() => ("up".to_string(), Color32::from_rgb(92, 214, 150)),
                    None => ("not checked".to_string(), MUTED),
                };
                ui.label(&host);
                ui.label(RichText::new(words).color(colour));
                if ui.add_enabled(!state.checking, egui::Button::new("Check again")).clicked() { hosts::refresh(&host, ui.ctx(), true); }
            });
        }
        ui.add_space(8.0);
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.label("Cookies from");
            for (n, name) in cookies::BROWSERS.iter().enumerate() {
                changed |= ui.selectable_value(&mut self.pawchive_browser, n, *name).changed();
            }
        });
        ui.label(RichText::new("Browsing works without a login. Favorites need one.").color(MUTED));
        if self.pawchive_browser != 1 && !api::domain().is_empty() {
            ui.label(format!("Chrome keeps other programs out of its cookies, so copy yours: on {} press F12, open Network, reload, click the first request and copy the whole Cookie request header.", api::domain()));
            ui.horizontal(|ui| {
                if ui.add(egui::TextEdit::singleline(&mut self.pawchive_session).password(true).hint_text("Cookie header").desired_width(320.0)).changed() {
                    // It belongs to the domain it was pasted for.
                    self.pawchive_session_domain = api::domain();
                    changed = true;
                }
                if ui.add_enabled(!self.pawchive_session.is_empty(), egui::Button::new("Forget")).clicked() { self.pawchive_session.clear(); changed = true; }
            });
            if !self.pawchive_session.is_empty() {
                if cookies::pasted_header(&self.pawchive_session).is_none() {
                    ui.label(RichText::new("That is not a Cookie header.").color(Color32::LIGHT_RED));
                } else if self.pawchive_session_domain != api::domain() {
                    ui.label(RichText::new(format!("This was pasted for {}, so it is not sent. Paste the one for {}.", self.pawchive_session_domain, api::domain())).color(Color32::LIGHT_RED));
                }
            }
            ui.label("User-Agent of that Chrome (copy it from the same request):");
            changed |= ui.add(egui::TextEdit::singleline(&mut self.pawchive_agent).hint_text("Mozilla/5.0 …").desired_width(420.0)).changed();
            ui.label(RichText::new("It signs in as you, and is kept unencrypted in this app's settings file. Do not share it.").color(MUTED));
        }
        if changed {
            self.configure_pawchive_cookies();
            if let Err(e) = save_config(serde_json::json!({
                "pawchive_browser": self.pawchive_browser, "pawchive_session": self.pawchive_session,
                "pawchive_agent": self.pawchive_agent, "pawchive_session_domain": self.pawchive_session_domain,
            })) { self.status = e.to_string(); }
        }
    }
}
