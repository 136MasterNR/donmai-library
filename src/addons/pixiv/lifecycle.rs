//! Starting and stopping the Pixiv add-on. `turn_on` runs at start-up when the add-on is on, and when it is
//! switched on; `turn_off` runs when it is switched off. Between them the add-on has no tab, no page, no card in
//! Settings, and nothing running.
use crate::*;
use crate::tagger;
use super::api;

/// Brings the add-on up with a clean slate: fresh tabs (so the login is looked for again) and the saved
/// Chrome User-Agent.
pub fn turn_on(app: &mut App, _ctx: &egui::Context) {
    app.pixiv = Default::default();
    app.pixiv_other = Default::default();
    app.flash_tagger = None;
    api::set_chrome_agent(&app.chrome_agent);
}

/// Takes everything of the add-on off the screen and stops what it was doing. Settings that were saved stay saved,
/// so turning it on again finds them.
pub fn turn_off(app: &mut App, _ctx: &egui::Context) {
    // Out of its tab first, so that Library or Settings is what shows.
    app.pixiv.on = false;
    app.pixiv_other.on = false;
    // Replacing the tabs closes the open artwork (its player and reader) and drops the searches, the downloads fetched
    // ahead, the lookups and the saves under way, which end when their channels are gone.
    app.pixiv = Default::default();
    app.pixiv_other = Default::default();
    app.flash_tagger = None;
    // The nhentai and Pawchive add-ons use the tag model too.
    let others = (cfg!(addon_nhentai) && app.addons.is_on("nhentai")) || (cfg!(addon_pawchive) && app.addons.is_on("pawchive"))
            || (cfg!(addon_mangadex) && app.addons.is_on("mangadex"));
    // A tag model download is cancelled; the part that was fetched is not used.
    if let tagger::Fetch::Busy(progress) = tagger::fetch_state() { if !others { progress.cancel(); } }
    api::set_chrome_agent("");
}
