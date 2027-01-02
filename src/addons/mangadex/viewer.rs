//! Reading online: the shared viewer with the chapter panel on the left and the title's details on the right.
use crate::{*, menu::Source};
use egui::{Key, pos2, vec2};
use std::{collections::{HashMap, HashSet}, sync::Arc};
use serde_json::{json, Value};
use super::{api::{self, Title}, chapters::{self, Chapter, Slot}, panel::{self, Act, Panel}, store, tab};

struct Page {
    rx: mpsc::Receiver<Result<(egui::ColorImage, Arc<[u8]>), String>>,
    ready: Option<(egui::TextureHandle, Arc<[u8]>)>,
    error: Option<String>,
}

type Addresses = Result<Vec<String>, String>;

pub struct Viewing {
    pub title: Title,
    /// The cover as the tile has it, shown while the full one loads.
    cover: Option<(String, Arc<[u8]>)>,
    slots: Vec<Slot>,
    feed: Option<mpsc::Receiver<Result<Vec<Chapter>, String>>>,
    feed_error: Option<String>,
    lang: String,
    chapter: String,
    urls: Vec<String>,
    asking: Option<mpsc::Receiver<Addresses>>,
    error: Option<String>,
    page: usize,
    shown: usize,
    /// Going back a chapter opens it on its last page.
    to_last: bool,
    /// Past the last page.
    end: bool,
    pages: HashMap<usize, Page>,
    thumbs: reader::Thumbs,
    panel: Panel,
    pub saved: HashSet<String>,
    progress: Value,
    /// Chapter count when this title was last open.
    seen: usize,
}

fn decode(data: Vec<u8>, limit: u32) -> Result<(egui::ColorImage, Arc<[u8]>), String> {
    let mut img = image::load_from_memory(&data).map_err(|e| format!("The page is not a picture: {e}"))?;
    if img.width() > limit || img.height() > limit { img = img.resize(limit, limit, image::imageops::FilterType::Triangle); }
    let rgba = img.into_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Ok((egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()), data.into()))
}

impl Viewing {
    pub fn new(ctx: &egui::Context, lib: &std::path::Path, title: Title, cover: Option<(String, Arc<[u8]>)>) -> Self {
        let (tx, rx) = mpsc::channel();
        let (id, ctx) = (title.id.clone(), ctx.clone());
        std::thread::spawn(move || { let _ = tx.send(api::feed(&id)); ctx.request_repaint(); });
        let progress = store::progress(lib, &title.id);
        let saved = store::chapters(lib, &title.id).iter().filter_map(|c| c["id"].as_str().map(String::from)).collect();
        let seen = progress["count"].as_u64().unwrap_or(0) as usize;
        Viewing { title, cover, slots: vec![], feed: Some(rx), feed_error: None, lang: String::new(), chapter: String::new(), urls: vec![], asking: None, error: None,
            page: 0, shown: 0, to_last: false, end: false, pages: Default::default(), thumbs: Default::default(), panel: Default::default(), saved, progress, seen }
    }

