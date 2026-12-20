//! Bookmarks, kept in `bookmarks.json` in the profile folder.

use crate::store;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Bookmark {
    pub title: String,
    pub url: String,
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
            self.items.push(Bookmark { title: title.to_string(), url: url.to_string() });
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
        let reloaded = Bookmarks::open(Some(path.clone()));
        assert_eq!(reloaded.items, vec![Bookmark { title: "https://rust-lang.org/".into(), url: "https://rust-lang.org/".into() }]);

        std::fs::write(&path, "not json").unwrap();
        assert!(Bookmarks::open(Some(path.clone())).items.is_empty());
        assert!(dir.join("bookmarks.json.bad").exists(), "corrupt file is kept aside");
        let _ = std::fs::remove_dir_all(dir);
    }
}
