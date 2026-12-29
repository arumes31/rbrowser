//! Manual probe (ignored): open PROBE_URL, ack screencast frames for PROBE_SECS, then save
//! the last screencast frame and a fresh Page.captureScreenshot to PROBE_OUT, and print
//! the value of PROBE_EXPR. Compares what the screencast shows with what a capture shows.

use base64::Engine as _;
use rbrowser::cdp::{self, Incoming};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

#[test]
#[ignore]
fn probe() {
    let url = std::env::var("PROBE_URL").unwrap();
    let out = std::path::PathBuf::from(std::env::var("PROBE_OUT").unwrap());
    let secs: u64 = std::env::var("PROBE_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(15);
    let expr = std::env::var("PROBE_EXPR").unwrap_or_else(|_| "document.title".into());
    // PROBE_V8: V8 flags (e.g. --prof); they replace the engine's own, which V8 takes only once.
    if let Ok(flags) = std::env::var("PROBE_V8") {
        obscura_js::set_v8_flags(&flags);
    }
    let engine = rbrowser::engine::start(None).expect("engine starts");
    let (cdp, rx) = cdp::connect(engine.port, &engine.token, std::sync::Arc::new(rbrowser::intercept::Interceptor::default()), || {}).expect("CDP connects");
    let mut last = None;
    let mut frames = 0;
    // Composited like the window: a 60 Hz thread takes the video layer's pictures, as the window does.
    let layer = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let shown = std::sync::Arc::new(std::sync::Mutex::new((0u32, 0i64, Duration::ZERO, None::<Instant>)));
    let per_second = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(u32, i64)>::new()));
    let begun = Instant::now();
    {
        let (layer, shown, per_second) = (layer.clone(), shown.clone(), per_second.clone());
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_micros(std::env::var("PROBE_LAYER_US").ok().and_then(|s| s.parse().ok()).unwrap_or(16_667)));
            let Some(p) = rbrowser::media_backend::layer_picture(layer.load(std::sync::atomic::Ordering::Relaxed)) else { continue };
            let mut s = shown.lock().unwrap();
            if p.pts_us != s.1 {
                let now = Instant::now();
                if let Some(t) = s.3 { s.2 = s.2.max(now - t); }
                *s = (s.0 + 1, p.pts_us, s.2, Some(now));
                let sec = begun.elapsed().as_secs() as usize;
                let mut v = per_second.lock().unwrap();
                let len = v.len().max(sec + 1);
                v.resize(len, (0, 0));
                v[sec] = (v[sec].0 + 1, p.pts_us / 1000);
            }
        });
    }
    let net = std::env::var("PROBE_NET").ok();
    let errors = std::env::var("PROBE_ERRORS").is_ok();
    let log = std::env::var("PROBE_LOG").is_ok();
    // PROBE_FRAME_EXPR=<expression>: also evaluated in every other execution context (frames).
    let frame_expr = std::env::var("PROBE_FRAME_EXPR").ok();
    let contexts = std::rc::Rc::new(std::cell::RefCell::new(Vec::<(i64, String)>::new()));
    let contexts_w = contexts.clone();
    let started = Instant::now();
    // PROBE_PING=<expression>: evaluated every 2 s; the round trip shows when the page thread is blocked.
    let ping = std::env::var("PROBE_PING").is_ok();
    let ping_session = std::rc::Rc::new(std::cell::RefCell::new(None::<String>));
    let ping_session_w = ping_session.clone();
    let mut pings = std::collections::HashMap::<u64, Instant>::new();
    let mut next_ping = Instant::now();
    let mut wait = |id: u64, last: &mut Option<cdp::Frame>, frames: &mut usize, until: Instant| -> Value {
        while Instant::now() < until {
            if ping && Instant::now() >= next_ping && let Some(sess) = ping_session.borrow().as_deref() {
                pings.insert(cdp.send("Runtime.evaluate", json!({ "expression": std::env::var("PROBE_PING").unwrap(), "returnByValue": true }), Some(sess)), Instant::now());
                next_ping = Instant::now() + Duration::from_secs(2);
            }
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(Incoming::Frame(f)) => {
                    cdp.send("Page.screencastFrameAck", json!({ "sessionId": f.ack }), Some(&f.session));
                    *frames += 1;
                    if let Some(l) = f.layers.first() { layer.store(l.key, std::sync::atomic::Ordering::Relaxed); }
                    *last = Some(f);
                }
                Ok(Incoming::Msg(v)) if v["id"].as_u64().is_some_and(|i| pings.contains_key(&i)) => {
                    let sent = pings.remove(&v["id"].as_u64().unwrap()).unwrap();
                    println!("ping sent {:.1}s rtt {} ms {}", (sent - started).as_secs_f64(), sent.elapsed().as_millis(), v["result"]["result"]["value"].to_string().chars().take(300).collect::<String>());
                }
                Ok(Incoming::Msg(v)) if id != 0 && v["id"].as_u64() == Some(id) => return v,
                // PROBE_NET=<substring>: network events of matching URLs.
                Ok(Incoming::Msg(v)) if net.as_ref().is_some_and(|n| v["method"].as_str().is_some_and(|m| m.starts_with("Network.")) && v.to_string().contains(n.as_str())) => {
                    let p = &v["params"];
                    println!("net {:?} {} {} {} {} {}", started.elapsed(), v["method"], p["requestId"].as_str().unwrap_or(""), p["type"].as_str().unwrap_or(""), p["request"]["url"].as_str().or(p["response"]["url"].as_str()).unwrap_or("").chars().take(110).collect::<String>(), p["response"]["status"].as_i64().map(|s| s.to_string()).or(p["errorText"].as_str().map(String::from)).unwrap_or_default());
                    if let Some(body) = p["request"]["postData"].as_str() { println!("    postData {}", body.chars().take(3000).collect::<String>()); }
                }
                // PROBE_ERRORS=1: uncaught exceptions with where they were thrown, and console errors.
                Ok(Incoming::Msg(v)) if errors && v["method"] == "Runtime.exceptionThrown" => {
                    let d = &v["params"]["exceptionDetails"];
                    let text = d["exception"]["description"].as_str().or(d["text"].as_str()).unwrap_or("?");
                    println!("exception {}:{}:{} {}", d["url"].as_str().unwrap_or(""), d["lineNumber"], d["columnNumber"], text.chars().take(600).collect::<String>());
                }
                Ok(Incoming::Msg(v)) if errors && v["method"] == "Runtime.consoleAPICalled" && v["params"]["type"] == "error" => {
                    println!("console.error {}", v["params"]["args"].to_string().chars().take(600).collect::<String>());
                }
                Ok(Incoming::Msg(v)) if v["method"] == "Runtime.executionContextCreated" => {
                    let c = &v["params"]["context"];
                    contexts_w.borrow_mut().push((c["id"].as_i64().unwrap_or(0), c["origin"].as_str().unwrap_or("").to_string()));
                }
                // PROBE_LOG=1: exceptions and console messages of every frame.
                Ok(Incoming::Msg(v)) if log && matches!(v["method"].as_str(), Some("Runtime.exceptionThrown" | "Runtime.consoleAPICalled")) => {
                    let p = &v["params"];
                    let d = &p["exceptionDetails"];
                    let text = d["exception"]["description"].as_str().or(d["text"].as_str()).map(String::from)
                        .unwrap_or_else(|| p["args"].as_array().map(|a| a.iter().map(|x| x["value"].as_str().map(String::from).unwrap_or_else(|| x["description"].as_str().unwrap_or("").to_string())).collect::<Vec<_>>().join(" ")).unwrap_or_default());
                    println!("log {:?} {} {} {} {}", started.elapsed(), p["type"].as_str().unwrap_or("exception"), d["url"].as_str().unwrap_or(""), d["lineNumber"], text.chars().take(400).collect::<String>());
                }
                Ok(Incoming::Closed(e)) => panic!("closed: {e}"),
                _ => {}
            }
        }
        Value::Null
    };
    let soon = || Instant::now() + Duration::from_secs(30);
    let id = cdp.send("Target.createTarget", json!({ "url": "about:blank" }), None);
    let target = wait(id, &mut last, &mut frames, soon())["result"]["targetId"].as_str().unwrap().to_string();
    let id = cdp.send("Target.attachToTarget", json!({ "targetId": target, "flatten": true }), None);
    let session = wait(id, &mut last, &mut frames, soon())["result"]["sessionId"].as_str().unwrap().to_string();
    *ping_session_w.borrow_mut() = Some(session.clone());
    let s = Some(session.as_str());
    cdp.send("Page.enable", json!({}), s);
    if net.is_some() {
        cdp.send("Network.enable", json!({}), s);
    }
    if errors || log || frame_expr.is_some() {
        cdp.send("Runtime.enable", json!({}), s);
    }
    let width: u32 = std::env::var("PROBE_WIDTH").ok().and_then(|s| s.parse().ok()).unwrap_or(1280);
    let height: u32 = std::env::var("PROBE_HEIGHT").ok().and_then(|s| s.parse().ok()).unwrap_or(800);
    cdp.send("Emulation.setDeviceMetricsOverride", json!({ "width": width, "height": height, "deviceScaleFactor": 1, "mobile": false }), s);
    if std::env::var("PROBE_NOCAST").is_err() {
        cdp.send("Page.startScreencast", json!({ "format": "jpeg", "quality": 80, "rbrowserComposite": true }), s);
    }
    if std::env::var("PROBE_INTERCEPT").is_ok() {
        cdp.send("Fetch.enable", json!({ "patterns": [{ "urlPattern": "*", "requestStage": "Request" }] }), s);
    }
    if let Ok(path) = std::env::var("PROBE_PRELOAD") {
        cdp.send("Page.addScriptToEvaluateOnNewDocument", json!({ "source": std::fs::read_to_string(path).unwrap() }), s);
    }
    let nav = cdp.send("Page.navigate", json!({ "url": url }), s);
    // PROBE_HIDDEN=1: the tab is in the background, as the window sends it for an inactive tab.
    if std::env::var("PROBE_HIDDEN").is_ok() {
        cdp.send("Page.rbrowserSetHidden", json!({ "hidden": true }), s);
    }
    let until = Instant::now() + Duration::from_secs(secs);
    let reply = wait(nav, &mut last, &mut frames, until);
    println!("navigate reply after {:?}: {}", started.elapsed(), reply.to_string().chars().take(400).collect::<String>());
    wait(0, &mut last, &mut frames, until);
    println!("screencast frames: {frames}");
    let (n, _, gap, _) = *shown.lock().unwrap();
    println!("video layer pictures: {n} ({:.1}/s), longest gap {gap:?}", n as f64 / secs as f64);
    println!("per second (count, last pts ms): {:?}", per_second.lock().unwrap());
    println!("sound tracks playing: {:?}", rbrowser_media::audio::output().map(|m| m.playing()));
    let id = cdp.send("Runtime.evaluate", json!({ "expression": expr, "returnByValue": true, "awaitPromise": true }), s);
    println!("expr: {}", wait(id, &mut last, &mut frames, soon())["result"]["result"]["value"]);
    if let Some(fx) = &frame_expr {
        let list = contexts.borrow().clone();
        for (ctx, origin) in list {
            let id = cdp.send("Runtime.evaluate", json!({ "expression": fx, "returnByValue": true, "awaitPromise": true, "contextId": ctx }), s);
            let v = wait(id, &mut last, &mut frames, soon());
            println!("frame expr {ctx} {origin}: {}", v["result"]["result"]["value"].to_string().chars().take(3000).collect::<String>());
        }
    }
    if let Some(f) = &last {
        image::RgbaImage::from_raw(f.width as u32, f.height as u32, f.rgba.clone()).unwrap().save(out.join("screencast.png")).unwrap();
    }
    let id = cdp.send("Page.captureScreenshot", json!({ "format": "png" }), s);
    let shot = wait(id, &mut last, &mut frames, soon());
    let png = base64::engine::general_purpose::STANDARD.decode(shot["result"]["data"].as_str().unwrap_or_default()).unwrap_or_default();
    std::fs::write(out.join("capture.png"), png).unwrap();
}