    fn done(&self) -> HashSet<String> { self.progress["done"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect() }
    fn group(&self) -> String { self.progress["group"].as_str().unwrap_or("").to_string() }
    fn slot(&self) -> Option<usize> { self.slots.iter().position(|s| s.has(&self.chapter)) }
    fn current(&self) -> Option<&Chapter> { self.slot().and_then(|k| self.slots[k].variants.iter().find(|c| c.id == self.chapter)) }

    fn pick(&self, k: usize) -> Option<String> {
        self.slots[k].pick(&self.lang, &self.group(), &|id| self.saved.contains(id)).map(|c| c.id.clone())
    }

    fn open(&mut self, ctx: &egui::Context, chapter: String, page: usize) {
        (self.chapter, self.page, self.shown, self.end, self.error) = (chapter, page, page, false, None);
        self.urls.clear();
        self.pages.clear();
        self.thumbs = Default::default();
        self.ask(ctx);
    }

    /// Asks for the page addresses of the open chapter.
    fn ask(&mut self, ctx: &egui::Context) {
        let (tx, rx) = mpsc::channel();
        let (chapter, ctx) = (self.chapter.clone(), ctx.clone());
        // The cover is page 0 of the first chapter.
        let first = self.slots.iter().position(|s| s.variants.iter().any(|c| c.lang == self.lang)) == self.slot();
        let cover = (first && !self.title.cover.is_empty()).then(|| api::cover_url(&self.title.id, &self.title.cover, None).ok()).flatten();
        std::thread::spawn(move || {
            let _ = tx.send(api::pages(&chapter).map(|(full, _)| cover.into_iter().chain(full).collect()));
            ctx.request_repaint();
        });
        self.asking = Some(rx);
    }

    fn poll(&mut self, ctx: &egui::Context) {
        if let Some(answer) = self.feed.as_ref().and_then(|r| r.try_recv().ok()) {
            self.feed = None;
            match answer {
                Ok(all) => {
                    self.slots = chapters::slots(all);
                    let wanted = self.progress["lang"].as_str().unwrap_or("en").to_string();
                    self.lang = chapters::language(&self.slots, &wanted, &self.title.language);
                    // Where reading stopped: the chapter, else its number, else the first. A finished one goes on.
                    let last = self.progress["chapter"].as_str().unwrap_or("").to_string();
                    let number = self.progress["number"].as_str();
                    let mut k = self.slots.iter().position(|s| s.has(&last)).or_else(|| number.and_then(|n| self.slots.iter().position(|s| s.number.as_deref() == Some(n))));
                    let mut page = self.progress["page"].as_u64().unwrap_or(0) as usize;
                    if self.done().contains(&last) {
                        if let Some(next) = k.and_then(|k| chapters::step(&self.slots, k, &self.lang, true)) { (k, page) = (Some(next), 0); }
                    }
                    let k = k.filter(|&k| self.pick(k).is_some()).or_else(|| self.slots.iter().position(|s| s.variants.iter().any(|c| c.lang == self.lang)));
                    if let Some(id) = k.and_then(|k| self.pick(k)) { self.open(ctx, id, page); }
                }
                Err(e) => self.feed_error = Some(e),
            }
        }
        if let Some(answer) = self.asking.as_ref().and_then(|r| r.try_recv().ok()) {
            self.asking = None;
            match answer {
                Ok(urls) => {
                    self.urls = urls;
                    let last = self.urls.len().saturating_sub(1);
                    if std::mem::take(&mut self.to_last) { self.page = last; }
                    self.page = self.page.min(last);
                }
                Err(e) => self.error = Some(e),
            }
        }
    }

    /// Takes in the pages that have arrived, and asks for the open one and two ahead.
    fn fetch(&mut self, ctx: &egui::Context) {
        let (open, shown) = (self.page, self.shown);
        self.pages.retain(|&n, _| n == shown || n.abs_diff(open) <= 2);
        for n in open..open + 3 {
            let Some(url) = self.urls.get(n) else { continue };
            self.pages.entry(n).or_insert_with(|| {
                let (tx, rx) = mpsc::channel();
                let (url, ctx, limit) = (url.clone(), ctx.clone(), ctx.input(|x| x.max_texture_side) as u32);
                std::thread::spawn(move || { let _ = tx.send(api::file(&url).and_then(|b| decode(b, limit))); ctx.request_repaint(); });
                Page { rx, ready: None, error: None }
            });
        }
        for (n, page) in &mut self.pages {
            match page.rx.try_recv() {
                Ok(Ok((img, bytes))) => page.ready = Some((ctx.load_texture(format!("mangadex-{n}"), img, egui::TextureOptions::LINEAR), bytes)),
                Ok(Err(e)) => page.error = Some(e),
                Err(_) => {}
            }
        }
        if self.pages.get(&open).is_some_and(|p| p.ready.is_some()) { self.shown = open; }
    }

    fn ready(&self, n: usize) -> Option<&(egui::TextureHandle, Arc<[u8]>)> { self.pages.get(&n)?.ready.as_ref() }

    /// Keeps where reading is.
    fn remember(&mut self, lib: &std::path::Path) -> Result<(), String> {
        let Some(c) = self.current().cloned() else { return Ok(()) };
        if self.urls.is_empty() { return Ok(()); }
        let mut done = self.done();
        if self.end || self.page + 1 == self.urls.len() { done.insert(c.id.clone()); }
        let mut done: Vec<String> = done.into_iter().collect();
        done.sort();
        let next = json!({ "lang": self.lang, "chapter": c.id, "number": c.number, "group": c.group, "page": self.page, "done": done, "count": self.slots.len() });
        if next == self.progress { return Ok(()); }
        self.progress = next;
        store::keep_progress(lib, &self.title.id, &self.progress).map_err(|e| format!("Reading progress not kept: {e}"))
    }
}

impl App {
    pub fn mangadex_close(&mut self) { self.mangadex.view = None; }

