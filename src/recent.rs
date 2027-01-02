//! Recent searches of the two online tabs, and the panel shown when a search or folder finds nothing.
use super::*;
use std::{collections::{HashMap, HashSet}, sync::{Arc, Mutex}};

const KEPT: usize = 12;

pub struct Recent {
    pub browser: Vec<String>, pub pixiv: Vec<String>, #[cfg(addon_nhentai)] pub nhentai: Vec<String>,
    #[cfg(addon_pawchive)] pub pawchive: Vec<String>,
    #[cfg(addon_mangadex)] pub mangadex: Vec<String>,
    /// English names of the tags in the Pixiv searches, kept with them so they need no looking up again.
    pub pixiv_english: std::collections::HashMap<String, String>,
    pub pictures: Pictures,
}

/// A search word as its tag, without the exclude or "or" sign.
fn tag_of(word: &str) -> &str { word.trim_start_matches(['-', '~']) }

impl Recent {
    pub fn load(cfg: &serde_json::Value) -> Self {
        let list = |key: &str| cfg[key].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect();
        let pixiv_english = cfg["recent_pixiv_english"].as_object().into_iter().flatten()
            .filter_map(|(tag, name)| Some((tag.clone(), name.as_str()?.to_string()))).collect();
        Recent { browser: list("recent_browser"), pixiv: list("recent_pixiv"), #[cfg(addon_nhentai)] nhentai: list("recent_nhentai"), #[cfg(addon_pawchive)] pawchive: list("recent_pawchive").into_iter().filter(|q: &String| q != "latest" && q != "favorites:").collect(), #[cfg(addon_mangadex)] mangadex: list("recent_mangadex"), pixiv_english, pictures: Pictures::load() }
    }

    /// Puts a search at the front of the Pixiv list or the Danbooru one, and keeps it for next time.
    pub fn add(&mut self, pixiv: bool, query: &str) {
        let query = phrase::tidy(query);
        let list = if pixiv { &mut self.pixiv } else { &mut self.browser };
        if query.is_empty() || list.first() == Some(&query) { return; }
        // Adding words one at a time searches at each step: only the longest is worth keeping.
        if list.first().is_some_and(|last| query.starts_with(&format!("{last} "))) { list.remove(0); }
        list.retain(|x| *x != query);
        list.insert(0, query);
        list.truncate(KEPT);
        self.save(pixiv);
    }

    pub fn forget(&mut self, pixiv: bool, query: &str) {
        if pixiv { self.pixiv.retain(|x| x != query) } else { self.browser.retain(|x| x != query) }
        self.save(pixiv);
    }

    pub fn clear(&mut self, pixiv: bool) {
        if pixiv { self.pixiv.clear() } else { self.browser.clear() }
        self.save(pixiv);
    }

    #[cfg(addon_mangadex)]
    pub fn add_mangadex(&mut self, query: &str) {
        let query = phrase::tidy(query);
        if query.is_empty() || self.mangadex.first() == Some(&query) { return; }
        self.mangadex.retain(|x| *x != query);
        self.mangadex.insert(0, query);
        self.mangadex.truncate(KEPT);
        self.save_mangadex();
    }

    #[cfg(addon_mangadex)]
    pub fn forget_mangadex(&mut self, query: &str) { self.mangadex.retain(|x| x != query); self.save_mangadex(); }

    #[cfg(addon_mangadex)]
    pub fn clear_mangadex(&mut self) { self.mangadex.clear(); self.save_mangadex(); }

    #[cfg(addon_mangadex)]
    fn save_mangadex(&self) {
        self.prune();
        let _ = save_config(serde_json::json!({ "recent_mangadex": self.mangadex }));
    }

    #[cfg(addon_nhentai)]
    pub fn add_nhentai(&mut self, query: &str) {
        let query = phrase::tidy(query);
        if query.is_empty() || self.nhentai.first() == Some(&query) { return; }
        if self.nhentai.first().is_some_and(|last| query.starts_with(&format!("{last} "))) { self.nhentai.remove(0); }
        self.nhentai.retain(|x| *x != query);
        self.nhentai.insert(0, query);
        self.nhentai.truncate(KEPT);
        self.save_nhentai();
    }

    #[cfg(addon_nhentai)]
    pub fn forget_nhentai(&mut self, query: &str) { self.nhentai.retain(|x| x != query); self.save_nhentai(); }

    #[cfg(addon_nhentai)]
    pub fn clear_nhentai(&mut self) { self.nhentai.clear(); self.save_nhentai(); }

    #[cfg(addon_nhentai)]
    fn save_nhentai(&self) {
        self.prune();
        let _ = save_config(serde_json::json!({ "recent_nhentai": self.nhentai }));
    }

    #[cfg(addon_pawchive)]
    pub fn add_pawchive(&mut self, query: &str) {
        let query = phrase::tidy(query);
        if query.is_empty() || self.pawchive.first() == Some(&query) { return; }
        self.pawchive.retain(|x| *x != query);
        self.pawchive.insert(0, query);
        self.pawchive.truncate(KEPT);
        self.save_pawchive();
    }

    #[cfg(addon_pawchive)]
    pub fn forget_pawchive(&mut self, query: &str) { self.pawchive.retain(|x| x != query); self.save_pawchive(); }

    #[cfg(addon_pawchive)]
    pub fn clear_pawchive(&mut self) { self.pawchive.clear(); self.save_pawchive(); }

    #[cfg(addon_pawchive)]
    fn save_pawchive(&self) {
        self.prune();
        let _ = save_config(serde_json::json!({ "recent_pawchive": self.pawchive }));
    }

    fn prune(&self) {
        let mut listed: HashSet<String> = self.browser.iter().map(|q| key("dan", q)).chain(self.pixiv.iter().map(|q| key("pix", q))).collect();
        #[cfg(addon_nhentai)]
        listed.extend(self.nhentai.iter().map(|q| key("nh", q)));
        #[cfg(addon_pawchive)]
        listed.extend(self.pawchive.iter().map(|q| key("paw", q)));
        #[cfg(addon_mangadex)]
        listed.extend(self.mangadex.iter().map(|q| key("md", q)));
        self.pictures.prune(&listed);
    }

    /// Keeps the names now known for the tags of the Pixiv searches. Writes only when there is a new one.
    pub fn remember(&mut self, known: &std::collections::HashMap<String, Option<String>>) {
        let mut changed = false;
        for tag in self.pixiv.iter().flat_map(|q| q.split_whitespace()).map(tag_of) {
            let Some(Some(name)) = known.get(tag) else { continue };
            if self.pixiv_english.get(tag) != Some(name) {
                self.pixiv_english.insert(tag.to_string(), name.clone());
                changed = true;
            }
        }
        if changed { self.save(true); }
    }

    fn save(&mut self, pixiv: bool) {
        // Names go when the last search using their tag does.
        let searches = &self.pixiv;
        self.pixiv_english.retain(|tag, _| searches.iter().flat_map(|q| q.split_whitespace()).any(|w| tag_of(w) == tag));
        self.prune();
        let new = if pixiv { serde_json::json!({ "recent_pixiv": self.pixiv, "recent_pixiv_english": self.pixiv_english }) } else { serde_json::json!({ "recent_browser": self.browser }) };
        // Only a convenience: a failure is not worth a message.
        let _ = save_config(new);
    }
}

/// What was done in the list: a search to run, one to forget, or forget them all.
#[derive(Default)]
pub struct Chosen { pub run: Option<String>, pub forget: Option<String>, pub clear: bool }

/// The small picture shown with each recent search: a cut-down copy of its first result, kept in the cache
/// folder as `<search>-<rating>-<time>.small.jpg`.
#[derive(Clone, Default)]
pub struct Pictures(Arc<Mutex<Kept>>);

#[derive(Default)]
struct Kept {
    /// By search: the rating of the result pictured, and the file.
    files: HashMap<String, (usize, PathBuf)>,
    /// Searches already pictured since the app opened, so that only the first result of each is used.
    done: HashSet<(String, usize)>,
}

/// Twice the size it is drawn at, for scaled displays.
const PICTURE: u32 = 112;

fn folder() -> PathBuf { dirs::cache_dir().or_else(dirs::config_dir).unwrap_or_default().join("donmai-library-recent") }

/// `tab` is "dan", "pix", "nh" or "paw", as each has its own list.
fn key(tab: &str, query: &str) -> String { format!("{:x}", md5::compute(format!("{tab}\n{query}"))) }

impl Pictures {
    fn load() -> Self {
        let mut kept = Kept::default();
        for path in std::fs::read_dir(folder()).into_iter().flatten().flatten().map(|e| e.path()) {
            let Some(name) = path.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_suffix(".small.jpg")) else { continue };
            let mut parts = name.split('-');
            let (Some(search), Some(rating)) = (parts.next(), parts.next().and_then(|r| r.parse().ok())) else { continue };
            kept.files.insert(search.to_string(), (rating, path.clone()));
        }
        Pictures(Arc::new(Mutex::new(kept)))
    }

