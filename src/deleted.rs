//! Deleting with a way back: images are only marked, and go to the trash at the next start.
use super::*;
use std::{collections::HashSet, path::Path};

/// Kept inside the library, so the marks stay with the images they belong to.
fn list(lib: &Path) -> PathBuf { lib.join("pending-delete.json") }

pub fn marked(lib: &Path) -> HashSet<u64> {
    std::fs::read(list(lib)).ok().and_then(|b| serde_json::from_slice::<Vec<u64>>(&b).ok()).unwrap_or_default().into_iter().collect()
}

/// Adds marks from outside the interface thread. The library reload that follows reads them.
pub fn add(lib: &Path, ids: &[u64]) -> std::io::Result<()> {
    let mut all = marked(lib);
    all.extend(ids);
    std::fs::write(list(lib), serde_json::json!(all.into_iter().collect::<Vec<u64>>()).to_string())
}

impl App {
    fn keep_marks(&mut self) {
        let ids: Vec<u64> = self.doomed.iter().copied().collect();
        if let Err(e) = std::fs::write(list(&self.lib), serde_json::json!(ids).to_string()) {
            self.status = format!("Could not remember the deletion: {e}");
        }
    }

    pub fn mark_deleted(&mut self, id: u64) {
        self.doomed.insert(id);
        self.keep_marks();
    }

    pub fn undo_delete(&mut self, id: u64) {
        self.doomed.remove(&id);
        self.keep_marks();
    }

    /// Run once at start: removes what was marked last time.
    pub fn purge_deleted(&mut self) {
        self.doomed = marked(&self.lib);
        if self.doomed.is_empty() { return; }
        let result = library::open(&self.lib).and_then(|db| {
            let mut failed = HashSet::new();
            for i in load(&db)?.iter().filter(|i| self.doomed.contains(&i.id)) {
                // One that cannot be removed stays marked and is tried again next time.
                if let Err(e) = library::delete(&self.lib, &db, i) {
                    self.status = format!("Could not delete #{}: {e}", i.id);
                    failed.insert(i.id);
                }
            }
            Ok(failed)
        });
        match result {
            Ok(failed) => {
                self.doomed = failed;
                self.keep_marks();
                self.sync_index();
            }
            Err(e) => self.status = e.to_string(),
        }
    }
}
