//! The ad blocker in the real engine: blocked requests fail, the page still loads, hiding rules apply.

use rbrowser::blocker::Blocker;
use rbrowser::cdp::{self, Incoming};
use rbrowser::intercept::Interceptor;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

const PAGE: &str = r#"<!doctype html><title>loading</title>
<div class="ad-box">ad</div><div class="content">content</div>
<script>window.adRan = false; window.xhr = 'pending';</script>
<script src="/ads/x.js"></script>
<script src="/lib/ok.js"></script>
<img src="/ads/banner.png">
<script>
  fetch('/ads/track').then(() => { xhr = 'loaded'; }, () => { xhr = 'blocked'; });
  addEventListener('load', () => { setTimeout(() => { document.title = 'done'; }, 50); });
</script>"#;

/// Serves PAGE at /, `window.okRan = true` at /lib/ok.js and `window.adRan = true` at /ads/x.js.
fn serve() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            let head = String::from_utf8_lossy(&buf[..n]);
            let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
            let (kind, body) = match path.as_str() {
                "/" => ("text/html", PAGE),
                "/lib/ok.js" => ("text/javascript", "window.okRan = true;"),
                "/ads/x.js" => ("text/javascript", "window.adRan = true;"),
                _ => ("text/plain", "x"),
            };
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    });
    format!("http://127.0.0.1:{port}/")
}

fn response(rx: &Receiver<Incoming>, id: u64) -> Value {
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        if let Ok(Incoming::Msg(v)) = rx.recv_timeout(Duration::from_millis(100)) {
            if v["id"] == id {
                return v;
            }
        }
    }
    panic!("no response to {id}");
}

#[test]
fn blocks_requests_and_the_page_still_loads() {
    let url = serve();
    let interceptor = Arc::new(Interceptor {
        blocker: Arc::new(Blocker::with_rules("/ads/*\n127.0.0.1##.ad-box")),
        ..Default::default()
    });
    let engine = rbrowser::engine::start(None).expect("engine starts");
    let (cdp, rx) = cdp::connect(engine.port, &engine.token, interceptor.clone(), || {}).expect("CDP connects");

    let id = cdp.send("Target.createTarget", json!({ "url": "about:blank" }), None);
    let target = response(&rx, id)["result"]["targetId"].as_str().unwrap().to_string();
    let id = cdp.send("Target.attachToTarget", json!({ "targetId": target, "flatten": true }), None);
    let session = response(&rx, id)["result"]["sessionId"].as_str().unwrap().to_string();
    let s = Some(session.as_str());
    cdp.send("Page.enable", json!({}), s);
    let id = cdp.send("Fetch.enable", json!({ "patterns": [{ "urlPattern": "*", "requestStage": "Request" }] }), s);
    response(&rx, id);
    let started = Instant::now();
    cdp.send("Page.navigate", json!({ "url": url }), s);

    let eval = |expr: &str| {
        let id = cdp.send("Runtime.evaluate", json!({ "expression": expr, "returnByValue": true }), s);
        response(&rx, id)["result"]["result"]["value"].clone()
    };
    while eval("document.title") != "done" {
        assert!(started.elapsed() < Duration::from_secs(20), "page never finished loading");
        std::thread::sleep(Duration::from_millis(50));
    }
    eprintln!("page with 4 subrequests loaded in {:?}", started.elapsed());
    assert_eq!(eval("[window.adRan, window.okRan, window.xhr].join()"), "false,true,blocked");
    assert_eq!(interceptor.blocker.blocked_count(&session), 3, "script, image and fetch");
    assert_eq!(interceptor.blocker.cosmetic_css(&url).as_deref(), Some(".ad-box{display:none!important}"));
}

