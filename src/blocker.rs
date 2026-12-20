//! Ad and tracker blocker: EasyList + EasyPrivacy through Brave's `adblock` engine.
//! Network rules run on the CDP I/O thread (see `intercept.rs`); per-site hiding rules are
//! injected as CSS after each navigation.
//!
//! The lists are downloaded at runtime into `<profile>/adblock/` (they are GPL / CC BY-SA, so
//! they are not shipped in this repository) and refreshed weekly.

use crate::store;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime};

pub const LISTS: &[(&str, &str)] = &[
    ("easylist.txt", "https://easylist.to/easylist/easylist.txt"),
    ("easyprivacy.txt", "https://easylist.to/easylist/easyprivacy.txt"),
];
const REFRESH: Duration = Duration::from_secs(7 * 24 * 3600);

#[derive(Default, Serialize, Deserialize)]
pub struct Settings {
    pub disabled: bool,
    /// Sites (hostnames) where blocking is off.
    pub allow: Vec<String>,
}

#[derive(Default)]
pub struct Blocker {
    engine: RwLock<Option<adblock::Engine>>,
    enabled: AtomicBool,
    allow: RwLock<HashSet<String>>,
    /// Session -> URL of its current document, the "source" for rule matching.
    documents: Mutex<HashMap<String, String>>,
    /// Session -> its main frame id.
    main_frames: Mutex<HashMap<String, String>>,
    /// Session -> requests blocked on its current page.
    counts: Mutex<HashMap<String, u32>>,
    pub status: Mutex<String>,
    dir: Option<PathBuf>,
}

impl Blocker {
    /// Loads settings and cached lists, and refreshes stale lists in the background.
    pub fn open(profile: Option<&Path>) -> Arc<Self> {
        let dir = profile.map(|p| p.join("adblock"));
        let settings: Settings = dir.as_ref().map(|d| store::load(&d.join("settings.json"))).unwrap_or_default();
        let blocker = Arc::new(Self {
            enabled: AtomicBool::new(!settings.disabled),
            allow: RwLock::new(settings.allow.into_iter().collect()),
            dir,
            ..Default::default()
        });
        if blocker.dir.is_some() {
            let b = blocker.clone();
            std::thread::Builder::new().name("adblock-lists".into()).spawn(move || b.refresh(false)).ok();
        }
        blocker
    }

    /// For tests: an engine from rules given inline.
    pub fn with_rules(rules: &str) -> Self {
        let b = Self::default();
        b.enabled.store(true, Ordering::Relaxed);
        b.set_rules(&[rules.to_string()]);
        b
    }

    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub fn set_enabled(&self, on: bool) {
        self.enabled.store(on, Ordering::Relaxed);
        self.save();
    }

    pub fn site_allowed(&self, host: &str) -> bool {
        self.allow.read().map(|a| a.contains(host)).unwrap_or(false)
    }

    pub fn set_site_allowed(&self, host: &str, allowed: bool) {
        if let Ok(mut a) = self.allow.write() {
            if allowed { a.insert(host.to_string()) } else { a.remove(host) };
        }
        self.save();
    }

    pub fn blocked_count(&self, session: &str) -> u32 {
        self.counts.lock().ok().and_then(|c| c.get(session).copied()).unwrap_or(0)
    }

    fn save(&self) {
        let Some(dir) = &self.dir else { return };
        let mut allow: Vec<String> = self.allow.read().map(|a| a.iter().cloned().collect()).unwrap_or_default();
        allow.sort();
        let _ = store::save(&dir.join("settings.json"), &Settings { disabled: !self.enabled(), allow });
    }

    fn set_rules(&self, lists: &[String]) {
        let mut set = adblock::lists::FilterSet::new(false);
        for text in lists {
            set.add_filter_list(text.clone(), adblock::lists::ParseOptions::default());
        }
        let engine = adblock::Engine::new_with_filter_set(set);
        if let Ok(mut e) = self.engine.write() {
            *e = Some(engine);
        }
    }

