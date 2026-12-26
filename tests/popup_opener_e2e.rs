//! A sign-in style popup against the real engine: `window.open` returns a window, the popup is
//! redirected, posts its result to `window.opener` and closes itself; the opener sees the message
//! and `closed`, and the tab goes away. (Its own test binary: one embedded engine per process.)

use eframe::egui::{self, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, vec2};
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
            if req.starts_with("GET /login") {
                let _ = write!(stream, "HTTP/1.1 302 Found\r\nLocation: /callback\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                continue;
            }
            let page = if req.starts_with("GET /callback") {
                "<!doctype html><title>callback</title><script>\
                 opener.postMessage('token-' + (opener !== null), location.origin);\
                 setTimeout(() => close(), 300);</script>"
            } else {
                "<!doctype html><title>app</title><body style='margin:0'>\
                 <button style='display:block;width:100vw;height:100vh' onclick=\"\
                 const w = window.open('/login'); let got = 'none';\
                 addEventListener('message', e => { if (e.source === w) got = e.data; });\
                 const t = setInterval(() => { if (w.closed) { clearInterval(t); document.title = 'done ' + got; } }, 50);\
                 \">sign in</button>"
            };
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}", page.len());
        }
    });
    format!("http://127.0.0.1:{port}/")
}

#[test]
fn a_popup_posts_to_its_opener_and_closes_itself() {
    let base = serve();
    let interceptor = Arc::new(Interceptor::default());
    let engine = rbrowser::engine::start(None).expect("engine starts");
    let (cdp, rx) = cdp::connect(engine.port, &engine.token, interceptor.clone(), || {}).expect("CDP connects");
    let mut app = BrowserApp::new(cdp, rx, Some(format!("{base}app")), None, interceptor);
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
    let pos = Pos2::new(500.0, 400.0);
    let button = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };

    wait("app page shown", &mut app, &mut frame, &|a| a.active_title() == "app" && a.active_has_picture());
    frame(&mut app, vec![Event::PointerMoved(pos), button(true)]);
    frame(&mut app, vec![button(false)]);
    wait("popup tab opened", &mut app, &mut frame, &|a| a.tab_summary().len() == 2);
    wait("popup closed itself and the opener got its message", &mut app, &mut frame,
        &|a| a.tab_summary().len() == 1 && a.active_title() == "done token-true");
}
