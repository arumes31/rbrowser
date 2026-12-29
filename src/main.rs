#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")] // no console window in release

use eframe::egui;
use rbrowser::blocker::Blocker;
use rbrowser::intercept::Interceptor;
use rbrowser::{addons, app, cdp, engine, store};
use std::sync::Arc;

fn main() -> eframe::Result {
    let profile = store::profile_dir();
    // `rbrowser file.xpi` / `file.user.js` (or "Open with") installs the add-on; anything else is a URL.
    let arg = std::env::args().nth(1).map(|a| match std::path::absolute(&a) {
        Ok(p) if p.is_file() => p.to_string_lossy().into_owned(),
        _ => a,
    });
    let lock = match profile.as_deref().map(store::lock_profile) {
        Some(Err(store::Running)) => {
            let handed = store::send_open_request(profile.as_deref().unwrap(), arg.as_deref().unwrap_or_default());
            if let Err(e) = handed {
                eprintln!("rBrowser is already running and could not be asked to open this: {e}");
            }
            return Ok(());
        }
        Some(Ok(lock)) => lock,
        None => None,
    };
    rbrowser::updater::cleanup_old_binary();
    // Starts V8 before eframe spawns threads (engine::start sets env vars).
    let storage = profile.as_ref().map(|d| d.join("storage"));
    if let Some(dir) = &storage {
        let _ = std::fs::create_dir_all(dir);
    }
    let chrome_network = rbrowser::settings::Settings::open(profile.as_deref()).chrome_like_network;
    let started = engine::start_with(storage, chrome_network);
    let (install, start_url) = match arg {
        Some(a) if addons::is_addon_file(&a) => (Some(a), None),
        a => (None, a.and_then(|a| app::normalize_url(&a))),
    };

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("rBrowser")
            .with_inner_size([1280.0, 860.0])
            .with_min_inner_size([480.0, 320.0])
            // Firefox-style: tabs and window buttons share the top row (see app.rs tab_strip).
            .with_decorations(false),
        ..Default::default()
    };
    let result = eframe::run_native(
        "rBrowser",
        options,
        Box::new(move |cc| {
            let ctx = cc.egui_ctx.clone();
            let interceptor = Arc::new(Interceptor { blocker: Blocker::open(profile.as_deref()), ..Default::default() });
            let connected = started.and_then(|e| cdp::connect(e.port, &e.token, interceptor.clone(), move || ctx.request_repaint()));
            Ok(match connected {
                Ok((cdp, rx)) => {
                    let mut browser = app::BrowserApp::new(cdp, rx, start_url, profile, interceptor);
                    browser.start_update_checks(&cc.egui_ctx);
                    if let Some(path) = &install {
                        browser.install_addon(path.as_ref());
                    }
                    Box::new(browser) as Box<dyn eframe::App>
                }
                Err(e) => Box::new(ErrorApp(format!("{e:#}"))),
            })
        }),
    );
    // Last, so the new version finds the profile saved and unlocked.
    drop(lock);
    if rbrowser::updater::restart_requested() && let Err(e) = rbrowser::updater::relaunch() {
        eprintln!("rBrowser could not restart: {e}");
    }
    result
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
