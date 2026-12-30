//! Feeds egui input into the real browser UI (headless) and checks the CDP commands it sends.

use eframe::egui::{self, Event, Key, ViewportCommand, ViewportId, Modifiers, PointerButton, Pos2, RawInput, Rect, vec2};
use rbrowser::app::BrowserApp;
use rbrowser::cdp::{Cdp, Incoming};
use serde_json::{Value, json};
use std::sync::mpsc;

struct Harness {
    app: BrowserApp,
    ctx: egui::Context,
    out: mpsc::Receiver<String>,
    inject: mpsc::Sender<Incoming>,
    commands: Vec<ViewportCommand>,
    /// Widgets of the last frame: (label, rect), from egui's AccessKit output.
    widgets: Vec<(String, Rect)>,
    /// Windows display scaling.
    scale: f32,
}

impl Harness {
    fn new() -> Self {
        let (tx, out) = mpsc::channel();
        let (inject, rx) = mpsc::channel();
        let app = BrowserApp::new(Cdp::from_sender(tx), rx, Some("https://example.com/".into()), None, Default::default());
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut h = Self { app, ctx, out, inject, commands: Vec::new(), widgets: Vec::new(), scale: 1.0 };
        // Engine answers: createTarget (id 2), then attachToTarget (id 3).
        h.engine(json!({ "id": 2, "result": { "targetId": "t1" } }));
        h.frame(vec![]);
        h.engine(json!({ "id": 3, "result": { "sessionId": "s1" } }));
        h.frame(vec![]);
        h.frame(vec![]);
        h.sent();
        h
    }

    fn engine(&self, v: Value) {
        self.inject.send(Incoming::Msg(v)).unwrap();
    }

    fn frame(&mut self, events: Vec<Event>) {
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 700.0))),
            events,
            ..Default::default()
        };
        input.viewports.entry(ViewportId::ROOT).or_default().native_pixels_per_point = Some(self.scale);
        let app = &mut self.app;
        let mut output = self.ctx.run_ui(input, |ui| app.show(ui));
        output.textures_delta.clear(); // headless: no renderer applies them
        self.commands.extend(output.viewport_output.remove(&ViewportId::ROOT).map(|v| v.commands).unwrap_or_default());
        if let Some(update) = output.platform_output.accesskit_update {
            self.widgets = update.nodes.iter()
                .filter_map(|(_, n)| Some((n.label()?.to_string(), n.bounds()?)))
                .map(|(l, b)| (l, Rect::from_min_max(Pos2::new(b.x0 as f32, b.y0 as f32), Pos2::new(b.x1 as f32, b.y1 as f32))))
                .collect();
        }
    }

    /// Clicks the widget with this label, as shown in the last frame.
    fn click_widget(&mut self, label: &str, button: PointerButton) {
        let rect = self.widgets.iter().find(|(l, _)| l == label).map(|(_, r)| *r)
            .unwrap_or_else(|| panic!("no widget {label:?} in {:?}", self.widgets.iter().map(|(l, _)| l).collect::<Vec<_>>()));
        let pos = rect.center();
        let ev = |pressed| Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE };
        self.frame(vec![Event::PointerMoved(pos), ev(true)]);
        self.frame(vec![ev(false)]);
        self.frame(vec![]);
    }

    /// Opens a tab with Ctrl+T, which the engine answers at once.
    fn open_tab(&mut self, target: &str, session: &str) {
        self.frame(vec![key(Key::T, Modifiers::CTRL)]);
        let create = self.sent().into_iter().find(|m| m["method"] == "Target.createTarget").expect("new tab");
        self.engine(json!({ "id": create["id"], "result": { "targetId": target } }));
        self.frame(vec![]);
        let attach = self.sent().into_iter().find(|m| m["method"] == "Target.attachToTarget").expect("attach");
        self.engine(json!({ "id": attach["id"], "result": { "sessionId": session } }));
        self.frame(vec![]);
        self.frame(vec![]);
        self.sent();
    }

    /// The text in the address bar.
    fn address(&self) -> String {
        self.app.address().to_string()
    }

    fn sent(&self) -> Vec<Value> {
        self.out.try_iter().map(|s| serde_json::from_str(&s).unwrap()).collect()
    }

    fn click(&mut self, pos: Pos2) {
        let button = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        self.frame(vec![Event::PointerMoved(pos), button(true)]);
        self.frame(vec![button(false)]);
    }
}

fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }
}

fn find<'a>(sent: &'a [Value], method: &str, kind: &str) -> &'a Value {
    sent.iter()
        .find(|m| m["method"] == method && m["params"]["type"] == kind)
        .unwrap_or_else(|| panic!("no {method} {kind} in {sent:#?}"))
}

#[test]
fn opening_navigates_the_attached_tab() {
    let (tx, out) = mpsc::channel();
    let (inject, rx) = mpsc::channel();
    let mut app = BrowserApp::new(Cdp::from_sender(tx), rx, Some("https://example.com/".into()), None, Default::default());
    let ctx = egui::Context::default();
    inject.send(Incoming::Msg(json!({ "id": 2, "result": { "targetId": "t1" } }))).unwrap();
    ctx.run_ui(RawInput::default(), |ui| app.show(ui)).textures_delta.clear();
    inject.send(Incoming::Msg(json!({ "id": 3, "result": { "sessionId": "s1" } }))).unwrap();
    ctx.run_ui(RawInput::default(), |ui| app.show(ui)).textures_delta.clear();
    let sent: Vec<Value> = out.try_iter().map(|s| serde_json::from_str(&s).unwrap()).collect();
    assert!(sent.iter().any(|m| m["method"] == "Target.attachToTarget" && m["params"]["targetId"] == "t1"));
    assert!(sent.iter().any(|m| m["method"] == "Page.navigate" && m["params"]["url"] == "https://example.com/" && m["sessionId"] == "s1"));
    assert!(sent.iter().any(|m| m["method"] == "Page.startScreencast" && m["sessionId"] == "s1"));
}

#[test]
fn click_wheel_and_typing_reach_the_page() {
    let mut h = Harness::new();
    h.click(Pos2::new(500.0, 400.0));
    let sent = h.sent();
    let press = find(&sent, "Input.dispatchMouseEvent", "mousePressed");
    assert_eq!(press["sessionId"], "s1");
    assert_eq!(press["params"]["x"], 500.0);
    let y = press["params"]["y"].as_f64().unwrap();
    assert!((300.0..400.0).contains(&y), "y should be relative to the page area, got {y}");
    assert_eq!(press["params"]["button"], "left");
    assert_eq!(press["params"]["clickCount"], 1);
    find(&sent, "Input.dispatchMouseEvent", "mouseReleased");

    // A second click right away is a double click.
    h.click(Pos2::new(500.0, 400.0));
    assert_eq!(find(&h.sent(), "Input.dispatchMouseEvent", "mousePressed")["params"]["clickCount"], 2);

    h.frame(vec![Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: vec2(0.0, -3.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: Modifiers::NONE,
    }]);
    assert_eq!(find(&h.sent(), "Input.dispatchMouseEvent", "mouseWheel")["params"]["deltaY"], 120.0);

    // The click focused the page, so text and keys go to it.
    h.frame(vec![Event::Text("hé".into())]);
    let sent = h.sent();
    assert!(sent.iter().any(|m| m["method"] == "Input.insertText" && m["params"]["text"] == "hé"), "{sent:#?}");
    h.frame(vec![Event::Key { key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }]);
    let enter = find(&h.sent(), "Input.dispatchKeyEvent", "keyDown").clone();
    assert_eq!(enter["params"]["text"], "\r");
    assert_eq!(enter["params"]["windowsVirtualKeyCode"], 13);
}

#[test]
fn clicks_outside_the_page_are_not_forwarded() {
    let mut h = Harness::new();
    h.click(Pos2::new(500.0, 10.0)); // tab strip
    assert!(!h.sent().iter().any(|m| m["params"]["type"] == "mousePressed"));
}

#[test]
fn ctrl_d_bookmarks_the_page_and_the_toolbar_opens_it() {
    let mut h = Harness::new();
    h.engine(json!({ "method": "Target.targetInfoChanged", "params": { "targetInfo": {
        "targetId": "t1", "type": "page", "title": "Example Domain", "url": "https://example.com/" } } }));
    h.frame(vec![]);
    let ctrl_d = |pressed| Event::Key { key: egui::Key::D, physical_key: None, pressed, repeat: false, modifiers: Modifiers::CTRL };
    h.frame(vec![ctrl_d(true), ctrl_d(false)]);
    assert_eq!(h.app.bookmarks().items.len(), 1);
    assert_eq!(h.app.bookmarks().items[0].title, "Example Domain");
    h.frame(vec![]); // lay out the bookmarks toolbar
    h.sent();

    // The toolbar sits under the navigation bar; its first item starts at the left edge.
    h.click(Pos2::new(30.0, 94.0));
    let sent = h.sent();
    assert!(sent.iter().any(|m| m["method"] == "Page.navigate" && m["params"]["url"] == "https://example.com/"), "{sent:#?}");

    h.frame(vec![ctrl_d(true), ctrl_d(false)]);
    assert!(h.app.bookmarks().items.is_empty(), "Ctrl+D again removes it");
}

