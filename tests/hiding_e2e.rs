//! Element hiding through the real UI code: the browser injects the site's hiding CSS.
//! (Its own test binary: one embedded engine per process.)

use rbrowser::blocker::Blocker;
use rbrowser::cdp;
use rbrowser::intercept::Interceptor;
use std::io::{Read, Write};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn serve_page(page: &'static str) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}", page.len());
        }
    });
    format!("http://127.0.0.1:{port}/")
}

#[test]
fn the_browser_hides_ad_elements() {
    use eframe::egui::{self, Pos2, RawInput, Rect, vec2};
    let url = serve_page(r#"<!doctype html><title>start</title><div class="ad-box">ad</div><p>text</p>
        <script>setTimeout(() => { document.title = 'display:' + getComputedStyle(document.querySelector('.ad-box')).display
          + '/' + getComputedStyle(document.querySelector('p')).display; }, 300);</script>"#);
    let interceptor = Arc::new(Interceptor { blocker: Arc::new(Blocker::with_rules("127.0.0.1##.ad-box")), ..Default::default() });
    let engine = rbrowser::engine::start(None).expect("engine starts");
    let (cdp, rx) = cdp::connect(engine.port, &engine.token, interceptor.clone(), || {}).expect("CDP connects");
    let mut app = rbrowser::app::BrowserApp::new(cdp, rx, Some(url), None, interceptor);
    let ctx = egui::Context::default();
    let deadline = Instant::now() + Duration::from_secs(20);
    let title = loop {
        let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 700.0))), ..Default::default() };
        ctx.run_ui(input, |ui| app.show(ui)).textures_delta.clear();
        let t = app.active_title().to_string();
        if t.starts_with("display:") || Instant::now() > deadline {
            break t;
        }
        std::thread::sleep(Duration::from_millis(30));
    };
    assert_eq!(title, "display:none/block");
}
