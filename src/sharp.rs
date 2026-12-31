//! Sharper pictures for large mosaic tiles. A tile normally shows a small cached or site-made
//! copy; when it covers more screen pixels than that copy has, a larger one is made from the
//! full picture in the background and painted over it.
use super::*;
use std::{collections::{HashMap, HashSet}, sync::{atomic::{AtomicUsize, Ordering}, Arc}};

/// Full pictures being fetched and decoded at once.
const AT_ONCE: usize = 4;

enum Tile { Loading(mpsc::Receiver<egui::ColorImage>), Ready(egui::TextureHandle), Failed }

#[derive(Default)]
pub struct Sharp { tiles: HashMap<String, Tile>, used: HashSet<String>, busy: Arc<AtomicUsize> }

/// The long side, in pixels, a tile at `r` needs beyond its usual copy. `has` is the long side of
/// that copy and `full` of the picture itself. None when the usual copy is enough.
pub fn wanted(ctx: &egui::Context, r: Rect, has: f32, full: f32) -> Option<u32> {
    let need = r.width().max(r.height()) * ctx.pixels_per_point();
    if need <= has * 1.1 || full <= has { return None; }
    // In steps, so dragging the tile scale does not decode again at every size.
    let limit = ctx.input(|i| i.max_texture_side) as u32;
    Some(((need / 512.0).ceil() as u32 * 512).min(limit))
}

impl Sharp {
    /// The picture from `source`, no longer than `side`, once it is ready. Ask every frame it is shown.
    pub fn get(&mut self, ctx: &egui::Context, key: &str, side: u32, source: impl FnOnce() -> menu::Source) -> Option<egui::load::SizedTexture> {
        let key = format!("{key}@{side}");
        self.used.insert(key.clone());
        if !self.tiles.contains_key(&key) {
            // The rest wait their turn; each one that finishes asks for a repaint.
            if self.busy.load(Ordering::Relaxed) >= AT_ONCE { return None; }
            self.busy.fetch_add(1, Ordering::Relaxed);
            let (send, receive) = mpsc::channel();
            let (source, busy, ctx) = (source(), self.busy.clone(), ctx.clone());
            std::thread::spawn(move || {
                if let Some(img) = load(source, side) { let _ = send.send(img); }
                drop(send);
                busy.fetch_sub(1, Ordering::Relaxed);
                ctx.request_repaint();
            });
            self.tiles.insert(key.clone(), Tile::Loading(receive));
        }
        let tile = self.tiles.get_mut(&key)?;
        if let Tile::Loading(receive) = tile {
            match receive.try_recv() {
                Ok(img) => *tile = Tile::Ready(ctx.load_texture(key.as_str(), img, egui::TextureOptions::LINEAR)),
                Err(mpsc::TryRecvError::Disconnected) => *tile = Tile::Failed,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        match tile { Tile::Ready(t) => Some(egui::load::SizedTexture::from_handle(t)), _ => None }
    }

    /// Frees what was not asked for in this frame.
    pub fn end_frame(&mut self) {
        let used = std::mem::take(&mut self.used);
        self.tiles.retain(|key, _| used.contains(key));
    }
}

fn load(source: menu::Source, side: u32) -> Option<egui::ColorImage> {
    let mut img = image::load_from_memory(&menu::fetch(source).ok()?).ok()?;
    if img.width() > side || img.height() > side { img = img.resize(side, side, image::imageops::FilterType::CatmullRom); }
    let rgba = img.into_rgba8();
    Some(egui::ColorImage::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], rgba.as_raw()))
}