#[test]
fn window_buttons_live_in_the_tab_strip() {
    let mut h = Harness::new();
    // Many tabs must not push the window buttons out of the window.
    for _ in 0..25 {
        h.frame(vec![Event::Key { key: egui::Key::T, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::CTRL }]);
    }
    assert_eq!(h.sent().iter().filter(|m| m["method"] == "Target.createTarget").count(), 25);
    // 1000 px window, 6 px strip margin, three 46 px buttons: minimize, maximize, close.
    for (x, expected) in [(879.0, ViewportCommand::Minimized(true)), (925.0, ViewportCommand::Maximized(true)), (971.0, ViewportCommand::Close)] {
        h.commands.clear();
        h.click(Pos2::new(x, 22.0));
        assert!(h.commands.contains(&expected), "{expected:?} not in {:?}", h.commands);
    }
}

#[test]
fn idle_background_tabs_unload_unless_playing_and_reload_when_selected() {
    let key = |key, modifiers| Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    let mut h = Harness::new();
    h.engine(json!({ "method": "Page.frameNavigated", "sessionId": "s1", "params": { "frame": { "id": "t1", "url": "https://example.com/page" } } }));
    h.frame(vec![key(egui::Key::T, Modifiers::CTRL)]);
    let create = h.sent().into_iter().find(|m| m["method"] == "Target.createTarget").expect("new tab");
    h.engine(json!({ "id": create["id"], "result": { "targetId": "t2" } }));
    h.frame(vec![]);
    let attach = h.sent().into_iter().find(|m| m["method"] == "Target.attachToTarget").expect("attach");
    h.engine(json!({ "id": attach["id"], "result": { "sessionId": "s2" } }));
    h.frame(vec![]);
    h.sent();

    // Not idle long enough: nothing is asked.
    h.app.set_unload_after_minutes(15);
    h.app.age_background_tabs(std::time::Duration::from_secs(14 * 60));
    h.frame(vec![]);
    assert!(!h.sent().iter().any(|m| m["method"] == "Runtime.evaluate" && m["sessionId"] == "s1"));

    // Idle, but playing media: kept.
    let media_check = |h: &mut Harness| {
        h.app.age_background_tabs(std::time::Duration::from_secs(16 * 60));
        h.frame(vec![]);
        let sent = h.sent();
        let check = sent.iter().find(|m| m["method"] == "Runtime.evaluate" && m["sessionId"] == "s1" && m["params"]["expression"].as_str().unwrap().contains("textarea")).cloned();
        assert!(!sent.iter().any(|m| m["sessionId"] == "s2" && m["method"] == "Runtime.evaluate" && m["params"]["expression"].as_str().unwrap().contains("textarea")), "the active tab is never unloaded");
        check.expect("media check for the idle tab")
    };
    let check = media_check(&mut h);
    h.engine(json!({ "id": check["id"], "result": { "result": { "type": "object", "value": { "media": true, "form": false } } } }));
    h.frame(vec![]);
    assert!(!h.sent().iter().any(|m| m["method"] == "Target.closeTarget"), "a playing tab must stay loaded");
    let check = media_check(&mut h);
    h.engine(json!({ "id": check["id"], "result": { "result": { "type": "object", "value": { "media": false, "form": true } } } }));
    h.frame(vec![]);
    assert!(!h.sent().iter().any(|m| m["method"] == "Target.closeTarget"), "a tab with unsent form input must stay loaded");
    let check = media_check(&mut h);
    h.engine(json!({ "id": check["id"], "exceptionDetails": {}, "result": { "result": { "type": "undefined" } } }));
    h.frame(vec![]);
    assert!(!h.sent().iter().any(|m| m["method"] == "Target.closeTarget"), "an unclear answer keeps the tab");

    // Idle and silent: its page is closed, the tab stays.
    let check = media_check(&mut h);
    h.engine(json!({ "id": check["id"], "result": { "result": { "type": "object", "value": { "media": false, "form": false } } } }));
    h.frame(vec![]);
    let sent = h.sent();
    assert!(sent.iter().any(|m| m["method"] == "Target.closeTarget" && m["params"]["targetId"] == "t1"), "{sent:#?}");
    h.engine(json!({ "method": "Target.targetDestroyed", "params": { "targetId": "t1" } }));
    h.frame(vec![]);

    // Selecting it opens the page again at its last URL.
    h.frame(vec![key(egui::Key::Tab, Modifiers::CTRL)]);
    let create = h.sent().into_iter().find(|m| m["method"] == "Target.createTarget").expect("reload on select");
    h.engine(json!({ "id": create["id"], "result": { "targetId": "t3" } }));
    h.frame(vec![]);
    let attach = h.sent().into_iter().find(|m| m["method"] == "Target.attachToTarget" && m["params"]["targetId"] == "t3").expect("attach t3");
    h.engine(json!({ "id": attach["id"], "result": { "sessionId": "s3" } }));
    h.frame(vec![]);
    let sent = h.sent();
    assert!(sent.iter().any(|m| m["method"] == "Page.navigate" && m["sessionId"] == "s3" && m["params"]["url"] == "https://example.com/page"), "{sent:#?}");
}

