//! Bookmark import from other browsers on this machine, and from exported bookmark HTML files.
//!
//! - Chromium-based browsers (Chrome, Edge, Brave, Vivaldi, Opera, Chromium) keep a `Bookmarks`
//!   JSON file per profile.
//! - Firefox keeps them in `places.sqlite`. The file is locked while Firefox runs, so it is
//!   copied (with its `-wal` journal) before reading.
//! - Every browser can export the Netscape bookmark HTML format.
//!
//! The source's own folders are not kept: everything lands in one "Imported from ..." folder.

use crate::bookmarks::Bookmark;
use serde_json::Value;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    ChromiumJson,
    FirefoxPlaces,
    Html,
}

#[derive(Clone, Debug)]
pub struct Source {
    /// "Chrome", "Edge (Profile 1)", "Firefox (default-release)", ...
    pub name: String,
    pub path: PathBuf,
    pub kind: Kind,
}

/// Browsers found on this machine. Only checks that the files exist; nothing is read yet.
pub fn detect() -> Vec<Source> {
    detect_in(std::env::var_os("LOCALAPPDATA").map(PathBuf::from), std::env::var_os("APPDATA").map(PathBuf::from))
}

fn detect_in(local: Option<PathBuf>, roaming: Option<PathBuf>) -> Vec<Source> {
    let mut found = Vec::new();
    if let Some(local) = &local {
        for (name, dir) in [
            ("Chrome", r"Google\Chrome\User Data"),
            ("Edge", r"Microsoft\Edge\User Data"),
            ("Brave", r"BraveSoftware\Brave-Browser\User Data"),
            ("Vivaldi", r"Vivaldi\User Data"),
            ("Chromium", r"Chromium\User Data"),
        ] {
            chromium_profiles(name, &local.join(dir), &mut found);
        }
    }
    if let Some(roaming) = &roaming {
        for (name, dir) in [("Opera", r"Opera Software\Opera Stable"), ("Opera GX", r"Opera Software\Opera GX Stable")] {
            // Older Opera keeps the file at the top, newer in a Default profile folder.
            if let Some(file) = [roaming.join(dir).join("Bookmarks"), roaming.join(dir).join(r"Default\Bookmarks")].into_iter().find(|f| f.is_file()) {
                found.push(Source { name: name.into(), path: file, kind: Kind::ChromiumJson });
            }
        }
        if let Ok(entries) = std::fs::read_dir(roaming.join(r"Mozilla\Firefox\Profiles")) {
            for entry in entries.flatten() {
                let file = entry.path().join("places.sqlite");
                if file.is_file() {
                    let profile = entry.file_name().to_string_lossy().split_once('.').map(|(_, p)| p.to_string()).unwrap_or_default();
                    found.push(Source { name: format!("Firefox ({profile})"), path: file, kind: Kind::FirefoxPlaces });
                }
            }
        }
    }
    found
}

fn chromium_profiles(name: &str, user_data: &Path, found: &mut Vec<Source>) {
    let Ok(entries) = std::fs::read_dir(user_data) else { return };
    let mut profiles: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.join("Bookmarks").is_file()).collect();
    profiles.sort();
    for p in profiles {
        let profile = p.file_name().unwrap_or_default().to_string_lossy().to_string();
        let name = if profile == "Default" { name.to_string() } else { format!("{name} ({profile})") };
        found.push(Source { name, path: p.join("Bookmarks"), kind: Kind::ChromiumJson });
    }
}

/// Reads the bookmarks of a source, in their original order, with folder paths flattened away.
pub fn read(source: &Source) -> Result<Vec<Bookmark>, String> {
    let items = match source.kind {
        Kind::ChromiumJson => chromium_json(&std::fs::read_to_string(&source.path).map_err(|e| e.to_string())?)?,
        Kind::FirefoxPlaces => firefox_places(&source.path)?,
        Kind::Html => netscape_html(&String::from_utf8_lossy(&std::fs::read(&source.path).map_err(|e| e.to_string())?)),
    };
    Ok(items.into_iter().filter(|b| importable(&b.url)).collect())
}

/// Web pages only: no `javascript:` bookmarklets, `place:` queries or browser-internal pages.
fn importable(url: &str) -> bool {
    ["http://", "https://", "file://", "ftp://"].iter().any(|p| url.to_ascii_lowercase().starts_with(p))
}