    pub fn mangadex_save(&mut self, ctx: &egui::Context, title: &Title, chapter: &Chapter) {
        if !tagger::ready() {
            (self.settings, self.browser.on, self.mangadex.on) = (true, false, false);
            self.settings_section = crate::settings::Section::Addon("mangadex");
            self.flash_tagger = Some(ctx.input(|i| i.time));
            self.mangadex_close();
            ctx.request_repaint();
            return;
        }
        self.mangadex.queue.add(ctx, title, chapter, &self.inbox, &self.lib);
        self.status = format!("MangaDex: {} of {} is queued", chapter.number.as_ref().map_or_else(|| "the oneshot".into(), |n| format!("chapter {n}")), title.name);
    }

    pub fn mangadex_overlay(&mut self, ctx: &egui::Context) {
        use egui_phosphor::regular as icon;
        let Some(mut v) = self.mangadex.view.take() else { return };
        v.poll(ctx);
        v.fetch(ctx);
        let typing = ctx.wants_keyboard_input();
        let esc = ctx.input(|x| x.key_pressed(Key::Escape));
        let changed = self.zoom > 1.0 || self.pan != egui::Vec2::ZERO || self.flip;
        if esc && changed { if self.zoom > 1.0 { self.unbare(); } (self.zoom, self.pan, self.flip) = (1.0, Default::default(), false); }
        let (mut close, mut search, mut save, mut acts) = (esc && !changed, None, None, vec![]);
        if !ctx.wants_keyboard_input() {
            let (c, g) = ctx.input(|i| (i.key_pressed(egui::Key::C) && i.modifiers.is_none(), i.key_pressed(egui::Key::G) && i.modifiers.is_none()));
            // Both sidebars open and close together.
            if c { self.unbare(); self.side_open = !self.side_open; }
            if g { self.unbare(); self.side_open = true; }
        }
        let now = ctx.input(|x| x.time);
        let t = ((now - *self.opened.get_or_insert(now)) / 0.28).clamp(0.0, 1.0) as f32;
        let t = 1.0 - (1.0 - t).powi(3);
        if t < 1.0 { ctx.request_repaint(); }
        let all = ctx.screen_rect();
        let slide = ctx.animate_bool_with_time(egui::Id::new("side"), self.side_open, 0.22) * 340.0;
        let left = slide / 340.0 * panel::WIDTH;
        let edge = all.right() - slide;
        let stage = Rect::from_min_max(pos2(all.left() + left, all.top()), pos2(edge, all.bottom()));
        let count = v.urls.len().max(1);
        // `count` is the end card.
        let at_page = if v.end { count } else { v.page };
        let mut turn = reader::page_keys(ctx, at_page, count + 1, self.reader_rtl).filter(|&n| n != at_page);
        let size = v.ready(v.shown).map_or(vec2(7.0, 10.0), |(t, _)| t.size_vec2());

        egui::Area::new(egui::Id::new("mangadex_viewer")).order(egui::Order::Middle).fixed_pos(all.min).show(ctx, |ui| {
            ui.set_clip_rect(all);
            ui.allocate_rect(all, Sense::click_and_drag());
            if let Some(shot) = &self.shot {
                let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                ui.painter().image(shot.id(), all, uv, Color32::from_white_alpha((255.0 * t) as u8));
            }
            ui.painter().rect_filled(all, 0.0, Color32::from_black_alpha((if self.shot.is_some() { 80.0 } else { 225.0 } * t) as u8));
            if !v.end {
                self.viewer(ui, size, stage, t, &mut close, |app, ui, at| {
                    if let Some((_, bytes)) = v.ready(v.shown) { app.translator.show(crate::translate::Pic::bytes(bytes.clone(), None)); }
                    app.translator.ahead(v.ready(v.shown + 1).map(|(_, bytes)| crate::translate::Pic::bytes(bytes.clone(), None)));
                    v.ready(v.shown).filter(|_| t >= 1.0).map(|(texture, _)| egui::load::SizedTexture::from_handle(texture)).or_else(|| {
                        let (uri, bytes) = v.cover.as_ref().filter(|_| v.shown == 0)?;
                        app.visible.insert(uri.clone());
                        match egui::Image::from_bytes(uri.clone(), bytes.clone()).load_for_size(ui.ctx(), at.size()) {
                            Ok(egui::load::TexturePoll::Ready { texture }) => Some(texture),
                            _ => None,
                        }
                    })
                });
                turn = self.edge_arrows(ui, size, stage, t, v.page, count + 1, &mut close).or(turn);
            }

            // Words over the stage: why there is no page, or the end of the chapter.
            let slot = v.slot();
            let failed = v.pages.get(&v.page).and_then(|p| p.error.clone());
            let problem = v.feed_error.clone().or_else(|| v.error.clone()).or(failed);
            let mut middle = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_center_size(stage.center(), vec2(420.0, 130.0))));
            if let Some(e) = problem {
                middle.vertical_centered(|ui| {
                    ui.label(RichText::new(e).size(16.0).color(Color32::LIGHT_RED));
                    if ui.button("Retry").clicked() {
                        if v.feed_error.is_some() { v = Viewing::new(ui.ctx(), &self.lib, v.title.clone(), v.cover.clone()); }
                        // A failed page may only have an old address.
                        else { v.pages.remove(&v.page); v.error = None; v.ask(ui.ctx()); }
                    }
                });
            } else if v.feed.is_some() || v.asking.is_some() || (!v.end && !v.urls.is_empty() && v.shown != v.page) {
                middle.vertical_centered(|ui| ui.spinner());
            } else if v.slots.is_empty() {
                middle.vertical_centered(|ui| ui.label(RichText::new("No chapter of this title can be read on MangaDex.").size(16.0)));
            } else if v.end {
                let next = slot.and_then(|k| chapters::step(&v.slots, k, &v.lang, true));
                middle.vertical_centered(|ui| {
                    let Some(n) = next else {
                        ui.label(RichText::new("You are caught up").size(24.0).strong());
                        return;
                    };
                    if let Some(words) = slot.and_then(|k| chapters::gap(&v.slots[k], &v.slots[n])) { ui.label(RichText::new(words).color(MUTED)); }
                    ui.label(RichText::new(format!("Next: {}", v.slots[n].label())).size(24.0).strong());
                    if let Some(id) = v.pick(n) {
                        if ui.button(format!("{}  Read", icon::ARROW_RIGHT)).clicked() { acts.push(Act::Open(id.clone())); }
                        if !v.saved.contains(&id) && ui.button(format!("{}  Download next chapter", icon::DOWNLOAD_SIMPLE)).clicked() { acts.push(Act::Save(id)); }
                    }
                });
            }

            let (seen, on) = self.side_handle(ui, all, edge);
            if !v.urls.is_empty() && !v.end {
                let before = self.reader_rtl;
                let (thumbs, urls, pages) = (&mut v.thumbs, &v.urls, &v.pages);
                let picked = reader::page_controls(ui, stage, 80.0, seen, on, v.page, urls.len(), &mut self.reader_rtl, &mut |ctx, n| {
                    // From the pages already fetched, so that none is downloaded twice.
                    let bytes = pages.get(&n)?.ready.as_ref()?.1.clone();
                    thumbs.get(ctx, n, move || Some(bytes.to_vec()))
                });
                turn = picked.or(turn);
                if self.reader_rtl != before {
                    if let Err(e) = save_config(json!({ "reader_right_to_left": self.reader_rtl })) { self.status = e.to_string(); }
                }
            }
            if self.share_button(ui, stage, seen, on) { self.share_link(ui.ctx(), crate::share::Link::Mangadex(v.title.id.clone())); }
            if self.copy_button(ui, stage, seen, on, true) {
                if let Some((_, bytes)) = v.ready(v.shown) { self.copy_image(ui.ctx(), Source::Bytes(bytes.clone())); }
            }

            // Save Chapter, on the picture.
            let open = v.current().cloned();
            let saved = open.as_ref().is_some_and(|c| v.saved.contains(&c.id));
            let state = open.as_ref().and_then(|c| self.mangadex.queue.state(&c.id));
            let (label, ready) = tab::save_label(state, saved, "Save Chapter");
            let ready = ready && open.is_some();
            if !typing && ready && ui.input(|i| i.key_pressed(Key::S) && i.modifiers.is_none()) { save = open.clone(); }
            if seen > 0.0 {
                let at = Rect::from_center_size(pos2(stage.center().x, stage.bottom() - 44.0 + 90.0 * (1.0 - seen)), vec2(180.0, 46.0));
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(at));
                child.multiply_opacity(seen);
                if chrome::site_button(&mut child, at.size(), 16.0, &label, ready, ready && on, Some(tab::brand())).on_hover_text("Save this chapter (S)").clicked() { save = open.clone(); }
            }

