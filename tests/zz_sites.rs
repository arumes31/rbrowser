// Site scoreboard (see docs/ROADMAP.md): loads well-known sites in the embedded engine with the
// ad blocker on, saves the last screencast frame and prints load metrics.
use rbrowser::blocker::Blocker;
use rbrowser::cdp::{self, Incoming};
use rbrowser::intercept::Interceptor;
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[test]
#[ignore]
fn sites() {
    let out = std::path::PathBuf::from(std::env::var("SWEEP_OUT").unwrap());
    let profile = std::env::var("SWEEP_PROFILE").ok().map(std::path::PathBuf::from);
    let sites: Vec<String> = std::env::var("SWEEP_SITES").unwrap().split(',').map(String::from).collect();
    let blocker = Blocker::open(profile.as_deref());
    let t = Instant::now();
    while profile.is_some() && !blocker.status.lock().unwrap().contains("rules") && t.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(100));
    }
    let interceptor = Arc::new(Interceptor { blocker: blocker.clone(), ..Default::default() });
    let engine = rbrowser::engine::start(None).unwrap();
    let (cdp, rx) = cdp::connect(engine.port, &engine.token, interceptor.clone(), || {}).unwrap();

    for (n, url) in sites.iter().enumerate() {
        let started = Instant::now();
        let mut session = String::new();
        let mut errors: Vec<String> = Vec::new();
        let mut frame: Option<cdp::Frame> = None;
        let mut frames = 0;
        let mut state = String::from("?");
        let mut complete_at: Option<Instant> = None;
        let mut pending_eval = 0u64;
        let mut last_eval = Instant::now();
        let create = cdp.send("Target.createTarget", json!({ "url": "about:blank" }), None);
        let mut attach = 0;
        let deadline = started + Duration::from_secs(25);
        while Instant::now() < deadline {
            if complete_at.is_some_and(|c| c.elapsed() > Duration::from_secs(4)) {
                break;
            }
            if !session.is_empty() && pending_eval == 0 && last_eval.elapsed() > Duration::from_millis(800) {
                pending_eval = cdp.send("Runtime.evaluate", json!({ "expression": "document.readyState", "returnByValue": true }), Some(&session));
                last_eval = Instant::now();
            }
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(Incoming::Frame(f)) => {
                    cdp.send("Page.screencastFrameAck", json!({ "sessionId": f.ack }), Some(&f.session));
                    if f.session == session {
                        frames += 1;
                        frame = Some(f);
                    }
                }
                Ok(Incoming::Msg(v)) => {
                    if v["id"] == create {
                        let target = v["result"]["targetId"].as_str().unwrap_or_default().to_string();
                        attach = cdp.send("Target.attachToTarget", json!({ "targetId": target, "flatten": true }), None);
                    } else if attach != 0 && v["id"] == attach {
                        session = v["result"]["sessionId"].as_str().unwrap_or_default().to_string();
                        let s = Some(session.as_str());
                        cdp.send("Page.enable", json!({}), s);
                        cdp.send("Runtime.enable", json!({}), s);
                        cdp.send("Emulation.setDeviceMetricsOverride", json!({ "width": 1280, "height": 800, "deviceScaleFactor": 1, "mobile": false }), s);
                        cdp.send("Fetch.enable", json!({ "patterns": [{ "urlPattern": "*", "requestStage": "Request" }] }), s);
                        cdp.send("Page.startScreencast", json!({ "format": "jpeg", "quality": 70 }), s);
                        if let Ok(path) = std::env::var("SWEEP_PRELOAD") {
                            // A script file that runs before the page's own scripts, in every document.
                            let source = std::fs::read_to_string(path).expect("SWEEP_PRELOAD file");
                            cdp.send("Page.addScriptToEvaluateOnNewDocument", json!({ "source": source }), s);
                        }
                        cdp.send("Page.navigate", json!({ "url": url }), s);
                    } else if pending_eval != 0 && v["id"] == pending_eval {
                        pending_eval = 0;
                        state = v["result"]["result"]["value"].as_str().unwrap_or("?").to_string();
                        if state == "complete" && complete_at.is_none() {
                            complete_at = Some(Instant::now());
                        }
                    } else if v["method"] == "Runtime.exceptionThrown" && v["sessionId"] == session.as_str() {
                        let d = &v["params"]["exceptionDetails"];
                        let text = d["exception"]["description"].as_str().or(d["text"].as_str()).unwrap_or("?");
                        errors.push(text.lines().next().unwrap_or("").chars().take(110).collect());
                    }
                }
                Ok(Incoming::Closed(e)) => panic!("engine closed: {e}"),
                Err(_) => {}
            }
        }
        let load = complete_at.map(|c| format!("{:.1}s", (c - started).as_secs_f32())).unwrap_or_else(|| format!("not complete ({state})"));
        // Final facts from the page.
        let mut facts = String::from("?");
        if !session.is_empty() {
            let expr0 = std::env::var("SWEEP_EXPR").ok();
            let expr = expr0.as_deref().unwrap_or("JSON.stringify({ title: document.title.slice(0, 50), url: location.href.slice(0, 60), text: (document.body && document.body.innerText || '').length, imgs: [...document.images].filter(i => i.complete && i.naturalWidth > 0).length + '/' + document.images.length, videos: document.querySelectorAll('video').length })");
            let id = cdp.send("Runtime.evaluate", json!({ "expression": expr, "returnByValue": true, "awaitPromise": true }), Some(&session));
            let t = Instant::now();
            while t.elapsed() < Duration::from_secs(30) {
                match rx.recv_timeout(Duration::from_millis(100)) {
                    Ok(Incoming::Msg(v)) if v["id"] == id => {
                        facts = v["result"]["result"]["value"].as_str().unwrap_or("?").to_string();
                        break;
                    }
                    Ok(Incoming::Frame(f)) => {
                        cdp.send("Page.screencastFrameAck", json!({ "sessionId": f.ack }), Some(&f.session));
                        if f.session == session {
                            frame = Some(f);
                        }
                    }
                    _ => {}
                }
            }
        }
        // Optional: keep taking frames for a while (video playback), counting them.
        let watch = std::env::var("SWEEP_WATCH_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(0u64);
        let (mut watched, t) = (0, Instant::now());
        while t.elapsed() < Duration::from_secs(watch) {
            if let Ok(Incoming::Frame(f)) = rx.recv_timeout(Duration::from_millis(100)) {
                cdp.send("Page.screencastFrameAck", json!({ "sessionId": f.ack }), Some(&f.session));
                if f.session == session {
                    watched += 1;
                    frame = Some(f);
                }
            }
        }
        if watch > 0 {
            println!("  watched {watch}s: {watched} frames ({:.1} fps)", watched as f64 / watch as f64);
        }
        if let Some(f) = &frame {
            if let Some(img) = image::RgbaImage::from_raw(f.width as u32, f.height as u32, f.rgba.clone()) {
                let small = image::imageops::resize(&img, 900, (900 * f.height / f.width.max(1)) as u32, image::imageops::FilterType::Triangle);
                let _ = image::DynamicImage::ImageRgba8(small).to_rgb8().save(out.join(format!("{n:02}.jpg")));
            }
        }
        let _ = std::fs::write(out.join(format!("{n:02}.facts.json")), &facts);
        let facts = if facts.len() > 1500 { format!("{}… ({} bytes, full text in {n:02}.facts.json)", &facts[..facts.char_indices().nth(1500).map_or(facts.len(), |(i, _)| i)], facts.len()) } else { facts };
        let mut uniq: Vec<String> = Vec::new();
        for e in &errors {
            if !uniq.contains(e) {
                uniq.push(e.clone());
            }
        }
        println!(
            "SITE {n:02} {url}\n  load={load} frames={frames} blocked={} errors={} facts={facts}\n  first errors: {:?}",
            blocker.blocked_count(&session),
            errors.len(),
            uniq.iter().take(3).collect::<Vec<_>>()
        );
        if !session.is_empty() {
            let target = session.trim_end_matches(|c: char| c == '-' || c.is_ascii_digit()).trim_end_matches("-session").to_string();
            cdp.send("Target.closeTarget", json!({ "targetId": target }), None);
        }
    }
}
