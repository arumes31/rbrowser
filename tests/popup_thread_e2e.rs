//! A target=_blank tab against the real engine: it runs on its own connection, so a page that
//! computes for seconds does not hold the timers of the page that opened it.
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
            let mut buf = [0u8; 4096];
            loop {
                let n = stream.read(&mut buf).unwrap_or(0);
                data.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&data).to_string();
                let Some(end) = text.find("\r\n\r\n") else { if n == 0 { break } else { continue } };
                let length = text.lines().find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0))).unwrap_or(0);
                if n == 0 || data.len() >= end + 4 + length { break; }
            }
            let req = String::from_utf8_lossy(&data).to_string();
            let page = if req.starts_with("GET /spin") {
                "<!doctype html><title>spin</title><script>let k=0;const t=setInterval(()=>{const e=performance.now()+2000;while(performance.now()<e){} if(++k>=3)clearInterval(t)},500);</script>"
            } else if req.starts_with("GET /gap") {
                "<!doctype html><title>gap</title>"
            } else {
                "<!doctype html><title>app</title><body style='margin:0'><script>var last=performance.now(),gaps=[];setInterval(()=>{const n=performance.now();gaps.push(n-last);last=n},50);</script>\
                 <a href=/spin target=_blank style='display:block;width:100vw;height:100vh' onclick=\"gaps.length=0;setTimeout(()=>{location='/gap?'+Math.round(Math.max(...gaps))},7500)\">go</a>"
            };
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}", page.len());
        }
    });
    format!("http://127.0.0.1:{port}/")
}

#[test]
fn a_noopener_tab_does_not_stall_its_opener() {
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
    wait("new tab opened", &mut app, &mut frame, &|a| a.tab_summary().len() == 2);
    wait("opener reported its longest timer gap", &mut app, &mut frame, &|a| a.tab_summary().iter().any(|(url, _)| url.contains("/gap?")));
    let summary = app.tab_summary();
    let gap: u32 = summary.iter().find_map(|(url, _)| url.split("/gap?").nth(1)).unwrap().parse().unwrap();
    // Its own connection and thread: the new tab's 2 s busy loops do not hold the opener's timers.
    // The opener is now a background tab, whose timers wake once a second, as in Chrome.
    assert!(gap < 1500, "opener timers stalled {gap} ms: {summary:?}");
}
