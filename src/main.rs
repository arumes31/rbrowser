#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")] // no console window in release

use eframe::egui;
use rbrowser::{app, cdp, engine};
use std::path::PathBuf;

fn main() -> eframe::Result {
    // Starts V8 before eframe spawns threads (engine::start sets env vars).
    let storage = std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("rBrowser").join("storage"));
    if let Some(dir) = &storage {
        let _ = std::fs::create_dir_all(dir);
    }
    let started = engine::start(storage);
    let start_url = std::env::args().nth(1).and_then(|a| app::normalize_url(&a));

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("rBrowser")
            .with_inner_size([1280.0, 860.0])
            .with_min_inner_size([480.0, 320.0]),
        ..Default::default()
    };
    eframe::run_native(
        "rBrowser",
        options,
        Box::new(move |cc| {
            let ctx = cc.egui_ctx.clone();
            let connected = started.and_then(|e| cdp::connect(e.port, &e.token, move || ctx.request_repaint()));
            Ok(match connected {
                Ok((cdp, rx)) => Box::new(app::BrowserApp::new(cdp, rx, start_url)) as Box<dyn eframe::App>,
                Err(e) => Box::new(ErrorApp(format!("{e:#}"))),
            })
        }),
    )
}

/// Shown when the engine can't start, since release builds have no console.
struct ErrorApp(String);

impl eframe::App for ErrorApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ui, |ui| {
            ui.heading("rBrowser could not start its engine");
            ui.label(&self.0);
        });
    }
}
