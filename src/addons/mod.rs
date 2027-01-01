//! Optional add-ons. Each one is a folder here with a `mod.rs` that gives it an `Addon` (see `pixiv`).
//!
//! - Taking a folder out of `src/addons` leaves an app that builds as usual: `build.rs` turns on a `addon_<folder>`
//!   cfg for each folder it finds, and the only code that mentions an add-on is behind that cfg (below, and the
//!   fields of `App` that belong to it).
//! - Each add-on has a section on the Settings tab that switches it on and off. An add-on is told to `turn_on` when the app
//!   starts with it on and when it is switched on, and to `turn_off` when it is switched off, so that it starts and
//!   stops cleanly. Which ones are on is kept in the config file; a new add-on starts on.
//! - To add one: make `src/addons/<name>/mod.rs`, implement `Addon`, and list it in `all()`.
use crate::*;
use std::collections::HashMap;

#[cfg(addon_pixiv)]
pub mod pixiv;
#[cfg(addon_nhentai)]
pub mod nhentai;
#[cfg(addon_pawchive)]
pub mod pawchive;
#[cfg(addon_mangadex)]
pub mod mangadex;

/// What an add-on gives the app. Everything but its name and `turn_on` / `turn_off` is optional.
/// The hooks other than those two are only called while the add-on is on.
pub trait Addon: Sync + Send {
    fn id(&self) -> &'static str;
    fn name(&self) -> &'static str;
    /// One sentence for its Settings section.
    fn about(&self) -> &'static str;

    /// Starts it: at start-up, and when it is switched on.
    fn turn_on(&self, app: &mut App, ctx: &egui::Context);
    /// Stops it: when it is switched off. Leaves nothing on screen and nothing running.
    fn turn_off(&self, app: &mut App, ctx: &egui::Context);

    /// Whether one of its tabs is the page on show.
    fn tab_on(&self, _app: &App) -> bool { false }
    /// Leaves its tabs, for the Library or another tab.
    fn leave_tabs(&self, _app: &mut App) {}
    /// Whether it has a picture open in the viewer.
    fn viewing(&self, _app: &App) -> bool { false }
    fn close_view(&self, _app: &mut App) {}
    /// Its tab, as the page.
    fn page(&self, _app: &mut App, _ctx: &egui::Context) {}
    /// Its viewer, over the page.
    fn overlay(&self, _app: &mut App, _ctx: &egui::Context) {}
    /// The end of every frame.
    fn end_frame(&self, _app: &mut App, _ctx: &egui::Context) {}
    /// Its tabs in the title bar, after Library and Browser.
    fn title_tabs(&self, _app: &mut App, _ctx: &egui::Context, _ui: &mut Ui) {}
    /// Whether it cannot be used until something is set in Settings.
    fn needs_setup(&self) -> bool { false }
    /// Its cards in its Settings section.
    fn settings_cards(&self, _app: &mut App, _ctx: &egui::Context, _ui: &mut Ui) {}
    /// The colour it gives the "Tag model" card on the Settings page, if it saves with the model.
    fn tagger_colour(&self) -> Option<Color32> { None }
    /// Which of its tabs is open, counted from 0, and what it has searched for. For Back and Forward.
    fn tab_now(&self, _app: &App) -> Option<(u8, String)> { None }
    /// Opens one of its tabs again, searching again if it has moved on to something else.
    fn go_to_tab(&self, _app: &mut App, _ctx: &egui::Context, _tab: u8, _online: String) {}
    /// The post open in its viewer, the number of the search on its tab, and opening one of that search's posts
    /// again. For Back and Forward.
    fn post_now(&self, _app: &App) -> Option<u64> { None }
    fn round_now(&self, _app: &App) -> u64 { 0 }
    fn reopen(&self, _app: &mut App, _ctx: &egui::Context, _post: u64) {}
    /// Its "Browse <site>" submenu for a picture from elsewhere. `groups` holds that picture's Danbooru tags as
    /// (shown, tag); returns the search chosen, written as this site takes it.
    fn browse_menu(&self, _ui: &mut Ui, _groups: &[(&str, Vec<(String, String)>)]) -> Option<String> { None }
    /// Its "Find artist" entry for a tile's menu, given the picture's artists as (shown, what to look for): a
    /// Danbooru artist tag, or `pixiv#<user ID>`. Returns the search chosen, for `browse`.
    fn find_artist_menu(&self, _ui: &mut Ui, _artists: &[(String, String)]) -> Option<String> { None }
    /// Its entry in the tile menus of the Library and the Danbooru browser; its "Browse" submenu unless it offers
    /// something else there.
    fn library_menu(&self, ui: &mut Ui, groups: &[(&str, Vec<(String, String)>)]) -> Option<String> { self.browse_menu(ui, groups) }
    /// Opens its Browser tab and searches for `query`.
    fn browse(&self, _app: &mut App, _ctx: &egui::Context, _query: String) {}
    /// The account name behind one of this site's artworks. Asks the site, so not for the UI thread.
    fn work_author(&self, _id: u64) -> Option<String> { None }
    /// The icon for pictures saved from `site` (the `origin` of a record), if this add-on is that site.
    /// Asked of every add-on that is installed, on or off, because the pictures stay in the library.
    fn origin_icon(&self, _site: &str) -> Option<egui::ImageSource<'static>> { None }
}

