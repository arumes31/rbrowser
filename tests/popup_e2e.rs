//! New windows against the real engine: a click on a `target=_blank` link opens a tab that shows
//! the page, and closing either the opener or the popup leaves the other working.
//! (Its own test binary: one embedded engine per process.)

mod common;

use common::{frame, ok, serve, wait};
use eframe::egui::{self, Event, Key, Modifiers, PointerButton, Pos2};
use rbrowser::app::BrowserApp;
use rbrowser::cdp;
use rbrowser::intercept::Interceptor;
use std::sync::Arc;

fn respond(req: &str) -> String {
    let page = if req.starts_with("GET /links") {
        "<!doctype html><title>links</title><body style='margin:0'><a href='/popup' target=_blank \
         style='display:block;width:100vw;height:100vh'>open</a>"
    } else if req.starts_with("GET /popup") {
        "<!doctype html><title>popup</title><p>new window</p>"
    } else {
        "<!doctype html><title>plain</title><p>hello</p>"
    };
    ok("text/html", page)
}

#[test]
fn blank_links_open_tabs_that_outlive_each_other() {
    let base = serve(respond);
    let interceptor = Arc::new(Interceptor::default());
    let engine = rbrowser::engine::start(None).expect("engine starts");
    let (cdp, rx) = cdp::connect(engine.port, &engine.token, interceptor.clone(), || {}).expect("CDP connects");
    let mut app = BrowserApp::new(cdp, rx, Some(format!("{base}links")), None, interceptor);
    let ctx = egui::Context::default();
    let ctrl = |key| Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::CTRL };
    let pos = Pos2::new(500.0, 400.0);
    let button = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    let click = || [vec![Event::PointerMoved(pos), button(true)], vec![button(false)]];

    wait("link page shown", &ctx, &mut app, &|a| a.active_title() == "links" && a.active_has_picture());
    for events in click() { frame(&ctx, &mut app, events); }
    wait("popup tab shown", &ctx, &mut app, &|a| a.tab_summary().len() == 2 && a.active_title() == "popup" && a.active_has_picture());

    // Closing the popup keeps the opener, which still navigates.
    frame(&ctx, &mut app, vec![ctrl(Key::W)]);
    wait("back on the opener", &ctx, &mut app, &|a| a.tab_summary().len() == 1 && a.active_title() == "links");
    for _ in 0..60 {
        frame(&ctx, &mut app, vec![]); // past the connection's 1 s linger
    }
    assert_eq!(app.tab_summary().len(), 1);

    // A second popup, then closing the opener keeps the popup, which still navigates.
    for events in click() { frame(&ctx, &mut app, events); }
    wait("second popup", &ctx, &mut app, &|a| a.tab_summary().len() == 2 && a.active_title() == "popup");
    frame(&ctx, &mut app, vec![ctrl(Key::Tab)]);
    wait("opener selected", &ctx, &mut app, &|a| a.active_title() == "links");
    frame(&ctx, &mut app, vec![ctrl(Key::W)]);
    wait("popup left", &ctx, &mut app, &|a| a.tab_summary().len() == 1 && a.active_title() == "popup");
    for _ in 0..60 {
        frame(&ctx, &mut app, vec![]);
    }
    app.open_url_in_active(&format!("{base}plain"));
    wait("popup navigates", &ctx, &mut app, &|a| a.active_title() == "plain");
}
