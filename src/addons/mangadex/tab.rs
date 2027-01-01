//! The MangaDex Browser tab: search results, a title's chapters and the page reader.
use crate::*;
use crate::domains::{self, Site};
use crate::view::{fill_uv, real_aspect};
use egui::Key;
use std::{collections::HashMap, sync::Arc};
use super::api;

const TILE: egui::Vec2 = egui::Vec2::new(170.0, 280.0);

struct Tile { manga: api::Manga, uri: String, bytes: Arc<[u8]>, aspect: f32 }

enum Msg { Total(u32), Tile(Box<Tile>), Failed(String) }

/// The title whose chapters are listed at the side.
struct Opened {
    title: String, author: String, about: String, link: String,
    list: Vec<api::Chapter>,
    rx: Option<mpsc::Receiver<Result<Vec<api::Chapter>, String>>>,
    error: String,
}

struct Page { rx: mpsc::Receiver<Result<egui::ColorImage, String>>, texture: Option<egui::TextureHandle>, error: String }

pub struct Reader {
    id: String, heading: String, count: usize, page: usize,
    server: api::Cache,
    pages: HashMap<usize, Page>,
}

impl Reader {
    /// Takes in what has arrived, and asks for the open page and the two after it.
    fn fetch(&mut self, ctx: &egui::Context) {
        let open = self.page;
        self.pages.retain(|&n, _| n + 1 >= open && n <= open + 2);
        for n in open..(open + 3).min(self.count) {
            self.pages.entry(n).or_insert_with(|| {
                let (tx, rx) = mpsc::channel();
                let (id, server, ctx) = (self.id.clone(), self.server.clone(), ctx.clone());
                let limit = ctx.input(|x| x.max_texture_side) as u32;
                std::thread::spawn(move || {
                    let _ = tx.send(api::page(&id, n, &server).and_then(|b| decode(&b, limit)));
                    ctx.request_repaint();
                });
                Page { rx, texture: None, error: String::new() }
            });
        }
        for (&n, page) in &mut self.pages {
            match page.rx.try_recv() {
                Ok(Ok(img)) => page.texture = Some(ctx.load_texture(format!("mangadex-{}-{n}", self.id), img, egui::TextureOptions::LINEAR)),
                Ok(Err(e)) => page.error = e,
                Err(_) => {}
            }
        }
    }
}

fn decode(bytes: &[u8], limit: u32) -> Result<egui::ColorImage, String> {
    let mut img = image::load_from_memory(bytes).map_err(|e| format!("The page is not a picture: {e}"))?;
    if img.width() > limit || img.height() > limit { img = img.resize(limit, limit, image::imageops::FilterType::Triangle); }
    let rgba = img.into_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Ok(egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()))
}

#[derive(Default)]
pub struct Mangadex {
    pub on: bool,
    pub view: Option<Reader>,
    typed: String, asked: String,
    /// Counts searches; 0 until the first.
    round: u64,
    offset: u32, total: u32,
    tiles: Vec<Tile>,
    rx: Option<mpsc::Receiver<Msg>>,
    error: String,
    opened: Option<Opened>,
}

impl Mangadex {
    pub fn searched(&self) -> &str { &self.asked }
}

impl App {
    pub fn open_mangadex(&mut self, ctx: &egui::Context) {
        self.leave_addon_tabs();
        (self.mangadex.on, self.browser.on, self.settings) = (true, false, false);
        if self.mangadex.round == 0 { chrome::focus_when_drawn(ctx, egui::Id::new("mangadex_search")); }
    }

    pub fn search_mangadex(&mut self, ctx: &egui::Context, title: String) {
        let m = &mut self.mangadex;
        (m.typed, m.asked, m.offset, m.total) = (title.clone(), title.trim().to_string(), 0, 0);
        m.round += 1;
        m.tiles.clear();
        self.load_mangadex(ctx);
    }

