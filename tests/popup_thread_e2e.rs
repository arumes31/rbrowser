//! A target=_blank tab against the real engine: it runs on its own connection, so a page that
//! computes for seconds does not hold the timers of the page that opened it.
//! (Its own test binary: one embedded engine per process.)

mod common;

use common::{frame, ok, serve, wait};
use eframe::egui::{self, Event, Modifiers, PointerButton, Pos2};
use rbrowser::app::BrowserApp;
use rbrowser::cdp;
use rbrowser::intercept::Interceptor;
use std::sync::Arc;

fn respond(req: &str) -> String {
    let page = if req.starts_with("GET /spin") {
        "<!doctype html><title>spin</title><script>let k=0;const t=setInterval(()=>{const e=performance.now()+2000;while(performance.now()<e){} if(++k>=3)clearInterval(t)},500);</script>"
    } else if req.starts_with("GET /gap") {
        "<!doctype html><title>gap</title>"
    } else {
        "<!doctype html><title>app</title><body style='margin:0'><script>var last=performance.now(),gaps=[];setInterval(()=>{const n=performance.now();gaps.push(n-last);last=n},50);</script>\
         <a href=/spin target=_blank style='display:block;width:100vw;height:100vh' onclick=\"gaps.length=0;setTimeout(()=>{location='/gap?'+Math.round(Math.max(...gaps))},7500)\">go</a>"
    };
    ok("text/html", page)
}

#[test]
fn a_noopener_tab_does_not_stall_its_opener() {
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
    wait("new tab opened", &ctx, &mut app, &|a| a.tab_summary().len() == 2);
    wait("opener reported its longest timer gap", &ctx, &mut app, &|a| a.tab_summary().iter().any(|(url, _)| url.contains("/gap?")));
    let summary = app.tab_summary();
    let gap: u32 = summary.iter().find_map(|(url, _)| url.split("/gap?").nth(1)).unwrap().parse().unwrap();
    // Its own connection and thread: the new tab's 2 s busy loops do not hold the opener's timers.
    // The opener is now a background tab, whose timers wake once a second, as in Chrome.
    assert!(gap < 1500, "opener timers stalled {gap} ms: {summary:?}");
}