    /// Makes the picture for a search from one of its results, in the background. `rating` is that result's.
    pub fn keep(&self, tab: &str, query: &str, bytes: &Arc<[u8]>, rating: usize) {
        let search = key(tab, &phrase::tidy(query));
        let Ok(mut kept) = self.0.lock() else { return };
        if !kept.done.insert((search.clone(), rating)) { return; }
        drop(kept);
        let (shared, bytes) = (self.0.clone(), bytes.clone());
        std::thread::spawn(move || {
            // Only a convenience: a failure leaves the icon in its place.
            let Ok(img) = image::load_from_memory(&bytes) else { return };
            let small = img.resize_to_fill(PICTURE, PICTURE, image::imageops::FilterType::Triangle).into_rgb8();
            let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
            // A new name each time, so that an older copy held in memory is not shown for it.
            let path = folder().join(format!("{search}-{rating}-{stamp}.small.jpg"));
            if std::fs::create_dir_all(folder()).is_err() || small.save_with_format(&path, image::ImageFormat::Jpeg).is_err() { return; }
            if let Ok(mut kept) = shared.lock() {
                if let Some((_, old)) = kept.files.insert(search, (rating, path)) { let _ = std::fs::remove_file(old); }
            };
        });
    }

    /// The picture's address, unless it shows something above the rating limit.
    fn uri(&self, tab: &str, query: &str, max_rating: usize) -> Option<String> {
        let kept = self.0.lock().ok()?;
        let (rating, path) = kept.files.get(&key(tab, query))?;
        (*rating <= max_rating).then(|| format!("file://{}", path.display()))
    }

