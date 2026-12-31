//! The local tag model, for pictures that Danbooru does not have.
//!
//! It is a WD tagger, trained on Danbooru's own tags, so what it says is already in Danbooru's words.
//! Even so, nothing it says is kept until Danbooru confirms the tag exists (`known`): the library only
//! ever holds tags that Danbooru has.
use crate::{browser, player};
use eframe::egui;
use std::{collections::HashMap, path::PathBuf, sync::{atomic::{AtomicU8, Ordering}, Arc, Mutex}};

/// Where the model comes from, and the name shown for it. Both files are needed.
const REPO: &str = "https://huggingface.co/SmilingWolf/wd-vit-tagger-v3/resolve/main";
pub const MODEL_NAME: &str = "wd-vit-tagger-v3";
/// The model takes a square picture of this many pixels a side.
const SIDE: u32 = 448;
/// How sure the model must be of a tag. Characters are held to more, as it guesses them wrongly more often.
const GENERAL_AT: f32 = 0.35;
const CHARACTER_AT: f32 = 0.85;

pub fn dir() -> PathBuf { dirs::data_local_dir().unwrap_or_default().join("donmai-library").join("tagger") }
fn model_path() -> PathBuf { dir().join("model.onnx") }
fn tags_path() -> PathBuf { dir().join("selected_tags.csv") }

/// 0 not looked at yet, 1 missing, 2 here. The screen asks every frame, so the disk is not.
static PRESENT: AtomicU8 = AtomicU8::new(0);

/// Whether the model is downloaded. Both files are renamed into place only once complete.
pub fn ready() -> bool {
    match PRESENT.load(Ordering::Relaxed) {
        0 => {
            let here = model_path().is_file() && tags_path().is_file();
            PRESENT.store(if here { 2 } else { 1 }, Ordering::Relaxed);
            here
        }
        n => n == 2,
    }
}

// ---- Download ----

#[derive(Clone)]
pub enum Fetch { Idle, Busy(Arc<player::Progress>), Failed(String) }

static FETCH: Mutex<Fetch> = Mutex::new(Fetch::Idle);

pub fn fetch_state() -> Fetch { FETCH.lock().map(|f| f.clone()).unwrap_or(Fetch::Idle) }

/// Downloads the model in the background. The settings page shows how far it has got.
pub fn start_download(ctx: &egui::Context) {
    let progress = Arc::new(player::Progress::default());
    {
        let Ok(mut state) = FETCH.lock() else { return };
        if matches!(*state, Fetch::Busy(_)) { return; }
        *state = Fetch::Busy(progress.clone());
    }
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let result = download(&progress);
        if let Ok(mut state) = FETCH.lock() { *state = match result { Ok(()) => Fetch::Idle, Err(e) => Fetch::Failed(e) }; }
        // Looked at again, and loaded again on the next use.
        PRESENT.store(0, Ordering::Relaxed);
        if let Ok(mut loaded) = LOADED.lock() { *loaded = None; }
        ctx.request_repaint();
    });
}

fn download(progress: &player::Progress) -> Result<(), String> {
    std::fs::create_dir_all(dir()).map_err(|e| format!("Could not create {}: {e}", dir().display()))?;
    // No limit on the whole request, as the model is a few hundred megabytes; a stalled connection still ends.
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(std::time::Duration::from_secs(30))
        .timeout_read(std::time::Duration::from_secs(60))
        .user_agent("donmai-library/0.1").build();
    // The model first and the list last, so having the list means having both.
    for (name, limit) in [("model.onnx", 2_000_000_000u64), ("selected_tags.csv", 10_000_000)] {
        let part = dir().join(format!("{name}.part"));
        let result = (|| -> Result<(), String> {
            let response = agent.get(&format!("{REPO}/{name}")).call().map_err(|e| format!("Could not download {name}: {e}"))?;
            let mut file = std::fs::File::create(&part).map_err(|e| e.to_string())?;
            player::copy(response, &mut file, limit, progress)?;
            file.sync_all().map_err(|e| e.to_string())?;
            std::fs::rename(&part, dir().join(name)).map_err(|e| e.to_string())
        })();
        if result.is_err() { let _ = std::fs::remove_file(&part); }
        result?;
    }
    Ok(())
}

// ---- Running it ----

struct Entry { name: String, category: u8 }

struct Loaded { session: Mutex<ort::session::Session>, tags: Vec<Entry> }

static LOADED: Mutex<Option<Arc<Loaded>>> = Mutex::new(None);

/// Loaded on first use, which takes a moment, and kept.
fn loaded() -> Result<Arc<Loaded>, String> {
    let mut slot = LOADED.lock().map_err(|_| "The tag model is busy")?;
    if let Some(l) = &*slot { return Ok(l.clone()); }
    let text = std::fs::read_to_string(tags_path()).map_err(|e| format!("Could not read the tag list: {e}"))?;
    // tag_id,name,category,count. Category 0 is general, 4 character and 9 rating.
    let tags: Vec<Entry> = text.lines().skip(1).filter_map(|line| {
        let mut f = line.split(',');
        let (_, name, category) = (f.next()?, f.next()?, f.next()?);
        Some(Entry { name: name.trim_matches('"').to_string(), category: category.trim().parse().ok()? })
    }).collect();
    let session = ort::session::Session::builder()
        .and_then(|b| b.commit_from_file(model_path()))
        .map_err(|e| format!("Could not load the tag model: {e}"))?;
    let l = Arc::new(Loaded { session: Mutex::new(session), tags });
    *slot = Some(l.clone());
    Ok(l)
}

