//! The Browser tab: searches Danbooru through its JSON API. Nothing is saved to the library.
use super::*;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::Value;
use std::{io::Read, sync::Arc, time::Duration};

const SITE: &str = "https://danbooru.donmai.us";
const PER_PAGE: &str = "40";

pub struct Post { id: u64, aspect: f32, uri: String, bytes: Arc<[u8]> }

#[derive(Default)]
pub struct Browser { pub on: bool, tags: String, asked: String, page: u32, posts: Vec<Post>, rx: Option<mpsc::Receiver<Result<Post, String>>>, error: String }

/// Pictures\donmai-library\donmai-library.secret.json, never in the source folder.
fn secret_path() -> PathBuf { dirs::picture_dir().unwrap_or_default().join("donmai-library").join("donmai-library.secret.json") }

/// The Authorization header, or None to browse anonymously when there is no file.
fn auth() -> Result<Option<String>, String> {
    let bytes = match std::fs::read(secret_path()) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("Could not read the secret file: {e}")),
    };
    // The parse error is not shown, so nothing from the file ends up on screen.
    let v: Value = serde_json::from_slice(&bytes).map_err(|_| "The secret file is not valid JSON".to_string())?;
    match (v["login"].as_str(), v["api_key"].as_str()) {
        (Some(l), Some(k)) if !l.is_empty() && !k.is_empty() => Ok(Some(format!("Basic {}", STANDARD.encode(format!("{l}:{k}"))))),
        _ => Err("The secret file needs both \"login\" and \"api_key\"".into()),
    }
}

fn fetch(tags: &str, page: u32, max: usize, tx: &mpsc::Sender<Result<Post, String>>, ctx: &egui::Context) -> Result<(), String> {
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(20)).user_agent("donmai-library/0.1").build();
    let mut request = agent.get(&format!("{SITE}/posts.json")).query("tags", tags).query("page", &page.to_string()).query("limit", PER_PAGE);
    if let Some(a) = auth()? { request = request.set("Authorization", &a); }
    let body = request.call().map_err(|e| e.to_string())?.into_reader();
    let posts: Vec<Value> = serde_json::from_reader(body).map_err(|e| e.to_string())?;
    for p in posts {
        if level(p["rating"].as_str().unwrap_or("")) > max { continue; }
        let Some(id) = p["id"].as_u64() else { continue };
        // Some posts come without any picture for this account.
        let variant = p["media_asset"]["variants"].as_array().and_then(|v| v.iter().find(|v| v["type"] == "720x720"));
        let Some(url) = variant.and_then(|v| v["url"].as_str()).or_else(|| p["preview_file_url"].as_str()) else { continue };
        // Image hosts get no Authorization header.
        let mut bytes = vec![];
        let got = agent.get(url).call().ok().is_some_and(|r| r.into_reader().take(8_000_000).read_to_end(&mut bytes).is_ok());
        if !got { continue; }
        let ext = url.rsplit_once('.').map_or("jpg", |x| x.1);
        let aspect = p["image_width"].as_f64().unwrap_or(1.0).max(1.0) / p["image_height"].as_f64().unwrap_or(1.0).max(1.0);
        let post = Post { id, aspect: aspect as f32, uri: format!("bytes://danbooru/{id}.{ext}"), bytes: bytes.into() };
        // A newer search has replaced this one.
        if tx.send(Ok(post)).is_err() { break; }
        ctx.request_repaint();
    }
    Ok(())
}

impl App {
    pub fn open_browser(&mut self, ctx: &egui::Context) {
        (self.browser.on, self.settings) = (true, false);
        if self.browser.page == 0 {
            self.browser.tags = "holo".into();
            self.search_site(ctx, "holo".into(), 1);
        }
    }

    fn search_site(&mut self, ctx: &egui::Context, tags: String, page: u32) {
        for p in self.browser.posts.drain(..) { ctx.forget_image(&p.uri); }
        let (tx, rx) = mpsc::channel();
        (self.browser.asked, self.browser.page, self.browser.rx) = (tags.clone(), page, Some(rx));
        self.browser.error.clear();
        let (max, ctx) = (self.max_rating, ctx.clone());
        std::thread::spawn(move || {
            if let Err(e) = fetch(&tags, page, max, &tx, &ctx) { let _ = tx.send(Err(e)); }
            drop(tx);
            ctx.request_repaint();
        });
    }

    pub fn browser_page(&mut self, ctx: &egui::Context) {
        while let Some(rx) = &self.browser.rx {
            match rx.try_recv() {
                Ok(Ok(p)) => self.browser.posts.push(p),
                Ok(Err(e)) => self.browser.error = e,
                Err(mpsc::TryRecvError::Disconnected) => self.browser.rx = None,
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
        egui::CentralPanel::default().show(ctx, |ui| {
            let (mut go, mut rating) = (None, self.max_rating);
            ui.horizontal(|ui| {
                let r = ui.add(egui::TextEdit::singleline(&mut self.browser.tags).hint_text("Danbooru tags").desired_width(360.0));
                let enter = r.lost_focus() && ui.input(|x| x.key_pressed(egui::Key::Enter));
                if ui.button("Search").clicked() || enter { go = Some((self.browser.tags.trim().to_string(), 1)); }
                egui::ComboBox::from_id_salt("browser_rating").selected_text(format!("Up to {}", RATINGS[rating]))
                    .show_ui(ui, |ui| for (n, s) in RATINGS.iter().enumerate() { ui.selectable_value(&mut rating, n, *s); });
                let page = self.browser.page;
                if ui.add_enabled(page > 1, egui::Button::new("Previous")).clicked() { go = Some((self.browser.asked.clone(), page - 1)); }
                ui.label(format!("Page {page}"));
                if ui.button("Next").clicked() { go = Some((self.browser.asked.clone(), page + 1)); }
                if self.browser.rx.is_some() { ui.spinner(); }
            });
            if !self.browser.error.is_empty() { ui.colored_label(Color32::LIGHT_RED, &self.browser.error); }
            else if self.browser.rx.is_none() && self.browser.posts.is_empty() { ui.label("Nothing to show at this rating."); }
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| ui.horizontal_wrapped(|ui| {
                for p in &self.browser.posts {
                    let size = vec2((300.0 * p.aspect).clamp(150.0, 600.0), 300.0);
                    let image = egui::Image::from_bytes(p.uri.clone(), p.bytes.clone()).fit_to_exact_size(size).rounding(10.0).sense(Sense::click());
                    if ui.add(image).on_hover_text(format!("Open post #{} on the site", p.id)).clicked() {
                        ui.ctx().open_url(egui::OpenUrl::new_tab(format!("{SITE}/posts/{}", p.id)));
                    }
                }
            }));
            if rating != self.max_rating {
                self.set_rating(rating);
                go = Some((self.browser.asked.clone(), self.browser.page));
            }
            if let Some((tags, page)) = go { self.search_site(ui.ctx(), tags, page); }
        });
    }
}
