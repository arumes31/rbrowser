//! Bookmarks, kept in `bookmarks.json` in the profile folder.

use crate::store;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Bookmark {
    pub title: String,
    pub url: String,
    /// Empty: on the bookmarks toolbar. Otherwise a menu folder, e.g. "Imported from Chrome".
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub folder: String,
}

#[derive(Default)]
pub struct Bookmarks {
    /// `None` keeps them in memory only (tests).
    path: Option<PathBuf>,
    pub items: Vec<Bookmark>,
    pub error: Option<String>,
}

impl Bookmarks {
    pub fn open(path: Option<PathBuf>) -> Self {
        let items = path.as_deref().map(store::load).unwrap_or_default();
        Self { path, items, error: None }
    }

    pub fn contains(&self, url: &str) -> bool {
        self.items.iter().any(|b| b.url == url)
    }

    /// Adds the page, or removes it if it is already bookmarked. Returns true if it was added.
    pub fn toggle(&mut self, title: &str, url: &str) -> bool {
        let added = if let Some(i) = self.items.iter().position(|b| b.url == url) {
            self.items.remove(i);
            false
        } else {
            let title = if title.trim().is_empty() { url } else { title };
            self.items.push(Bookmark { title: title.to_string(), url: url.to_string(), folder: String::new() });
            true
        };
        self.save();
        added
    }

    pub fn remove(&mut self, index: usize) {
        if index < self.items.len() {
            self.items.remove(index);
            self.save();
        }
    }

    pub fn rename(&mut self, index: usize, title: String) {
        if let Some(b) = self.items.get_mut(index) {
            b.title = title;
            self.save();
        }
    }

    /// Adds bookmarks into `folder`, skipping URLs that are already bookmarked. Returns how many were added.
    pub fn import(&mut self, folder: &str, items: Vec<Bookmark>) -> usize {
        let mut added = 0;
        for mut b in items {
            if b.url.is_empty() || self.contains(&b.url) {
                continue;
            }
            if b.title.trim().is_empty() {
                b.title = b.url.clone();
            }
            b.folder = folder.to_string();
            self.items.push(b);
            added += 1;
        }
        if added > 0 {
            self.save();
        }
        added
    }

    /// Deletes a folder and every bookmark in it (undoes an import).
    pub fn remove_folder(&mut self, folder: &str) {
        self.items.retain(|b| b.folder != folder);
        self.save();
    }

    /// Folder names in first-seen order (toolbar bookmarks excluded).
    pub fn folders(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for b in &self.items {
            if !b.folder.is_empty() && !out.contains(&b.folder) {
                out.push(b.folder.clone());
            }
        }
        out
    }

    fn save(&mut self) {
        if let Some(path) = &self.path {
            self.error = store::save(path, &self.items).err().map(|e| format!("Could not save bookmarks: {e}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggle_persists_and_reloads() {
        let dir = std::env::temp_dir().join(format!("rbrowser-bm-{}", std::process::id()));
        let path = dir.join("bookmarks.json");
        let mut b = Bookmarks::open(Some(path.clone()));
        assert!(b.toggle("Example", "https://example.com/"));
        assert!(b.toggle("", "https://rust-lang.org/"));
        assert!(!b.toggle("ignored", "https://example.com/"), "second toggle removes");
        let mut reloaded = Bookmarks::open(Some(path.clone()));
        assert_eq!(reloaded.items, vec![Bookmark { title: "https://rust-lang.org/".into(), url: "https://rust-lang.org/".into(), folder: String::new() }]);

        let added = reloaded.import("Imported from Chrome", vec![
            Bookmark { title: "".into(), url: "https://docs.rs/".into(), folder: String::new() },
            Bookmark { title: "dupe".into(), url: "https://rust-lang.org/".into(), folder: String::new() },
        ]);
        assert_eq!(added, 1, "already bookmarked URLs are skipped");
        assert_eq!(reloaded.folders(), ["Imported from Chrome"]);
        let again = Bookmarks::open(Some(path.clone()));
        let mut again = again;
        again.remove_folder("Imported from Chrome");
        assert_eq!(again.items.len(), 1);
        let again = Bookmarks::open(Some(path.clone()));
        assert_eq!(again.items.len(), 1, "folder removal is saved");
        assert_eq!(reloaded.items[1], Bookmark { title: "https://docs.rs/".into(), url: "https://docs.rs/".into(), folder: "Imported from Chrome".into() });

        std::fs::write(&path, "not json").unwrap();
        assert!(Bookmarks::open(Some(path.clone())).items.is_empty());
        assert!(dir.join("bookmarks.json.bad").exists(), "corrupt file is kept aside");
        let _ = std::fs::remove_dir_all(dir);
    }
}