    /// Deletes the pictures of searches that are no longer listed.
    fn prune(&self, listed: &HashSet<String>) {
        let Ok(mut kept) = self.0.lock() else { return };
        kept.done.retain(|d| listed.contains(&d.0));
        kept.files.retain(|search, (_, path)| {
            let stays = listed.contains(search);
            if !stays { let _ = std::fs::remove_file(path); }
            stays
        });
    }
}

/// The list under the search box, as cards with a picture. `english` names the words that have a translation.
pub fn list(ui: &mut Ui, tab: &str, searches: &[String], english: &dyn Fn(&str) -> Option<String>, pictures: &Pictures, max_rating: usize) -> Chosen {
    let mut chosen = Chosen::default();
    if searches.is_empty() { return chosen; }
    egui::Frame::none().inner_margin(egui::Margin::symmetric(16.0, 8.0)).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("{}  Recently searched", egui_phosphor::regular::CLOCK_COUNTER_CLOCKWISE)).color(MUTED));
            if ui.small_button("Clear").clicked() { chosen.clear = true; }
        });
        ui.add_space(4.0);
        let texts: Vec<Text> = searches.iter().map(|q| Text::new(ui, q, english)).collect();
        // One height for every card, that of the fullest, so that the rows stay even.
        let height = texts.iter().map(|t| t.height() + 16.0).fold(CARD.y, f32::max);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
            for (q, text) in searches.iter().zip(texts) { card(ui, q, text, height, pictures.uri(tab, q, max_rating), &mut chosen); }
        });
    });
    chosen
}

/// A card's size; it grows taller when a search needs the lines.
const CARD: egui::Vec2 = egui::Vec2::new(248.0, 72.0);
/// The picture's side, and the room its column takes from the left edge.
const FRAME: f32 = 56.0;
const TEXT_LEFT: f32 = 8.0 + FRAME + 12.0;
const CROSS: f32 = 28.0;
/// The most lines for a search's words, and the same for their translation.
const LINES: usize = 3;

/// A card's words, laid out before any card is drawn because they decide the height.
struct Text { top: Option<Arc<egui::Galley>>, words: Arc<egui::Galley> }

impl Text {
    fn new(ui: &Ui, query: &str, english: &dyn Fn(&str) -> Option<String>) -> Self {
        let line = |text: &str, size: f32, color: Color32| {
            let mut job = egui::text::LayoutJob::simple(text.to_string(), FontId::proportional(size), color, CARD.x - TEXT_LEFT - CROSS - 6.0);
            job.wrap.max_rows = LINES;
            ui.fonts(|f| f.layout_job(job))
        };
        let translated = query.split_whitespace().any(|w| english(w).is_some()).then(|| query.split_whitespace()
            .map(|w| english(w).map_or_else(|| w.to_string(), |name| if w.starts_with('-') { format!("-{name}") } else { name }))
            .collect::<Vec<_>>().join(", "));
        Text { top: translated.map(|t| line(&t, 11.0, MUTED)), words: line(query, 14.0, chrome::tint("general")) }
    }

