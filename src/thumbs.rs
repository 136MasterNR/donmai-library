//! Decodes thumbnails, and the Browser tabs' downloaded pictures, on background threads. egui's own
//! loader does it while drawing, which stalls scrolling each time new tiles come into view.
use super::*;
use std::{collections::HashMap, sync::{Arc, Mutex}};
use egui::load::{ImageLoadResult, ImageLoader, ImagePoll, LoadError, SizeHint};

/// None while the picture is still being decoded.
type Slot = Option<Result<Arc<egui::ColorImage>, String>>;

#[derive(Default)]
pub struct Thumbs { cache: Arc<Mutex<HashMap<String, Slot>>> }

/// Where a picture to decode comes from.
enum Input { File(String), Memory(egui::load::Bytes) }

fn decode(from: Input, uri: &str) -> Result<egui::ColorImage, String> {
    let _t = perf::time(format!("decode thumbnail (background) {uri}"));
    let img = match from {
        Input::File(path) => image::open(path),
        Input::Memory(bytes) => image::load_from_memory(bytes.as_ref()),
    }.map_err(|e| e.to_string())?.into_rgba8();
    Ok(egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw()))
}

impl ImageLoader for Thumbs {
    fn id(&self) -> &str { concat!(module_path!(), "::Thumbs") }

    fn load(&self, ctx: &egui::Context, uri: &str, _: SizeHint) -> ImageLoadResult {
        // Only the cached copies this app makes; originals are handled elsewhere.
        let ours = [".hd.jpg", ".small.jpg", ".blur.jpg"].iter().any(|e| uri.ends_with(e));
        let path = uri.strip_prefix("file://").filter(|_| ours);
        // And the still pictures the Browser tabs hold in memory. GIFs stay with egui, which animates them.
        let memory = (uri.starts_with("bytes://pixiv/") || uri.starts_with("bytes://danbooru/") || uri.starts_with("bytes://nhentai/") || uri.starts_with("bytes://pawchive/") || uri.starts_with("bytes://mangadex/"))
            && [".jpg", ".jpeg", ".png", ".webp"].iter().any(|e| uri.ends_with(e));
        if path.is_none() && !memory { return Err(LoadError::NotSupported) }
        let Ok(mut cache) = self.cache.lock() else { return Err(LoadError::NotSupported) };
        match cache.get(uri) {
            Some(Some(Ok(image))) => return Ok(ImagePoll::Ready { image: image.clone() }),
            Some(Some(Err(e))) => return Err(LoadError::Loading(e.clone())),
            Some(None) => return Ok(ImagePoll::Pending { size: None }),
            None => {}
        }
        let from = match path {
            Some(path) => Input::File(path.to_string()),
            None => match ctx.try_load_bytes(uri)? {
                egui::load::BytesPoll::Ready { bytes, .. } => Input::Memory(bytes),
                egui::load::BytesPoll::Pending { size } => return Ok(ImagePoll::Pending { size }),
            },
        };
        cache.insert(uri.to_string(), None);
        let (shared, uri, ctx) = (self.cache.clone(), uri.to_string(), ctx.clone());
        std::thread::spawn(move || {
            let result = decode(from, &uri).map(Arc::new);
            // Nothing is kept if the tile was forgotten in the meantime.
            if let Ok(mut cache) = shared.lock() {
                if let Some(slot) = cache.get_mut(&uri) { *slot = Some(result); }
            }
            ctx.request_repaint();
        });
        Ok(ImagePoll::Pending { size: None })
    }

    fn forget(&self, uri: &str) { if let Ok(mut c) = self.cache.lock() { c.remove(uri); } }
    fn forget_all(&self) { if let Ok(mut c) = self.cache.lock() { c.clear(); } }
    fn byte_size(&self) -> usize {
        self.cache.lock().map_or(0, |c| c.values().map(|s| match s { Some(Ok(i)) => i.pixels.len() * 4, _ => 0 }).sum())
    }
}
