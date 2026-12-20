//! Tab unloading against the real engine: an idle background tab is unloaded, a tab with
//! unsent form input is kept, and selecting the unloaded tab loads its page again.
//! (Its own test binary: one embedded engine per process.)

use eframe::egui::{self, Event, Key, Modifiers, Pos2, RawInput, Rect, vec2};
use rbrowser::cdp;
use rbrowser::intercept::Interceptor;
use std::io::{Read, Write};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn serve() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let page = if req.starts_with("GET /form") {
                "<!doctype html><title>form</title><input id=q><script>setTimeout(() => document.getElementById('q').value = 'typed', 50)</script>"
            } else {
                "<!doctype html><title>plain</title><p>hello</p>"
            };
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}", page.len());
        }
    });
    format!("http://127.0.0.1:{port}/")
}

#[test]
fn idle_tabs_unload_and_come_back() {
    let base = serve();
    let interceptor = Arc::new(Interceptor::default());
    let engine = rbrowser::engine::start(None).expect("engine starts");
    let (cdp, rx) = cdp::connect(engine.port, &engine.token, interceptor.clone(), || {}).expect("CDP connects");
    let mut app = rbrowser::app::BrowserApp::new(cdp, rx, Some(format!("{base}plain")), None, interceptor);
    let ctx = egui::Context::default();
    let mut frame = |app: &mut rbrowser::app::BrowserApp, events: Vec<Event>| {
        let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 700.0))), events, ..Default::default() };
        ctx.run_ui(input, |ui| app.show(ui)).textures_delta.clear();
        std::thread::sleep(Duration::from_millis(30));
    };
    let wait = |what: &str, app: &mut rbrowser::app::BrowserApp, frame: &mut dyn FnMut(&mut rbrowser::app::BrowserApp, Vec<Event>), ok: &dyn Fn(&rbrowser::app::BrowserApp) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !ok(app) {
            assert!(Instant::now() < deadline, "timed out waiting for {what}: {:?} title {:?}", app.tab_summary(), app.active_title());
            frame(app, vec![]);
        }
    };
    let ctrl = |key| Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::CTRL };

    wait("plain page", &mut app, &mut frame, &|a| a.active_title() == "plain");
    // A second tab with typed input, opened by a link-style new tab and navigated.
    frame(&mut app, vec![ctrl(Key::T)]);
    wait("second tab attached", &mut app, &mut frame, &|a| a.tab_summary().len() == 2);
    app.open_url_in_active(&format!("{base}form"));
    wait("form page", &mut app, &mut frame, &|a| a.active_title() == "form");
    frame(&mut app, vec![ctrl(Key::Tab)]); // back to the plain tab; the form tab is now in the background
    wait("plain tab selected", &mut app, &mut frame, &|a| a.active_title() == "plain");
    frame(&mut app, vec![ctrl(Key::Tab)]); // and to the form tab, so the plain tab is in the background
    wait("form tab selected", &mut app, &mut frame, &|a| a.active_title() == "form");

    app.set_unload_after_minutes(15);
    app.age_background_tabs(Duration::from_secs(16 * 60));
    wait("plain tab unloaded", &mut app, &mut frame, &|a| a.tab_summary()[0].1);
    for _ in 0..30 {
        frame(&mut app, vec![]); // let targetDestroyed arrive: the tab must stay
    }
    assert_eq!(app.tab_summary().len(), 2, "the unloaded tab is kept");

    // Now the form tab goes to the background; its typed input keeps it loaded.
    frame(&mut app, vec![ctrl(Key::Tab)]);
    wait("plain page back", &mut app, &mut frame, &|a| a.active_title() == "plain" && !a.tab_summary()[0].1);
    app.age_background_tabs(Duration::from_secs(16 * 60));
    for _ in 0..60 {
        frame(&mut app, vec![]);
    }
    assert!(!app.tab_summary()[1].1, "a tab with unsent input must not unload: {:?}", app.tab_summary());
}
