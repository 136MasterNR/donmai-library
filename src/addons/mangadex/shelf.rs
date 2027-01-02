//! The chapter panel beside a saved title in the library viewer, with resume.
use crate::{*, library::Item};
use egui::{pos2, vec2};
use std::collections::HashSet;
use serde_json::{json, Value};
use super::{api::{self, Title}, chapters::{self, Chapter, Slot}, panel::{self, Act, Panel}, store};

type Online = Result<(Title, Vec<Chapter>), String>;

pub struct Shelf {
    item: u64,
    manga: String,
    /// Saved chapters with the library page each starts at.
    saved: Vec<(Chapter, usize)>,
    slots: Vec<Slot>,
    title: Option<Title>,
    online: Option<mpsc::Receiver<Online>>,
    lang: String,
    progress: Value,
    panel: Panel,
    resumed: bool,
}

fn saved_chapters(lib: &std::path::Path, manga: &str) -> Vec<(Chapter, usize)> {
    let mut start = 1;
    store::chapters(lib, manga).iter().map(|c| {
        let text = |k: &str| c[k].as_str().map(String::from);
        let pages = c["pages"].as_array().map_or(0, Vec::len);
        let chapter = Chapter { id: text("id").unwrap_or_default(), number: text("number"), volume: text("volume"), title: text("title").unwrap_or_default(),
            lang: text("lang").unwrap_or_default(), group: text("group").unwrap_or_default(), pages: pages as u32, published: text("published").unwrap_or_default() };
        let at = start;
        start += pages;
        (chapter, at)
    }).collect()
}

/// Asks the site for the title and its chapters: when it is opened, and by "Check for new chapters".
fn check(ctx: &egui::Context, manga: &str) -> mpsc::Receiver<Online> {
    let (tx, rx) = mpsc::channel();
    let (manga, ctx) = (manga.to_string(), ctx.clone());
    std::thread::spawn(move || { let _ = tx.send(api::title(&manga).and_then(|t| Ok((t, api::feed(&manga)?)))); ctx.request_repaint(); });
    rx
}

impl Shelf {
    /// Whether this is the first chapter readable in its language, whose page 0 is the cover.
    fn first(&self, chapter: &Chapter) -> bool {
        self.slots.iter().find(|s| s.variants.iter().any(|c| c.lang == chapter.lang)).is_some_and(|s| s.has(&chapter.id))
    }

    /// The library page of a chapter's page as reading progress counts it: the first chapter counts the cover.
    fn library_page(&self, chapter: &str, page: usize) -> Option<usize> {
        let (c, start) = self.saved.iter().find(|s| s.0.id == chapter)?;
        let first = self.first(c);
        Some(if first && page == 0 { 0 } else { start + page - usize::from(first) })
    }

    fn at(&self, page: usize) -> Option<(&Chapter, usize)> {
        let (c, start) = self.saved.iter().rev().find(|s| page >= s.1).or_else(|| self.saved.first())?;
        Some((c, if page == 0 { 0 } else { page - start + usize::from(self.first(c)) }))
    }
}

