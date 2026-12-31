//! Tag picker, favourite tags and saved-search folders.
use crate::library::*;
use super::*;
use super::view::Folder;
use serde_json::{json, Value};
use std::path::Path;

/// Kept in <library>/prefs.json so a database rebuild never loses it.
#[derive(Default)]
pub struct Prefs { pub folders: Vec<String>, pub tags: Vec<String>, pub tints: std::collections::BTreeMap<String, [u8; 3]>, raw: Value, ok: bool }

impl Prefs {
    pub fn load(lib: &Path) -> Res<Self> {
        let raw: Value = match std::fs::read(lib.join("prefs.json")) {
            Ok(b) => serde_json::from_slice(&b)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => json!({}),
            Err(e) => return Err(e.into()),
        };
        let list = |k: &str| raw[k].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect();
        Ok(Prefs { folders: list("folders"), tags: list("favorite_tags"), tints: serde_json::from_value(raw["tints"].clone()).unwrap_or_default(), raw, ok: true })
    }
    fn save(&self, lib: &Path) -> Res<()> {
        if !self.ok { return Err("prefs.json could not be read, so it was not overwritten".into()); }
        let mut v = self.raw.clone();
        v["folders"] = json!(self.folders);
        v["favorite_tags"] = json!(self.tags);
        v["tints"] = json!(self.tints);
        std::fs::write(lib.join("prefs.tmp"), serde_json::to_vec_pretty(&v)?)?;
        std::fs::rename(lib.join("prefs.tmp"), lib.join("prefs.json"))?;
        Ok(())
    }
}

/// The search term behind the built-in Favourites folder.
pub const FAVS: &str = "is:favorite";

/// A word that is a tag matches that tag exactly; any other word is looked for in all the metadata.
pub fn matches(i: &Item, terms: &[String], known: &std::collections::HashMap<String, &'static str>) -> bool {
    let hit = |t: &str| if t == FAVS { i.fav() } else { i.has(t) || (!known.contains_key(t) && !t.starts_with("folder:")
        && (mentions(&i.meta, t) || mentions(&i.meta, &t.replace('_', " ")))) };
    terms.iter().all(|t| match t.strip_prefix('-') {
        Some(x) if !x.is_empty() => !hit(x),
        _ => t == "-" || hit(t),
    })
}

fn mentions(v: &Value, t: &str) -> bool {
    match v {
        Value::String(s) => s.to_lowercase().contains(t),
        Value::Number(n) => n.to_string().contains(t),
        Value::Array(a) => a.iter().any(|v| mentions(v, t)),
        // Hashes and file names would only give false matches.
        Value::Object(o) => o.iter().any(|(k, v)| k != "md5" && k != "file" && mentions(v, t)),
        _ => false,
    }
}

pub fn pretty(q: &str) -> String {
    q.split_whitespace().map(|t| if t == FAVS { "Favourites" } else { t.strip_prefix("folder:").unwrap_or(t) }).map(|t| match t.strip_prefix('-') {
        Some(x) => format!("not {}", x.replace('_', " ")),
        None => t.replace('_', " "),
    }).collect::<Vec<_>>().join(", ")
}

impl App {
    pub fn persist(&mut self) {
        if let Err(e) = self.prefs.save(&self.lib) { self.status = e.to_string(); }
        self.refolder();
    }