    fn load_mangadex(&mut self, ctx: &egui::Context) {
        let (tx, rx) = mpsc::channel();
        let language = self.mangadex_language.trim().to_string();
        let max_rating = self.max_rating;
        let m = &mut self.mangadex;
        m.rx = Some(rx);
        m.error.clear();
        let (title, offset, ctx) = (m.asked.clone(), m.offset, ctx.clone());
        std::thread::spawn(move || {
            match api::search(&title, &language, max_rating, offset) {
                Ok((total, found)) => {
                    let _ = tx.send(Msg::Total(total));
                    for manga in found {
                        // A cover that cannot be had leaves a plain tile.
                        let bytes = if manga.cover.is_empty() { vec![] } else { api::cover(&manga.id, &manga.cover).unwrap_or_default() };
                        let aspect = real_aspect(&bytes, 0.7);
                        let uri = format!("bytes://mangadex/{}.jpg", manga.id);
                        // A closed channel means the search was replaced.
                        if tx.send(Msg::Tile(Box::new(Tile { manga, uri, bytes: bytes.into(), aspect }))).is_err() { return; }
                        ctx.request_repaint();
                    }
                }
                Err(e) => { let _ = tx.send(Msg::Failed(e)); }
            }
            drop(tx);
            ctx.request_repaint();
        });
    }

    fn open_mangadex_title(&mut self, ctx: &egui::Context, n: usize) {
        let Some(tile) = self.mangadex.tiles.get(n) else { return };
        let m = &tile.manga;
        let (tx, rx) = mpsc::channel();
        let (id, language, repaint) = (m.id.clone(), self.mangadex_language.trim().to_string(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(api::chapters(&id, &language));
            repaint.request_repaint();
        });
        let about = format!("{}\n{}\n\n{}", m.status, m.tags.join(", "), m.description);
        let link = format!("https://{}/title/{}", domains::get(Site::Mangadex), m.id);
        self.mangadex.opened = Some(Opened { title: m.title.clone(), author: m.author.clone(), about, link, list: vec![], rx: Some(rx), error: String::new() });
    }

