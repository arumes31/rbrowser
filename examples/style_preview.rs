//! Shows rBrowser's menus, context menus and dialog widgets with the real theme, opened
//! without a mouse, for screenshots: `cargo run --release --example style_preview`.

use eframe::egui;

struct Preview {
    text: String,
    checked: bool,
}

impl eframe::App for Preview {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        let (text, checked) = (&mut self.text, &mut self.checked);
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
            egui::CentralPanel::default().show(ui, |ui| {
                ui.horizontal(|ui| {
                    let menu = ui.button("Bookmarks menu");
                    egui::Popup::menu(&menu).style(rbrowser::theme::menu).open(true).show(|ui| {
                        ui.add(egui::Button::new("Bookmark this page").shortcut_text("Ctrl+D"));
                        ui.add(egui::Button::new("Hide bookmarks toolbar").shortcut_text("Ctrl+Shift+B"));
                        ui.separator();
                        ui.menu_button("📁 Imported from Chrome", |_| {});
                        let _ = ui.button("Rust Programming Language");
                        let _ = ui.button("Wikipedia");
                        ui.add_enabled(false, egui::Button::new("Disabled item"));
                        ui.separator();
                        ui.menu_button("Import bookmarks", |_| {});
                    });
                    ui.add_space(300.0);
                    let ctx_anchor = ui.label("right-click target");
                    egui::Popup::context_menu(&ctx_anchor).style(rbrowser::theme::menu).open(true).show(|ui| {
                        let _ = ui.button("Open");
                        let _ = ui.button("Open in new tab");
                        ui.separator();
                        let _ = ui.button("Delete");
                    });
                });
                ui.add_space(330.0);
                ui.group(|ui| {
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(text).desired_width(260.0));
                        let _ = ui.button("Install from file…");
                        let _ = ui.button("Reload all tabs");
                        ui.checkbox(checked, "Block ads and trackers");
                    });
                    ui.horizontal(|ui| {
                        ui.weak("Weak status text");
                        ui.hyperlink_to("Test mit SSL Labs starten", "https://www.ssllabs.com/");
                    });
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.set_max_width(260.0);
                        ui.label("Tooltip-style popup: Page was loaded over HTTP/2");
                    });
                });
            });

    }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_title("rBrowser style preview").with_inner_size([900.0, 560.0]),
        ..Default::default()
    };
    eframe::run_native("style_preview", options, Box::new(|cc| {
        rbrowser::theme::apply(&cc.egui_ctx);
        Ok(Box::new(Preview { text: "https://example.com/".into(), checked: true }))
    }))
}
