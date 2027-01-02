//! Right-click menus on the mosaic tiles.
use super::*;
use std::{io::Read, path::{Path, PathBuf}, sync::mpsc};

/// Where the full picture comes from.
pub enum Source { File(PathBuf), Url(String), /// A file an add-on knows how to fetch, with its own login and referrer.
    Custom(Box<dyn FnOnce() -> Result<Vec<u8>, String> + Send>),
    /// A file already downloaded.
    Bytes(std::sync::Arc<[u8]>) }

/// What was picked from a library tile's menu; done once the mosaic has been drawn.
pub enum Pick { Copy(PathBuf), Delete(u64), Undo(u64), Browse(Site, String) }

/// Where a "Browse" submenu searches: an add-on's `id`, or None for Danbooru.
pub type Site = Option<&'static str>;

/// The bytes of the full picture.
pub fn fetch(source: Source) -> Result<Vec<u8>, String> {
    Ok(match source {
        Source::File(path) => std::fs::read(path).map_err(|e| e.to_string())?,
        Source::Bytes(bytes) => bytes.to_vec(),
        Source::Custom(get) => get()?,
        Source::Url(url) => {
            let mut bytes = vec![];
            browser::agent().get(&url).call().map_err(|e| e.to_string())?
                .into_reader().take(browser::MAX_FILE).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
            bytes
        }
    })
}

fn put_on_clipboard(source: Source) -> Result<(), String> {
    let bytes = fetch(source)?;
    let img = image::load_from_memory(&bytes).map_err(|_| "this file is not a still image".to_string())?.into_rgba8();
    let data = arboard::ImageData { width: img.width() as usize, height: img.height() as usize, bytes: img.into_raw().into() };
    arboard::Clipboard::new().and_then(|mut c| c.set_image(data)).map_err(|e| e.to_string())
}

/// Large rows and text. Each submenu is its own popup, so each one needs this.
pub fn roomy(ui: &mut Ui, width: f32) {
    ui.set_min_width(width);
    let style = ui.style_mut();
    style.text_styles.insert(egui::TextStyle::Button, FontId::proportional(15.0));
    style.spacing.button_padding = vec2(11.0, 6.0);
    style.spacing.interact_size.y = 32.0;
    style.spacing.item_spacing.y = 3.0;
    style.spacing.icon_width = 16.0;
    let w = &mut style.visuals.widgets;
    for state in [&mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] { state.rounding = 8.0.into(); }
}

/// The "Browse" submenus of a picture with Danbooru's tags: Danbooru's own, then one for each add-on in `sites`
/// that has one. Returns the site and the search chosen.
pub fn browse_menus(ui: &mut Ui, sites: &[&'static dyn addons::Addon], groups: &[(&str, Vec<(String, String)>)]) -> Option<(Site, String)> {
    let mut chosen = browse_menu(ui, "Browse", None, groups).map(|q| (None, q));
    for a in sites {
        if let Some(q) = a.library_menu(ui, groups) { chosen = Some((Some(a.id()), q)); }
    }
    chosen
}

/// The "Find artist" entries of the add-ons in `sites`, for a tile of a site that has no "Browse" submenus of
/// theirs. Returns the site and the search chosen.
#[cfg(any(addon_pixiv, addon_nhentai, addon_mangadex))]
pub fn find_artist_menus(ui: &mut Ui, sites: &[&'static dyn addons::Addon], artists: &[(String, String)]) -> Option<(&'static str, String)> {
    let mut chosen = None;
    for a in sites {
        if let Some(q) = a.find_artist_menu(ui, artists) { chosen = Some((a.id(), q)); }
    }
    chosen
}

/// A Danbooru tag as other sites write names: spaces for underscores, without a trailing "(qualifier)".
#[cfg(any(addon_pixiv, addon_nhentai, addon_pawchive, addon_mangadex))]
pub fn plain_name(tag: &str) -> String {
    let name = match tag.rfind("_(") { Some(n) if n > 0 && tag.ends_with(')') => &tag[..n], _ => tag };
    name.replace('_', " ")
}

/// A "Browse" submenu of a tile's menu, named `title`, with a site's `logo` or else a magnifying glass: a button for each group, such as Series or Artist, that is
/// disabled when the group is empty. Each entry is (what is shown, what is searched). One entry is searched
/// straight away; several are listed to choose from. Returns the choice.
pub fn browse_menu(ui: &mut Ui, title: &str, logo: Option<egui::ImageSource<'static>>, groups: &[(&str, Vec<(String, String)>)]) -> Option<String> {
    use egui_phosphor::regular as icon;
    let mut chosen = None;
    // egui leaves the picture out of an image button inside a menu, so a logo is painted over room left for it.
    let text = match &logo { Some(_) => format!("      {title}"), None => format!("{}  {title}", icon::MAGNIFYING_GLASS) };
    let button = ui.menu_button(text, |ui| {
        roomy(ui, 160.0);
        for (label, entries) in groups.iter() {
            let label = *label;
            match entries.as_slice() {
                [] => { ui.add_enabled(false, egui::Button::new(label)); }
                [(shown, value)] => if ui.button(label).on_hover_text(shown.as_str()).clicked() {
                    chosen = Some(value.clone());
                    ui.close_menu();
                },
                _ => { ui.menu_button(label, |ui| {
                    roomy(ui, 180.0);
                    egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                        for (shown, value) in entries {
                            if ui.button(shown.as_str()).clicked() {
                                chosen = Some(value.clone());
                                ui.close_menu();
                            }
                        }
                    });
                }); }
            }
        }
    }).response;
    if let Some(logo) = logo { paint_logo(ui, &button, logo); }
    chosen
}

