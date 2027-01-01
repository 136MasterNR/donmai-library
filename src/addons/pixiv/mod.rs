//! The Pixiv add-on: the Recommended and Browser tabs, the login, saving artworks (from Danbooru's post or with the
//! local tag model), the manga reader, ugoira and everything that goes with them.
//!
//! Everything here is optional. Deleting this folder leaves an app that builds and runs without Pixiv (`build.rs`
//! only enables the code that refers to it while the folder is there), and the add-ons button in the title bar
//! switches it on and off at run time through `lifecycle`.
use crate::*;
use crate::addons::Addon;

mod api;
mod cards;
mod lifecycle;
mod local;
mod reader;
mod tab;
mod update;

pub use tab::Pixiv;
pub use update::Works;

/// The nickname of a Pixiv user, for looking the artist up elsewhere. Profiles are public, so no login is sent.
#[cfg(addon_pawchive)]
pub fn nickname(id: u64) -> Option<String> { api::artist_name(id, "").ok() }

/// The addresses of a Pixiv user: their profile and what it links to.
#[cfg(addon_pawchive)]
pub fn profile_links(id: u64) -> Vec<String> {
    api::account(&id.to_string(), "").0.links.iter().filter_map(|u| u["url"].as_str().map(String::from)).collect()
}

pub struct PixivAddon;

impl Addon for PixivAddon {
    fn id(&self) -> &'static str { "pixiv" }
    fn name(&self) -> &'static str { "Pixiv" }
    fn work_author(&self, id: u64) -> Option<String> { api::artist_name(api::user_of_work(id, "")?.parse().ok()?, "").ok() }
    fn about(&self) -> &'static str { "Pixiv's Recommended and Browser tabs, saving artworks to the library, the manga reader and ugoira." }

    fn turn_on(&self, app: &mut App, ctx: &egui::Context) { lifecycle::turn_on(app, ctx) }
    fn turn_off(&self, app: &mut App, ctx: &egui::Context) { lifecycle::turn_off(app, ctx) }

    fn tab_on(&self, app: &App) -> bool { app.pixiv.on }
    fn leave_tabs(&self, app: &mut App) { app.pixiv.on = false; }
    fn viewing(&self, app: &App) -> bool { app.pixiv.view.is_some() }
    fn close_view(&self, app: &mut App) { app.pixiv.view = None; }

    fn page(&self, app: &mut App, ctx: &egui::Context) { app.pixiv_page(ctx) }
    fn overlay(&self, app: &mut App, ctx: &egui::Context) { app.pixiv_overlay(ctx) }

    /// Every tab, shown or not, so that leaving one stops what it was fetching ahead.
    fn end_frame(&self, app: &mut App, ctx: &egui::Context) {
        app.pixiv.end_frame(ctx);
        app.pixiv_other.end_frame(ctx);
    }

    fn title_tabs(&self, app: &mut App, ctx: &egui::Context, ui: &mut Ui) {
        ui.add_space(8.0);
        app.pixiv_tab(ctx, ui);
    }

    fn needs_setup(&self) -> bool { crate::domains::get(crate::domains::Site::Pixiv).is_empty() }
    fn settings_cards(&self, app: &mut App, _ctx: &egui::Context, ui: &mut Ui) { app.pixiv_cards(ui) }
    fn tagger_colour(&self) -> Option<Color32> { Some(tab::PIXIV_BLUE) }

    /// Tab 0 is Recommended, tab 1 the Browser.
    fn tab_now(&self, app: &App) -> Option<(u8, String)> {
        if !app.pixiv.on { None }
        else if app.pixiv.feed { Some((0, String::new())) }
        else { Some((1, app.pixiv.searched().to_string())) }
    }

    fn go_to_tab(&self, app: &mut App, ctx: &egui::Context, tab: u8, online: String) {
        app.open_pixiv(ctx, tab == 0);
        if tab != 0 && app.pixiv.searched() != online {
            if online.is_empty() { app.clear_pixiv(ctx); } else { app.search_again(ctx, online); }
        }
    }

    fn post_now(&self, app: &App) -> Option<u64> { app.pixiv.opened_post() }
    fn round_now(&self, app: &App) -> u64 { app.pixiv.round() }
    fn reopen(&self, app: &mut App, ctx: &egui::Context, post: u64) { app.reopen_pixiv(ctx, post) }

    fn browse_menu(&self, ui: &mut Ui, groups: &[(&str, Vec<(String, String)>)]) -> Option<String> {
        // Names go in English, which the search pairs with the Japanese tags. An artist is looked up by their tag.
        let groups: Vec<(&str, Vec<(String, String)>)> = groups.iter().map(|(label, entries)| (*label, entries.iter().map(|(shown, tag)| {
            let query = if *label == "Artist" { format!("artist:{tag}") } else { menu::plain_name(tag) };
            (shown.clone(), query)
        }).collect())).collect();
        menu::browse_menu(ui, "Browse Pixiv", Some(tab::logo()), &groups)
    }

    fn browse(&self, app: &mut App, ctx: &egui::Context, query: String) { app.browse_pixiv(ctx, query) }

    fn origin_icon(&self, site: &str) -> Option<egui::ImageSource<'static>> {
        if site == "pixiv" { Some(tab::logo()) } else { None }
    }
}

impl App {
    /// The Pixiv icon hugging its Browser tab, in a capsule of Pixiv's blue (#0096FA).
    fn pixiv_tab(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        use egui_phosphor::regular as icon;
        let blue = tab::PIXIV_BLUE;
        let tabs = [
            (format!("{}  Recommended", icon::SPARKLE), self.pixiv.on && self.pixiv.feed),
            (format!("{}  Browser", icon::GLOBE), self.pixiv.on && !self.pixiv.feed),
        ];
        let picked = chrome::tab_capsule(ui, tab::logo(), [blue, blue, blue], Color32::from_rgba_unmultiplied(0, 40, 80, 215), &tabs, "pixiv", (7.0, 6.0));
        if let Some(n) = picked {
            self.open_pixiv(ctx, n == 0);
        }
    }
}
