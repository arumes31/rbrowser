//! New windows against the real engine: a click on a `target=_blank` link opens a tab that shows
//! the page, and closing either the opener or the popup leaves the other working.
//! (Its own test binary: one embedded engine per process.)

use eframe::egui::{self, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, vec2};
use rbrowser::app::BrowserApp;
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
            let page = if req.starts_with("GET /links") {
                "<!doctype html><title>links</title><body style='margin:0'><a href='/popup' target=_blank \
                 style='display:block;width:100vw;height:100vh'>open</a>"
            } else if req.starts_with("GET /popup") {
                "<!doctype html><title>popup</title><p>new window</p>"
            } else {
                "<!doctype html><title>plain</title><p>hello</p>"
            };
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}", page.len());
        }
    });
    format!("http://127.0.0.1:{port}/")
}

#[test]
fn blank_links_open_tabs_that_outlive_each_other() {
    let base = serve();
    let interceptor = Arc::new(Interceptor::default());
    let engine = rbrowser::engine::start(None).expect("engine starts");
    let (cdp, rx) = cdp::connect(engine.port, &engine.token, interceptor.clone(), || {}).expect("CDP connects");
    let mut app = BrowserApp::new(cdp, rx, Some(format!("{base}links")), None, interceptor);
    let ctx = egui::Context::default();
    let mut frame = |app: &mut BrowserApp, events: Vec<Event>| {
        let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 700.0))), events, ..Default::default() };
        ctx.run_ui(input, |ui| app.show(ui)).textures_delta.clear();
        std::thread::sleep(Duration::from_millis(30));
    };
    let wait = |what: &str, app: &mut BrowserApp, frame: &mut dyn FnMut(&mut BrowserApp, Vec<Event>), ok: &dyn Fn(&BrowserApp) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !ok(app) {
            assert!(Instant::now() < deadline, "timed out waiting for {what}: {:?} title {:?}", app.tab_summary(), app.active_title());
            frame(app, vec![]);
        }
    };
    let ctrl = |key| Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::CTRL };
    let pos = Pos2::new(500.0, 400.0);
    let button = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    let click = || [vec![Event::PointerMoved(pos), button(true)], vec![button(false)]];

    wait("link page shown", &mut app, &mut frame, &|a| a.active_title() == "links" && a.active_has_picture());
    for events in click() { frame(&mut app, events); }
    wait("popup tab shown", &mut app, &mut frame, &|a| a.tab_summary().len() == 2 && a.active_title() == "popup" && a.active_has_picture());

    // Closing the popup keeps the opener, which still navigates.
    frame(&mut app, vec![ctrl(Key::W)]);
    wait("back on the opener", &mut app, &mut frame, &|a| a.tab_summary().len() == 1 && a.active_title() == "links");
    for _ in 0..60 {
        frame(&mut app, vec![]); // past the connection's 1 s linger
    }
    assert_eq!(app.tab_summary().len(), 1);

    // A second popup, then closing the opener keeps the popup, which still navigates.
    for events in click() { frame(&mut app, events); }
    wait("second popup", &mut app, &mut frame, &|a| a.tab_summary().len() == 2 && a.active_title() == "popup");
    frame(&mut app, vec![ctrl(Key::Tab)]);
    wait("opener selected", &mut app, &mut frame, &|a| a.active_title() == "links");
    frame(&mut app, vec![ctrl(Key::W)]);
    wait("popup left", &mut app, &mut frame, &|a| a.tab_summary().len() == 1 && a.active_title() == "popup");
    for _ in 0..60 {
        frame(&mut app, vec![]);
    }
    app.open_url_in_active(&format!("{base}plain"));
    wait("popup navigates", &mut app, &mut frame, &|a| a.active_title() == "plain");
}