/// A site's logo over the room left at the start of a menu button's text.
pub fn paint_logo(ui: &Ui, button: &egui::Response, logo: egui::ImageSource<'static>) {
    let left = button.rect.left() + ui.spacing().button_padding.x;
    let at = Rect::from_center_size(pos2(left + 8.0, button.rect.center().y), vec2(17.0, 17.0));
    egui::Image::new(logo).paint_at(ui, at);
}

/// The library tile's menu.
pub fn library_menu(ui: &mut Ui, lib: &Path, i: &Item, sites: &[&'static dyn addons::Addon], pick: &mut Option<Pick>) {
    use egui_phosphor::regular as icon;
    roomy(ui, 190.0);
    let groups: Vec<(&str, Vec<(String, String)>)> = [("Character", "character"), ("Artist", "artist"), ("Series", "copyright")].iter()
        .map(|(label, cat)| (*label, i.tags(cat).map(|t| (t.replace('_', " "), t.to_string())).collect())).collect();
    // The library's own search is Donmai; use its brand mark instead of the generic search icon.
    let mut chosen = browse_menu(ui, "Browse Donmai", Some(egui::include_image!("../assets/donmai.png")), &groups)
        .map(|query| (None, query));
    for site in sites {
        if let Some(query) = site.library_menu(ui, &groups) { chosen = Some((Some(site.id()), query)); }
    }
    if let Some((site, query)) = chosen { *pick = Some(Pick::Browse(site, query)); }
    if ui.button(format!("{}  Copy image", icon::COPY)).clicked() {
        *pick = Some(Pick::Copy(image_path(lib, i)));
        ui.close_menu();
    }
    if let Some(url) = crate::share::saved_link(i) { crate::share::copy_link_entry(ui, &url); }
    ui.separator();
    // No second step: the tile offers Undo until the next start.
    if ui.button(format!("{}  Delete", icon::TRASH)).clicked() {
        *pick = Some(Pick::Delete(i.id));
        ui.close_menu();
    }
}

impl App {
    /// Copies in the background; the outcome is reported in the status line.
    pub fn copy_image(&mut self, ctx: &egui::Context, source: Source) {
        let (tx, rx) = mpsc::channel();
        self.copying = Some(rx);
        self.status = "Copying image…".into();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(match put_on_clipboard(source) {
                Ok(()) => "Image copied".to_string(),
                Err(e) => format!("Could not copy the image: {e}"),
            });
            ctx.request_repaint();
        });
    }

    /// Opens the Browser tab of `site` and searches it.
    pub fn browse_on(&mut self, ctx: &egui::Context, site: Site, query: String) {
        match site {
            Some(id) => self.browse_addon(ctx, id, query),
            None => {
                self.leave_addon_tabs();
                (self.browser.on, self.settings) = (true, false);
                self.search_for(ctx, query);
            }
        }
    }

    pub fn picked(&mut self, ctx: &egui::Context, pick: Pick) {
        match pick {
            Pick::Copy(path) => self.copy_image(ctx, Source::File(path)),
            Pick::Browse(site, query) => self.browse_on(ctx, site, query),
            Pick::Delete(id) => self.mark_deleted(id),
            Pick::Undo(id) => self.undo_delete(id),
        }
    }
}
