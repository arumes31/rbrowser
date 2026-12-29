//! Tab unloading against the real engine: an idle background tab is unloaded, a tab with
//! unsent form input is kept, and selecting the unloaded tab loads its page again.
//! (Its own test binary: one embedded engine per process.)

mod common;

use common::{frame, ok, serve, wait};
use eframe::egui::{self, Event, Key, Modifiers};
use rbrowser::cdp;
use rbrowser::intercept::Interceptor;
use std::sync::Arc;
use std::time::Duration;

fn respond(req: &str) -> String {
    let page = if req.starts_with("GET /form") {
        "<!doctype html><title>form</title><input id=q><script>setTimeout(() => document.getElementById('q').value = 'typed', 50)</script>"
    } else {
        "<!doctype html><title>plain</title><p>hello</p>"
    };
    ok("text/html", page)
}

#[test]
fn idle_tabs_unload_and_come_back() {
    let base = serve(respond);
    let interceptor = Arc::new(Interceptor::default());
    let engine = rbrowser::engine::start(None).expect("engine starts");
    let (cdp, rx) = cdp::connect(engine.port, &engine.token, interceptor.clone(), || {}).expect("CDP connects");
    let mut app = rbrowser::app::BrowserApp::new(cdp, rx, Some(format!("{base}plain")), None, interceptor);
    let ctx = egui::Context::default();
    let ctrl = |key| Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::CTRL };

    wait("plain page", &ctx, &mut app, &|a| a.active_title() == "plain");
    // A second tab with typed input, opened by a link-style new tab and navigated.
    frame(&ctx, &mut app, vec![ctrl(Key::T)]);
    wait("second tab attached", &ctx, &mut app, &|a| a.tab_summary().len() == 2);
    app.open_url_in_active(&format!("{base}form"));
    wait("form page", &ctx, &mut app, &|a| a.active_title() == "form");
    frame(&ctx, &mut app, vec![ctrl(Key::Tab)]); // back to the plain tab; the form tab is now in the background
    wait("plain tab selected", &ctx, &mut app, &|a| a.active_title() == "plain");
    frame(&ctx, &mut app, vec![ctrl(Key::Tab)]); // and to the form tab, so the plain tab is in the background
    wait("form tab selected", &ctx, &mut app, &|a| a.active_title() == "form");

    app.set_unload_after_minutes(15);
    app.age_background_tabs(Duration::from_secs(16 * 60));
    wait("plain tab unloaded", &ctx, &mut app, &|a| a.tab_summary()[0].1);
    for _ in 0..30 {
        frame(&ctx, &mut app, vec![]); // let targetDestroyed arrive: the tab must stay
    }
    assert_eq!(app.tab_summary().len(), 2, "the unloaded tab is kept");

    // Now the form tab goes to the background; its typed input keeps it loaded.
    frame(&ctx, &mut app, vec![ctrl(Key::Tab)]);
    wait("plain page back", &ctx, &mut app, &|a| a.active_title() == "plain" && !a.tab_summary()[0].1);
    app.age_background_tabs(Duration::from_secs(16 * 60));
    for _ in 0..60 {
        frame(&ctx, &mut app, vec![]);
    }
    assert!(!app.tab_summary()[1].1, "a tab with unsent input must not unload: {:?}", app.tab_summary());
}