pub fn chromium_json(text: &str) -> Result<Vec<Bookmark>, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("not a Chromium bookmarks file: {e}"))?;
    let mut out = Vec::new();
    fn walk(node: &Value, out: &mut Vec<Bookmark>) {
        match node["type"].as_str() {
            Some("url") => out.push(Bookmark {
                title: node["name"].as_str().unwrap_or_default().to_string(),
                url: node["url"].as_str().unwrap_or_default().to_string(),
                folder: String::new(),
            }),
            _ => node["children"].as_array().into_iter().flatten().for_each(|c| walk(c, out)),
        }
    }
    let roots = v["roots"].as_object().ok_or("not a Chromium bookmarks file: no roots")?;
    for key in ["bookmark_bar", "other", "synced"] {
        if let Some(root) = roots.get(key) {
            walk(root, &mut out);
        }
    }
    Ok(out)
}

pub fn firefox_places(path: &Path) -> Result<Vec<Bookmark>, String> {
    // A private copy: Firefox holds a lock on the live database, and we must never write to it.
    let tmp = std::env::temp_dir().join(format!("rbrowser-import-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let copy = tmp.join("places.sqlite");
    let result = (|| {
        std::fs::copy(path, &copy).map_err(|e| format!("could not copy {}: {e}", path.display()))?;
        let wal = path.with_file_name("places.sqlite-wal");
        if wal.is_file() {
            let _ = std::fs::copy(&wal, tmp.join("places.sqlite-wal"));
        }
        let db = rusqlite::Connection::open(&copy).map_err(|e| e.to_string())?;
        let mut stmt = db
            .prepare(
                "SELECT b.title, p.url FROM moz_bookmarks b JOIN moz_places p ON p.id = b.fk
                 WHERE b.type = 1
                   -- a tagged URL has an extra, untitled entry in a folder under the tags root
                   AND b.parent NOT IN (SELECT id FROM moz_bookmarks WHERE parent = (SELECT id FROM moz_bookmarks WHERE guid = 'tags________'))
                 ORDER BY b.parent, b.position",
            )
            .map_err(|e| format!("not a Firefox places database: {e}"))?;
        let rows = stmt
            .query_map([], |r| Ok(Bookmark { title: r.get::<_, Option<String>>(0)?.unwrap_or_default(), url: r.get(1)?, folder: String::new() }))
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
    })();
    let _ = std::fs::remove_dir_all(&tmp);
    result
}

/// The Netscape bookmark file format: `<DT><A HREF="url" ...>title</A>`.
pub fn netscape_html(text: &str) -> Vec<Bookmark> {
    let lower = text.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(start) = lower[at..].find("<a ").map(|i| at + i) {
        let Some(tag_end) = lower[start..].find('>').map(|i| start + i) else { break };
        let close = lower[tag_end..].find("</a>").map(|i| tag_end + i).unwrap_or(tag_end + 1);
        let tag = &text[start..tag_end];
        if let Some(url) = attribute(tag, "href") {
            let title = decode_entities(text[tag_end + 1..close.max(tag_end + 1)].trim());
            out.push(Bookmark { title, url: decode_entities(&url), folder: String::new() });
        }
        at = close.max(tag_end + 1);
    }
    out
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = lower[from..].find(name).map(|i| from + i) {
        let before_ok = i > 0 && lower.as_bytes()[i - 1].is_ascii_whitespace();
        let rest = tag[i + name.len()..].trim_start();
        if before_ok && rest.starts_with('=') {
            let value = rest[1..].trim_start();
            return Some(match value.chars().next() {
                Some(q @ ('"' | '\'')) => value[1..].split(q).next().unwrap_or_default().to_string(),
                _ => value.split(|c: char| c.is_whitespace() || c == '>').next().unwrap_or_default().to_string(),
            });
        }
        from = i + name.len();
    }
    None
}

fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let Some(end) = rest.find(';').filter(|&e| e <= 10) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let entity = &rest[1..end];
        let ch = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" | "#39" => Some('\''),
            e if e.starts_with("#x") || e.starts_with("#X") => u32::from_str_radix(&e[2..], 16).ok().and_then(char::from_u32),
            e if e.starts_with('#') => e[1..].parse().ok().and_then(char::from_u32),
            _ => None,
        };
        match ch {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chromium_json_walks_all_roots_and_folders() {
        let json = r#"{ "roots": {
            "bookmark_bar": { "type": "folder", "children": [
                { "type": "url", "name": "Rust", "url": "https://www.rust-lang.org/" },
                { "type": "folder", "name": "Dev", "children": [ { "type": "url", "name": "Docs", "url": "https://docs.rs/" } ] } ] },
            "other": { "type": "folder", "children": [ { "type": "url", "name": "Bookmarklet", "url": "javascript:alert(1)" } ] },
            "synced": { "type": "folder", "children": [] } }, "version": 1 }"#;
        let items = chromium_json(json).unwrap();
        assert_eq!(items.iter().map(|b| b.url.as_str()).collect::<Vec<_>>(), ["https://www.rust-lang.org/", "https://docs.rs/", "javascript:alert(1)"]);
        assert!(!importable("javascript:alert(1)") && !importable("place:sort=8") && importable("HTTPS://x.test/"));
        assert!(chromium_json("{}").is_err());
    }

    #[test]
    fn netscape_html_with_entities_and_odd_attributes() {
        let html = r#"<!DOCTYPE NETSCAPE-Bookmark-file-1>
<DL><p><DT><H3>Folder</H3><DL><p>
<DT><A HREF="https://example.com/?a=1&amp;b=2" ADD_DATE="1">Tom &amp; Jerry &#8211; &#x263A;</A>
<DT><a add_date="2" href='https://x.test/'>single quotes</a>
<DT><A ICON_URI="https://bad.test/" HREF=https://unquoted.test/ >unquoted</A>
</DL><p></DL>"#;
        let items = netscape_html(html);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].url, "https://example.com/?a=1&b=2");
        assert_eq!(items[0].title, "Tom & Jerry – ☺");
        assert_eq!(items[1].url, "https://x.test/");
        assert_eq!(items[2].url, "https://unquoted.test/", "ICON_URI must not be read as HREF");
    }

    #[test]
    fn detects_every_profile_of_every_browser() {
        let root = std::env::temp_dir().join(format!("rbrowser-detect-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (local, roaming) = (root.join("Local"), root.join("Roaming"));
        for file in [
            r"Local\Google\Chrome\User Data\Default\Bookmarks",
            r"Local\Google\Chrome\User Data\Profile 1\Bookmarks",
            r"Local\Microsoft\Edge\User Data\Default\Bookmarks",
            r"Roaming\Opera Software\Opera Stable\Default\Bookmarks",
            r"Roaming\Opera Software\Opera GX Stable\Bookmarks",
            r"Roaming\Mozilla\Firefox\Profiles\ab12cd.default-release\places.sqlite",
        ] {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        std::fs::create_dir_all(local.join(r"Google\Chrome\User Data\System Profile")).unwrap(); // no Bookmarks: skipped
        let names: Vec<String> = detect_in(Some(local), Some(roaming)).into_iter().map(|s| s.name).collect();
        assert_eq!(names, ["Chrome", "Chrome (Profile 1)", "Edge", "Opera", "Opera GX", "Firefox (default-release)"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn firefox_places_from_a_copy() {
        let dir = std::env::temp_dir().join(format!("rbrowser-places-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("places.sqlite");
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TABLE moz_places (id INTEGER PRIMARY KEY, url TEXT);
             CREATE TABLE moz_bookmarks (id INTEGER PRIMARY KEY, type INTEGER, fk INTEGER, parent INTEGER, position INTEGER, title TEXT, guid TEXT);
             INSERT INTO moz_places VALUES (1, 'https://www.mozilla.org/'), (2, 'place:sort=8'), (3, 'https://untitled.test/');
             INSERT INTO moz_bookmarks VALUES (4, 2, NULL, 1, 9, 'tags', 'tags________'), (5, 2, NULL, 4, 0, 'browser', 'tagfolder1'),
               (6, 1, 1, 5, 0, NULL, 'tagentry1'),
               (10, 2, NULL, 1, 0, 'Folder', 'f'), (11, 1, 1, 10, 0, 'Mozilla', 'a'), (12, 1, 2, 10, 1, 'Recent', 'b'), (13, 1, 3, 10, 2, NULL, 'c');",
        )
        .unwrap();
        drop(db);
        // Like a running Firefox: WAL mode, the newest bookmark only in the -wal file, the database still open.
        let live = rusqlite::Connection::open(&path).unwrap();
        live.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;
             INSERT INTO moz_places VALUES (4, 'https://only-in-wal.test/');
             INSERT INTO moz_bookmarks VALUES (14, 1, 4, 10, 3, 'WAL', 'd');").unwrap();
        assert!(dir.join("places.sqlite-wal").metadata().unwrap().len() > 0);
        let items = read(&Source { name: "Firefox".into(), path: path.clone(), kind: Kind::FirefoxPlaces }).unwrap();
        drop(live);
        assert_eq!(items, vec![
            Bookmark { title: "Mozilla".into(), url: "https://www.mozilla.org/".into(), folder: String::new() },
            Bookmark { title: String::new(), url: "https://untitled.test/".into(), folder: String::new() },
            Bookmark { title: "WAL".into(), url: "https://only-in-wal.test/".into(), folder: String::new() },
        ]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
