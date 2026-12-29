//! A sign-in style popup against the real engine: `window.open` returns a window, the popup is
//! redirected, posts its result to `window.opener` and closes itself; the opener sees the message
//! and `closed`, and the tab goes away. POST forms with `target=_blank` (urlencoded and multipart)
//! submit in a new tab.
//! (Its own test binary: one embedded engine per process.)

mod common;

use common::{frame, ok, serve, wait};
use eframe::egui::{self, Event, Modifiers, PointerButton, Pos2};
use rbrowser::app::BrowserApp;
use rbrowser::cdp;
use rbrowser::intercept::Interceptor;
use std::sync::Arc;

fn respond(req: &str) -> String {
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
        return ok("text/html", &page);
    }
    if req.starts_with("GET /ref") {
        let header = |name: &str| req.lines().find_map(|line| line.to_ascii_lowercase().strip_prefix(name).map(|v| v.trim().to_string())).unwrap_or_default();
        let page = format!("<!doctype html><title>ref [{} {}]</title>", header("sec-fetch-site:"), header("referer:"));
        return ok("text/html", &page);
    }
    if req.starts_with("GET /login") {
        return "HTTP/1.1 302 Found\r\nLocation: /callback\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string();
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
    ok("text/html", page)
}

#[test]
fn a_popup_posts_to_its_opener_and_closes_itself() {
    let base = serve(respond);
    let interceptor = Arc::new(Interceptor::default());
    let engine = rbrowser::engine::start(None).expect("engine starts");
    let (cdp, rx) = cdp::connect(engine.port, &engine.token, interceptor.clone(), || {}).expect("CDP connects");
    let mut app = BrowserApp::new(cdp, rx, Some(format!("{base}app")), None, interceptor);
    let ctx = egui::Context::default();
    let pos = Pos2::new(500.0, 400.0);
    let button = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };

    wait("app page shown", &ctx, &mut app, &|a| a.active_title() == "app" && a.active_has_picture());
    frame(&ctx, &mut app, vec![Event::PointerMoved(pos), button(true)]);
    frame(&ctx, &mut app, vec![button(false)]);
    wait("popup tab opened", &ctx, &mut app, &|a| a.tab_summary().len() == 2);
    wait("popup closed itself and the opener got its message", &ctx, &mut app,
        &|a| a.tab_summary().len() == 1 && a.active_title() == "done token-true");

    app.open_url_in_active(&format!("{base}form"));
    wait("form page shown", &ctx, &mut app, &|a| a.active_title() == "form" && a.active_has_picture());
    frame(&ctx, &mut app, vec![Event::PointerMoved(pos), button(true)]);
    frame(&ctx, &mut app, vec![button(false)]);
    wait("POST submitted in a new tab", &ctx, &mut app,
        &|a| a.tab_summary().len() == 2 && a.active_title() == format!("echo q=a+b [same-origin {} {base}form]", base.trim_end_matches('/')));

    app.open_url_in_active(&format!("{base}formmp"));
    wait("multipart form page shown", &ctx, &mut app, &|a| a.active_title() == "formmp" && a.active_has_picture());
    frame(&ctx, &mut app, vec![Event::PointerMoved(pos), button(true)]);
    frame(&ctx, &mut app, vec![button(false)]);
    wait("multipart POST submitted in a new tab", &ctx, &mut app,
        &|a| a.tab_summary().len() == 3 && a.active_title() == format!("echo multipart q=a b [same-origin {} {base}formmp]", base.trim_end_matches('/')));

    // A link into a new tab is the opener's request too; rel=noreferrer sends no Referer (and,
    // a shortcut, no initiator: Chrome says same-origin here).
    for (page, tabs, site) in [("link", 4, format!("same-origin {base}link")), ("linknr", 5, "none ".to_string())] {
        app.open_url_in_active(&format!("{base}{page}"));
        wait("link page shown", &ctx, &mut app, &|a| a.active_title() == page && a.active_has_picture());
        frame(&ctx, &mut app, vec![Event::PointerMoved(pos), button(true)]);
        frame(&ctx, &mut app, vec![button(false)]);
        wait("link opened in a new tab", &ctx, &mut app,
            &|a| a.tab_summary().len() == tabs && a.active_title() == format!("ref [{site}]"));
    }

    // A body too big for one CDP message opens on the opener's thread, and the opener stays.
    app.open_url_in_active(&format!("{base}formbig"));
    wait("big form page shown", &ctx, &mut app, &|a| a.active_title() == "formbig" && a.active_has_picture());
    frame(&ctx, &mut app, vec![Event::PointerMoved(pos), button(true)]);
    frame(&ctx, &mut app, vec![button(false)]);
    wait("13 MiB multipart POST submitted in a new tab", &ctx, &mut app,
        &|a| a.tab_summary().len() == 6 && a.active_title() == format!("echo multipart 13 MiB [same-origin {} {base}formbig]", base.trim_end_matches('/')));
}