    /// Downloads lists older than a week (or all, if `force`), then (re)builds the engine.
    pub fn refresh(&self, force: bool) {
        let Some(dir) = self.dir.clone() else { return };
        let _ = std::fs::create_dir_all(&dir);
        let mut failed = Vec::new();
        for (file, url) in LISTS {
            let path = dir.join(file);
            let fresh = std::fs::metadata(&path)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| SystemTime::now().duration_since(t).ok())
                .is_some_and(|age| age < REFRESH);
            if force || !fresh {
                self.set_status(format!("Downloading {file}…"));
                if let Err(e) = download(url, &path) {
                    failed.push(format!("{file}: {e}"));
                }
            }
        }
        let lists: Vec<String> = LISTS.iter().filter_map(|(f, _)| std::fs::read_to_string(dir.join(f)).ok()).collect();
        if lists.is_empty() {
            self.set_status(format!("No filter lists: {}", failed.join("; ")));
            return;
        }
        let rules = lists.iter().map(|l| l.lines().filter(|l| !l.starts_with('!') && !l.trim().is_empty()).count()).sum::<usize>();
        self.set_rules(&lists);
        self.set_status(if failed.is_empty() {
            format!("{rules} rules from EasyList and EasyPrivacy")
        } else {
            format!("{rules} rules (update failed: {})", failed.join("; "))
        });
    }

    fn set_status(&self, s: String) {
        if let Ok(mut st) = self.status.lock() {
            *st = s;
        }
    }

    /// A main frame committed. Obscura sends this after the page's first subrequests, so it only
    /// records the frame id and the post-redirect URL; the Document request starts a page.
    pub fn frame_committed(&self, session: &str, frame: &str, url: &str) {
        if let Ok(mut m) = self.main_frames.lock() {
            m.insert(session.to_string(), frame.to_string());
        }
        if let Ok(mut d) = self.documents.lock() {
            d.insert(session.to_string(), url.to_string());
        }
    }

    fn start_page(&self, session: &str, url: &str) {
        if let Ok(mut d) = self.documents.lock() {
            d.insert(session.to_string(), url.to_string());
        }
        if let Ok(mut c) = self.counts.lock() {
            c.insert(session.to_string(), 0);
        }
    }

    /// Decides a paused request. True means block it.
    pub fn should_block(&self, session: &str, params: &serde_json::Value) -> bool {
        let url = params["request"]["url"].as_str().unwrap_or_default();
        let kind = params["resourceType"].as_str().unwrap_or("Other");
        // shortcut: frames are never blocked, so ad iframes load (their ad scripts are still
        // checked); block them by frame URL if that turns out to matter.
        if kind == "Document" {
            let frame = params["frameId"].as_str().unwrap_or_default();
            let main = self.main_frames.lock().ok().and_then(|m| m.get(session).cloned());
            if main.is_none_or(|m| m == frame) {
                self.start_page(session, url);
            }
            return false;
        }
        if !self.enabled() {
            return false;
        }
        let source = self.documents.lock().ok().and_then(|d| d.get(session).cloned()).unwrap_or_else(|| url.to_string());
        if url::Url::parse(&source).ok().and_then(|u| u.host_str().map(|h| self.site_allowed(h))).unwrap_or(false) {
            return false;
        }
        let request_type = match kind {
            "Stylesheet" => "stylesheet",
            "Image" => "image",
            "Media" => "media",
            "Font" => "font",
            "Script" => "script",
            "XHR" | "Fetch" | "EventSource" => "xmlhttprequest",
            "WebSocket" => "websocket",
            "Ping" | "CSPViolationReport" => "ping",
            _ => "other",
        };
        let Ok(request) = adblock::request::Request::new(url, &source, request_type, params["request"]["method"].as_str().unwrap_or("GET")) else { return false };
        let blocked = self.engine.read().ok().and_then(|e| e.as_ref().map(|e| e.check_network_request(&request).should_block())).unwrap_or(false);
        if blocked {
            if let Ok(mut c) = self.counts.lock() {
                *c.entry(session.to_string()).or_default() += 1;
            }
        }
        blocked
    }

    /// CSS hiding this page's ad elements (site-specific rules), if any.
    pub fn cosmetic_css(&self, page_url: &str) -> Option<String> {
        if !self.enabled() {
            return None;
        }
        let host = url::Url::parse(page_url).ok()?.host_str()?.to_string();
        if self.site_allowed(&host) {
            return None;
        }
        let engine = self.engine.read().ok()?;
        let resources = engine.as_ref()?.url_cosmetic_resources(page_url);
        let selectors: Vec<&String> = resources.hide_selectors.iter().filter(|s| !resources.exceptions.contains(*s)).collect();
        if selectors.is_empty() {
            return None;
        }
        // One rule per selector: a single invalid selector would void a combined rule.
        Some(selectors.iter().map(|s| format!("{s}{{display:none!important}}")).collect::<Vec<_>>().join("\n"))
    }
}

