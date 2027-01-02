//! The nhentai add-on: a Browser tab for the gallery server on the nhentai (API v2), saving galleries to the library
//! (from Danbooru's post, or with the local tag model) and its page reader.
//! `nhentai.png` in this folder is its icon.
use crate::*;
use crate::addons::Addon;

mod api;
mod cards;
mod local;
mod tab;

pub use tab::Nhentai;

fn logo() -> egui::ImageSource<'static> { egui::include_image!("nhentai.png") }

/// Removes the login that earlier versions kept, unencrypted, in the settings file.
fn drop_old_login() -> std::io::Result<()> {
    let Ok(bytes) = std::fs::read(config()) else { return Ok(()) };
    let Ok(serde_json::Value::Object(mut all)) = serde_json::from_slice(&bytes) else { return Ok(()) };
    let mut found = false;
    for key in ["nhentai_browser", "nhentai_chrome_session", "nhentai_chrome_agent"] { found |= all.remove(key).is_some(); }
    if found { std::fs::write(config(), serde_json::Value::Object(all).to_string())?; }
    Ok(())
}

pub struct NhentaiAddon;

impl Addon for NhentaiAddon {
    fn id(&self) -> &'static str { "nhentai" }
    fn name(&self) -> &'static str { "nhentai" }
    fn about(&self) -> &'static str { "A Browser tab for the gallery server on your nhentai, with saving and a page reader." }

    fn turn_on(&self, app: &mut App, _ctx: &egui::Context) {
        app.nhentai = Default::default();
        if let Err(e) = drop_old_login() { app.status = format!("Could not remove the old nhentai login: {e}"); }
        api::configure(&app.nhentai_url);
    }

    fn turn_off(&self, app: &mut App, _ctx: &egui::Context) {
        // Dropping the tab ends its searches and saves along with their channels.
        app.nhentai = Default::default();
        let pixiv = cfg!(addon_pixiv) && app.addons.is_on("pixiv");
        let pawchive = cfg!(addon_pawchive) && app.addons.is_on("pawchive");
        let mangadex = cfg!(addon_mangadex) && app.addons.is_on("mangadex");
        if !pixiv && !pawchive && !mangadex {
            app.flash_tagger = None;
            if let tagger::Fetch::Busy(progress) = tagger::fetch_state() { progress.cancel(); }
        }
        api::forget();
    }

    fn tab_on(&self, app: &App) -> bool { app.nhentai.on }
    fn leave_tabs(&self, app: &mut App) { app.nhentai.on = false; }
    fn viewing(&self, app: &App) -> bool { app.nhentai.view.is_some() }
    fn close_view(&self, app: &mut App) { app.nhentai.view = None; }
    fn page(&self, app: &mut App, ctx: &egui::Context) { app.nhentai_page(ctx) }
    fn overlay(&self, app: &mut App, ctx: &egui::Context) { app.nhentai_overlay(ctx) }

    /// The title bar tab, in a dark shade.
    fn title_tabs(&self, app: &mut App, ctx: &egui::Context, ui: &mut Ui) {
        ui.add_space(8.0);
        let tabs = [(format!("{}  Browser", egui_phosphor::regular::GLOBE), app.nhentai.on)];
        let shade = [Color32::from_gray(52), Color32::from_gray(34), Color32::from_gray(96)];
        let chosen = Color32::from_rgba_unmultiplied(6, 6, 8, 230);
        if chrome::tab_capsule(ui, logo(), shade, chosen, &tabs, "nhentai", (7.0, 6.0)).is_some() { app.open_nhentai(ctx); }
    }

    fn needs_setup(&self) -> bool { crate::domains::get(crate::domains::Site::Nhentai).is_empty() }
    fn settings_cards(&self, app: &mut App, _ctx: &egui::Context, ui: &mut Ui) { app.nhentai_cards(ui) }
    fn tagger_colour(&self) -> Option<Color32> { Some(Color32::from_gray(150)) }

    fn tab_now(&self, app: &App) -> Option<(u8, String)> {
        app.nhentai.on.then(|| (0, app.nhentai.searched().to_string()))
    }

    fn go_to_tab(&self, app: &mut App, ctx: &egui::Context, _tab: u8, online: String) {
        app.open_nhentai(ctx);
        if app.nhentai.searched() != online {
            if online.is_empty() { app.clear_nhentai(ctx); } else { app.nhentai_search_again(ctx, online); }
        }
    }

    fn post_now(&self, app: &App) -> Option<u64> { app.nhentai.opened_post() }
    fn round_now(&self, app: &App) -> u64 { app.nhentai.round() }
    fn reopen(&self, app: &mut App, ctx: &egui::Context, post: u64) { app.reopen_nhentai(ctx, post) }

    fn browse_menu(&self, ui: &mut Ui, groups: &[(&str, Vec<(String, String)>)]) -> Option<String> {
        let groups: Vec<(&str, Vec<(String, String)>)> = groups.iter().map(|(label, entries)| {
            // The server's kinds of tag; Danbooru's series is its parody.
            let kind = match *label { "Artist" => "artist", "Character" => "character", _ => "parody" };
            (*label, entries.iter().map(|(shown, tag)| (shown.clone(), tab::term(kind, &menu::plain_name(tag)))).collect())
        }).collect();
        menu::browse_menu(ui, "Browse nhentai", Some(logo()), &groups)
    }

    fn browse(&self, app: &mut App, ctx: &egui::Context, query: String) {
        app.open_nhentai(ctx);
        app.nhentai.view = None;
        app.nhentai_search_again(ctx, query);
    }

    fn origin_icon(&self, site: &str) -> Option<egui::ImageSource<'static>> { (site == "nhentai").then(logo) }
}