    fn poll_mangadex(&mut self) {
        let m = &mut self.mangadex;
        while let Some(rx) = &m.rx {
            match rx.try_recv() {
                Ok(Msg::Total(n)) => m.total = n,
                Ok(Msg::Tile(t)) => if !m.tiles.iter().any(|x| x.manga.id == t.manga.id) { m.tiles.push(*t); },
                Ok(Msg::Failed(e)) => m.error = e,
                Err(mpsc::TryRecvError::Disconnected) => m.rx = None,
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
        if let Some(o) = &mut m.opened {
            if let Some(answer) = o.rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
                o.rx = None;
                match answer { Ok(list) => o.list = list, Err(e) => o.error = e }
            }
        }
    }

    pub fn mangadex_page(&mut self, ctx: &egui::Context) {
        if domains::get(Site::Mangadex).is_empty() {
            if crate::settings::no_domain(ctx) {
                (self.settings, self.browser.on, self.mangadex.on) = (true, false, false);
                self.settings_section = crate::settings::Section::Addon("mangadex");
            }
            return;
        }
        self.poll_mangadex();

        let (mut read, mut shut) = (None, false);
        if let Some(o) = &self.mangadex.opened {
            egui::SidePanel::right("mangadex_chapters").default_width(360.0).show(ctx, |ui| {
                if ui.button(format!("{}  Close", egui_phosphor::regular::X)).clicked() { shut = true; }
                ui.label(RichText::new(&o.title).size(20.0).strong());
                ui.label(RichText::new(&o.author).color(MUTED));
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    ui.collapsing("About", |ui| ui.label(&o.about));
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("From MangaDex:").color(MUTED));
                        link(ui, &o.link);
                    });
                    ui.separator();
                    if o.rx.is_some() { ui.spinner(); }
                    else if !o.error.is_empty() { ui.colored_label(Color32::LIGHT_RED, &o.error); }
                    else if o.list.is_empty() { ui.label("MangaDex has no readable chapters of this in your language."); }
                    for (n, c) in o.list.iter().enumerate() {
                        if ui.button(&c.label).clicked() { read = Some(n); }
                        let group = if c.group.is_empty() { "No group" } else { &c.group };
                        ui.label(RichText::new(format!("{group}  ·  {} pages", c.pages)).size(12.0).color(MUTED));
                    }
                });
            });
        }

        let (mut go, mut open, mut more, mut rating) = (None, None, false, self.max_rating);
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.horizontal(|ui| {
                let field = ui.add(egui::TextEdit::singleline(&mut self.mangadex.typed).id(egui::Id::new("mangadex_search")).hint_text("Search titles").desired_width(320.0));
                let entered = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                if ui.button("Search").clicked() || entered { go = Some(self.mangadex.typed.clone()); }
                egui::ComboBox::from_id_salt("mangadex_rating").selected_text(format!("Up to {}", api::RATINGS[rating.min(3)]))
                    .show_ui(ui, |ui| for (n, name) in api::RATINGS.iter().enumerate() { ui.selectable_value(&mut rating, n, format!("Up to {name}")); });
            });
            egui::ScrollArea::vertical().id_salt(("mangadex", self.mangadex.round)).auto_shrink(false).show(ui, |ui| {
                let m = &self.mangadex;
                ui.horizontal_wrapped(|ui| {
                    for (n, t) in m.tiles.iter().enumerate() {
                        if t.manga.rating > self.max_rating { continue; }
                        let (r, response) = ui.allocate_exact_size(TILE, Sense::click());
                        if !ui.is_rect_visible(r) { continue; }
                        let art = Rect::from_min_size(r.min, vec2(TILE.x, 240.0));
                        ui.painter().rect_filled(art, 8.0, PANEL);
                        if !t.bytes.is_empty() {
                            self.visible.insert(t.uri.clone());
                            egui::Image::from_bytes(t.uri.clone(), t.bytes.clone()).uv(fill_uv(t.aspect, art.width() / art.height())).rounding(8.0).paint_at(ui, art);
                        }
                        let below = Rect::from_min_max(pos2(r.left(), art.bottom() + 4.0), r.max);
                        ui.put(below, egui::Label::new(&t.manga.title).truncate().selectable(false));
                        if response.on_hover_text(&t.manga.title).clicked() { open = Some(n); }
                    }
                });
                if m.round == 0 { ui.label("Press Enter to search, or search for nothing to list the most followed titles."); }
                else if !m.error.is_empty() {
                    ui.colored_label(Color32::LIGHT_RED, format!("Could not load: {}.", m.error));
                    if ui.button("Retry").clicked() { more = true; }
                }
                else if m.rx.is_some() { ui.spinner(); }
                else if m.tiles.is_empty() { ui.label("No results."); }
                // MangaDex answers no further than its first 10,000 results.
                else if m.offset + api::PAGE < m.total && m.offset + 2 * api::PAGE <= 10_000 && ui.button("Load more").clicked() { more = true; }
            });
        });

        if shut { self.mangadex.opened = None; }
        if let Some(n) = open { self.open_mangadex_title(ctx, n); }
        if let Some(n) = read {
            if let Some((title, c)) = self.mangadex.opened.as_ref().and_then(|o| Some((&o.title, o.list.get(n)?))) {
                let group = if c.group.is_empty() { "No group" } else { &c.group };
                let heading = format!("{title}  ·  {}  ·  {group}  ·  MangaDex", c.label);
                self.mangadex.view = Some(Reader { id: c.id.clone(), heading, count: c.pages, page: 0, server: Default::default(), pages: Default::default() });
            }
        }
        if rating != self.max_rating {
            self.set_rating(rating);
            if self.mangadex.round > 0 { go = Some(self.mangadex.asked.clone()); }
        }
        if let Some(title) = go { self.search_mangadex(ctx, title); }
        else if more && self.mangadex.rx.is_none() {
            // A failed request is made again; otherwise the next one.
            if self.mangadex.error.is_empty() { self.mangadex.offset += api::PAGE; }
            self.load_mangadex(ctx);
        }
    }

    pub fn mangadex_overlay(&mut self, ctx: &egui::Context) {
        let Some(mut v) = self.mangadex.view.take() else { return };
        let mut close = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape));
        let mut turn = reader::page_keys(ctx, v.page, v.count, self.reader_rtl);
        v.fetch(ctx);
        let all = ctx.screen_rect();
        let stage = Rect::from_min_max(pos2(all.left(), all.top() + 44.0), pos2(all.right(), all.bottom() - 48.0));
        let mut rtl = self.reader_rtl;
        egui::Area::new(egui::Id::new("mangadex_reader")).order(egui::Order::Middle).fixed_pos(all.min).show(ctx, |ui| {
            ui.set_clip_rect(all);
            ui.allocate_rect(all, Sense::click_and_drag());
            ui.painter().rect_filled(all, 0.0, Color32::from_black_alpha(240));
            ui.painter().text(pos2(all.center().x, all.top() + 22.0), Align2::CENTER_CENTER, &v.heading, FontId::proportional(15.0), Color32::WHITE);
            match v.pages.get(&v.page) {
                Some(Page { texture: Some(texture), .. }) => {
                    let size = texture.size_vec2();
                    let image = egui::Image::new(egui::load::SizedTexture::from_handle(texture));
                    // A long strip fills a column and scrolls; any other page is shown whole.
                    if size.y > size.x * 2.5 {
                        let width = size.x.min(stage.width()).min(900.0);
                        let column = Rect::from_center_size(stage.center(), vec2(width + 16.0, stage.height()));
                        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(column));
                        child.set_clip_rect(column);
                        egui::ScrollArea::vertical().id_salt(("mangadex_strip", v.page)).auto_shrink(false)
                            .show(&mut child, |ui| { ui.add(image.fit_to_exact_size(size * (width / size.x))); });
                    } else {
                        let scale = (stage.width() / size.x).min(stage.height() / size.y);
                        image.paint_at(ui, Rect::from_center_size(stage.center(), size * scale));
                    }
                }
                page => {
                    let failed = page.map(|p| p.error.as_str()).filter(|e| !e.is_empty());
                    let text = failed.map_or_else(|| format!("Loading page {}…", v.page + 1), |e| format!("{e}. Turn away and back to retry."));
                    ui.painter().text(stage.center(), Align2::CENTER_CENTER, text, FontId::proportional(16.0), Color32::WHITE);
                }
            }
            let row = Rect::from_center_size(pos2(all.center().x, all.bottom() - 24.0), vec2(420.0, 32.0));
            let mut bar = ui.new_child(egui::UiBuilder::new().max_rect(row));
            bar.horizontal_centered(|ui| {
                // The arrows point the way the pages run.
                let (left, right) = if rtl { (v.page + 1, v.page.saturating_sub(1)) } else { (v.page.saturating_sub(1), v.page + 1) };
                if ui.button(egui_phosphor::regular::CARET_LEFT).clicked() { turn = Some(left); }
                ui.label(format!("{} / {}", v.page + 1, v.count));
                if ui.button(egui_phosphor::regular::CARET_RIGHT).clicked() { turn = Some(right); }
                ui.checkbox(&mut rtl, "Right to left");
                if ui.button("Close").clicked() { close = true; }
            });
        });
        if rtl != self.reader_rtl {
            self.reader_rtl = rtl;
            if let Err(e) = save_config(serde_json::json!({ "reader_right_to_left": rtl })) { self.status = e.to_string(); }
        }
        if let Some(n) = turn.filter(|&n| n < v.count && n != v.page) {
            v.page = n;
            // A page that failed is tried again when it is returned to.
            v.pages.retain(|&k, p| k != n || p.error.is_empty());
            ctx.request_repaint();
        }
        if !close { self.mangadex.view = Some(v); }
    }
}
