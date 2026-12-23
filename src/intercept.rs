//! Answers `Fetch.requestPaused` on the CDP I/O thread: serves add-on files from their
//! reserved origin and lets everything else through. Every paused request must get an
//! answer, or the page hangs.

use crate::blocker::Blocker;
use std::sync::Arc;
use crate::addons::{EXT_ORIGIN_SUFFIX, safe_join};
use base64::Engine as _;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::RwLock;

#[derive(Default)]
pub struct Interceptor {
    /// Add-on origin host (`x1234…`) -> its folder.
    pub ext_dirs: RwLock<HashMap<String, PathBuf>>,
    pub blocker: Arc<Blocker>,
    /// Target id -> CDP session, for requests the engine hands over without a session.
    pub sessions: RwLock<HashMap<String, String>>,
}

impl Interceptor {
    /// The CDP command (method, params) that answers a `Fetch.requestPaused` event.
    pub fn answer(&self, session: &str, params: &Value) -> (&'static str, Value) {
        let id = params["requestId"].clone();
        let url = params["request"]["url"].as_str().unwrap_or_default();
        if let Some(response) = self.extension_file(url) {
            let (status, mime, body) = response;
            return (
                "Fetch.fulfillRequest",
                json!({
                    "requestId": id,
                    "responseCode": status,
                    "responseHeaders": [
                        { "name": "Content-Type", "value": mime },
                        { "name": "Access-Control-Allow-Origin", "value": "*" },
                        { "name": "Cache-Control", "value": "no-cache" },
                    ],
                    "body": base64::engine::general_purpose::STANDARD.encode(body),
                }),
            );
        }
        if self.blocker.should_block(session, params) {
            return ("Fetch.failRequest", json!({ "requestId": id, "errorReason": "BlockedByClient" }));
        }
        ("Fetch.continueRequest", json!({ "requestId": id }))
    }

    /// Answers a request the engine could not pause over CDP (a synchronous XMLHttpRequest
    /// blocks the page thread that forwards `Fetch.requestPaused`), with the same rules.
    pub fn answer_sync(&self, request: obscura_js::ops::InterceptedRequest) {
        use obscura_js::ops::InterceptResolution;
        let session = self.sessions.read().ok().and_then(|s| s.get(&request.page_id).cloned()).unwrap_or_default();
        let params = json!({
            "requestId": request.request_id,
            "request": { "url": request.url, "method": request.method },
            "resourceType": request.resource_type,
        });
        let (method, answer) = self.answer(&session, &params);
        let resolution = match method {
            "Fetch.fulfillRequest" => {
                let body_base64 = answer["body"].as_str().unwrap_or_default().to_string();
                let bytes = base64::engine::general_purpose::STANDARD.decode(&body_base64).unwrap_or_default();
                let headers = answer["responseHeaders"].as_array().into_iter().flatten()
                    .filter_map(|h| Some((h["name"].as_str()?.to_string(), h["value"].as_str()?.to_string())))
                    .collect();
                InterceptResolution::Fulfill {
                    status: answer["responseCode"].as_u64().unwrap_or(200) as u16,
                    headers,
                    body: String::from_utf8_lossy(&bytes).into_owned(),
                    body_base64,
                }
            }
            "Fetch.failRequest" => InterceptResolution::Fail { reason: "BlockedByClient".into() },
            _ => InterceptResolution::Continue { url: None, method: None, headers: None, body: None },
        };
        let _ = request.resolver.send(resolution);
    }

    fn extension_file(&self, url: &str) -> Option<(u16, &'static str, Vec<u8>)> {
        let parsed = url::Url::parse(url).ok()?;
        let host = parsed.host_str()?.strip_suffix(EXT_ORIGIN_SUFFIX)?;
        let Some(dir) = self.ext_dirs.read().ok()?.get(host).cloned() else {
            return Some((404, "text/plain", b"No such add-on".to_vec()));
        };
        let path = percent_decode(parsed.path());
        let file = safe_join(&dir, &path).filter(|p| p.is_file());
        Some(match file.and_then(|p| Some((std::fs::read(&p).ok()?, p))) {
            Some((bytes, p)) => (200, mime(&p), bytes),
            None => (404, "text/plain", b"Not found".to_vec()),
        })
    }
}

fn percent_decode(s: &str) -> String {
    percent_encoding::percent_decode_str(s).decode_utf8_lossy().into_owned()
}

fn mime(p: &std::path::Path) -> &'static str {
    match p.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase().as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "txt" => "text/plain; charset=utf-8",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serves_extension_files_and_nothing_outside() {
        let dir = std::env::temp_dir().join(format!("rbrowser-int-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("img")).unwrap();
        std::fs::write(dir.join("img/a b.svg"), "<svg/>").unwrap();
        let i = Interceptor::default();
        i.ext_dirs.write().unwrap().insert("xabc".into(), dir.clone());
        let ask = |url: &str| i.answer("s", &json!({ "requestId": "r1", "request": { "url": url } }));

        let (m, p) = ask("https://xabc.ext.rbrowser.invalid/img/a%20b.svg");
        assert_eq!((m, p["responseCode"].as_u64()), ("Fetch.fulfillRequest", Some(200)));
        assert_eq!(p["responseHeaders"][0]["value"], "image/svg+xml");
        assert_eq!(ask("https://xabc.ext.rbrowser.invalid/../../Windows/win.ini").1["responseCode"], 404);
        assert_eq!(ask("https://xabc.ext.rbrowser.invalid/%2e%2e/secret").1["responseCode"], 404);
        assert_eq!(ask("https://other.ext.rbrowser.invalid/x").1["responseCode"], 404);
        assert_eq!(ask("https://example.com/").0, "Fetch.continueRequest");
        let _ = std::fs::remove_dir_all(dir);
    }
}
