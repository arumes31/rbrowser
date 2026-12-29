// Bulk crawl for finding engine bugs across many sites (driven by a process pool, see
// docs/ROADMAP.md). Reads "idx<TAB>url" lines from CRAWL_JOBS, appends one JSON line per site to
// CRAWL_RESULTS, prints "@@START idx" before each site so the pool can name the site a crash or
// hang happened on. Exits 3 when the engine stops answering (an endless script), 4 when it closes.
mod sampler;

use rbrowser::blocker::Blocker;
use rbrowser::cdp::{self, Incoming};
use rbrowser::intercept::Interceptor;
use serde_json::{Value, json};
use std::io::Write;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[repr(C)]
#[derive(Default)]
struct MemCounters {
    cb: u32,
    page_faults: u32,
    peak_working_set: usize,
    working_set: usize,
    quota_peak_paged: usize,
    quota_paged: usize,
    quota_peak_nonpaged: usize,
    quota_nonpaged: usize,
    pagefile: usize,
    peak_pagefile: usize,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentProcess() -> isize;
    fn K32GetProcessMemoryInfo(process: isize, counters: *mut MemCounters, cb: u32) -> i32;
}

/// (working set, committed private bytes) of this process in MB.
fn mem_mb() -> (u64, u64) {
    let mut c = MemCounters { cb: std::mem::size_of::<MemCounters>() as u32, ..Default::default() };
    // SAFETY: plain out-parameter call on the current process pseudo-handle.
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
    ((c.working_set >> 20) as u64, (c.pagefile >> 20) as u64)
}

/// Share of sampled pixels that differ from the most common colour: near 0 means a blank page.
fn ink(f: &cdp::Frame) -> f64 {
    let mut counts = std::collections::HashMap::<[u8; 3], u32>::new();
    let px: Vec<[u8; 3]> = f.rgba.chunks_exact(4).step_by(13).map(|p| [p[0], p[1], p[2]]).collect();
    for p in &px {
        *counts.entry(*p).or_default() += 1;
    }
    let Some((bg, _)) = counts.iter().max_by_key(|(_, n)| **n) else { return 0.0 };
    let differ = px.iter().filter(|p| (0..3).any(|i| p[i].abs_diff(bg[i]) > 24)).count();
    differ as f64 / px.len().max(1) as f64
}

#[derive(Default)]
struct Seen {
    exceptions: Vec<String>,
    console: Vec<String>,
    status: Value,
    doc_url: Value,
    nav_error: Value,
}

fn handle(v: &Value, session: &str, s: &mut Seen) {
    if v["sessionId"] != session {
        return;
    }
    let p = &v["params"];
    match v["method"].as_str() {
        Some("Runtime.exceptionThrown") => {
            let d = &p["exceptionDetails"];
            s.exceptions.push(first_line(d["exception"]["description"].as_str().or(d["text"].as_str()).unwrap_or("?")));
        }
        Some("Runtime.consoleAPICalled") if p["type"] == "error" => {
            let args = p["args"].as_array().map(|a| a.iter().take(3).map(|a| a["value"].as_str().map(String::from).or(a["description"].as_str().map(String::from)).unwrap_or_else(|| a["value"].to_string())).collect::<Vec<_>>().join(" "));
            s.console.push(first_line(&args.unwrap_or_default()));
        }
        Some("Network.responseReceived") if p["type"] == "Document" && s.status.is_null() => {
            s.status = p["response"]["status"].clone();
            s.doc_url = p["response"]["url"].clone();
        }
        Some("Network.loadingFailed") if p["type"] == "Document" && s.nav_error.is_null() => {
            s.nav_error = p["errorText"].clone();
        }
        _ => {}
    }
}

fn first_line(s: &str) -> String {
    s.lines().next().unwrap_or("").chars().take(200).collect()
}