#[test]
fn a_tab_unloaded_before_its_page_loaded_comes_back_with_the_requested_url() {
    let key = |key, modifiers| Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    let mut h = Harness::new(); // navigated to https://example.com/, but the engine never reported it
    h.frame(vec![key(egui::Key::T, Modifiers::CTRL)]);
    let create = h.sent().into_iter().find(|m| m["method"] == "Target.createTarget").unwrap();
    h.engine(json!({ "id": create["id"], "result": { "targetId": "t2" } }));
    h.frame(vec![]);
    h.app.set_unload_after_minutes(1);
    h.app.age_background_tabs(std::time::Duration::from_secs(120));
    h.frame(vec![]);
    let check = h.sent().into_iter().find(|m| m["method"] == "Runtime.evaluate" && m["sessionId"] == "s1").unwrap();
    h.engine(json!({ "id": check["id"], "result": { "result": { "type": "object", "value": { "media": false, "form": false } } } }));
    h.frame(vec![]);
    assert_eq!(h.app.tab_summary()[0].1, true, "unloaded");
    h.frame(vec![key(egui::Key::Tab, Modifiers::CTRL)]);
    let create = h.sent().into_iter().find(|m| m["method"] == "Target.createTarget").unwrap();
    h.engine(json!({ "id": create["id"], "result": { "targetId": "t3" } }));
    h.frame(vec![]);
    let attach = h.sent().into_iter().find(|m| m["method"] == "Target.attachToTarget" && m["params"]["targetId"] == "t3").unwrap();
    h.engine(json!({ "id": attach["id"], "result": { "sessionId": "s3" } }));
    h.frame(vec![]);
    assert!(h.sent().iter().any(|m| m["method"] == "Page.navigate" && m["sessionId"] == "s3" && m["params"]["url"] == "https://example.com/"));
}