/// A no-op stand-in for a blocked ad library that pages wait for, like uBlock Origin's redirects.
pub fn surrogate(url: &str) -> Option<&'static str> {
    let path = url.split(['?', '#']).next()?;
    // shortcut: only Google Publisher Tag, the one seen stalling pages; add others when a site needs them.
    (path.ends_with("/tag/js/gpt.js") || path.ends_with("/gpt/pubads_impl.js")).then_some(include_str!("surrogates/gpt.js"))
}

fn download(url: &str, path: &Path) -> Result<(), String> {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    let text = rt.block_on(async {
        let client = reqwest::Client::builder().timeout(Duration::from_secs(60)).build().map_err(|e| e.to_string())?;
        let resp = client.get(url).send().await.map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!("HTTP {}", resp.status()));
        }
        resp.text().await.map_err(|e| e.to_string())
    })?;
    if !text.starts_with("[Adblock") && !text.contains("\n||") {
        return Err("response is not a filter list".into());
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn req(url: &str, kind: &str) -> serde_json::Value {
        req_in(url, kind, "page-1")
    }

    fn req_in(url: &str, kind: &str, frame: &str) -> serde_json::Value {
        json!({ "request": { "url": url }, "resourceType": kind, "frameId": frame })
    }

    #[test]
    fn blocks_by_rules_with_exceptions_and_site_allowlist() {
        let b = Blocker::with_rules("||ads.example^\n/banner/*$image\n@@||ads.example/ok.js\nexample.com##.ad-box");
        b.frame_committed("s1", "page-1", "about:blank");
        assert!(!b.should_block("s1", &req("https://example.com/", "Document")));
        assert!(!b.should_block("s1", &req_in("https://ads.example/frame.html", "Document", "page-1.2")), "an iframe is not a new page");
        assert!(b.should_block("s1", &req("https://ads.example/x.js", "Script")));
        assert!(!b.should_block("s1", &req("https://ads.example/ok.js", "Script")), "exception rule");
        assert!(b.should_block("s1", &req("https://cdn.test/banner/1.png", "Image")));
        assert!(!b.should_block("s1", &req("https://cdn.test/banner/1.js", "Script")), "$image only");
        assert_eq!(b.blocked_count("s1"), 2);
        assert!(surrogate("https://securepubads.g.doubleclick.net/tag/js/gpt.js?x=1").is_some());
        assert!(surrogate("https://ads.example/x.js").is_none());
        assert_eq!(b.cosmetic_css("https://example.com/page").as_deref(), Some(".ad-box{display:none!important}"));

        b.set_site_allowed("example.com", true);
        assert!(!b.should_block("s1", &req("https://ads.example/x.js", "Script")));
        assert!(b.cosmetic_css("https://example.com/").is_none());
        b.set_site_allowed("example.com", false);

        // A new page resets the count.
        b.should_block("s1", &req("https://example.com/2", "Document"));
        assert_eq!(b.blocked_count("s1"), 0);
        b.set_enabled(false);
        assert!(!b.should_block("s1", &req("https://ads.example/x.js", "Script")));
    }
}
