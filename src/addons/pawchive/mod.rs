//! The Pawchive add-on: a Browser tab for Pawchive's archive of creators' posts and an Artists tab for the creators,
//! saving posts to the library (from Danbooru's post, or with the local tag model) and its page reader.
//! `pawchive.png` in this folder is its icon.
use crate::*;
use crate::addons::Addon;

mod api;
mod artists;
mod cards;
mod cookies;
mod hosts;
mod local;
mod tab;
mod unpack;

pub use tab::Pawchive;

fn logo() -> egui::ImageSource<'static> { egui::include_image!("pawchive.png") }

pub struct PawchiveAddon;

impl Addon for PawchiveAddon {
    fn id(&self) -> &'static str { "pawchive" }
    fn name(&self) -> &'static str { "Pawchive" }
    fn about(&self) -> &'static str { "Browser and Artists tabs for Pawchive's archived creator posts, with saving, favorites and a page reader." }

    fn turn_on(&self, app: &mut App, _ctx: &egui::Context) {
        app.pawchive = Default::default();
        api::configure(&app.pawchive_domain);
        app.configure_pawchive_cookies();
    }

    fn turn_off(&self, app: &mut App, _ctx: &egui::Context) {
        // Dropping the tab ends its searches and saves along with their channels.
        app.pawchive = Default::default();
        let pixiv = cfg!(addon_pixiv) && app.addons.is_on("pixiv");
        let nhentai = cfg!(addon_nhentai) && app.addons.is_on("nhentai");
        let mangadex = cfg!(addon_mangadex) && app.addons.is_on("mangadex");
        if !pixiv && !nhentai && !mangadex {
            app.flash_tagger = None;
            if let tagger::Fetch::Busy(progress) = tagger::fetch_state() { progress.cancel(); }
        }
        api::forget();
        cookies::forget();
    }

    fn tab_on(&self, app: &App) -> bool { app.pawchive.on }
    fn leave_tabs(&self, app: &mut App) { app.pawchive.on = false; }
    fn viewing(&self, app: &App) -> bool { app.pawchive.view.is_some() }
    fn close_view(&self, app: &mut App) { app.pawchive.view = None; }
    fn page(&self, app: &mut App, ctx: &egui::Context) {
        if app.pawchive.artists_on { app.pawchive_artists_page(ctx) } else { app.pawchive_page(ctx) }
    }
    fn overlay(&self, app: &mut App, ctx: &egui::Context) { app.pawchive_overlay(ctx) }

    /// The title bar tab, shaded from #E26986 to #902B4D.
    fn title_tabs(&self, app: &mut App, ctx: &egui::Context, ui: &mut Ui) {
        ui.add_space(8.0);
        use egui_phosphor::regular as icon;
        let tabs = [
            (format!("{}  Artists", icon::USERS), app.pawchive.on && app.pawchive.artists_on),
            (format!("{}  Browser", icon::GLOBE), app.pawchive.on && !app.pawchive.artists_on),
        ];
        let shade = [Color32::from_rgb(0xE2, 0x69, 0x86), Color32::from_rgb(0x90, 0x2B, 0x4D), Color32::from_rgb(0xE2, 0x69, 0x86)];
        let chosen = Color32::from_rgba_unmultiplied(70, 16, 34, 225);
        match chrome::tab_capsule(ui, logo(), shade, chosen, &tabs, "pawchive", (7.0, 6.0)) {
            Some(0) => app.open_pawchive_artists(ctx),
            Some(_) => app.open_pawchive(ctx),
            None => {}
        }
    }

    fn needs_setup(&self) -> bool { crate::domains::get(crate::domains::Site::Pawchive).is_empty() }
    fn settings_cards(&self, app: &mut App, _ctx: &egui::Context, ui: &mut Ui) { app.pawchive_cards(ui) }
    fn tagger_colour(&self) -> Option<Color32> { Some(Color32::from_rgb(0xE2, 0x69, 0x86)) }

    /// Tab 0 is the Browser, tab 1 Artists.
    fn tab_now(&self, app: &App) -> Option<(u8, String)> {
        if !app.pawchive.on { None }
        else if app.pawchive.artists_on { Some((1, app.pawchive.finder.searched().to_string())) }
        else { Some((0, app.pawchive.searched().to_string())) }
    }

    fn go_to_tab(&self, app: &mut App, ctx: &egui::Context, tab: u8, online: String) {
        if tab == 1 {
            app.open_pawchive_artists(ctx);
            if app.pawchive.finder.searched() != online {
                if online.is_empty() { app.clear_pawchive_artists(ctx); } else { app.search_pawchive_artists(ctx, online); }
            }
            return;
        }
        app.open_pawchive(ctx);
        if app.pawchive.searched() != online {
            if online.is_empty() { app.clear_pawchive(ctx); } else { app.pawchive_search_again(ctx, online); }
        }
    }

    fn post_now(&self, app: &App) -> Option<u64> { app.pawchive.opened_post() }
    fn round_now(&self, app: &App) -> u64 { app.pawchive.round() }
    fn reopen(&self, app: &mut App, ctx: &egui::Context, post: u64) { app.reopen_pawchive(ctx, post) }

    fn browse_menu(&self, ui: &mut Ui, groups: &[(&str, Vec<(String, String)>)]) -> Option<String> {
        let groups: Vec<(&str, Vec<(String, String)>)> = groups.iter().map(|(label, entries)| {
            (*label, entries.iter().map(|(shown, tag)| {
                // An artist is looked up among the creators; anything else is searched as words.
                let query = if *label == "Artist" { format!("artist:{tag}") } else { menu::plain_name(tag) };
                (shown.clone(), query)
            }).collect())
        }).collect();
        menu::browse_menu(ui, "Browse Pawchive", Some(logo()), &groups)
    }

    /// "Find artist" instead of a word search.
    fn library_menu(&self, ui: &mut Ui, groups: &[(&str, Vec<(String, String)>)]) -> Option<String> {
        let artists = groups.iter().find(|g| g.0 == "Artist").map_or(&[][..], |g| g.1.as_slice());
        self.find_artist_menu(ui, artists)
    }

    /// The creators that the artist's links and names lead to. The menu stays open while they are looked for.
    fn find_artist_menu(&self, ui: &mut Ui, artists: &[(String, String)]) -> Option<String> { artists::menu_entry(ui, artists) }

    fn end_frame(&self, app: &mut App, ctx: &egui::Context) {
        app.tend_artist_probe(ctx);
        app.tend_pawchive_hosts(ctx);
    }

    fn browse(&self, app: &mut App, ctx: &egui::Context, query: String) {
        app.open_pawchive(ctx);
        app.pawchive.view = None;
        app.pawchive_search_again(ctx, query);
    }

    fn origin_icon(&self, site: &str) -> Option<egui::ImageSource<'static>> { (site == "pawchive").then(logo) }
}