#[test]
fn bookmarks_menu_opens_and_imports_and_context_menus_delete() {
    let mut h = Harness::new();
    h.engine(json!({ "method": "Target.targetInfoChanged", "params": { "targetInfo": {
        "targetId": "t1", "type": "page", "title": "Example Domain", "url": "https://example.com/" } } }));
    h.frame(vec![]);
    let ctrl_d = |pressed| Event::Key { key: egui::Key::D, physical_key: None, pressed, repeat: false, modifiers: Modifiers::CTRL };
    h.frame(vec![ctrl_d(true), ctrl_d(false)]);
    h.frame(vec![]);

    // The bookmarks button opens the menu, which offers the import.
    assert!(!h.widgets.iter().any(|(l, _)| l == "Import bookmarks"));
    h.click_widget("Bookmarks", PointerButton::Primary);
    assert!(h.widgets.iter().any(|(l, _)| l == "Import bookmarks"), "{:?}", h.widgets);
    h.frame(vec![Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }]);
    h.frame(vec![]);

    // An import lands in its own folder and reports how many came in.
    let dir = std::env::temp_dir().join(format!("rbrowser-ui-import-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("bookmarks.html");
    std::fs::write(&file, r#"<DT><A HREF="https://example.com/">dupe</A><DT><A HREF="https://docs.rs/">Docs</A>"#).unwrap();
    h.app.import_bookmarks(&rbrowser::import::Source { name: "HTML file".into(), path: file, kind: rbrowser::import::Kind::Html });
    assert_eq!(h.app.import_status(), Some("1 of 2 bookmarks imported into \"Imported from HTML file\""));
    assert_eq!(h.app.bookmarks().folders(), ["Imported from HTML file"]);
    h.frame(vec![]);
    h.frame(vec![]);
    assert!(h.widgets.iter().any(|(l, _)| l == "OK"), "the notice is shown: {:?}", h.widgets.iter().map(|(l, _)| l).collect::<Vec<_>>());
    let _ = std::fs::remove_dir_all(&dir);

    // Right-click on a toolbar bookmark, then Delete.
    h.click_widget("Example Domain", PointerButton::Secondary);
    h.click_widget("Delete", PointerButton::Primary);
    assert!(!h.app.bookmarks().contains("https://example.com/"), "deleted from the context menu");

    // A folder is removed only from its right-click menu.
    h.click_widget("Bookmarks", PointerButton::Primary);
    h.click_widget("📁 Imported from HTML file", PointerButton::Secondary);
    h.click_widget("Delete folder and its bookmarks", PointerButton::Primary);
    assert!(h.app.bookmarks().items.is_empty(), "{:?}", h.app.bookmarks().items);
}

#[test]
fn ctrl_shift_tab_goes_back() {
    let mut h = Harness::new();
    h.open_tab("t2", "s2");
    h.open_tab("t3", "s3");
    h.frame(vec![key(Key::Tab, Modifiers::CTRL | Modifiers::SHIFT)]);
    let sent = h.sent();
    assert!(sent.iter().any(|m| m["method"] == "Page.startScreencast" && m["sessionId"] == "s2"), "{sent:#?}");
    assert!(!sent.iter().any(|m| m["method"] == "Page.startScreencast" && m["sessionId"] == "s1"));
}

#[test]
fn a_click_in_a_menu_over_the_page_stays_out_of_the_page() {
    let mut h = Harness::new();
    h.click_widget("Bookmarks", PointerButton::Primary);
    let menu = h.widgets.iter().find(|(l, _)| l == "Import bookmarks").expect("the menu is open").1;
    assert!(menu.center().y > 120.0, "it lies over the page");
    h.sent();
    h.click(menu.center());
    let sent = h.sent();
    assert!(!sent.iter().any(|m| m["method"] == "Input.dispatchMouseEvent"), "{sent:#?}");
}

#[test]
fn typing_an_address_survives_page_and_tab_changes() {
    let mut h = Harness::new();
    h.open_tab("t2", "s2"); // the address bar has the focus
    h.frame(vec![Event::Text("rust-lang".into())]);
    assert_eq!(h.address(), "rust-lang");
    h.engine(json!({ "method": "Target.targetInfoChanged", "params": { "targetInfo": {
        "targetId": "t2", "type": "page", "title": "Late", "url": "https://late.example/" } } }));
    h.frame(vec![]);
    assert_eq!(h.address(), "rust-lang", "a late navigation");
    h.engine(json!({ "method": "Target.targetDestroyed", "params": { "targetId": "t1" } }));
    h.frame(vec![]);
    assert_eq!(h.address(), "rust-lang", "a background tab closed");
    h.click(Pos2::new(500.0, 400.0));
    h.frame(vec![]);
    assert_eq!(h.address(), "https://late.example/", "the page's address once the user leaves the field");
}

#[test]
fn a_link_from_another_program_opens_while_the_window_is_minimized() {
    let dir = std::env::temp_dir().join(format!("rbrowser-minimized-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (tx, out) = mpsc::channel();
    let (_inject, rx) = mpsc::channel();
    let mut app = BrowserApp::new(Cdp::from_sender(tx), rx, None, Some(dir.clone()), Default::default());
    rbrowser::store::send_open_request(&dir, "https://example.org/").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let before = out.try_iter().count();
    // What eframe calls for a minimized window: no `ui`.
    let output = egui::Context::default().run_logic(&RawInput::default(), |ctx| eframe::App::logic(&mut app, ctx, &mut eframe::Frame::_new_kittest()));
    assert!(output.viewport_commands[&ViewportId::ROOT].contains(&egui::ViewportCommand::Minimized(false)));
    assert!(before > 0 && out.try_iter().any(|m| m.contains("Target.createTarget")), "a second tab");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn an_iframe_does_not_change_the_tabs_address() {
    let mut h = Harness::new();
    let navigated = |frame: &str, url: &str| json!({ "method": "Page.navigatedWithinDocument", "sessionId": "s1", "params": { "frameId": frame, "url": url } });
    h.engine(navigated("t1", "https://example.com/app"));
    h.engine(navigated("frame-7", "https://ads.example/#x"));
    h.frame(vec![]);
    assert_eq!(h.app.active_url(), "https://example.com/app");
}

#[test]
fn a_new_display_scale_reaches_the_page() {
    let mut h = Harness::new();
    let scale = |h: &Harness| h.sent().iter().rfind(|m| m["method"] == "Emulation.setDeviceMetricsOverride").map(|m| m["params"]["deviceScaleFactor"].clone());
    // Same size in points: only the scale differs.
    h.scale = 1.5;
    h.frame(vec![]);
    h.frame(vec![]);
    assert_eq!(scale(&h), Some(json!(1.5)));
}

/// The User-Agent a session was told to use, if any.
fn user_agent(sent: &[Value], session: &str) -> Option<String> {
    sent.iter().find(|m| m["method"] == "Emulation.setUserAgentOverride" && m["sessionId"] == session)
        .and_then(|m| m["params"]["userAgent"].as_str()).map(String::from)
}

#[test]
fn a_tab_can_be_another_browser_and_passes_it_on() {
    let mut h = Harness::new();
    h.engine(json!({ "method": "Target.targetInfoChanged", "params": { "targetInfo": {
        "targetId": "t1", "type": "page", "title": "Example", "url": "https://example.com/" } } }));
    h.frame(vec![]);
    h.click_widget("Tab 1", PointerButton::Secondary);
    h.click_widget("Firefox", PointerButton::Primary);
    let sent = h.sent();
    assert!(user_agent(&sent, "s1").expect("told the engine").ends_with("Firefox/151.0"));
    let at = |method: &str| sent.iter().position(|m| m["method"] == method).unwrap_or_else(|| panic!("no {method}"));
    assert!(at("Emulation.setUserAgentOverride") < at("Page.reload"), "the reload is already the new browser");

    // A page that has not arrived yet is asked for again, not the one before it.
    h.app.open_url_in_active("https://slow.example/");
    h.click_widget("Tab 1", PointerButton::Secondary);
    h.sent();
    h.click_widget("Edge", PointerButton::Primary);
    assert!(h.sent().iter().any(|m| m["method"] == "Page.navigate" && m["params"]["url"] == "https://slow.example/"));
    h.click_widget("Tab 1", PointerButton::Secondary);
    h.click_widget("Firefox", PointerButton::Primary);
    h.sent();

    // A link that opens a new tab stays the same browser; Ctrl+T starts with the default again.
    h.engine(json!({ "method": "Page.windowOpen", "sessionId": "t1-session", "params": { "url": "https://example.com/next" } }));
    h.frame(vec![]);
    let create = h.sent().into_iter().find(|m| m["method"] == "Target.createTarget").expect("new tab");
    h.engine(json!({ "id": create["id"], "result": { "targetId": "t2" } }));
    h.frame(vec![]);
    let attach = h.sent().into_iter().find(|m| m["method"] == "Target.attachToTarget").expect("attach");
    h.engine(json!({ "id": attach["id"], "result": { "sessionId": "s2" } }));
    h.frame(vec![]);
    let sent = h.sent();
    let at = |method: &str| sent.iter().position(|m| m["method"] == method).unwrap_or_else(|| panic!("no {method}"));
    assert!(user_agent(&sent, "s2").unwrap().ends_with("Firefox/151.0"));
    assert!(at("Emulation.setUserAgentOverride") < at("Page.navigate"));

    h.frame(vec![key(Key::T, Modifiers::CTRL)]);
    let create = h.sent().into_iter().find(|m| m["method"] == "Target.createTarget").expect("new tab");
    h.engine(json!({ "id": create["id"], "result": { "targetId": "t3" } }));
    h.frame(vec![]);
    let attach = h.sent().into_iter().find(|m| m["method"] == "Target.attachToTarget").expect("attach");
    h.engine(json!({ "id": attach["id"], "result": { "sessionId": "s3" } }));
    h.frame(vec![]);
    assert!(user_agent(&h.sent(), "s3").unwrap().contains("Chrome/148"));
}
