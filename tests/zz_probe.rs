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
    let engine = rbrowser::engine::start(None).expect("engine starts");
    let (cdp, rx) = cdp::connect(engine.port, &engine.token, std::sync::Arc::new(rbrowser::intercept::Interceptor::default()), || {}).expect("CDP connects");
    let mut last = None;
    let mut frames = 0;
    let mut wait = |id: u64, last: &mut Option<cdp::Frame>, frames: &mut usize, until: Instant| -> Value {
        while Instant::now() < until {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(Incoming::Frame(f)) => {
                    cdp.send("Page.screencastFrameAck", json!({ "sessionId": f.ack }), Some(&f.session));
                    *frames += 1;
                    *last = Some(f);
                }
                Ok(Incoming::Msg(v)) if id != 0 && v["id"].as_u64() == Some(id) => return v,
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
    let s = Some(session.as_str());
    cdp.send("Page.enable", json!({}), s);
    cdp.send("Emulation.setDeviceMetricsOverride", json!({ "width": 1280, "height": 800, "deviceScaleFactor": 1, "mobile": false }), s);
    if std::env::var("PROBE_NOCAST").is_err() {
        cdp.send("Page.startScreencast", json!({ "format": "jpeg", "quality": 80 }), s);
    }
    if std::env::var("PROBE_INTERCEPT").is_ok() {
        cdp.send("Fetch.enable", json!({ "patterns": [{ "urlPattern": "*", "requestStage": "Request" }] }), s);
    }
    if let Ok(path) = std::env::var("PROBE_PRELOAD") {
        cdp.send("Page.addScriptToEvaluateOnNewDocument", json!({ "source": std::fs::read_to_string(path).unwrap() }), s);
    }
    cdp.send("Page.navigate", json!({ "url": url }), s);
    wait(0, &mut last, &mut frames, Instant::now() + Duration::from_secs(secs));
    println!("screencast frames: {frames}");
    println!("sound tracks playing: {:?}", rbrowser_media::audio::output().map(|m| m.playing()));
    let id = cdp.send("Runtime.evaluate", json!({ "expression": expr, "returnByValue": true, "awaitPromise": true }), s);
    println!("expr: {}", wait(id, &mut last, &mut frames, soon())["result"]["result"]["value"]);
    if let Some(f) = &last {
        image::RgbaImage::from_raw(f.width as u32, f.height as u32, f.rgba.clone()).unwrap().save(out.join("screencast.png")).unwrap();
    }
    let id = cdp.send("Page.captureScreenshot", json!({ "format": "png" }), s);
    let shot = wait(id, &mut last, &mut frames, soon());
    let png = base64::engine::general_purpose::STANDARD.decode(shot["result"]["data"].as_str().unwrap_or_default()).unwrap_or_default();
    std::fs::write(out.join("capture.png"), png).unwrap();
}