impl App {
    /// Draws the panel for a title saved from MangaDex. Returns the room it takes, a page to turn to, and whether
    /// the viewer must close because the work's pages changed.
    pub fn mangadex_shelf(&mut self, ctx: &egui::Context, item: &Item, page: usize) -> (f32, Option<usize>, bool) {
        if !self.addons.is_on("mangadex") || item.meta["origin"]["site"] != "mangadex" { return (0.0, None, false); }
        let Some(manga) = item.meta["origin"]["id"].as_str() else { return (0.0, None, false) };
        let mut s = match self.mangadex.shelf.take().filter(|s| s.item == item.id) {
            Some(s) => s,
            None => {
                let saved = saved_chapters(&self.lib, manga);
                let progress = store::progress(&self.lib, manga);
                let lang = progress["lang"].as_str().unwrap_or("en").to_string();
                let slots = chapters::slots(saved.iter().map(|s| s.0.clone()).collect());
                let lang = chapters::language(&slots, &lang, "");
                let online = (!api::site().is_empty()).then(|| check(ctx, manga));
                Shelf { item: item.id, manga: manga.into(), saved, slots, title: None, online, lang, progress, panel: Default::default(), resumed: false }
            }
        };
        if let Some(answer) = s.online.as_ref().and_then(|r| r.try_recv().ok()) {
            s.online = None;
            match answer {
                Ok((title, feed)) => { s.title = Some(title); s.slots = chapters::slots(feed); s.lang = chapters::language(&s.slots, &s.lang, ""); }
                Err(e) => self.status = format!("MangaDex: could not check {} for chapters: {e}", item.title()),
            }
        }
        let mut jump = None;
        if !s.resumed {
            s.resumed = true;
            jump = s.progress["chapter"].as_str().and_then(|c| s.library_page(c, s.progress["page"].as_u64().unwrap_or(0) as usize));
        }
        if !ctx.wants_keyboard_input() {
            let (c, g) = ctx.input(|i| (i.key_pressed(egui::Key::C) && i.modifiers.is_none(), i.key_pressed(egui::Key::G) && i.modifiers.is_none()));
            // Both sidebars open and close together.
            if c { self.unbare(); self.side_open = !self.side_open; }
            if g { self.unbare(); self.side_open = true; }
        }
        let open = s.at(page).map(|(c, _)| c.id.clone()).unwrap_or_default();
        let width = ctx.animate_bool_with_time(egui::Id::new("side"), self.side_open, 0.22) * panel::WIDTH;
        let all = ctx.screen_rect();
        let mut acts = vec![];
        let mut recheck = false;
        if self.side_open || width > 0.0 {
            egui::Area::new(egui::Id::new("mangadex_shelf")).order(egui::Order::Foreground).fixed_pos(all.min).show(ctx, |ui| {
                let area = Rect::from_min_size(pos2(all.left() + width - panel::WIDTH, all.top()), vec2(panel::WIDTH, all.height()));
                ui.allocate_rect(area, Sense::click_and_drag());
                ui.painter().rect_filled(area, 0.0, Color32::from_rgba_unmultiplied(12, 12, 18, 235));
                let mut side = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(area.min + vec2(10.0, 10.0), pos2(area.right() - 10.0, area.bottom() - 10.0))));
                side.set_clip_rect(area);
                recheck = s.online.is_none() && side.button(format!("{}  Check for new chapters", egui_phosphor::regular::ARROW_CLOCKWISE)).clicked();
                if s.online.is_some() { side.spinner(); }
                let saved: HashSet<String> = s.saved.iter().map(|x| x.0.id.clone()).collect();
                let done: HashSet<String> = s.progress["done"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect();
                let group = s.progress["group"].as_str().unwrap_or("");
                let data = panel::Data { slots: &s.slots, lang: &s.lang, open: &open, group, saved: &saved, done: &done, seen: s.progress["count"].as_u64().unwrap_or(0) as usize };
                acts = s.panel.show(&mut side, &mut self.visible, &mut self.mangadex.pictures, &self.mangadex.queue, &data);
            });
        }
        egui::Area::new(egui::Id::new("mangadex_shelf_handle")).order(egui::Order::Foreground).fixed_pos(all.min).show(ctx, |ui| {
            ui.set_clip_rect(all);
            self.left_side_handle(ui, all, all.left() + width);
        });
        if recheck { s.online = Some(check(ctx, &s.manga)); }
        let mut keep = false;
        for act in acts {
            match act {
                Act::Open(id) => match s.library_page(&id, 0) {
                    Some(p) => jump = Some(p),
                    None => self.status = "That chapter is not saved. Use its download button.".into(),
                },
                Act::Save(id) => {
                    let chapter = s.slots.iter().flat_map(|x| &x.variants).find(|c| c.id == id).cloned();
                    if let (Some(t), Some(c)) = (&s.title, chapter) { self.mangadex_save(ctx, t, &c); }
                }
                Act::Read(id, read) => {
                    let mut done: Vec<String> = s.progress["done"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).filter(|d| *d != id).collect();
                    if read { done.push(id); }
                    s.progress["done"] = json!(done);
                    keep = true;
                }
                Act::Remove(id) => match store::remove(&self.lib, &s.manga, &id) {
                    Ok(()) => { self.reload(); return (width, None, true); }
                    Err(e) => self.status = format!("Could not remove the chapter: {e}"),
                },
                Act::Language(lang) => s.lang = lang,
            }
        }
        // Where reading is, shared with the online viewer.
        if jump.is_none() {
            if let Some((c, local)) = s.at(page) {
                if s.progress["chapter"] != c.id.as_str() || s.progress["page"] != local as u64 {
                    let (id, number, group, lang, last) = (c.id.clone(), c.number.clone(), c.group.clone(), c.lang.clone(), local + 1 >= c.pages as usize + usize::from(s.first(c)));
                    (s.progress["chapter"], s.progress["number"], s.progress["group"], s.progress["lang"], s.progress["page"]) = (json!(id), json!(number), json!(group), json!(lang), json!(local));
                    if last {
                        let mut done = s.progress["done"].as_array().cloned().unwrap_or_default();
                        if !done.iter().any(|d| *d == id.as_str()) { done.push(json!(id)); }
                        s.progress["done"] = done.into();
                    }
                    keep = true;
                }
            }
        }
        if keep { if let Err(e) = store::keep_progress(&self.lib, &s.manga, &s.progress) { self.status = format!("Reading progress not kept: {e}"); } }
        self.mangadex.shelf = Some(s);
        // A save without the tag model has gone to Settings, which the viewer would cover.
        (width, jump, self.settings)
    }
}