    fn height(&self) -> f32 { self.words.size().y + self.top.as_ref().map_or(0.0, |t| t.size().y + 2.0) }
}

/// One search as a card: its picture, its words (under their translation), and an X that forgets it.
fn card(ui: &mut Ui, query: &str, text: Text, height: f32, picture: Option<String>, chosen: &mut Chosen) {
    use egui_phosphor::regular as icon;
    let (r, _) = ui.allocate_exact_size(vec2(CARD.x, height), Sense::hover());
    let cross = Rect::from_min_size(pos2(r.right() - CROSS - 4.0, r.top() + 4.0), vec2(CROSS, CROSS));
    let run = ui.interact(r, ui.id().with(("recent", query)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(query);
    // Added after the card, so that it takes its own clicks.
    let forget = ui.interact(cross, ui.id().with(("forget", query)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Forget this search");
    if !ui.is_rect_visible(r) { return; }
    let over = run.hovered() || forget.hovered();
    ui.painter().rect_filled(r, 14.0, Color32::from_black_alpha(165));
    if over {
        ui.painter().rect_filled(r, 14.0, ACCENT.gamma_multiply(0.18));
        ui.painter().rect_stroke(r, 14.0, egui::Stroke::new(1.0_f32, ACCENT.gamma_multiply(0.8)));
    }

    let frame = Rect::from_min_size(pos2(r.left() + 8.0, r.center().y - FRAME / 2.0), vec2(FRAME, FRAME));
    ui.painter().rect_filled(frame, 10.0, PANEL);
    // What stands in until there is a picture says what kind of search it is.
    let glyph = if query.starts_with("similar:") { icon::SPARKLE } else if query.starts_with("artist:") { icon::USER } else { icon::MAGNIFYING_GLASS };
    ui.painter().text(frame.center(), Align2::CENTER_CENTER, glyph, FontId::proportional(22.0), MUTED);
    if let Some(uri) = picture { egui::Image::from_uri(uri).show_loading_spinner(false).rounding(10.0).paint_at(ui, frame); }

    let left = r.left() + TEXT_LEFT;
    let mut y = r.center().y - text.height() / 2.0;
    if let Some(t) = text.top {
        let h = t.size().y;
        ui.painter().galley(pos2(left, y), t, MUTED);
        y += h + 2.0;
    }
    ui.painter().galley(pos2(left, y), text.words, Color32::WHITE);

    if forget.hovered() { ui.painter().circle_filled(cross.center(), 11.0, ACCENT); }
    let ink = if forget.hovered() { Color32::WHITE } else { MUTED };
    ui.painter().text(cross.center(), Align2::CENTER_CENTER, icon::X, FontId::proportional(12.0), ink);
    if forget.clicked() { chosen.forget = Some(query.to_string()); } else if run.clicked() { chosen.run = Some(query.to_string()); }
}

/// A centred panel for "nothing found": an icon, what happened, what to try, and buttons for it.
/// The first button is the main one. Returns the button that was clicked.
pub fn nothing(ui: &mut Ui, glyph: &str, title: &str, detail: &str, buttons: &[&str]) -> Option<usize> {
    let mut clicked = None;
    ui.add_space((ui.clip_rect().height() * 0.18).max(32.0));
    ui.vertical_centered(|ui| {
        egui::Frame::none().fill(Color32::from_black_alpha(150)).rounding(18.0).inner_margin(28.0).show(ui, |ui| {
            ui.set_width((ui.available_width() - 40.0).clamp(120.0, 420.0));
            ui.vertical_centered(|ui| {
                ui.spacing_mut().item_spacing.y = 10.0;
                let (r, _) = ui.allocate_exact_size(vec2(84.0, 84.0), Sense::hover());
                ui.painter().circle_filled(r.center(), 42.0, ACCENT.gamma_multiply(0.18));
                ui.painter().text(r.center(), Align2::CENTER_CENTER, glyph, FontId::proportional(42.0), ACCENT);
                ui.add(egui::Label::new(RichText::new(title).size(22.0).strong()).wrap());
                ui.add(egui::Label::new(RichText::new(detail).color(MUTED)).wrap());
                ui.add_space(4.0);
                for (n, label) in buttons.iter().enumerate() {
                    let mut button = egui::Button::new(RichText::new(*label).color(Color32::WHITE)).min_size(vec2(200.0, 34.0)).rounding(17.0);
                    if n == 0 { button = button.fill(ACCENT.gamma_multiply(0.7)); }
                    if ui.add(button).clicked() { clicked = Some(n); }
                }
            });
        });
    });
    clicked
}
