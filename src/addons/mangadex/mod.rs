//! The MangaDex add-on: a Browser tab with title search, chapter lists and a page reader.
//! `mangadex.png` in this folder is its icon.
use crate::*;
use crate::addons::Addon;
use crate::domains::{self, Site};
use crate::settings::card;

mod api;
mod tab;

pub use tab::Mangadex;

fn logo() -> egui::ImageSource<'static> { egui::include_image!("mangadex.png") }

pub struct MangadexAddon;

impl Addon for MangadexAddon {
    fn id(&self) -> &'static str { "mangadex" }
    fn name(&self) -> &'static str { "MangaDex" }
    fn about(&self) -> &'static str { "A Browser tab for MangaDex, with chapter lists and a page reader." }

    fn turn_on(&self, app: &mut App, _ctx: &egui::Context) { app.mangadex = Default::default(); }
    // Dropping the tab ends its searches and page downloads along with their channels.
    fn turn_off(&self, app: &mut App, _ctx: &egui::Context) { app.mangadex = Default::default(); }

    fn tab_on(&self, app: &App) -> bool { app.mangadex.on }
    fn leave_tabs(&self, app: &mut App) { app.mangadex.on = false; }
    fn viewing(&self, app: &App) -> bool { app.mangadex.view.is_some() }
    fn close_view(&self, app: &mut App) { app.mangadex.view = None; }
    fn page(&self, app: &mut App, ctx: &egui::Context) { app.mangadex_page(ctx) }
    fn overlay(&self, app: &mut App, ctx: &egui::Context) { app.mangadex_overlay(ctx) }

    fn title_tabs(&self, app: &mut App, ctx: &egui::Context, ui: &mut Ui) {
        ui.add_space(8.0);
        let tabs = [(format!("{}  Browser", egui_phosphor::regular::GLOBE), app.mangadex.on)];
        let shade = [Color32::from_rgb(120, 66, 38), Color32::from_rgb(74, 40, 24), Color32::from_rgb(170, 100, 60)];
        let chosen = Color32::from_rgba_unmultiplied(20, 10, 6, 230);
        if chrome::tab_capsule(ui, logo(), shade, chosen, &tabs, "mangadex", (7.0, 6.0)).is_some() { app.open_mangadex(ctx); }
    }

    fn needs_setup(&self) -> bool { domains::get(Site::Mangadex).is_empty() }

    fn settings_cards(&self, app: &mut App, _ctx: &egui::Context, ui: &mut Ui) {
        card(ui, "MangaDex", |ui| {
            ui.label("Domain");
            let domain = ui.add(egui::TextEdit::singleline(&mut app.mangadex_domain).desired_width(320.0)).changed();
            ui.label("Chapter language (a code such as en, es-la or ja)");
            let language = ui.add(egui::TextEdit::singleline(&mut app.mangadex_language).desired_width(80.0)).changed();
            ui.label(RichText::new("No account or login is needed.").color(MUTED));
            if app.mangadex_domain.trim().is_empty() { ui.label(RichText::new(domains::NOT_FOUND).color(Color32::LIGHT_RED)); }
            if domain || language {
                // What is on the tab came from the old settings.
                app.mangadex = Default::default();
                domains::set(Site::Mangadex, &app.mangadex_domain);
                let new = serde_json::json!({ "mangadex_domain": app.mangadex_domain, "mangadex_language": app.mangadex_language });
                if let Err(e) = save_config(new) { app.status = e.to_string(); }
            }
        });
    }

    fn tab_now(&self, app: &App) -> Option<(u8, String)> { app.mangadex.on.then(|| (0, app.mangadex.searched().to_string())) }

    fn go_to_tab(&self, app: &mut App, ctx: &egui::Context, _tab: u8, online: String) {
        app.open_mangadex(ctx);
        if app.mangadex.searched() != online { app.search_mangadex(ctx, online); }
    }

    fn browse(&self, app: &mut App, ctx: &egui::Context, query: String) {
        app.open_mangadex(ctx);
        app.mangadex.view = None;
        app.search_mangadex(ctx, query);
    }
}
