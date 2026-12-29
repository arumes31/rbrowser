//! A real extension and a userscript running in the real engine, driven by the real UI code.

use eframe::egui::{self, Pos2, RawInput, Rect, vec2};
use rbrowser::app::BrowserApp;
use rbrowser::intercept::Interceptor;
use rbrowser::{cdp, engine};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

const PAGE: &str = "<!doctype html><title>start</title><body>page</body><script>
  // A hostile page forging an add-on call without the secret.
  try { __obscura_binding_called('__rb_ext', JSON.stringify({ s: 'guess', kind: 'call', id: 1,
    ext: 'demo@rbrowser.test', api: 'storage.set', args: [{ evil: 1 }] })); } catch (e) {}
  try { globalThis.__obscura_binding_called = function () {}; } catch (e) {}
</script>";

const CONTENT_SCRIPT: &str = r#"
(async () => {
  const color = getComputedStyle(document.body).color;
  await browser.storage.local.set({ n: 41 });
  const { n } = await browser.storage.local.get('n');
  const file = await (await fetch(browser.runtime.getURL('data.txt'))).text();
  const leaked = typeof window.__rb_ext + '/' + typeof window.browser + '/' + typeof window.GM_getValue;
  const us = document.documentElement.dataset.us;
  document.title = ['ok', color, n + 1, file.trim(), leaked, browser.i18n.getMessage('hello', 'X'), us].join('|');
})().catch((e) => { document.title = 'err:' + e; });
"#;

const USERSCRIPT: &str = "// ==UserScript==
// @name     Counter
// @namespace test
// @match    http://127.0.0.1/*
// @run-at   document-end
// ==/UserScript==
GM_setValue('count', GM_getValue('count', 0) + 1);
document.documentElement.dataset.us = 'us' + GM_getValue('count') + typeof GM_xmlhttpRequest;
";

/// Serves PAGE on a loopback port; returns the URL.
fn serve_page() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{PAGE}", PAGE.len());
        }
    });
    format!("http://127.0.0.1:{port}/page.html")
}

fn write(dir: &Path, name: &str, text: &str) {
    std::fs::create_dir_all(dir.join(name).parent().unwrap()).unwrap();
    std::fs::write(dir.join(name), text).unwrap();
}

#[test]
fn extension_and_userscript_run_in_the_engine() {
    let root = std::env::temp_dir().join(format!("rbrowser-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let ext = root.join("demo-ext");
    write(&ext, "manifest.json", r#"{ "manifest_version": 2, "name": "Demo", "version": "1.0", "default_locale": "en",
        "browser_specific_settings": { "gecko": { "id": "demo@rbrowser.test" } },
        "content_scripts": [{ "matches": ["http://127.0.0.1/*"], "js": ["cs.js"], "css": ["cs.css"] }] }"#);
    write(&ext, "_locales/en/messages.json", r#"{ "hello": { "message": "Hi $1" } }"#);
    write(&ext, "cs.js", CONTENT_SCRIPT);
    write(&ext, "cs.css", "body { color: rgb(1, 2, 3) }");
    write(&ext, "data.txt", "filedata\n");
    write(&root, "counter.user.js", USERSCRIPT);

    let profile = root.join("profile");
    {
        let mut addons = rbrowser::addons::Addons::open(Some(&profile));
        addons.install(&ext).expect("extension installs");
        addons.install(&root.join("counter.user.js")).expect("userscript installs");
    }

    let url = serve_page();
    let engine = engine::start(None).expect("engine starts");
    let interceptor = Arc::new(Interceptor::default());
    let (cdp, rx) = cdp::connect(engine.port, &engine.token, interceptor.clone(), || {}).expect("CDP connects");
    let mut app = BrowserApp::new(cdp, rx, Some(url), Some(profile), interceptor);
    let ctx = egui::Context::default();

    let deadline = Instant::now() + Duration::from_secs(30);
    let title = loop {
        let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 700.0))), ..Default::default() };
        ctx.run_ui(input, |ui| app.show(ui)).textures_delta.clear();
        let t = app.active_title().to_string();
        if t.starts_with("ok") || t.starts_with("err") || Instant::now() > deadline {
            break t;
        }
        std::thread::sleep(Duration::from_millis(30));
    };
    assert_eq!(title, "ok|rgb(1, 2, 3)|42|filedata|undefined/undefined/undefined|Hi X|us1function");

    let stored = app.addons_mut().storage_call("demo@rbrowser.test", "local", "get", &[Value::Null]).unwrap().0;
    assert_eq!(stored, json!({ "n": 41 }), "the page's forged call must not reach storage");
    let _ = std::fs::remove_dir_all(&root);
}
