//! The MangaDex add-on: a Browser tab for manga, read and saved chapter by chapter.
//! `mangadex.png` in this folder is its icon. See docs/brainstorm-features/MangaDex add-on plan.md.
use crate::*;
use crate::addons::Addon;
use std::sync::atomic::{AtomicBool, Ordering};

mod api;
mod auth;
mod chapters;
mod panel;
mod pictures;
mod save;
mod shelf;
mod store;
mod tab;
mod viewer;

pub use tab::Mangadex;

const ORANGE: Color32 = Color32::from_rgb(255, 103, 64);
/// The scan leaves the inbox folders waiting while the add-on is off.
static ON: AtomicBool = AtomicBool::new(false);

fn logo() -> egui::ImageSource<'static> { egui::include_image!("mangadex.png") }

/// Takes saved chapters into the library, as part of the inbox scan.
pub fn import(inbox: &std::path::Path, lib: &std::path::Path) -> (usize, Vec<String>) {
    if ON.load(Ordering::Relaxed) { store::import(inbox, lib) } else { (0, vec![]) }
}

pub struct MangadexAddon;

impl Addon for MangadexAddon {
    fn id(&self) -> &'static str { "mangadex" }
    fn name(&self) -> &'static str { "MangaDex" }
    fn about(&self) -> &'static str { "A Browser tab for manga on MangaDex, read and saved chapter by chapter." }

    fn turn_on(&self, app: &mut App, _ctx: &egui::Context) {
        app.mangadex = Default::default();
        ON.store(true, Ordering::Relaxed);
    }

    fn turn_off(&self, app: &mut App, _ctx: &egui::Context) {
        ON.store(false, Ordering::Relaxed);
        // Dropping the tab ends its searches, pictures and save queue.
        app.mangadex = Default::default();
        let others = ["pixiv", "nhentai", "pawchive"].into_iter().any(|id| crate::addons::all().iter().any(|a| a.id() == id) && app.addons.is_on(id));
        if !others {
            app.flash_tagger = None;
            if let tagger::Fetch::Busy(progress) = tagger::fetch_state() { progress.cancel(); }
        }
    }

    fn tab_on(&self, app: &App) -> bool { app.mangadex.on }
    fn leave_tabs(&self, app: &mut App) { app.mangadex.on = false; }
    fn viewing(&self, app: &App) -> bool { app.mangadex.view.is_some() }
    fn close_view(&self, app: &mut App) { app.mangadex_close(); }
    fn page(&self, app: &mut App, ctx: &egui::Context) { app.mangadex_page(ctx) }
    fn overlay(&self, app: &mut App, ctx: &egui::Context) { app.mangadex_overlay(ctx) }
    fn end_frame(&self, app: &mut App, ctx: &egui::Context) { app.mangadex_end_frame(ctx) }

    fn title_tabs(&self, app: &mut App, ctx: &egui::Context, ui: &mut Ui) {
        ui.add_space(8.0);
        let tabs = [(format!("{}  Browser", egui_phosphor::regular::GLOBE), app.mangadex.on)];
        let shade = [Color32::from_rgb(150, 62, 40), Color32::from_rgb(104, 42, 28), ORANGE];
        let chosen = Color32::from_rgba_unmultiplied(40, 14, 8, 230);
        if chrome::tab_capsule(ui, logo(), shade, chosen, &tabs, "mangadex", (7.0, 6.0)).is_some() { app.open_mangadex(ctx); }
    }

    fn needs_setup(&self) -> bool { crate::domains::get(crate::domains::Site::Mangadex).is_empty() }

    fn settings_cards(&self, app: &mut App, _ctx: &egui::Context, ui: &mut Ui) {
        crate::settings::card(ui, "MangaDex", |ui| {
            ui.label("Domain");
            let changed = ui.add(egui::TextEdit::singleline(&mut app.mangadex_domain).desired_width(320.0)).changed();
            ui.label(RichText::new("Sign in on the site in your browser. The app only reads that session, and remembers a sign-in for 30 days.").color(MUTED));
            ui.horizontal(|ui| {
                ui.label("Browser");
                for (k, name) in auth::BROWSERS.iter().enumerate() {
                    if ui.selectable_label(app.mangadex_browser == k, *name).clicked() {
                        app.mangadex_browser = k;
                        if let Err(e) = save_config(serde_json::json!({ "mangadex_browser": k })) { app.status = e.to_string(); }
                    }
                }
            });
            if app.mangadex_domain.trim().is_empty() { ui.label(RichText::new(crate::domains::NOT_FOUND).color(Color32::LIGHT_RED)); }
            if changed {
                // What is on the tab came from the old domain.
                app.mangadex = Default::default();
                crate::domains::set(crate::domains::Site::Mangadex, &app.mangadex_domain);
                if let Err(e) = save_config(serde_json::json!({ "mangadex_domain": app.mangadex_domain })) { app.status = e.to_string(); }
            }
        });
    }

    fn tagger_colour(&self) -> Option<Color32> { Some(ORANGE) }
    fn tab_now(&self, app: &App) -> Option<(u8, String)> { app.mangadex.on.then(|| (0, app.mangadex.asked.clone())) }

    fn go_to_tab(&self, app: &mut App, ctx: &egui::Context, _tab: u8, online: String) {
        app.open_mangadex(ctx);
        if app.mangadex.asked != online {
            if online.is_empty() { app.clear_mangadex(); } else { app.mangadex_search_again(ctx, online); }
        }
    }

    fn post_now(&self, app: &App) -> Option<u64> { app.mangadex.view.as_ref().map(|v| store::item_id(&v.title.id)) }
    fn round_now(&self, app: &App) -> u64 { app.mangadex.round }
    fn reopen(&self, app: &mut App, ctx: &egui::Context, post: u64) { app.reopen_mangadex(ctx, post) }

    fn browse_menu(&self, ui: &mut Ui, groups: &[(&str, Vec<(String, String)>)]) -> Option<String> {
        let groups: Vec<(&str, Vec<(String, String)>)> = groups.iter().map(|(label, entries)| {
            (*label, entries.iter().map(|(shown, tag)| (shown.clone(), tab::menu_term(label, &menu::plain_name(tag)))).collect())
        }).collect();
        menu::browse_menu(ui, "Browse MangaDex", Some(logo()), &groups)
    }

    fn browse(&self, app: &mut App, ctx: &egui::Context, query: String) {
        app.open_mangadex(ctx);
        app.mangadex_close();
        app.mangadex_search_again(ctx, query);
    }

    fn origin_icon(&self, site: &str) -> Option<egui::ImageSource<'static>> { (site == "mangadex").then(logo) }
}