#[test]
#[ignore]
fn crawl() {
    let jobs: Vec<(u64, String)> = std::fs::read_to_string(std::env::var("CRAWL_JOBS").unwrap())
        .unwrap()
        .lines()
        .filter_map(|l| l.split_once('\t').map(|(i, u)| (i.parse().unwrap(), u.to_string())))
        .collect();
    let mut results = std::fs::OpenOptions::new().create(true).append(true).open(std::env::var("CRAWL_RESULTS").unwrap()).unwrap();
    let thumbs = std::env::var("CRAWL_THUMBS").ok().map(std::path::PathBuf::from);
    let profile = std::env::var("CRAWL_PROFILE").ok().map(std::path::PathBuf::from);
    let blocker = Blocker::open(profile.as_deref());
    let t = Instant::now();
    while profile.is_some() && !blocker.status.lock().unwrap().contains("rules") && t.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(100));
    }
    let interceptor = Arc::new(Interceptor { blocker: blocker.clone(), ..Default::default() });
    let engine = rbrowser::engine::start(None).unwrap();
    let (cdp, rx) = cdp::connect(engine.port, &engine.token, interceptor.clone(), || {}).unwrap();
    // CRAWL_SAMPLE=<file>: folded stacks of the page threads over the whole run. Each page has its
    // own connection thread, so the sampler moves to the newest one at every attach.
    let sample_file = std::env::var_os("CRAWL_SAMPLE");
    let mut sampler: Option<sampler::Sampler> = None;
    let mut write = |rec: Value| {
        writeln!(results, "{rec}").unwrap();
        results.flush().unwrap();
    };

    for (idx, url) in jobs {
        println!("@@START {idx}");
        let _ = std::io::stdout().flush();
        let started = Instant::now();
        let mut session = String::new();
        let mut seen = Seen::default();
        let mut frame: Option<cdp::Frame> = None;
        let mut frames = 0;
        let mut state = String::from("?");
        let mut complete_at: Option<f32> = None;
        let mut pending_eval = 0u64;
        let mut eval_sent = Instant::now();
        let mut last_answer = Instant::now();
        let mut nav_id = 0u64;
        let create = cdp.send("Target.createTarget", json!({ "url": "about:blank" }), None);
        let mut attach = 0;
        let deadline = started + Duration::from_secs(25);
        let mut closed: Option<String> = None;
        while Instant::now() < deadline && closed.is_none() {
            if complete_at.is_some_and(|c| started.elapsed().as_secs_f32() - c > 4.0) {
                break;
            }
            if !session.is_empty() && pending_eval == 0 && eval_sent.elapsed() > Duration::from_millis(800) {
                pending_eval = cdp.send("Runtime.evaluate", json!({ "expression": "document.readyState", "returnByValue": true }), Some(&session));
                eval_sent = Instant::now();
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
                        match &sampler {
                            Some(s) => s.retarget("obscura-cdp-conn"),
                            None if sample_file.is_some() => sampler = sampler::start("obscura-cdp-conn"),
                            None => {}
                        }
                        let s = Some(session.as_str());
                        cdp.send("Page.enable", json!({}), s);
                        cdp.send("Runtime.enable", json!({}), s);
                        cdp.send("Network.enable", json!({}), s);
                        cdp.send("Emulation.setDeviceMetricsOverride", json!({ "width": 1280, "height": 800, "deviceScaleFactor": 1, "mobile": false }), s);
                        if std::env::var_os("CRAWL_NOFETCH").is_none() {
                            cdp.send("Fetch.enable", json!({ "patterns": [{ "urlPattern": "*", "requestStage": "Request" }] }), s);
                        }
                        // CRAWL_NOCAST / CRAWL_NOFETCH: experiments that leave out the screencast or interception.
                        if std::env::var_os("CRAWL_NOCAST").is_none() {
                            cdp.send("Page.startScreencast", json!({ "format": "jpeg", "quality": 60 }), s);
                        }
                        nav_id = cdp.send("Page.navigate", json!({ "url": url }), s);
                    } else if nav_id != 0 && v["id"] == nav_id {
                        if let Some(e) = v["result"]["errorText"].as_str().or(v["error"]["message"].as_str()) {
                            seen.nav_error = json!(e);
                        }
                    } else if pending_eval != 0 && v["id"] == pending_eval {
                        pending_eval = 0;
                        last_answer = Instant::now();
                        state = v["result"]["result"]["value"].as_str().unwrap_or("?").to_string();
                        if state == "complete" && complete_at.is_none() {
                            complete_at = Some(started.elapsed().as_secs_f32());
                        }
                    } else {
                        handle(&v, &session, &mut seen);
                    }
                }
                Ok(Incoming::Closed(e)) => closed = Some(e),
                Err(_) => {}
            }
        }
        let mut facts = Value::Null;
        let mut unresponsive = false;
        if !session.is_empty() && closed.is_none() {
            let expr = "(() => { try { return { title: document.title.slice(0, 120), url: location.href.slice(0, 200), text: (document.body && document.body.innerText || '').length, elements: document.getElementsByTagName('*').length, imgs_ok: [...document.images].filter(i => i.complete && i.naturalWidth > 0).length, imgs: document.images.length, videos: document.querySelectorAll('video').length, iframes: document.querySelectorAll('iframe').length, head: (document.body && document.body.innerText || '').slice(0, 300) }; } catch (e) { return { factsError: String(e) }; } })()";
            let id = cdp.send("Runtime.evaluate", json!({ "expression": expr, "returnByValue": true }), Some(&session));
            let t = Instant::now();
            while t.elapsed() < Duration::from_secs(15) && closed.is_none() {
                match rx.recv_timeout(Duration::from_millis(100)) {
                    Ok(Incoming::Msg(v)) if v["id"] == id => {
                        facts = v["result"]["result"]["value"].clone();
                        break;
                    }
                    Ok(Incoming::Msg(v)) => handle(&v, &session, &mut seen),
                    Ok(Incoming::Frame(f)) => {
                        cdp.send("Page.screencastFrameAck", json!({ "sessionId": f.ack }), Some(&f.session));
                        if f.session == session {
                            frame = Some(f);
                        }
                    }
                    Ok(Incoming::Closed(e)) => closed = Some(e),
                    Err(_) => {}
                }
            }
            unresponsive = facts.is_null() && last_answer.elapsed() > Duration::from_secs(10);
        }
        let Seen { exceptions, console, status, doc_url, nav_error } = seen;
        let mut uniq: Vec<(String, u32)> = Vec::new();
        for e in &exceptions {
            match uniq.iter_mut().find(|(m, _)| m == e) {
                Some((_, n)) => *n += 1,
                None => uniq.push((e.clone(), 1)),
            }
        }
        let mut cuniq: Vec<String> = Vec::new();
        for c in &console {
            if !cuniq.contains(c) && cuniq.len() < 8 {
                cuniq.push(c.clone());
            }
        }
        let (ws, commit) = mem_mb();
        if let (Some(f), Some(dir)) = (&frame, &thumbs) {
            if let Some(img) = image::RgbaImage::from_raw(f.width as u32, f.height as u32, f.rgba.clone()) {
                let small = image::imageops::resize(&img, 320, (320 * f.height / f.width.max(1)) as u32, image::imageops::FilterType::Triangle);
                let _ = image::DynamicImage::ImageRgba8(small).to_rgb8().save(dir.join(format!("{idx}.jpg")));
            }
        }
        write(json!({
            "idx": idx, "url": url, "status": status, "doc_url": doc_url, "nav_error": nav_error,
            "state": state, "load_s": complete_at, "frames": frames, "ink": frame.as_ref().map(ink),
            "facts": facts, "exceptions": exceptions.len(), "ex": uniq.iter().take(12).map(|(m, n)| json!([m, n])).collect::<Vec<_>>(),
            "console_errors": console.len(), "ce": cuniq, "blocked": blocker.blocked_count(&session),
            "ws_mb": ws, "commit_mb": commit, "ms": started.elapsed().as_millis() as u64,
            "unresponsive": unresponsive, "closed": closed,
        }));
        if let Some(e) = closed {
            eprintln!("engine closed: {e}");
            std::process::exit(4);
        }
        if unresponsive {
            std::process::exit(3);
        }
        if !session.is_empty() {
            let target = session.trim_end_matches(|c: char| c == '-' || c.is_ascii_digit()).trim_end_matches("-session").to_string();
            cdp.send("Target.closeTarget", json!({ "targetId": target }), None);
        }
    }
    if let (Some(s), Some(path)) = (sampler, sample_file) {
        s.write(std::path::Path::new(&path));
    }
}