            if self.side_open || left > 0.0 {
                // It slides out past the left edge, as the right sidebar does on its side.
                let area = Rect::from_min_size(pos2(all.left() + left - panel::WIDTH, all.top()), vec2(panel::WIDTH, all.height()));
                ui.painter().rect_filled(area, 0.0, Color32::from_rgba_unmultiplied(12, 12, 18, 225));
                let mut side = ui.new_child(egui::UiBuilder::new().max_rect(area.shrink(10.0)));
                side.set_clip_rect(area);
                let (done, group) = (v.done(), v.group());
                let data = panel::Data { slots: &v.slots, lang: &v.lang, open: &v.chapter, group: &group, saved: &v.saved, done: &done, seen: v.seen };
                acts.extend(v.panel.show(&mut side, &mut self.visible, &mut self.mangadex.pictures, &self.mangadex.queue, &data));
            }

            self.left_side_handle(ui, all, all.left() + left);

            if slide > 1.0 {
                let area = Rect::from_min_size(pos2(edge, all.top()), vec2(340.0, all.height()));
                ui.painter().rect_filled(area, 0.0, Color32::from_rgba_unmultiplied(12, 12, 18, 215));
                let mut side = ui.new_child(egui::UiBuilder::new().max_rect(area.shrink(16.0)));
                side.set_clip_rect(area);
                let ui = &mut side;
                if ui.button(format!("{}  Back", icon::ARROW_LEFT)).clicked() { close = true; }
                ui.add(egui::Label::new(RichText::new(&v.title.name).font(style::title_font(20.0))).wrap());
                let year = v.title.year.map_or_else(String::new, |y| format!("{y}  ·  "));
                let group = v.current().map_or_else(String::new, |c| c.group.clone());
                ui.label(RichText::new(format!("{year}{}  ·  {} chapters  ·  {} saved", v.title.status, v.slots.len(), v.saved.len())).color(MUTED));
                if !group.is_empty() { ui.label(RichText::new(format!("Scanlated by {group}")).color(MUTED)); }
                ui.separator();
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| for a in &v.title.authors {
                        if chrome::chip(ui, a, chrome::tint("artist"), false).clicked() { search = Some(tab::artist_term(a)); }
                    });
                    ui.add(egui::Label::new(&v.title.description).wrap());
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| for (name, _, _) in &v.title.tags {
                        if chrome::chip(ui, name, chrome::tint("general"), false).clicked() { search = Some(tab::term(name)); }
                    });
                    ui.separator();
                    // The first unsaved chapter after the open one.
                    let next = v.slot().and_then(|k| (k + 1..v.slots.len()).find_map(|n| v.pick(n).filter(|id| !v.saved.contains(id))));
                    if let Some(id) = next { if ui.button(format!("{}  Download next chapter", icon::DOWNLOAD_SIMPLE)).clicked() { acts.push(Act::Save(id)); } }
                    link(ui, &format!("{}/title/{}", api::site(), v.title.id));
                    ui.label(RichText::new("From MangaDex").color(MUTED));
                });
            }
        });

        // Turning: past the last page is the end card, and again is the next chapter.
        if let Some(n) = turn.filter(|_| !v.urls.is_empty()) {
            let slot = v.slot();
            if v.end && n > at_page {
                if let Some(id) = slot.and_then(|k| chapters::step(&v.slots, k, &v.lang, true)).and_then(|k| v.pick(k)) { acts.push(Act::Open(id)); }
            } else if !v.end && v.page == 0 && n == 0 {
            } else if n >= count {
                v.end = true;
            } else {
                (v.end, v.page) = (false, n);
                v.pages.retain(|&k, p| k != n || p.error.is_none());
            }
            self.new_page();
            ctx.request_repaint();
        } else if !v.end && v.page == 0 && !v.urls.is_empty() {
            // Back from the first page: the previous chapter, on its last.
            let back = if self.reader_rtl { Key::ArrowRight } else { Key::ArrowLeft };
            if !typing && ctx.input(|i| i.key_pressed(back) && i.modifiers.is_none()) {
                if let Some(id) = v.slot().and_then(|k| chapters::step(&v.slots, k, &v.lang, false)).and_then(|k| v.pick(k)) {
                    v.open(ctx, id, 0);
                    v.to_last = true;
                }
            }
        }
        for act in acts {
            match act {
                Act::Open(id) => { if id != v.chapter || v.end { v.open(ctx, id, 0); self.new_page(); } }
                Act::Save(id) => save = v.slots.iter().flat_map(|s| &s.variants).find(|c| c.id == id).cloned(),
                Act::Read(id, read) => {
                    let mut done = v.done();
                    if read { done.insert(id); } else { done.remove(&id); }
                    v.progress["done"] = json!(done);
                    if let Err(e) = store::keep_progress(&self.lib, &v.title.id, &v.progress) { self.status = e.to_string(); }
                }
                Act::Remove(id) => match store::remove(&self.lib, &v.title.id, &id) {
                    Ok(()) => { v.saved.remove(&id); if let Ok(mut s) = self.mangadex.queue.states.lock() { s.remove(&id); } self.reload(); }
                    Err(e) => self.status = format!("Could not remove the chapter: {e}"),
                },
                Act::Language(lang) => {
                    let (slot, page) = (v.slot(), v.page);
                    v.lang = lang;
                    // Keeps the chapter and page where it can; otherwise the open one stays until another is chosen.
                    if let Some(id) = slot.and_then(|k| v.pick(k)) { v.open(ctx, id, page); }
                }
            }
        }
        if let Err(e) = v.remember(&self.lib) { self.status = e; }
        if let Some(c) = save { self.mangadex_save(ctx, &v.title, &c); }
        if self.settings && !self.mangadex.on { return; }
        if let Some(q) = search { self.mangadex_search_again(ctx, q); return; }
        if !close { self.mangadex.view = Some(v); }
    }
}