pub struct Prediction {
    /// "g", "s", "q" or "e", the way Danbooru writes ratings.
    pub rating: &'static str,
    /// Name, how sure the model is (0 to 1), and whether it is a character. Most sure first.
    pub tags: Vec<(String, f32, bool)>,
}

/// The picture as the model wants it: white behind any transparency, padded to a square, scaled,
/// then blue-green-red values from 0 to 255, row by row.
fn prepare(img: image::DynamicImage) -> Vec<f32> {
    let img = if img.width().max(img.height()) > 2048 { img.resize(2048, 2048, image::imageops::FilterType::Triangle) } else { img };
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let side = w.max(h);
    let mut square = image::RgbImage::from_pixel(side, side, image::Rgb([255, 255, 255]));
    let (ox, oy) = ((side - w) / 2, (side - h) / 2);
    for (x, y, p) in rgba.enumerate_pixels() {
        let a = f32::from(p[3]) / 255.0;
        let mix = |c: u8| (f32::from(c) * a + 255.0 * (1.0 - a)).round() as u8;
        square.put_pixel(x + ox, y + oy, image::Rgb([mix(p[0]), mix(p[1]), mix(p[2])]));
    }
    let small = image::imageops::resize(&square, SIDE, SIDE, image::imageops::FilterType::CatmullRom);
    let mut out = Vec::with_capacity((SIDE * SIDE * 3) as usize);
    for p in small.pixels() { out.extend([f32::from(p[2]), f32::from(p[1]), f32::from(p[0])]); }
    out
}

/// What the model sees in a picture. Slow the first time, while it loads.
pub fn predict(bytes: &[u8]) -> Result<Prediction, String> {
    if !ready() { return Err("The tag model is not downloaded".into()); }
    let model = loaded()?;
    let img = image::load_from_memory(bytes).map_err(|e| format!("The picture could not be read: {e}"))?;
    let side = SIDE as usize;
    let input = ort::value::Tensor::from_array(([1usize, side, side, 3], prepare(img))).map_err(|e| format!("Tag model input: {e}"))?;
    let mut session = model.session.lock().map_err(|_| "The tag model is busy")?;
    let outputs = session.run(ort::inputs![input]).map_err(|e| format!("The tag model failed: {e}"))?;
    let (_, probs) = outputs[0].try_extract_tensor::<f32>().map_err(|e| format!("Tag model output: {e}"))?;
    if probs.len() != model.tags.len() { return Err("The tag list does not belong to this model; download it again".into()); }

    let mut rating = ("g", -1.0f32);
    let mut tags = vec![];
    for (entry, &p) in model.tags.iter().zip(probs) {
        match entry.category {
            9 => {
                let r = match entry.name.as_str() { "general" => "g", "sensitive" => "s", "questionable" => "q", "explicit" => "e", _ => continue };
                if p > rating.1 { rating = (r, p); }
            }
            0 if p >= GENERAL_AT => tags.push((entry.name.clone(), p, false)),
            4 if p >= CHARACTER_AT => tags.push((entry.name.clone(), p, true)),
            _ => {}
        }
    }
    tags.sort_by(|a, b| b.1.total_cmp(&a.1));
    Ok(Prediction { rating: rating.0, tags })
}

/// Which of `count` frames or pages the model looks at: those 1/4, 2/4, 3/4 and 4/4 of the way through,
/// counted from 0. All of them when there are four or fewer.
pub fn quarters(count: usize) -> Vec<usize> {
    if count == 0 { return vec![]; }
    let mut at: Vec<usize> = (1..=4).map(|k| (count * k).div_ceil(4) - 1).collect();
    at.dedup();
    at
}

/// What the model sees in several pictures of one work, mixed: every tag found in any of them,
/// at its surest, and the strongest of their ratings.
pub fn predict_all(pictures: &[&[u8]]) -> Result<Prediction, String> {
    let level = |r: &str| ["g", "s", "q", "e"].iter().position(|x| *x == r);
    let mut all = Prediction { rating: "g", tags: vec![] };
    for bytes in pictures {
        let one = predict(bytes)?;
        if level(one.rating) > level(all.rating) { all.rating = one.rating; }
        for tag in one.tags {
            match all.tags.iter_mut().find(|t| t.0 == tag.0) {
                Some(seen) => seen.1 = seen.1.max(tag.1),
                None => all.tags.push(tag),
            }
        }
    }
    all.tags.sort_by(|a, b| b.1.total_cmp(&a.1));
    Ok(all)
}

// ---- Danbooru has the final say ----

/// Which of these names are tags on Danbooru right now: in use, and not deprecated. Maps each to its category there.
/// An answer that cannot be had is an error, never an empty list, so a failure cannot let anything through.
pub fn known(names: &[String]) -> Result<HashMap<String, &'static str>, String> {
    let mut unique: Vec<&String> = vec![];
    for n in names { if !unique.contains(&n) { unique.push(n); } }
    let mut found = HashMap::new();
    for chunk in unique.chunks(100) {
        let list = chunk.iter().map(|n| n.as_str()).collect::<Vec<_>>().join(",");
        let answer = browser::api("tags.json", &[("search[name_comma]", &list), ("only", "name,category,post_count,is_deprecated"), ("limit", "1000")])?;
        for t in answer.as_array().ok_or("Unexpected answer from the tag list")? {
            let (Some(name), Some(category)) = (t["name"].as_str(), t["category"].as_u64()) else { continue };
            if t["post_count"].as_u64().unwrap_or(0) == 0 || t["is_deprecated"].as_bool() == Some(true) { continue; }
            found.insert(name.to_string(), browser::category(category));
        }
    }
    Ok(found)
}
