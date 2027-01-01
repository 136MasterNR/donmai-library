//! Removes downloaded models from the helper's store.
use super::engine;
use super::logfile::log;
use std::path::PathBuf;

/// Each level's translation model. These follow the helper's levels and its pinned Koharu.
const TRANSLATORS: [(&str, &str); 3] = [("fast", "IndexTeam--Index-Translate-2B-GGUF"), ("balanced", "IndexTeam--Index-Translate-9B-GGUF"), ("accurate", "unsloth--gemma-4-12B-it-qat-GGUF")];
/// The models every level uses.
const SHARED: [&str; 4] = ["JustANormalTinkerer--hayai-ocr-v2.7-supernova", "mayocream--lama-manga", "mayocream--koharu-layout-highres", "mayocream--yuzumarker-fontdetection"];

/// Only the store beside the helper: one in the cache folder may be the Koharu app's too.
fn store() -> Option<PathBuf> { Some(engine::path()?.parent()?.join("store").join("huggingface").join("models")) }

fn translator(level: &str) -> Option<PathBuf> {
    let (_, name) = TRANSLATORS.iter().find(|(l, _)| *l == level)?;
    Some(store()?.join(name))
}

/// Whether any of the level's translation model is on disk, a partial download included.
pub fn present(level: &str) -> bool { translator(level).is_some_and(|p| p.is_dir()) }

/// Removes the level's translation model, and the shared models too once no level has one.
pub fn uninstall(level: &str) -> Result<(), String> {
    // A running helper holds its models' files open.
    engine::stop();
    let remove = |path: PathBuf| {
        if !path.is_dir() { return Ok(()); }
        log(format!("removing {}", path.display()));
        std::fs::remove_dir_all(&path).map_err(|e| format!("Could not remove {}: {e}", path.display()))
    };
    remove(translator(level).ok_or("The model's folder could not be found")?)?;
    if !TRANSLATORS.iter().any(|(l, _)| present(l)) {
        if let Some(store) = store() {
            for name in SHARED { remove(store.join(name))?; }
        }
    }
    Ok(())
}
