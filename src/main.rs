#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")] // no console window in release

use eframe::egui;
use rbrowser::blocker::Blocker;
use rbrowser::intercept::Interceptor;
use rbrowser::{app, cdp, engine, store};
use std::sync::Arc;

fn main() -> eframe::Result {
    rbrowser::updater::cleanup_old_binary();
    // Starts V8 before eframe spawns threads (engine::start sets env vars).
    let profile = store::profile_dir();
    let storage = profile.as_ref().map(|d| d.join("storage"));
    if let Some(dir) = &storage {
        let _ = std::fs::create_dir_all(dir);
    }
    let chrome_network = rbrowser::settings::Settings::open(profile.as_deref()).chrome_like_network;
    let started = engine::start_with(storage, chrome_network);
    // `rbrowser file.xpi` / `file.user.js` (or "Open with") installs the add-on; anything else is a URL.
    let arg = std::env::args().nth(1);
    let install = arg.as_ref().map(std::path::PathBuf::from).filter(|p| {
        let n = p.to_string_lossy().to_ascii_lowercase();
        p.is_file() && [".xpi", ".zip", ".crx", ".user.js"].iter().any(|e| n.ends_with(e))
    });
    let start_url = if install.is_some() { None } else { arg.and_then(|a| app::normalize_url(&a)) };

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("rBrowser")
            .with_inner_size([1280.0, 860.0])
            .with_min_inner_size([480.0, 320.0])
            // Firefox-style: tabs and window buttons share the top row (see app.rs tab_strip).
            .with_decorations(false),
        ..Default::default()
    };
    eframe::run_native(
        "rBrowser",
        options,
        Box::new(move |cc| {
            let ctx = cc.egui_ctx.clone();
            let interceptor = Arc::new(Interceptor { blocker: Blocker::open(profile.as_deref()), ..Default::default() });
            let connected = started.and_then(|e| cdp::connect(e.port, &e.token, interceptor.clone(), move || ctx.request_repaint()));
            Ok(match connected {
                Ok((cdp, rx)) => {
                    let mut browser = app::BrowserApp::new(cdp, rx, start_url, profile, interceptor);
                    if let Some(path) = &install {
                        browser.install_addon(path);
                    }
                    Box::new(browser) as Box<dyn eframe::App>
                }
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
