//! Headless self-check: boot the embedded engine, open a page, get a title and a decoded frame,
//! and check that input reaches the page.

use rbrowser::cdp::{self, Incoming};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const PAGE: &str = "data:text/html,<title>Hello rBrowser</title><body style='margin:0;height:3000px'>\
<button id=b style='position:absolute;left:0;top:0;width:200px;height:100px' \
onclick=\"document.title='clicked'\">x</button></body>";

fn wait_for(rx: &std::sync::mpsc::Receiver<Incoming>, what: &str, mut f: impl FnMut(&Incoming) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(Incoming::Closed(why)) => panic!("engine closed: {why}"),
            Ok(m) if f(&m) => return,
            _ => {}
        }
    }
    panic!("timed out waiting for {what}");
}

fn response(rx: &std::sync::mpsc::Receiver<Incoming>, id: u64) -> Value {
    let mut out = Value::Null;
    wait_for(rx, "response", |m| match m {
        Incoming::Msg(v) if v["id"].as_u64() == Some(id) => {
            out = v.clone();
            true
        }
        _ => false,
    });
    out
}

#[test]
fn engine_renders_and_takes_input() {
    let engine = rbrowser::engine::start(None).expect("engine starts");
    // Without the token, other local programs and web pages can't drive the engine.
    let anonymous = tungstenite::connect(format!("ws://127.0.0.1:{}/devtools/browser", engine.port));
    assert!(anonymous.is_err(), "CDP without the bearer token must be refused");
    let (cdp, rx) = cdp::connect(engine.port, &engine.token, Default::default(), || {}).expect("CDP connects");

    let id = cdp.send("Target.createTarget", json!({ "url": "about:blank" }), None);
    let target = response(&rx, id)["result"]["targetId"].as_str().unwrap().to_string();
    let id = cdp.send("Target.attachToTarget", json!({ "targetId": target, "flatten": true }), None);
    let session = response(&rx, id)["result"]["sessionId"].as_str().unwrap().to_string();
    let s = Some(session.as_str());
    cdp.send("Page.enable", json!({}), s);
    cdp.send("Emulation.setDeviceMetricsOverride", json!({ "width": 800, "height": 600, "deviceScaleFactor": 1, "mobile": false }), s);
    cdp.send("Page.navigate", json!({ "url": PAGE }), s);
    wait_for(&rx, "title", |m| matches!(m, Incoming::Msg(v) if v["method"] == "Target.targetInfoChanged" && v["params"]["targetInfo"]["title"] == "Hello rBrowser"));

    cdp.send("Page.startScreencast", json!({ "format": "jpeg", "quality": 80 }), s);
    wait_for(&rx, "frame", |m| matches!(m, Incoming::Frame(f) if f.width == 800 && f.height == 600 && f.rgba.len() == 800 * 600 * 4));

    for kind in ["mousePressed", "mouseReleased"] {
        cdp.send("Input.dispatchMouseEvent", json!({ "type": kind, "x": 50, "y": 50, "button": "left", "clickCount": 1 }), s);
    }
    std::thread::sleep(Duration::from_millis(300));
    let id = cdp.send("Runtime.evaluate", json!({ "expression": "document.title", "returnByValue": true }), s);
    assert_eq!(response(&rx, id)["result"]["result"]["value"], "clicked", "click should reach the button");

    cdp.send("Input.dispatchMouseEvent", json!({ "type": "mouseWheel", "x": 300, "y": 300, "deltaX": 0, "deltaY": 400 }), s);
    std::thread::sleep(Duration::from_millis(500));
    let id = cdp.send("Runtime.evaluate", json!({ "expression": "scrollY", "returnByValue": true }), s);
    let scrolled = response(&rx, id)["result"]["result"]["value"].as_f64().unwrap_or(0.0);
    assert!(scrolled > 0.0, "wheel should scroll the page, scrollY = {scrolled}");

    // Each tab is its own connection and engine thread: a busy page does not hold up another tab.
    let id = cdp.send("Target.createTarget", json!({ "url": "about:blank" }), None);
    let second = response(&rx, id)["result"]["targetId"].as_str().unwrap().to_string();
    let id = cdp.send("Target.attachToTarget", json!({ "targetId": second, "flatten": true }), None);
    let second_session = response(&rx, id)["result"]["sessionId"].as_str().unwrap().to_string();
    let busy = cdp.send("Runtime.evaluate", json!({ "expression": "{ const t = Date.now(); while (Date.now() - t < 1500); 1 }" }), s);
    std::thread::sleep(Duration::from_millis(100));
    let asked = Instant::now();
    let id = cdp.send("Runtime.evaluate", json!({ "expression": "2", "returnByValue": true }), Some(&second_session));
    assert_eq!(response(&rx, id)["result"]["result"]["value"], 2.0);
    assert!(asked.elapsed() < Duration::from_millis(700), "the second tab waited {:?} for the busy one", asked.elapsed());
    response(&rx, busy);
    cdp.send("Target.closeTarget", json!({ "targetId": second }), None);
    wait_for(&rx, "second tab destroyed", |m| matches!(m, Incoming::Msg(v) if v["method"] == "Target.targetDestroyed" && v["params"]["targetId"] == second.as_str()));
    let id = cdp.send("Runtime.evaluate", json!({ "expression": "3", "returnByValue": true }), s);
    assert_eq!(response(&rx, id)["result"]["result"]["value"], 3.0, "the first tab outlives the second");

    // window.open() in a click opens a target with the page as opener, on its connection
    // (a target=_blank link is a Page.windowOpen event instead, see popup_thread_e2e.rs).
    let link = "data:text/html,<title>links</title><body style='margin:0'><button onclick='window.open()' \
        style='position:absolute;left:0;top:0;width:200px;height:100px;display:block'>new</button></body>";
    cdp.send("Page.navigate", json!({ "url": link }), s);
    wait_for(&rx, "link page", |m| matches!(m, Incoming::Msg(v) if v["method"] == "Target.targetInfoChanged" && v["params"]["targetInfo"]["title"] == "links"));
    for kind in ["mousePressed", "mouseReleased"] {
        cdp.send("Input.dispatchMouseEvent", json!({ "type": kind, "x": 50, "y": 50, "button": "left", "clickCount": 1 }), s);
    }
    let mut popup = String::new();
    wait_for(&rx, "popup target", |m| match m {
        Incoming::Msg(v) if v["method"] == "Target.targetCreated" && v["params"]["targetInfo"]["openerId"] == target.as_str() => {
            popup = v["params"]["targetInfo"]["targetId"].as_str().unwrap_or_default().to_string();
            true
        }
        _ => false,
    });
    let id = cdp.send("Target.attachToTarget", json!({ "targetId": popup, "flatten": true }), None);
    let popup_session = response(&rx, id)["result"]["sessionId"].as_str().unwrap().to_string();
    let id = cdp.send("Runtime.evaluate", json!({ "expression": "location.href", "returnByValue": true }), Some(&popup_session));
    assert_eq!(response(&rx, id)["result"]["result"]["value"], "about:blank");
    let id = cdp.send("Runtime.evaluate", json!({ "expression": "document.title", "returnByValue": true }), s);
    assert_eq!(response(&rx, id)["result"]["result"]["value"], "links", "the opener stays on its page");

    // A synchronous XHR on a pooled connection answers at once. It used to wait 30-60 s on the
    // Chrome-like transport: the pooled connection was driven by the page thread it blocked.
    let port = keep_alive_server();
    cdp.send("Page.navigate", json!({ "url": format!("http://127.0.0.1:{port}/") }), s);
    let deadline = Instant::now() + Duration::from_secs(20);
    let title = loop {
        std::thread::sleep(Duration::from_millis(200));
        let id = cdp.send("Runtime.evaluate", json!({ "expression": "document.title", "returnByValue": true }), s);
        let title = response(&rx, id)["result"]["result"]["value"].as_str().unwrap_or_default().to_string();
        if title.starts_with("sync") || Instant::now() > deadline {
            break title;
        }
    };
    assert_eq!(title, "sync pong fast");
}

/// HTTP/1.1 server that keeps connections open: `/` runs a fetch, then a synchronous XHR.
fn keep_alive_server() -> u16 {
    use std::io::{Read, Write};
    const PAGE: &str = "<title>xhr</title><script>fetch('/data').then(r => r.text()).then(() => setTimeout(() => {\
        const t = performance.now(); const x = new XMLHttpRequest(); x.open('GET', '/data', false); x.send();\
        document.title = 'sync ' + x.responseText + (performance.now() - t < 3000 ? ' fast' : ' slow'); }, 50));</script>";
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            std::thread::spawn(move || {
                let mut stream = stream;
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                while let Ok(n) = stream.read(&mut chunk) {
                    if n == 0 { return; }
                    buf.extend_from_slice(&chunk[..n]);
                    while let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&buf[..end]).to_string();
                        buf.drain(..end + 4);
                        let (body, kind) = if head.starts_with("GET /data") { ("pong", "text/plain") } else { (PAGE, "text/html") };
                        let reply = format!("HTTP/1.1 200 OK\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: keep-alive\r\n\r\n{body}", body.len());
                        if stream.write_all(reply.as_bytes()).is_err() { return; }
                    }
                }
            });
        }
    });
    port
}