/// Every add-on that is installed, that is, whose folder is here.
pub fn all() -> &'static [&'static dyn Addon] {
    static ALL: std::sync::OnceLock<Vec<&'static dyn Addon>> = std::sync::OnceLock::new();
    ALL.get_or_init(|| {
        #[allow(unused_mut)]
        let mut all: Vec<&'static dyn Addon> = Vec::new();
        #[cfg(addon_pixiv)]
        all.push(&pixiv::PixivAddon);
        #[cfg(addon_nhentai)]
        all.push(&nhentai::NhentaiAddon);
        #[cfg(addon_pawchive)]
        all.push(&pawchive::PawchiveAddon);
        #[cfg(addon_mangadex)]
        all.push(&mangadex::MangadexAddon);
        all
    })
}

/// The icon of an add-on's site, for a picture that was saved from it.
pub fn origin_icon(site: &str) -> Option<egui::ImageSource<'static>> {
    all().iter().find_map(|a| a.origin_icon(site))
}

/// Which add-ons are on.
#[derive(Default)]
pub struct Manager {
    /// Only the add-ons that were switched on or off; any other is on.
    chosen: HashMap<String, bool>,
}

impl Manager {
    pub fn load(cfg: &serde_json::Value) -> Self {
        let chosen = cfg["addons"].as_object().into_iter().flatten().filter_map(|(k, v)| Some((k.clone(), v.as_bool()?))).collect();
        Manager { chosen }
    }

    pub fn is_on(&self, id: &str) -> bool { self.chosen.get(id).copied().unwrap_or(true) }
}

impl App {
    /// The installed add-ons that are on.
    pub fn active_addons(&self) -> Vec<&'static dyn Addon> {
        all().iter().copied().filter(|a| self.addons.is_on(a.id())).collect()
    }

    /// Starts the add-ons that are on, once, when the app opens.
    pub fn start_addons(&mut self, ctx: &egui::Context) {
        for a in self.active_addons() { a.turn_on(self, ctx); }
    }

    /// Switches an add-on on or off, running its `turn_on` or `turn_off`, and keeps the choice.
    pub fn set_addon(&mut self, ctx: &egui::Context, addon: &'static dyn Addon, on: bool) {
        if self.addons.is_on(addon.id()) == on { return; }
        self.addons.chosen.insert(addon.id().to_string(), on);
        if on { addon.turn_on(self, ctx); } else { addon.turn_off(self, ctx); }
        let saved: serde_json::Map<String, serde_json::Value> = self.addons.chosen.iter().map(|(k, v)| (k.clone(), serde_json::json!(v))).collect();
        if let Err(e) = save_config(serde_json::json!({ "addons": saved })) { self.status = e.to_string(); }
        // What was on show may have gone with the add-on.
        ctx.request_repaint();
    }

    /// Whether an add-on's tab is the page on show.
    pub fn addon_tab_on(&self) -> bool { self.active_addons().iter().any(|a| a.tab_on(self)) }

    /// Leaves the add-ons' tabs.
    pub fn leave_addon_tabs(&mut self) {
        for a in self.active_addons() { a.leave_tabs(self); }
    }

    /// Whether an add-on has a picture open in the viewer.
    pub fn addon_viewing(&self) -> bool { self.active_addons().iter().any(|a| a.viewing(self)) }

    pub fn close_addon_views(&mut self) {
        for a in self.active_addons() { a.close_view(self); }
    }

    /// The page of the add-on tab on show.
    pub fn addon_page(&mut self, ctx: &egui::Context) {
        for a in self.active_addons() { if a.tab_on(self) { a.page(self, ctx); } }
    }

    pub fn addon_overlay(&mut self, ctx: &egui::Context) {
        for a in self.active_addons() { a.overlay(self, ctx); }
    }

    pub fn addon_end_frame(&mut self, ctx: &egui::Context) {
        for a in self.active_addons() { a.end_frame(self, ctx); }
    }

    /// The add-ons' tabs in the title bar.
    pub fn addon_title_tabs(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        for a in self.active_addons() { a.title_tabs(self, ctx, ui); }
    }

    /// The tab shown by an add-on, for the history.
    pub fn addon_tab_now(&self) -> Option<(history::Tab, String)> {
        self.active_addons().iter().find_map(|a| a.tab_now(self).map(|(n, online)| (history::Tab::Addon(a.id(), n), online)))
    }

    fn active_addon(&self, id: &str) -> Option<&'static dyn Addon> { self.active_addons().into_iter().find(|a| a.id() == id) }

    pub fn browse_addon(&mut self, ctx: &egui::Context, id: &str, query: String) {
        if let Some(a) = self.active_addon(id) { a.browse(self, ctx, query); }
    }

    pub fn addon_post(&self, id: &str) -> Option<u64> { self.active_addon(id).and_then(|a| a.post_now(self)) }

    pub fn addon_round(&self, id: &str) -> u64 { self.active_addon(id).map_or(0, |a| a.round_now(self)) }

    pub fn reopen_addon_post(&mut self, ctx: &egui::Context, id: &str, post: u64) {
        if let Some(a) = self.active_addon(id) { a.reopen(self, ctx, post); }
    }

    /// Opens an add-on's tab again. Without the add-on (gone, or switched off) it is the Library.
    pub fn go_to_addon_tab(&mut self, ctx: &egui::Context, id: &str, tab: u8, online: String) {
        match self.active_addons().into_iter().find(|a| a.id() == id) {
            Some(a) => { self.browser.on = false; a.go_to_tab(self, ctx, tab, online); }
            None => { self.browser.on = false; self.leave_addon_tabs(); }
        }
    }
}