    /// Saved folders first, then temporary ones made from artist and character tags (never written to disk).
    pub fn refolder(&mut self) {
        let mut newest: Vec<usize> = (0..self.items.len()).collect();
        newest.sort_by(|&a, &b| self.items[b].s("saved_at").cmp(self.items[a].s("saved_at")));
        let build = |q: &str, auto: bool| {
            let terms: Vec<String> = q.split_whitespace().map(String::from).collect();
            let hits: Vec<usize> = newest.iter().copied().filter(|&n| matches(&self.items[n], &terms, &self.known)).collect();
            let tint = self.prefs.tints.get(q).map(|&c| style::soften(c));
            Folder { query: q.to_string(), count: hits.len(), covers: hits.into_iter().take(3).collect(), auto, artist: false, tint }
        };
        // Favourites always comes first, in pink.
        let favourites = Folder { tint: Some(style::soften(chrome::tint("favorite").to_array()[..3].try_into().unwrap())), ..build(FAVS, false) };
        let mut out = vec![favourites];
        out.extend(self.prefs.folders.iter().filter(|q| !self.is_hidden(q)).map(|q| build(q, false)));
        // An artist or character gets a folder once there are enough images of them.
        for (cat, least, artist) in [("artist", 16, true), ("character", 5, false)] {
            let mut tagged = std::collections::HashMap::<&str, Vec<usize>>::new();
            for &n in &newest { for t in self.items[n].tags(cat) { tagged.entry(t).or_default().push(n); } }
            // "banned_artist" is a site marker, not somebody's name.
            let mut tagged: Vec<_> = tagged.into_iter().filter(|(t, v)| v.len() >= least && *t != "banned_artist" && !self.prefs.folders.iter().any(|q| q == t)).collect();
            tagged.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then(a.0.cmp(b.0)));
            out.extend(tagged.into_iter().map(|(t, v)| Folder { query: t.to_string(), count: v.len(), covers: v.into_iter().take(3).collect(), auto: true, artist, tint: Some(style::auto_tint(t)) }));
        }
        self.folders = out;
    }

    fn add_term(&mut self, t: String) {
        // Replace a half-typed word with the picked tag.
        if self.unfinished() {
            let keep = self.search.trim_end().rfind(char::is_whitespace).map_or(0, |n| n + 1);
            self.search.truncate(keep);
        }
        let base = t.trim_start_matches('-').to_string();
        let mut v: Vec<&str> = self.search.split_whitespace().filter(|x| x.trim_start_matches('-') != base).collect();
        v.push(&t);
        self.search = v.iter().map(|t| format!("{t} ")).collect();
        self.filter();
    }

    /// Up to five tags that complete the word being typed.
    fn suggestions(&self) -> Vec<(&'static str, String)> {
        if !self.unfinished() { return vec![]; }
        let needle = self.search.split_whitespace().last().unwrap_or("").trim_start_matches('-').to_lowercase();
        if needle.is_empty() { return vec![]; }
        let mut found: Vec<(&'static str, String, usize)> = CATS[..4].iter()
            .flat_map(|c| self.top_tags(c, usize::MAX).into_iter().map(move |(t, n)| (*c, t, n)))
            .filter(|(_, t, _)| t.contains(&needle)).collect();
        // Tags that start with what was typed come first, then the most common.
        found.sort_by_key(|(_, t, n)| (!t.starts_with(&needle), std::cmp::Reverse(*n)));
        found.into_iter().take(5).map(|(c, t, _)| (c, t)).collect()
    }

    pub fn search_bar(&mut self, ui: &mut Ui) {
        use egui_phosphor::regular as icon;
        let id = egui::Id::new("search_box");
        let hints = self.suggestions();
        let mut picked = None;
        // Tab takes the first suggestion.
        if ui.memory(|m| m.has_focus(id)) && ui.input(|x| x.key_pressed(egui::Key::Tab)) { picked = hints.first().map(|h| h.1.clone()); }
        // Words still to be excluded keep their minus sign.
        let minus = self.search.split_whitespace().last().is_some_and(|w| w.starts_with('-'));
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            let width = ui.available_width() - 8.0;
            egui::Frame::none()
                .fill(Color32::from_rgba_unmultiplied(10, 10, 14, 225))
                .stroke(egui::Stroke::new(1.0_f32, Color32::from_white_alpha(22)))
                .rounding(14.0)
                .inner_margin(egui::Margin::symmetric(16.0, 8.0))
                .show(ui, |ui| ui.allocate_ui_with_layout(vec2(width - 32.0, 36.0), egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.set_min_width(width - 32.0);
                    // One height for every item, so they all share the same centre line.
                    ui.spacing_mut().interact_size.y = 36.0;
                    // Actions are attached to the end of the bar.
                    let flat = |glyph: &str| egui::Button::new(RichText::new(glyph).size(19.0)).frame(false).min_size(vec2(36.0, 36.0));
                    if ui.add(flat(icon::TRASH)).on_hover_text("Clear search").clicked() { self.search.clear(); self.filter(); }
                    // Inside a folder, the saved search includes the folder.
                    let mut words: Vec<&str> = self.folder.iter().flat_map(|f| f.split_whitespace()).collect();
                    words.extend(self.search.split_whitespace());
                    let query = words.join(" ");
                    let can_save = !self.search.trim().is_empty() && !self.prefs.folders.contains(&query);
                    if ui.add_enabled(can_save, flat(icon::FOLDER_PLUS)).on_hover_text("Save search term as folder").clicked() {
                        self.prefs.folders.push(query);
                        self.persist();
                    }
                    ui.separator();
                    ui.scope(|ui| {
                        ui.visuals_mut().widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
                        egui::ComboBox::from_id_salt("sort")
                            .selected_text(format!("{}  {}", icon::SORT_DESCENDING, SORTS[self.sort]))
                            .show_ui(ui, |ui| for (n, s) in SORTS.iter().enumerate() {
                                if ui.selectable_value(&mut self.sort, n, *s).clicked() { self.filter(); }
                            });
                    });
                    ui.separator();
                    ui.scope(|ui| {
                        ui.visuals_mut().widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
                        let mut picked_rating = self.max_rating;
                        egui::ComboBox::from_id_salt("rating")
                            .selected_text(format!("{}  {}", icon::EYE, RATINGS[picked_rating]))
                            .show_ui(ui, |ui| for (n, s) in RATINGS.iter().enumerate() {
                                ui.selectable_value(&mut picked_rating, n, format!("Up to {s}"));
                            })
                            .response.on_hover_text("Highest rating to show");
                        if picked_rating != self.max_rating { self.set_rating(picked_rating); }
                    });
                    ui.separator();
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.label(RichText::new(icon::MAGNIFYING_GLASS).size(22.0));
                    if let Some(f) = self.folder.clone() {
                        if chrome::chip(ui, &format!("{}  {}  ✖", icon::FOLDER_OPEN, pretty(&f)), ACCENT, true)
                            .on_hover_text("Leave folder").clicked() { self.folder = None; self.filter(); }
                    }
                    // With suggestions, the input is only as wide as its text, so they sit beside it.
                    let typed = ui.fonts(|f| f.layout_no_wrap(self.search.clone(), FontId::proportional(18.0), Color32::WHITE).size().x);
                    let room = if hints.is_empty() { ui.available_width() } else { (typed + 14.0).min(ui.available_width() * 0.6) };
                    let known = &self.known;
                    // Words that are tags take their category colour; excluded ones are struck through.
                    let mut layouter = |ui: &Ui, text: &str, _wrap: f32| {
                        let mut job = egui::text::LayoutJob::default();
                        for part in text.split_inclusive(char::is_whitespace) {
                            let word = part.trim_end();
                            let mut f = egui::TextFormat { font_id: FontId::proportional(18.0), color: ui.visuals().text_color(), ..Default::default() };
                            if let Some(cat) = known.get(&word.trim_start_matches('-').to_lowercase()) {
                                f.color = chrome::tint(cat);
                                f.background = f.color.gamma_multiply(0.12);
                                if word.starts_with('-') { f.strikethrough = egui::Stroke::new(1.0_f32, f.color.gamma_multiply(0.6)); }
                            }
                            job.append(word, 0.0, f);
                            job.append(&part[word.len()..], 0.0, egui::TextFormat { font_id: FontId::proportional(18.0), ..Default::default() });
                        }
                        // An empty box still needs a full-height line, or the cursor sits low.
                        if text.is_empty() {
                            job.append("", 0.0, egui::TextFormat { font_id: FontId::proportional(18.0), ..Default::default() });
                        }
                        job.first_row_min_height = ui.fonts(|fonts| fonts.row_height(&FontId::proportional(18.0)));
                        ui.fonts(|fonts| fonts.layout_job(job))
                    };
                    let hint = if self.folder.is_some() { "Search in this folder" } else { "Search tags, titles, anything" };
                    let r = ui.add(egui::TextEdit::singleline(&mut self.search).id(id).lock_focus(true).frame(false)
                        .font(FontId::proportional(18.0)).hint_text(hint).desired_width(room).min_size(vec2(room, 36.0))
                        .vertical_align(egui::Align::Center).layouter(&mut layouter));
                    let enter = r.lost_focus() && ui.input(|x| x.key_pressed(egui::Key::Enter));
                    if enter && !self.search.is_empty() && !self.search.ends_with(' ') { self.search.push(' '); }
                    self.typing = r.has_focus();
                    if r.changed() || enter { self.filter(); }
                    // Quiet coloured words, laid straight into the row; the one Tab takes is tinted.
                    ui.add_space(6.0);
                    ui.spacing_mut().item_spacing.x = 4.0;
                    for (k, (c, t)) in hints.iter().enumerate() {
                        // Leave out what does not fit rather than overlap the buttons.
                        if k > 0 && ui.available_width() < 170.0 { break; }
                        let color = chrome::tint(c);
                        let fill = if k == 0 { color.gamma_multiply(0.14) } else { Color32::TRANSPARENT };
                        let word = egui::Button::new(RichText::new(pretty(t)).size(16.0).color(color.gamma_multiply(0.85)))
                            .fill(fill).stroke(egui::Stroke::NONE).rounding(8.0).min_size(vec2(0.0, 30.0)).wrap_mode(egui::TextWrapMode::Extend);
                        if ui.add(word).clicked() { picked = Some(t.clone()); }
                        if k == 0 { ui.label(RichText::new("Tab").size(11.0).color(MUTED)); ui.add_space(8.0); }
                    }
                    });
                }));
        });
        ui.add_space(6.0);
        if let Some(t) = picked {
            self.add_term(if minus { format!("-{t}") } else { t });
            // Keep typing: focus the box again with the cursor at the end.
            ui.memory_mut(|m| m.request_focus(id));
            if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), id) {
                let end = egui::text::CCursor::new(self.search.chars().count());
                state.cursor.set_char_range(Some(egui::text::CCursorRange::one(end)));
                state.store(ui.ctx(), id);
            }
        }
    }

    pub fn pin(&mut self, t: &str) {
        match self.prefs.tags.iter().position(|x| x == t) {
            Some(n) => { self.prefs.tags.remove(n); }
            None => self.prefs.tags.push(t.to_string()),
        }
        self.persist();
    }

}

trait MenuOrClick { fn context_menu_or_click(self, menu: impl FnOnce(&mut Ui)) -> bool; }
impl MenuOrClick for egui::Response {
    fn context_menu_or_click(self, menu: impl FnOnce(&mut Ui)) -> bool {
        let clicked = self.clicked();
        self.context_menu(menu);
        clicked
    }
}
