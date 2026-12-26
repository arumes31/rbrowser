//! A sign-in style popup against the real engine: `window.open` returns a window, the popup is
//! redirected, posts its result to `window.opener` and closes itself; the opener sees the message
//! and `closed`, and the tab goes away. POST forms with `target=_blank` (urlencoded and multipart)
//! submit in a new tab.
//! (Its own test binary: one embedded engine per process.)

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
            // Read the headers and, for a POST, the whole body.
            let mut data = Vec::new();
            let mut buf = [0u8; 65536];
            let mut need = None;
            loop {
                let n = stream.read(&mut buf).unwrap_or(0);
                data.extend_from_slice(&buf[..n]);
                if need.is_none() {
                    let text = String::from_utf8_lossy(&data).to_string();
                    if let Some(end) = text.find("\r\n\r\n") {
                        let length = text[..end].lines().find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0))).unwrap_or(0);
                        need = Some(end + 4 + length);
                    }
                }
                if n == 0 || need.is_some_and(|need| data.len() >= need) { break; }
            }
            let req = String::from_utf8_lossy(&data).to_string();
            if req.starts_with("POST /echo") {
                let body = req.split_once("\r\n\r\n").map_or("", |(_, body)| body);
                // A multipart body is reported by its part, so the title stays one line.
                let body = if req.to_ascii_lowercase().contains("content-type: multipart/form-data; boundary=") {
                    if body.contains("name=\"q\"\r\n\r\na b\r\n") { "multipart q=a b" } else if body.contains(&"x".repeat(13 << 20)) { "multipart 13 MiB" } else { "multipart without q" }
                } else { body };
                // The request identity Chrome gives a form POST: the form's page, not the new tab's about:blank.
                let header = |name: &str| req.lines().find_map(|line| line.to_ascii_lowercase().strip_prefix(name).map(|v| v.trim().to_string())).unwrap_or_default();
                let (site, origin, referer) = (header("sec-fetch-site:"), header("origin:"), header("referer:"));
                let page = format!("<!doctype html><title>echo {body} [{site} {origin} {referer}]</title>");
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}", page.len());
                continue;
            }
            if req.starts_with("GET /ref") {
                let header = |name: &str| req.lines().find_map(|line| line.to_ascii_lowercase().strip_prefix(name).map(|v| v.trim().to_string())).unwrap_or_default();
                let page = format!("<!doctype html><title>ref [{} {}]</title>", header("sec-fetch-site:"), header("referer:"));
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}", page.len());
                continue;
            }
            if req.starts_with("GET /login") {
                let _ = write!(stream, "HTTP/1.1 302 Found\r\nLocation: /callback\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                continue;
            }
            let page = if req.starts_with("GET /linknr") {
                "<!doctype html><title>linknr</title><body style='margin:0'><a href=/ref target=_blank rel=noreferrer style='display:block;width:100vw;height:100vh'>go</a>"
            } else if req.starts_with("GET /link") {
                "<!doctype html><title>link</title><body style='margin:0'><a href=/ref target=_blank style='display:block;width:100vw;height:100vh'>go</a>"
            } else if req.starts_with("GET /formbig") {
                "<!doctype html><title>formbig</title><body style='margin:0'><form method=post enctype=multipart/form-data action=/echo target=_blank>\
                 <input type=hidden name=q><button style='display:block;width:100vw;height:100vh'>send</button></form>\
                 <script>document.forms[0].q.value = 'x'.repeat(13 << 20)</script>"
            } else if req.starts_with("GET /formmp") {
                "<!doctype html><title>formmp</title><body style='margin:0'><form method=post enctype=multipart/form-data action=/echo target=_blank>\
                 <input type=hidden name=q value='a b'><button style='display:block;width:100vw;height:100vh'>send</button></form>"
            } else if req.starts_with("GET /form") {
                "<!doctype html><title>form</title><body style='margin:0'><form method=post action=/echo target=_blank>\
                 <input type=hidden name=q value='a b'><button style='display:block;width:100vw;height:100vh'>send</button></form>"
            } else if req.starts_with("GET /callback") {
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

    app.open_url_in_active(&format!("{base}form"));
    wait("form page shown", &mut app, &mut frame, &|a| a.active_title() == "form" && a.active_has_picture());
    frame(&mut app, vec![Event::PointerMoved(pos), button(true)]);
    frame(&mut app, vec![button(false)]);
    wait("POST submitted in a new tab", &mut app, &mut frame,
        &|a| a.tab_summary().len() == 2 && a.active_title() == format!("echo q=a+b [same-origin {} {base}form]", base.trim_end_matches('/')));

    app.open_url_in_active(&format!("{base}formmp"));
    wait("multipart form page shown", &mut app, &mut frame, &|a| a.active_title() == "formmp" && a.active_has_picture());
    frame(&mut app, vec![Event::PointerMoved(pos), button(true)]);
    frame(&mut app, vec![button(false)]);
    wait("multipart POST submitted in a new tab", &mut app, &mut frame,
        &|a| a.tab_summary().len() == 3 && a.active_title() == format!("echo multipart q=a b [same-origin {} {base}formmp]", base.trim_end_matches('/')));

    // A link into a new tab is the opener's request too; rel=noreferrer sends no Referer (and,
    // a shortcut, no initiator: Chrome says same-origin here).
    for (page, tabs, site) in [("link", 4, format!("same-origin {base}link")), ("linknr", 5, "none ".to_string())] {
        app.open_url_in_active(&format!("{base}{page}"));
        wait("link page shown", &mut app, &mut frame, &|a| a.active_title() == page && a.active_has_picture());
        frame(&mut app, vec![Event::PointerMoved(pos), button(true)]);
        frame(&mut app, vec![button(false)]);
        wait("link opened in a new tab", &mut app, &mut frame,
            &|a| a.tab_summary().len() == tabs && a.active_title() == format!("ref [{site}]"));
    }

    // A body too big for one CDP message opens on the opener's thread, and the opener stays.
    app.open_url_in_active(&format!("{base}formbig"));
    wait("big form page shown", &mut app, &mut frame, &|a| a.active_title() == "formbig" && a.active_has_picture());
    frame(&mut app, vec![Event::PointerMoved(pos), button(true)]);
    frame(&mut app, vec![button(false)]);
    wait("13 MiB multipart POST submitted in a new tab", &mut app, &mut frame,
        &|a| a.tab_summary().len() == 6 && a.active_title() == format!("echo multipart 13 MiB [same-origin {} {base}formbig]", base.trim_end_matches('/')));
}
