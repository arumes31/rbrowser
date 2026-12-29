//! Shared by the tests that drive the whole browser window against the real engine.
#![allow(dead_code)] // each test binary uses only a part

use eframe::egui::{self, Event, Pos2, RawInput, Rect, vec2};
use rbrowser::app::BrowserApp;
use std::io::{Read, Write};
use std::time::{Duration, Instant};

/// Serves `respond(request)` (a whole HTTP response) on a loopback port; returns the base URL.
pub fn serve(respond: impl Fn(&str) -> String + Send + 'static) -> String {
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
                    let text = String::from_utf8_lossy(&data);
                    if let Some(end) = text.find("\r\n\r\n") {
                        let length = text[..end].lines().find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0))).unwrap_or(0);
                        need = Some(end + 4 + length);
                    }
                }
                if n == 0 || need.is_some_and(|need| data.len() >= need) { break; }
            }
            let _ = stream.write_all(respond(&String::from_utf8_lossy(&data)).as_bytes());
        }
    });
    format!("http://127.0.0.1:{port}/")
}

pub fn ok(kind: &str, body: &str) -> String {
    format!("HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
}

/// Runs one UI frame with these input events.
pub fn frame(ctx: &egui::Context, app: &mut BrowserApp, events: Vec<Event>) {
    let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 700.0))), events, ..Default::default() };
    ctx.run_ui(input, |ui| app.show(ui)).textures_delta.clear();
    std::thread::sleep(Duration::from_millis(30));
}

/// Runs frames until `ok`; panics after 20 s.
pub fn wait(what: &str, ctx: &egui::Context, app: &mut BrowserApp, ok: &dyn Fn(&BrowserApp) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !ok(app) {
        assert!(Instant::now() < deadline, "timed out waiting for {what}: {:?} title {:?}", app.tab_summary(), app.active_title());
        frame(ctx, app, vec![]);
    }
}
