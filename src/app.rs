//! Browser chrome (tab strip + navigation toolbar) drawn with egui; pages come from the engine.

use crate::addons::{Addons, Kind};
use crate::bookmarks::Bookmarks;
use crate::intercept::Interceptor;
use crate::edge_view::{self, EdgeEvent, EdgeView};
use crate::identity::Identity;
use crate::settings::Settings;
use crate::theme::{ACCENT, FIELD_BG, TEXT};
use crate::cdp::{Cdp, Incoming};
use crate::updater::UpdateState;
use eframe::egui::{ViewportCommand, 
    self, Color32, CornerRadius, Event, EventFilter, Key, Modifiers, PointerButton, Pos2, Rect,
    Sense, Stroke, StrokeKind, TextureHandle, TextureOptions, Vec2, pos2, vec2,
};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

// Dark browser palette.
const STRIP_BG: Color32 = Color32::from_rgb(0x1c, 0x1b, 0x22);
const TOOLBAR_BG: Color32 = Color32::from_rgb(0x2b, 0x2a, 0x33);
const TAB_SELECTED: Color32 = Color32::from_rgb(0x42, 0x41, 0x4d);
const TAB_HOVER: Color32 = Color32::from_rgb(0x32, 0x31, 0x3a);
const BUTTON_HOVER: Color32 = Color32::from_rgb(0x52, 0x52, 0x5e);
/// Width of the minimize, maximize and close buttons, as in Windows 11.
const CAPTION_W: f32 = 46.0;
/// Title-bar space that tabs never take, so the window can always be dragged.
const GRAB_W: f32 = 48.0;
/// Width of the window's resize border.
const EDGE: f32 = 5.0;
const TEXT_DIM: Color32 = Color32::from_rgb(0x8f, 0x8f, 0x9d);

const NEW_TAB_TITLE: &str = "New Tab";

struct Tab {
    key: u64,
    target_id: Option<String>,
    session: Option<String>,
    title: String,
    url: String,
    /// URL to open once the tab is attached.
    /// Where the tab is going: ahead of `url` until the page commits.
    initial_url: String,
    /// A form POST to submit to `initial_url` (its Page.navigate parameters), sent once.
    initial_post: Option<serde_json::Map<String, Value>>,
    texture: Option<TextureHandle>,
    /// Page size in CSS px of the last frame.
    frame_css: Vec2,
    /// Videos the window draws under the page frame (left transparent there), and their
    /// textures with the time of the picture they hold.
    layers: Vec<crate::cdp::Layer>,
    video_textures: HashMap<u64, (i64, TextureHandle)>,
    loading: bool,
    history: Vec<i64>,
    history_index: usize,
    /// Proves add-on bridge calls come from our loader, not the page (see addons.js).
    secret: String,
    loader_id: Option<String>,
    /// `Addons::generation` the registered loader was built from.
    loader_gen: Option<u64>,
    /// When the tab was last the selected one; drives unloading.
    last_active: Instant,
    /// Tests only: added to the idle time.
    idle_bonus: Duration,
    /// Unloaded: no engine page; selecting the tab opens `initial_url` again.
    discarded: bool,
    /// The browser the tab says it is.
    identity: Identity,
    /// The tab runs in the real Edge engine and has no page in ours.
    edge: Option<EdgeView>,
}

impl Tab {
    fn destination(&self) -> &str {
        if matches!(self.initial_url.as_str(), "" | "about:blank") { &self.url } else { &self.initial_url }
    }
}

/// What the tab's right-click menu offers.
#[derive(Clone, Copy, PartialEq)]
enum TabAction {
    Identify(Identity),
    RealEdge(bool),
}

enum Pending {
    Create(u64),
    Attach(u64),
    History(u64),
    Loader(u64),
    Title(u64),
    /// Asked the page whether it plays media before unloading it.
    MediaCheck(u64),
}

impl Pending {
    fn tab(&self) -> u64 {
        match self {
            Self::Create(k) | Self::Attach(k) | Self::History(k) | Self::Loader(k) | Self::Title(k) | Self::MediaCheck(k) => *k,
        }
    }
}

pub struct BrowserApp {
    cdp: Cdp,
    rx: Receiver<Incoming>,
    tabs: Vec<Tab>,
    active: usize,
    next_key: u64,
    pending: HashMap<u64, Pending>,
    url_text: String,
    url_focus_request: bool,
    /// The user is typing an address: page navigations must not replace it.
    url_edited: bool,
    /// Page viewport in CSS px as last sent to the engine, and the size waiting to be sent.
    viewport: (u32, u32),
    viewport_wanted: (u32, u32),
    viewport_changed: Instant,
    scale: f32,
    page_id: egui::Id,
    page_rect: Rect,
    buttons_down: u32,
    last_press: Option<(Instant, Pos2, PointerButton, u32)>,
    fatal: Option<String>,
    window_title: String,
    bookmarks: Bookmarks,
    show_bookmarks_bar: bool,
    addons: Addons,
    interceptor: Arc<Interceptor>,
    dirs_gen: Option<u64>,
    addons_open: bool,
    addons_status: Option<String>,
    title_polled: Instant,
    requests_polled: Instant,
    import_sources: Option<Vec<crate::import::Source>>,
    import_status: Option<String>,
    profile: Option<PathBuf>,
    settings: Settings,
    unload_checked: Option<Instant>,
    themed: bool,
    bookmarks_menu_open: bool,
    updater: crate::updater::UpdateManager,
    update_dismissed: Option<String>,
    /// Our window's handle, the parent of Edge tabs, and what repaints it; `None` in tests without a window.
    window: Option<(isize, egui::Context)>,
}

impl BrowserApp {
    /// `profile` is the folder for bookmarks and other saved state; `None` keeps it in memory.
    pub fn new(cdp: Cdp, rx: Receiver<Incoming>, start_url: Option<String>, profile: Option<PathBuf>, interceptor: Arc<Interceptor>) -> Self {
        let mut app = Self {
            cdp,
            rx,
            tabs: Vec::new(),
            active: 0,
            next_key: 1,
            pending: HashMap::new(),
            url_text: String::new(),
            url_focus_request: start_url.is_none(),
            url_edited: false,
            viewport: (0, 0),
            viewport_wanted: (1280, 800),
            viewport_changed: Instant::now(),
            scale: 1.0,
            page_id: egui::Id::unique("page"),
            page_rect: Rect::NOTHING,
            buttons_down: 0,
            last_press: None,
            fatal: None,
            window_title: String::new(),
            bookmarks: Bookmarks::open(profile.as_ref().map(|d| d.join("bookmarks.json"))),
            show_bookmarks_bar: true,
            addons: Addons::open(profile.as_deref()),
            interceptor,
            dirs_gen: None,
            addons_open: false,
            addons_status: None,
            title_polled: Instant::now(),
            requests_polled: Instant::now(),
            import_sources: None,
            import_status: None,
            settings: Settings::open(profile.as_deref()),
            profile,
            unload_checked: Some(Instant::now()),
            themed: false,
            bookmarks_menu_open: false,
            updater: crate::updater::UpdateManager::new(),
            update_dismissed: None,
            window: None,
        };
        app.cdp.send("Target.setDiscoverTargets", json!({ "discover": true }), None);
        app.new_tab(start_url.unwrap_or_else(|| "about:blank".into()));
        app
    }

    fn new_tab(&mut self, url: String) {
        let key = self.next_key;
        self.next_key += 1;
        let id = self.cdp.send("Target.createTarget", json!({ "url": "about:blank" }), None);
        self.pending.insert(id, Pending::Create(key));
        self.tabs.push(new_tab_state(key, None, url, self.settings.identify_as));
        self.activate(self.tabs.len() - 1);
        self.url_focus_request = self.tabs[self.active].initial_url == "about:blank";
    }

    pub fn addons_mut(&mut self) -> &mut Addons {
        &mut self.addons
    }

    /// What the address bar shows.
    pub fn address(&self) -> &str {
        &self.url_text
    }

    pub fn active_url(&self) -> &str {
        self.tabs.get(self.active).map_or("", |t| &t.url)
    }

    pub fn active_title(&self) -> &str {
        self.tabs.get(self.active).map_or("", |t| t.title.as_str())
    }

    pub fn bookmarks(&self) -> &Bookmarks {
        &self.bookmarks
    }

    /// Opens a URL in the current tab, or in a new one.
    fn open(&mut self, url: &str, new_tab: bool) {
        if new_tab || self.active_session().is_none() && self.tabs.is_empty() {
            self.new_tab(url.to_string());
        } else {
            self.navigate(url);
        }
    }

    fn toggle_bookmark(&mut self) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        if tab.url.is_empty() || tab.url == "about:blank" {
            return;
        }
        let (title, url) = (tab.title.clone(), tab.url.clone());
        self.bookmarks.toggle(&title, &url);
    }

    /// Like `new_tab`, for a page opened from tab `from`: the same browser as that one.
    fn new_tab_from(&mut self, url: String, from: Option<usize>) {
        let parent = from.and_then(|i| self.tabs.get(i)).map(|t| (t.identity, t.edge.is_some()));
        self.new_tab(url);
        if let Some((identity, edge)) = parent {
            self.tabs[self.active].identity = identity;
            if edge {
                self.set_real_edge(self.active, true);
            }
        }
    }

    fn tab_action(&mut self, index: usize, action: TabAction) {
        match action {
            TabAction::Identify(identity) => {
                let tab = &mut self.tabs[index];
                if tab.identity == identity {
                    return;
                }
                tab.identity = identity;
                if let Some(s) = tab.session.clone() {
                    self.identify(index, &s);
                    let tab = &self.tabs[index];
                    match tab.destination() {
                        "" | "about:blank" => {}
                        url if url == tab.url => drop(self.cdp.send("Page.reload", json!({}), Some(&s))),
                        url => drop(self.cdp.send("Page.navigate", json!({ "url": url }), Some(&s))),
                    }
                }
            }
            TabAction::RealEdge(on) => self.set_real_edge(index, on),
        }
    }

    fn identify(&self, index: usize, session: &str) {
        self.cdp.send("Emulation.setUserAgentOverride", json!({ "userAgent": self.tabs[index].identity.user_agent() }), Some(session));
    }

    /// Moves a tab to the real Edge engine or back; the page loads anew there.
    fn set_real_edge(&mut self, index: usize, on: bool) {
        if self.tabs[index].edge.is_some() == on {
            return;
        }
        if !on {
            // As after unloading: the page is opened when the tab is selected.
            let tab = &mut self.tabs[index];
            tab.initial_url = tab.destination().to_string();
            (tab.edge, tab.discarded, tab.loading) = (None, true, false);
            if index == self.active {
                self.revive(index);
            }
            return;
        }
        let Some((window, ctx)) = self.window.clone() else { return };
        self.discard(index);
        let dir = self.profile.clone().unwrap_or_else(|| std::env::temp_dir().join("rbrowser")).join("edge");
        let tab = &mut self.tabs[index];
        let url = if tab.initial_url.is_empty() { "about:blank" } else { &tab.initial_url };
        tab.edge = Some(EdgeView::new(window, &dir, url, &ctx));
        (tab.discarded, tab.texture, tab.initial_post) = (false, None, None);
        tab.layers.clear();
    }

    /// Opens the engine page of an unloaded tab.
    fn revive(&mut self, index: usize) {
        if std::mem::take(&mut self.tabs[index].discarded) {
            let id = self.cdp.send("Target.createTarget", json!({ "url": "about:blank" }), None);
            self.pending.insert(id, Pending::Create(self.tabs[index].key));
        }
    }

    fn restart_edge(&mut self) {
        self.tabs[self.active].edge = None;
        self.set_real_edge(self.active, true);
    }

    fn active_edge(&self) -> Option<&EdgeView> {
        self.tabs.get(self.active)?.edge.as_ref()
    }

    /// Takes over what happened in the Edge tabs since the last frame.
    fn pump_edge(&mut self, ctx: &egui::Context) {
        let mut happened = Vec::new();
        for (i, tab) in self.tabs.iter_mut().enumerate() {
            let Some(edge) = &tab.edge else { continue };
            (tab.title, tab.loading) = (edge.title(), edge.loading());
            let url = edge.url();
            if tab.url != url {
                (tab.initial_url, tab.url) = (url.clone(), url);
                if i == self.active && !self.url_focus_request && !self.url_edited {
                    self.url_text = display_url(&tab.url);
                }
            }
            happened.extend(edge.take_events().into_iter().map(|e| (tab.key, e)));
        }
        for (key, event) in happened {
            let Some(index) = self.tabs.iter().position(|t| t.key == key) else { continue };
            match event {
                EdgeEvent::NewTab(url) => self.new_tab_from(url, Some(index)),
                EdgeEvent::Close => self.close_tab(index),
                EdgeEvent::Focused if index == self.active => ctx.memory_mut(|m| m.request_focus(self.page_id)),
                EdgeEvent::Focused => {}
                EdgeEvent::Shortcut(key, modifiers) => {
                    if let (Key::L | Key::F6, Some((window, _))) = (key, &self.window) {
                        edge_view::focus_window(*window); // typing goes to the address bar
                    }
                    ctx.input_mut(|i| i.events.push(Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }));
                }
            }
        }
    }

    /// Lays the selected Edge tab over the page area. It is a window of its own, so whatever of ours
    /// lies over the page would be behind it: the page hides while a menu or window is open there.
    fn place_edge(&mut self, ctx: &egui::Context) {
        let mut page = self.page_rect;
        if !ctx.input(|i| i.viewport().maximized.unwrap_or(false)) {
            // The window is resized by its edges, which must stay ours.
            (page.min.x, page.max) = (page.min.x + EDGE, page.max - vec2(EDGE, EDGE));
        }
        let covered = ctx.memory(|m| m.areas().visible_layer_ids().into_iter()
            .filter(|l| matches!(l.order, egui::Order::Middle | egui::Order::Foreground))
            .any(|l| m.area_rect(l.id).is_some_and(|r| r.intersects(page))));
        let (scale, window_pos) = (ctx.pixels_per_point(), ctx.input(|i| i.viewport().outer_rect).map(|r| r.min));
        let (clicked_ours, mut back_to_page) = ctx.input(|i| (i.pointer.any_pressed(), i.pointer.any_released()));
        for (i, tab) in self.tabs.iter_mut().enumerate() {
            let Some(edge) = &mut tab.edge else { continue };
            back_to_page |= edge.place(page, scale, i == self.active && !covered && edge.error().is_none(), window_pos);
            if let (true, true, Some((window, _))) = (i == self.active, clicked_ours, &self.window) {
                edge_view::focus_window(*window); // the click was on our part of the window
            }
        }
        // After the loop: hiding another tab takes the keyboard.
        let typing_elsewhere = self.url_focus_request || ctx.memory(|m| m.focused()).is_some_and(|id| id != self.page_id);
        if let (true, false, false, Some(edge)) = (back_to_page, covered, typing_elsewhere, self.active_edge()) {
            edge.focus();
        }
    }

    fn close_tab(&mut self, index: usize) {
        let tab = self.tabs.remove(index);
        if let Some(s) = &tab.session {
            self.interceptor.blocker.forget(s);
        }
        if let Some(t) = tab.target_id {
            self.cdp.send("Target.closeTarget", json!({ "targetId": t }), None);
        }
        self.forget_replies(tab.key);
        if self.tabs.is_empty() {
            self.new_tab("about:blank".into());
        } else if index < self.active {
            self.active -= 1;
        } else if index == self.active {
            self.active = usize::MAX; // force activation, so the next tab's screencast starts
            self.activate(index.min(self.tabs.len() - 1));
        }
    }

    /// A page that is gone answers nothing more. Only a target still being created must be
    /// remembered, to close it when it arrives.
    fn forget_replies(&mut self, key: u64) {
        self.pending.retain(|_, p| matches!(p, Pending::Create(_)) || p.tab() != key);
    }

    fn activate(&mut self, index: usize) {
        if index == self.active {
            return;
        }
        if let Some(t) = self.tabs.get_mut(self.active) {
            (t.last_active, t.idle_bonus) = (Instant::now(), Duration::ZERO);
        }
        if let Some(s) = self.tabs.get(self.active).and_then(|t| t.session.clone()) {
            self.cdp.send("Page.stopScreencast", json!({}), Some(&s));
            // A background tab is hidden to its page and throttled, as in Chrome.
            self.cdp.send("Page.rbrowserSetHidden", json!({ "hidden": true }), Some(&s));
        }
        self.active = index;
        (self.tabs[index].last_active, self.tabs[index].idle_bonus) = (Instant::now(), Duration::ZERO);
        self.revive(index);
        let tab = &self.tabs[index];
        self.url_text = display_url(&tab.url);
        self.url_edited = false;
        if let Some(s) = tab.session.clone() {
            self.cdp.send("Page.rbrowserSetHidden", json!({ "hidden": false }), Some(&s));
            self.start_screencast(&s);
        }
    }

    fn start_screencast(&self, session: &str) {
        self.cdp.send(
            "Page.startScreencast",
            // Composited: video pictures go straight from the player to the window, not
            // through a page raster each.
            json!({ "format": "jpeg", "quality": 85, "maxWidth": 8192, "maxHeight": 8192, "rbrowserComposite": true }),
            Some(session),
        );
    }

    fn set_metrics(&self, session: &str) {
        let (w, h) = self.viewport;
        self.cdp.send(
            "Emulation.setDeviceMetricsOverride",
            json!({ "width": w, "height": h, "deviceScaleFactor": self.scale, "mobile": false }),
            Some(session),
        );
    }

    fn active_session(&self) -> Option<String> {
        self.tabs.get(self.active)?.session.clone()
    }

    fn send_active(&self, method: &str, params: Value) {
        if let Some(s) = self.active_session() {
            self.cdp.send(method, params, Some(&s));
        }
    }

    fn navigate(&mut self, input: &str) {
        let Some(url) = normalize_url(input) else { return };
        self.url_text = url.clone();
        if let Some(t) = self.tabs.get_mut(self.active) {
            t.initial_url = url.clone();
        }
        if let Some(edge) = self.active_edge() {
            if edge.error().is_some() {
                return self.restart_edge();
            }
            edge.navigate(&url);
            edge.focus();
            self.focus_page_later();
            return;
        }
        self.send_active("Page.navigate", json!({ "url": url }));
        self.focus_page_later();
    }

    fn focus_page_later(&mut self) {
        self.url_focus_request = false;
    }

    fn go_history(&self, delta: isize) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        if let Some(edge) = &tab.edge {
            return edge.go(delta);
        }
        let target = tab.history_index as isize + delta;
        if let Some(&entry) = usize::try_from(target).ok().and_then(|i| tab.history.get(i)) {
            self.send_active("Page.navigateToHistoryEntry", json!({ "entryId": entry }));
        }
    }

    fn reload_or_stop(&mut self) {
        if let Some(edge) = self.active_edge() {
            if edge.error().is_none() {
                return edge.reload_or_stop();
            }
            return self.restart_edge();
        }
        let loading = self.tabs.get(self.active).is_some_and(|t| t.loading);
        self.send_active(if loading { "Page.stopLoading" } else { "Page.reload" }, json!({}));
    }

    fn tab_by_session(&mut self, session: &str) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.session.as_deref() == Some(session))
    }

    fn tab_by_target(&mut self, target: &str) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.target_id.as_deref() == Some(target))
    }

    fn attach(&mut self, key: u64, target_id: &str) {
        let id = self.cdp.send("Target.attachToTarget", json!({ "targetId": target_id, "flatten": true }), None);
        self.pending.insert(id, Pending::Attach(key));
    }

    // ---- engine messages ----

    fn pump(&mut self, ctx: &egui::Context) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Incoming::Closed(why) => self.fatal = Some(why),
                Incoming::Frame(f) => {
                    self.cdp.send("Page.screencastFrameAck", json!({ "sessionId": f.ack }), Some(&f.session));
                    let Some(tab) = self.tab_by_session(&f.session) else { continue };
                    let img = if f.premultiplied {
                        egui::ColorImage::from_rgba_premultiplied([f.width, f.height], &f.rgba)
                    } else {
                        egui::ColorImage::from_rgba_unmultiplied([f.width, f.height], &f.rgba)
                    };
                    tab.frame_css = vec2(f.css_width, f.css_height);
                    tab.video_textures.retain(|k, _| f.layers.iter().any(|l| l.key == *k));
                    tab.layers = f.layers;
                    match &mut tab.texture {
                        Some(t) => t.set(img, TextureOptions::LINEAR),
                        None => tab.texture = Some(ctx.load_texture(format!("page-{}", tab.key), img, TextureOptions::LINEAR)),
                    }
                }
                Incoming::Msg(v) if v.get("id").is_some() => self.on_response(v),
                Incoming::Msg(v) => self.on_event(v),
            }
        }
    }

    fn on_response(&mut self, v: Value) {
        let Some(pending) = v["id"].as_u64().and_then(|id| self.pending.remove(&id)) else { return };
        let result = &v["result"];
        match pending {
            Pending::Create(key) => {
                let Some(target) = result["targetId"].as_str().map(str::to_string) else {
                    self.fatal = Some(format!("Could not open a tab: {}", v["error"]));
                    return;
                };
                let Some(tab) = self.tabs.iter_mut().find(|t| t.key == key && t.edge.is_none() && t.target_id.is_none()) else {
                    // Closed, or moved to Edge, before the engine answered.
                    self.cdp.send("Target.closeTarget", json!({ "targetId": target }), None);
                    return;
                };
                tab.target_id = Some(target.clone());
                self.attach(key, &target);
            }
            Pending::Attach(key) => {
                let Some(session) = result["sessionId"].as_str().map(str::to_string) else { return };
                let Some(index) = self.tabs.iter().position(|t| t.key == key) else { return };
                self.tabs[index].session = Some(session.clone());
                for method in ["Page.enable", "Runtime.enable"] {
                    self.cdp.send(method, json!({}), Some(&session));
                }
                self.identify(index, &session);
                // Before the first navigation, so add-ons see the first page too.
                self.setup_addons(index, &session);
                if self.viewport != (0, 0) {
                    self.set_metrics(&session);
                }
                let url = self.tabs[index].initial_url.clone();
                if url != "about:blank" && !url.is_empty() {
                    let mut navigate = json!({ "url": url });
                    navigate.as_object_mut().unwrap().extend(self.tabs[index].initial_post.take().unwrap_or_default());
                    self.cdp.send("Page.navigate", navigate, Some(&session));
                }
                if index == self.active {
                    self.start_screencast(&session);
                } else {
                    self.cdp.send("Page.rbrowserSetHidden", json!({ "hidden": true }), Some(&session));
                }
            }
            Pending::Loader(key) => {
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.key == key) {
                    tab.loader_id = result["identifier"].as_str().map(String::from);
                }
            }
            Pending::MediaCheck(key) => {
                let Some(i) = self.tabs.iter().position(|t| t.key == key) else { return };
                let v = &result["result"]["value"];
                // Anything but a clear answer keeps the tab.
                let keep = !v.is_object()
                    || v["media"].as_bool().unwrap_or(true) && self.settings.keep_tabs_playing_media
                    || v["form"].as_bool().unwrap_or(true) && self.settings.keep_tabs_with_unsaved_forms;
                if keep {
                    (self.tabs[i].last_active, self.tabs[i].idle_bonus) = (Instant::now(), Duration::ZERO);
                } else if i != self.active && self.idle_too_long(&self.tabs[i]) {
                    self.discard(i);
                }
            }
            Pending::Title(key) => {
                if let (Some(tab), Some(title)) = (self.tabs.iter_mut().find(|t| t.key == key), result["result"]["value"].as_str()) {
                    tab.title = title.to_string();
                }
            }
            Pending::History(key) => {
                let Some(tab) = self.tabs.iter_mut().find(|t| t.key == key) else { return };
                tab.history = result["entries"].as_array().map(|a| a.iter().filter_map(|e| e["id"].as_i64()).collect()).unwrap_or_default();
                tab.history_index = result["currentIndex"].as_u64().unwrap_or(0) as usize;
            }
        }
    }

    fn on_event(&mut self, v: Value) {
        let params = &v["params"];
        let session = v["sessionId"].as_str().unwrap_or_default().to_string();
        match v["method"].as_str().unwrap_or_default() {
            "Target.targetInfoChanged" => {
                let info = &params["targetInfo"];
                let target = info["targetId"].as_str().unwrap_or_default().to_string();
                let active_target = self.tabs.get(self.active).and_then(|t| t.target_id.clone());
                if let Some(tab) = self.tab_by_target(&target) {
                    tab.title = info["title"].as_str().unwrap_or_default().to_string();
                    tab.url = info["url"].as_str().unwrap_or_default().to_string();
                    let url = display_url(&tab.url);
                    if active_target.as_deref() == Some(target.as_str()) && !self.url_focus_request && !self.url_edited {
                        self.url_text = url;
                    }
                }
            }
            "Page.windowOpen" => {
                // A noopener window (target=_blank link, window.open with noopener): a new tab of its own.
                if let Some(url) = params["url"].as_str() {
                    // Its session is "<target>-session", not the attached one ("<target>-session-1").
                    let opener = session.split_once("-session").map(|(target, _)| target);
                    let from = self.tabs.iter().position(|t| opener.is_some() && t.target_id.as_deref() == opener);
                    self.new_tab_from(url.to_string(), from);
                    // A form POST (target=_blank) is submitted in the new tab.
                    let post: serde_json::Map<String, Value> = ["__method", "__body", "__bodyBase64", "__contentType", "__initiator"].into_iter()
                        .filter_map(|key| params.get(key).map(|value| (key.to_string(), value.clone()))).collect();
                    if let Some(tab) = self.tabs.last_mut().filter(|_| !post.is_empty()) {
                        tab.initial_post = Some(post);
                    }
                }
            }
            "Target.targetCreated" => {
                // Pages opened by a page (window.open, target=_blank) become new tabs.
                let info = &params["targetInfo"];
                let target = info["targetId"].as_str().unwrap_or_default().to_string();
                if info["type"] == "page" && info["openerId"].is_string() && self.tab_by_target(&target).is_none() {
                    let key = self.next_key;
                    self.next_key += 1;
                    // The engine opened it as the same browser as its opener.
                    let opener = info["openerId"].as_str();
                    let identity = self.tabs.iter().find(|t| t.target_id.as_deref() == opener).map_or(self.settings.identify_as, |t| t.identity);
                    self.tabs.push(new_tab_state(key, Some(target.clone()), String::new(), identity));
                    self.attach(key, &target);
                    self.activate(self.tabs.len() - 1);
                }
            }
            "Target.targetDestroyed" => {
                let target = params["targetId"].as_str().unwrap_or_default().to_string();
                if let Some(i) = self.tabs.iter().position(|t| t.target_id.as_deref() == Some(target.as_str())) {
                    self.tabs[i].target_id = None; // already gone; don't close it again
                    self.close_tab(i);
                }
            }
            "Page.frameStartedLoading" | "Page.frameStoppedLoading" => {
                let started = v["method"] == "Page.frameStartedLoading";
                let frame = params["frameId"].as_str().unwrap_or_default().to_string();
                if let Some(tab) = self.tab_by_session(&session) {
                    if tab.target_id.as_deref() == Some(frame.as_str()) {
                        tab.loading = started;
                    }
                }
            }
            "Runtime.bindingCalled" if params["name"] == "__rb_ext" => {
                let payload = params["payload"].as_str().unwrap_or_default().to_string();
                self.on_addon_message(&session, &payload);
            }
            "Page.frameNavigated" | "Page.navigatedWithinDocument" => {
                let frame = params["frame"]["id"].as_str().or(params["frameId"].as_str()).unwrap_or_default().to_string();
                if let Some(tab) = self.tab_by_session(&session) {
                    // An iframe's pushState must not show as the tab's address.
                    let main = tab.target_id.as_deref() == Some(frame.as_str());
                    if main {
                        if let Some(url) = params["frame"]["url"].as_str().or(params["url"].as_str()) {
                            tab.url = url.to_string();
                            if url != "about:blank" {
                                tab.initial_url = tab.url.clone();
                            }
                        }
                    }
                    let (key, url) = (tab.key, tab.url.clone());
                    let css = (main && v["method"] == "Page.frameNavigated").then(|| self.interceptor.blocker.cosmetic_css(&url)).flatten();
                    if let Some(css) = css {
                        // Element hiding; waits for <html> because Obscura commits before parsing.
                        let expression = format!(
                            "(function f(){{var r=document.documentElement;if(!r)return setTimeout(f,0);var s=document.createElement('style');s.textContent={};r.appendChild(s)}})()",
                            Value::String(css)
                        );
                        self.cdp.send("Runtime.evaluate", json!({ "expression": expression }), Some(&session));
                    }
                    let id = self.cdp.send("Page.getNavigationHistory", json!({}), Some(&session));
                    self.pending.insert(id, Pending::History(key));
                }
            }
            _ => {}
        }
    }

    fn idle_too_long(&self, tab: &Tab) -> bool {
        let minutes = self.settings.unload_tabs_after_minutes;
        minutes > 0 && tab.last_active.elapsed() + tab.idle_bonus >= Duration::from_secs(minutes * 60)
    }

    /// Unloads background tabs that were not used for `unload_tabs_after_minutes`.
    fn unload_idle_tabs(&mut self) {
        if self.unload_checked.is_some_and(|t| t.elapsed() < Duration::from_secs(10)) {
            return;
        }
        self.unload_checked = Some(Instant::now());
        let waiting: Vec<u64> = self.pending.values().filter_map(|p| if let Pending::MediaCheck(k) = p { Some(*k) } else { None }).collect();
        for i in 0..self.tabs.len() {
            let tab = &self.tabs[i];
            if i == self.active || tab.discarded || waiting.contains(&tab.key) || !self.idle_too_long(tab) {
                continue;
            }
            let Some(session) = tab.session.clone() else { continue };
            // shortcut: media in iframes, detached `new Audio()` and Web Audio are not seen; ask the engine per tab once it plays media.
            let expression = UNLOAD_CHECK;
            let id = self.cdp.send("Runtime.evaluate", json!({ "expression": expression, "returnByValue": true }), Some(&session));
            self.pending.insert(id, Pending::MediaCheck(tab.key));
        }
    }

    /// Closes a tab's engine page but keeps the tab, its title, URL and last picture.
    /// Lost until it is selected again: scroll position, form input and back/forward history.
    fn discard(&mut self, index: usize) {
        let tab = &mut self.tabs[index];
        let key = tab.key;
        if let Some(t) = tab.target_id.take() {
            self.cdp.send("Target.closeTarget", json!({ "targetId": t }), None);
        }
        if let Some(s) = tab.session.take() {
            self.interceptor.blocker.forget(&s);
        }
        tab.initial_url = tab.destination().to_string();
        tab.discarded = true;
        tab.loading = false;
        tab.loader_id = None;
        tab.loader_gen = None;
        tab.history.clear();
        tab.history_index = 0;
        self.forget_replies(key);
    }

    /// For tests and the settings file: minutes before background tabs unload (0 = never).
    pub fn set_unload_after_minutes(&mut self, minutes: u64) {
        self.settings.unload_tabs_after_minutes = minutes;
        self.unload_checked = None;
    }

    /// For tests: pretend every background tab was last used this long ago.
    pub fn age_background_tabs(&mut self, by: Duration) {
        let active = self.active;
        for (i, t) in self.tabs.iter_mut().enumerate() {
            if i != active {
                t.idle_bonus += by;
            }
        }
        self.unload_checked = None;
    }

    /// For tests: navigates the selected tab, as typing in the address bar does.
    pub fn open_url_in_active(&mut self, url: &str) {
        self.navigate(url);
    }

    /// For tests: whether the selected tab has shown a page picture.
    pub fn active_has_picture(&self) -> bool {
        self.tabs.get(self.active).is_some_and(|t| t.texture.is_some())
    }

    /// For tests: (url, unloaded) of every tab.
    pub fn tab_summary(&self) -> Vec<(String, bool)> {
        self.tabs.iter().map(|t| (t.url.clone(), t.discarded)).collect()
    }

    /// Obscura reports titles only on load, not when scripts change `document.title`.
    fn poll_titles(&mut self, ctx: &egui::Context) {
        const EVERY: Duration = Duration::from_secs(1);
        if self.title_polled.elapsed() < EVERY {
            ctx.request_repaint_after(EVERY);
            return;
        }
        self.title_polled = Instant::now();
        // A busy page answers late: don't queue more questions meanwhile.
        let waiting: Vec<u64> = self.pending.values().filter_map(|p| if let Pending::Title(k) = p { Some(*k) } else { None }).collect();
        let tabs: Vec<(u64, String)> = self.tabs.iter().filter(|t| !waiting.contains(&t.key)).filter_map(|t| Some((t.key, t.session.clone()?))).collect();
        for (key, session) in tabs {
            let id = self.cdp.send("Runtime.evaluate", json!({ "expression": "document.title", "returnByValue": true }), Some(&session));
            self.pending.insert(id, Pending::Title(key));
        }
        ctx.request_repaint_after(EVERY);
    }

    // ---- add-ons ----

    fn setup_addons(&mut self, index: usize, session: &str) {
        self.cdp.send("Runtime.addBinding", json!({ "name": "__rb_ext" }), Some(session));
        self.cdp.send(
            "Fetch.enable",
            // Every request: add-on files are served and ads blocked on the CDP I/O thread.
            json!({ "patterns": [{ "urlPattern": "*", "requestStage": "Request" }] }),
            Some(session),
        );
        self.register_loader(index);
    }

    /// (Re)registers the add-on loader of a tab; it takes effect on the next page load.
    fn register_loader(&mut self, index: usize) {
        let generation = self.addons.generation;
        let tab = &mut self.tabs[index];
        let Some(session) = tab.session.clone() else { return };
        tab.loader_gen = Some(generation);
        if let Some(old) = tab.loader_id.take() {
            self.cdp.send("Page.removeScriptToEvaluateOnNewDocument", json!({ "identifier": old }), Some(&session));
        }
        if !self.addons.any_enabled() {
            return;
        }
        let (key, secret) = (tab.key, tab.secret.clone());
        let source = self.addons.loader(&secret);
        let id = self.cdp.send("Page.addScriptToEvaluateOnNewDocument", json!({ "source": source }), Some(&session));
        self.pending.insert(id, Pending::Loader(key));
    }

    /// Keeps tabs and the file server in step with the installed add-ons.
    fn sync_addons(&mut self) {
        let generation = self.addons.generation;
        if self.dirs_gen != Some(generation) {
            self.dirs_gen = Some(generation);
            if let Ok(mut dirs) = self.interceptor.ext_dirs.write() {
                *dirs = self.addons.origins();
            }
        }
        for i in 0..self.tabs.len() {
            if self.tabs[i].session.is_some() && self.tabs[i].loader_gen != Some(generation) {
                self.register_loader(i);
            }
        }
    }

    fn on_addon_message(&mut self, session: &str, payload: &str) {
        let Some(tab) = self.tabs.iter().find(|t| t.session.as_deref() == Some(session)) else { return };
        let secret = tab.secret.clone();
        let Ok(msg) = serde_json::from_str::<Value>(payload) else { return };
        // Pages can call the binding hook too; only our loader knows the secret.
        if msg["s"].as_str() != Some(secret.as_str()) {
            return;
        }
        if msg["kind"] != "call" {
            return; // runtime.onMessage replies need a background page
        }
        let ext = msg["ext"].as_str().unwrap_or_default().to_string();
        let api = msg["api"].as_str().unwrap_or_default();
        let args = msg["args"].as_array().cloned().unwrap_or_default();
        let result = match api {
            _ if api.starts_with("storage.") => {
                let (area, method) = api[8..].split_once('.').unwrap_or_default();
                self.addons.storage_call(&ext, area, method, &args).map(|(value, changes)| {
                    if let Some(changes) = changes {
                        self.broadcast(&ext, "storage.onChanged", json!([changes, area]));
                    }
                    value
                })
            }
            "tabs.create" => {
                let url = args.first().and_then(|o| o["url"].as_str()).unwrap_or("about:blank").to_string();
                if url.starts_with("http://") || url.starts_with("https://") || url == "about:blank" {
                    self.new_tab(url);
                    Ok(Value::Null)
                } else {
                    Err(format!("tabs.create: {url} is not allowed"))
                }
            }
            "runtime.sendMessage" => Err("Could not establish connection. Receiving end does not exist.".into()),
            other => Err(format!("{other} is not supported in rBrowser")),
        };
        let reply = match result {
            Ok(v) => json!({ "re": msg["id"], "ok": v }),
            Err(e) => json!({ "re": msg["id"], "err": e }),
        };
        self.to_loader(session, &secret, &reply);
    }

    /// Sends an add-on event to every tab; loaders without that add-on ignore it.
    fn broadcast(&self, ext: &str, event: &str, args: Value) {
        let msg = json!({ "ext": ext, "event": event, "args": args });
        for tab in &self.tabs {
            if let Some(s) = &tab.session {
                self.to_loader(s, &tab.secret, &msg);
            }
        }
    }

    fn to_loader(&self, session: &str, secret: &str, msg: &Value) {
        let expression = format!(
            "globalThis.__rb_ext_in && globalThis.__rb_ext_in({}, {})",
            Value::String(secret.into()),
            Value::String(msg.to_string())
        );
        self.cdp.send("Runtime.evaluate", json!({ "expression": expression }), Some(session));
    }

    /// Opens what a second rBrowser was started with, and shows the window.
    fn open_argument(&mut self, ctx: &egui::Context, arg: &str) {
        ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(ViewportCommand::Focus);
        if crate::addons::is_addon_file(arg) {
            self.install_addon(Path::new(arg));
        } else {
            self.new_tab(normalize_url(arg).unwrap_or_else(|| "about:blank".into()));
        }
    }

    /// Installs an add-on and opens the add-on manager to show the result.
    pub fn install_addon(&mut self, path: &Path) {
        self.addons_status = Some(match self.addons.install(path) {
            Ok(id) => {
                let name = self.addons.list.iter().find(|a| a.meta.id == id).map(|a| a.name.clone()).unwrap_or(id);
                format!("Installed {name}. Reload a page to use it.")
            }
            Err(e) => format!("Could not install {}: {e}", path.display()),
        });
        self.addons_open = true;
    }

    fn addons_window(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect());
        for path in dropped {
            self.install_addon(&path);
        }
        if !self.addons_open {
            return;
        }
        let mut open = true;
        let mut action: Option<(String, Option<bool>)> = None; // (id, Some(enable) | None = remove)
        let mut install = None;
        let mut reload = false;
        egui::Window::new("Add-ons")
            .open(&mut open)
            .default_width(520.0)
            .collapsible(false)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("Install from file…").clicked() {
                        install = rfd::FileDialog::new()
                            .add_filter("Add-ons and userscripts", &["xpi", "zip", "crx", "js"])
                            .pick_file();
                    }
                    if ui.button("Install unpacked folder…").clicked() {
                        install = rfd::FileDialog::new().pick_folder();
                    }
                    if ui.button("Reload all tabs").clicked() {
                        reload = true;
                    }
                });
                ui.weak("You can also drop .xpi, .zip and .user.js files onto the window.");
                if let Some(s) = &self.addons_status {
                    ui.label(s);
                }
                ui.separator();
                if self.addons.list.is_empty() {
                    ui.weak("No add-ons installed.");
                }
                egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
                    for a in &self.addons.list {
                        ui.horizontal(|ui| {
                            let mut enabled = a.meta.enabled;
                            if ui.checkbox(&mut enabled, "").on_hover_text(if enabled { "Disable" } else { "Enable" }).changed() {
                                action = Some((a.meta.id.clone(), Some(enabled)));
                            }
                            ui.vertical(|ui| {
                                let kind = if a.meta.kind == Kind::UserScript { "userscript" } else { "extension" };
                                ui.strong(format!("{} {}", a.name, a.version));
                                ui.weak(format!("{kind} · {}", a.meta.id));
                                if !a.description.is_empty() {
                                    ui.label(truncate(&a.description, 120));
                                }
                                if let Some(e) = &a.error {
                                    ui.colored_label(Color32::LIGHT_RED, e);
                                }
                            });
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.button("Remove").clicked() {
                                    action = Some((a.meta.id.clone(), None));
                                }
                            });
                        });
                        ui.separator();
                    }
                });
            });
        self.addons_open = open;
        if let Some(path) = install {
            self.install_addon(&path);
        }
        if let Some((id, change)) = action {
            let result = match change {
                Some(on) => self.addons.set_enabled(&id, on),
                None => self.addons.remove(&id),
            };
            self.addons_status = Some(result.err().unwrap_or_else(|| "Saved. Reload a page to apply.".into()));
        }
        if reload {
            let sessions: Vec<String> = self.tabs.iter().filter_map(|t| t.session.clone()).collect();
            for s in sessions {
                self.cdp.send("Page.reload", json!({}), Some(&s));
            }
        }
    }

    // ---- input ----

    fn shortcuts(&mut self, ctx: &egui::Context) {
        let pressed = |m: Modifiers, k: Key| ctx.input_mut(|i| i.consume_key(m, k));
        if pressed(Modifiers::CTRL, Key::T) {
            self.new_tab("about:blank".into());
        }
        if pressed(Modifiers::CTRL, Key::W) && !self.tabs.is_empty() {
            self.close_tab(self.active);
        }
        if pressed(Modifiers::CTRL | Modifiers::SHIFT, Key::A) {
            self.addons_open = !self.addons_open;
        }
        if pressed(Modifiers::CTRL, Key::D) {
            self.toggle_bookmark();
        }
        if pressed(Modifiers::CTRL | Modifiers::SHIFT, Key::B) {
            self.show_bookmarks_bar = !self.show_bookmarks_bar;
        }
        if pressed(Modifiers::CTRL, Key::L) || pressed(Modifiers::NONE, Key::F6) {
            self.url_focus_request = true;
        }
        if pressed(Modifiers::NONE, Key::F5) || pressed(Modifiers::CTRL, Key::R) {
            self.reload_or_stop();
        }
        if pressed(Modifiers::ALT, Key::ArrowLeft) {
            self.go_history(-1);
        }
        if pressed(Modifiers::ALT, Key::ArrowRight) {
            self.go_history(1);
        }
        // Shift first: egui ignores extra modifiers, so Ctrl+Tab matches Ctrl+Shift+Tab too.
        if pressed(Modifiers::CTRL | Modifiers::SHIFT, Key::Tab) && !self.tabs.is_empty() {
            self.activate((self.active + self.tabs.len() - 1) % self.tabs.len());
        }
        if pressed(Modifiers::CTRL, Key::Tab) && !self.tabs.is_empty() {
            self.activate((self.active + 1) % self.tabs.len());
        }
    }

    fn forward_input(&mut self, ui: &egui::Ui, rect: Rect, focused: bool) {
        let events = ui.input(|i| i.events.clone());
        // Menus and the add-on window lie over the page: what they get is not for it.
        let on_page = |pos: Pos2| rect.contains(pos) && ui.ctx().layer_id_at(pos).is_none_or(|l| l == ui.layer_id());
        for ev in events {
            match ev {
                Event::PointerMoved(pos) if on_page(pos) || self.buttons_down != 0 => {
                    let p = pos - rect.min;
                    self.send_active("Input.dispatchMouseEvent", json!({
                        "type": "mouseMoved", "x": p.x, "y": p.y, "buttons": self.buttons_down,
                    }));
                }
                Event::PointerButton { pos, button, pressed, modifiers } => {
                    let Some((name, bit)) = mouse_button(button) else { continue };
                    if pressed && !on_page(pos) {
                        continue;
                    }
                    if !pressed && self.buttons_down & bit == 0 {
                        continue;
                    }
                    let count = if pressed { self.click_count(pos, button) } else { self.last_press.map_or(1, |l| l.3) };
                    if pressed {
                        self.buttons_down |= bit;
                    } else {
                        self.buttons_down &= !bit;
                    }
                    let p = pos - rect.min;
                    self.send_active("Input.dispatchMouseEvent", json!({
                        "type": if pressed { "mousePressed" } else { "mouseReleased" },
                        "x": p.x, "y": p.y, "button": name, "buttons": self.buttons_down,
                        "clickCount": count, "modifiers": cdp_modifiers(modifiers),
                    }));
                }
                Event::MouseWheel { unit, delta, modifiers, .. } => {
                    let Some(pos) = ui.input(|i| i.pointer.hover_pos()) else { continue };
                    if !on_page(pos) {
                        continue;
                    }
                    let step = match unit {
                        egui::MouseWheelUnit::Point => 1.0,
                        egui::MouseWheelUnit::Line => 40.0,
                        egui::MouseWheelUnit::Page => rect.height(),
                    };
                    let p = pos - rect.min;
                    self.send_active("Input.dispatchMouseEvent", json!({
                        "type": "mouseWheel", "x": p.x, "y": p.y,
                        "deltaX": -delta.x * step, "deltaY": -delta.y * step,
                        "modifiers": cdp_modifiers(modifiers),
                    }));
                }
                Event::Text(text) | Event::Paste(text) if focused => {
                    self.send_active("Input.insertText", json!({ "text": text }));
                }
                Event::Key { key, pressed, modifiers, .. } if focused => {
                    let Some((name, code, vk)) = key_info(key) else { continue };
                    let mut params = json!({
                        "type": if pressed { "rawKeyDown" } else { "keyUp" },
                        "key": name, "code": code, "windowsVirtualKeyCode": vk,
                        "modifiers": cdp_modifiers(modifiers),
                    });
                    if pressed && key == Key::Enter {
                        params["type"] = json!("keyDown");
                        params["text"] = json!("\r");
                    }
                    self.send_active("Input.dispatchKeyEvent", params);
                }
                _ => {}
            }
        }
    }

    fn click_count(&mut self, pos: Pos2, button: PointerButton) -> u32 {
        let now = Instant::now();
        let count = match self.last_press {
            Some((t, p, b, n)) if b == button && now - t < Duration::from_millis(500) && p.distance(pos) < 5.0 => n + 1,
            _ => 1,
        };
        self.last_press = Some((now, pos, button, count));
        count
    }

    // ---- drawing ----

    fn tab_strip(&mut self, ui: &mut egui::Ui) {
        let mut activate = None;
        let mut close = None;
        let mut add = false;
        let mut action = None;
        ui.horizontal(|outer| {
            // The window buttons and a grab strip keep their place; tabs get the rest and clip.
            let tabs_w = (outer.available_width() - CAPTION_W * 3.0 - GRAB_W).max(0.0);
            let (area, _) = outer.allocate_exact_size(vec2(tabs_w, 32.0), Sense::hover());
            let mut tabs_ui = outer.new_child(egui::UiBuilder::new().max_rect(area).layout(egui::Layout::left_to_right(egui::Align::Center)));
            tabs_ui.set_clip_rect(area.intersect(outer.clip_rect()));
            let ui = &mut tabs_ui;
            ui.spacing_mut().item_spacing.x = 2.0;
            let reserve = 40.0; // the + button
            let n = self.tabs.len().max(1) as f32;
            let width = ((ui.available_width() - reserve) / n).clamp(60.0, 240.0);
            for (i, tab) in self.tabs.iter().enumerate() {
                let (rect, resp) = ui.allocate_exact_size(vec2(width, 32.0), Sense::click());
                let selected = i == self.active;
                let fill = if selected { TAB_SELECTED } else if resp.hovered() { TAB_HOVER } else { STRIP_BG };
                ui.painter().rect_filled(rect, CornerRadius::same(4), fill);
                let close_rect = Rect::from_center_size(pos2(rect.right() - 16.0, rect.center().y), vec2(22.0, 22.0));
                let close_resp = ui.interact(close_rect, ui.scope_id().with(("close", tab.key)), Sense::click()).on_hover_text("Close tab (Ctrl+W)");
                if close_resp.hovered() {
                    ui.painter().rect_filled(close_rect, CornerRadius::same(3), BUTTON_HOVER);
                }
                icon(ui.painter(), close_rect.shrink(6.0), Icon::Close, TEXT);
                let text_left = if tab.loading {
                    let spin = Rect::from_center_size(pos2(rect.left() + 16.0, rect.center().y), vec2(14.0, 14.0));
                    egui::Spinner::new().size(14.0).color(ACCENT).paint_at(ui, spin);
                    rect.left() + 30.0
                } else {
                    rect.left() + 12.0
                };
                let title = if tab.title.is_empty() { tab_label(&tab.url) } else { tab.title.clone() };
                let text_clip = Rect::from_min_max(pos2(text_left, rect.top()), pos2(close_rect.left() - 4.0, rect.bottom()));
                ui.painter_at(text_clip).text(
                    pos2(text_left, rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    title,
                    egui::FontId::proportional(13.0),
                    if selected { TEXT } else { TEXT_DIM.gamma_multiply(1.4) },
                );
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, format!("Tab {}", i + 1)));
                egui::Popup::context_menu(&resp).style(crate::theme::menu).show(|ui| {
                    if let Some(chosen) = tab_menu(ui, tab, self.window.is_some() && edge_view::available()) {
                        action = Some((i, chosen));
                    }
                });
                if close_resp.clicked() || resp.middle_clicked() {
                    close = Some(i);
                } else if resp.clicked() {
                    activate = Some(i);
                }
            }
            add = icon_button(ui, Icon::Plus, true, "Open a new tab (Ctrl+T)").clicked();
            let rest = ui.available_width();
            grab_area(ui, rest);
            self.window_controls(outer);
        });
        if let Some((i, action)) = action {
            self.tab_action(i, action);
        }
        if let Some(i) = close {
            self.close_tab(i);
        } else if let Some(i) = activate {
            self.activate(i);
        }
        if add {
            self.new_tab("about:blank".into());
        }
    }

    /// The title bar's job, since the window has no decorations: drag area and window buttons.
    fn window_controls(&self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        ui.spacing_mut().item_spacing.x = 0.0;
        grab_area(ui, (ui.available_width() - CAPTION_W * 3.0).max(0.0));
        let caption = |ui: &mut egui::Ui, kind: Icon, tip: &str, hover: Color32| {
            let (rect, resp) = ui.allocate_exact_size(vec2(CAPTION_W, 32.0), Sense::click());
            if resp.hovered() {
                ui.painter().rect_filled(rect, CornerRadius::same(4), hover);
            }
            icon(ui.painter(), Rect::from_center_size(rect.center(), vec2(11.0, 11.0)), kind, TEXT);
            resp.on_hover_text(tip).clicked()
        };
        if caption(ui, Icon::Minimize, "Minimize", BUTTON_HOVER) {
            ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
        }
        let (kind, tip) = if maximized { (Icon::Restore, "Restore Down") } else { (Icon::Maximize, "Maximize") };
        if caption(ui, kind, tip, BUTTON_HOVER) {
            ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
        }
        if caption(ui, Icon::Close, "Close", Color32::from_rgb(0xe8, 0x11, 0x23)) {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }

    /// Resizing from the window edges, which an undecorated window doesn't do by itself.
    fn resize_edges(&self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().maximized.unwrap_or(false)) {
            return;
        }
        let Some(p) = ctx.input(|i| i.pointer.hover_pos()) else { return };
        let r = ctx.content_rect();
        let (w, e, n, s) = (p.x < r.left() + EDGE, p.x > r.right() - EDGE, p.y < r.top() + EDGE, p.y > r.bottom() - EDGE);
        use egui::{CursorIcon as C, ResizeDirection as D};
        let (dir, cursor) = match (n, s, w, e) {
            (true, _, true, _) => (D::NorthWest, C::ResizeNwSe),
            (true, _, _, true) => (D::NorthEast, C::ResizeNeSw),
            (_, true, true, _) => (D::SouthWest, C::ResizeNeSw),
            (_, true, _, true) => (D::SouthEast, C::ResizeNwSe),
            (true, ..) => (D::North, C::ResizeVertical),
            (_, true, ..) => (D::South, C::ResizeVertical),
            (_, _, true, _) => (D::West, C::ResizeHorizontal),
            (_, _, _, true) => (D::East, C::ResizeHorizontal),
            _ => return,
        };
        ctx.set_cursor_icon(cursor);
        if ctx.input(|i| i.pointer.primary_pressed()) {
            ctx.send_viewport_cmd(ViewportCommand::BeginResize(dir));
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        let (can_back, can_fwd, loading) = self.tabs.get(self.active).map_or((false, false, false), |t| {
            let (back, forward) = t.edge.as_ref().map_or((t.history_index > 0, t.history_index + 1 < t.history.len()), |e| e.history());
            (back, forward, t.loading)
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if icon_button(ui, Icon::Back, can_back, "Go back one page (Alt+Left)").clicked() {
                self.go_history(-1);
            }
            if icon_button(ui, Icon::Forward, can_fwd, "Go forward one page (Alt+Right)").clicked() {
                self.go_history(1);
            }
            let (reload_icon, reload_tip) = if loading { (Icon::Close, "Stop loading this page") } else { (Icon::Reload, "Reload current page (F5)") };
            if icon_button(ui, reload_icon, true, reload_tip).clicked() {
                self.reload_or_stop();
            }
            ui.add_space(4.0);

            let (field, _) = ui.allocate_exact_size(vec2(ui.available_width() - 112.0, 32.0), Sense::hover());
            let edit_id = egui::Id::unique("urlbar");
            let focused = ui.memory(|m| m.has_focus(edit_id));
            ui.painter().rect(field, CornerRadius::same(4), FIELD_BG, Stroke::new(if focused { 2.0 } else { 0.0 }, ACCENT), StrokeKind::Inside);
            let star_rect = Rect::from_center_size(pos2(field.right() - 18.0, field.center().y), vec2(28.0, 28.0));
            let inner = Rect::from_min_max(field.min + vec2(10.0, 7.0), pos2(star_rect.left() - 4.0, field.bottom() - 7.0));
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner));
            let out = egui::TextEdit::singleline(&mut self.url_text)
                .id(edit_id)
                .frame(egui::Frame::NONE)
                .hint_text("Search with Google or enter address")
                .text_color(TEXT)
                .font(egui::FontId::proportional(14.0))
                .desired_width(inner.width())
                .show(&mut child);
            if self.url_focus_request {
                self.url_focus_request = false;
                out.response.request_focus();
            }
            if out.response.gained_focus() {
                select_all(ui.ctx(), &out, self.url_text.chars().count());
            }
            self.url_edited |= out.response.changed();
            if out.response.lost_focus() {
                self.url_edited = false;
                if ui.input(|i| i.key_pressed(Key::Enter)) {
                    let text = self.url_text.clone();
                    ui.memory_mut(|m| m.request_focus(self.page_id));
                    self.navigate(&text);
                } else if let Some(t) = self.tabs.get(self.active) {
                    self.url_text = display_url(&t.url); // it may have changed while the user typed
                }
            }

            // Star: bookmark the current page.
            let page_url = self.tabs.get(self.active).map(|t| t.url.clone()).unwrap_or_default();
            if !page_url.is_empty() && page_url != "about:blank" {
                let marked = self.bookmarks.contains(&page_url);
                let tip = if marked { "Remove bookmark (Ctrl+D)" } else { "Bookmark this page (Ctrl+D)" };
                let star = ui.interact(star_rect, ui.scope_id().with("star"), Sense::click()).on_hover_text(tip);
                if star.hovered() {
                    ui.painter().rect_filled(star_rect, CornerRadius::same(4), BUTTON_HOVER);
                }
                icon(ui.painter(), star_rect.shrink(7.0), if marked { Icon::StarFilled } else { Icon::Star }, if marked { ACCENT } else { TEXT });
                if star.clicked() {
                    self.toggle_bookmark();
                }
            }

            ui.add_space(4.0);
            let blocker = self.interceptor.blocker.clone();
            let session = self.tabs.get(self.active).and_then(|t| t.session.clone()).unwrap_or_default();
            let blocked = blocker.blocked_count(&session);
            let host = self.tabs.get(self.active).and_then(|t| url::Url::parse(&t.url).ok()?.host_str().map(String::from));
            let real_edge = self.active_edge().is_some();
            let active = !real_edge && blocker.enabled() && !host.as_deref().is_some_and(|h| blocker.site_allowed(h));
            let tip = if active { format!("Ad blocker: {blocked} blocked on this page") } else if real_edge { "The ad blocker and add-ons do not work in a real Edge tab".into() } else { "Ad blocker is off here".into() };
            let shield = icon_button(ui, if active { Icon::Shield } else { Icon::ShieldOff }, true, &tip);
            if active && blocked > 0 {
                let r = shield.rect;
                let text = if blocked > 99 { "99+".to_string() } else { blocked.to_string() };
                let badge = Rect::from_center_size(pos2(r.right() - 8.0, r.bottom() - 8.0), vec2(6.0 + 6.0 * text.len() as f32, 13.0));
                ui.painter().rect_filled(badge, CornerRadius::same(6), ACCENT);
                ui.painter().text(badge.center(), egui::Align2::CENTER_CENTER, text, egui::FontId::proportional(9.5), STRIP_BG);
            }
            egui::Popup::menu(&shield).style(crate::theme::menu).show(|ui| {
                ui.set_min_width(260.0);
                let mut on = blocker.enabled();
                if ui.checkbox(&mut on, "Block ads and trackers").changed() {
                    blocker.set_enabled(on);
                }
                if let Some(h) = &host {
                    let mut off = blocker.site_allowed(h);
                    if ui.add_enabled(on, egui::Checkbox::new(&mut off, format!("Off for {h}"))).changed() {
                        blocker.set_site_allowed(h, off);
                    }
                }
                ui.separator();
                ui.weak(blocker.status.lock().map(|s| s.clone()).unwrap_or_default());
                if ui.button("Update filter lists").clicked() {
                    let b = blocker.clone();
                    std::thread::spawn(move || b.refresh(true));
                }
                ui.weak("Changes apply on the next page load.");
            });
            if icon_button(ui, Icon::Puzzle, true, "Add-ons (Ctrl+Shift+A)").clicked() {
                self.addons_open = !self.addons_open;
            }
            let menu = icon_button(ui, Icon::Library, true, "Bookmarks");
            // Our own open flag, not egui's single popup slot: a right-click menu on an entry
            // takes that slot and would otherwise close this menu.
            if menu.clicked() {
                self.bookmarks_menu_open = !self.bookmarks_menu_open;
            }
            let mut open = self.bookmarks_menu_open;
            egui::Popup::menu(&menu)
                .open_bool(&mut open)
                .style(crate::theme::menu)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| self.bookmarks_menu(ui));
            self.bookmarks_menu_open = open;
        });
    }

    fn import_menu(&mut self, ui: &mut egui::Ui) {
        ui.set_min_width(240.0);
        let sources = self.import_sources.get_or_insert_with(crate::import::detect).clone();
        if sources.is_empty() {
            ui.weak("No other browsers found");
        }
        let mut chosen = None;
        for s in &sources {
            if ui.button(format!("From {}", s.name)).clicked() {
                chosen = Some(s.clone());
            }
        }
        ui.separator();
        if ui.button("From a bookmarks HTML file…").clicked() {
            if let Some(path) = rfd::FileDialog::new().add_filter("Bookmarks HTML", &["html", "htm"]).pick_file() {
                chosen = Some(crate::import::Source { name: "HTML file".into(), path, kind: crate::import::Kind::Html });
            }
        }
        if let Some(s) = chosen {
            self.import_bookmarks(&s);
            ui.close();
        }
    }

    /// Imports a source into its own folder; the result shows as a notice at the bottom.
    pub fn import_bookmarks(&mut self, s: &crate::import::Source) {
        let folder = format!("Imported from {}", s.name);
        self.import_status = Some(match crate::import::read(s) {
            Ok(items) => {
                let total = items.len();
                let added = self.bookmarks.import(&folder, items);
                format!("{added} of {total} bookmarks imported into \"{folder}\"")
            }
            Err(e) => format!("Import from {} failed: {e}", s.name),
        });
    }

    pub fn import_status(&self) -> Option<&str> {
        self.import_status.as_deref()
    }

    fn bookmarks_menu(&mut self, ui: &mut egui::Ui) {
        ui.set_min_width(260.0);
        let url = self.tabs.get(self.active).map(|t| t.url.clone()).unwrap_or_default();
        let label = if self.bookmarks.contains(&url) { "Remove bookmark for this page" } else { "Bookmark this page" };
        if ui.add_enabled(!url.is_empty() && url != "about:blank", egui::Button::new(label).shortcut_text("Ctrl+D")).clicked() {
            self.toggle_bookmark();
            ui.close();
        }
        let bar = if self.show_bookmarks_bar { "Hide bookmarks toolbar" } else { "Show bookmarks toolbar" };
        if ui.add(egui::Button::new(bar).shortcut_text("Ctrl+Shift+B")).clicked() {
            self.show_bookmarks_bar = !self.show_bookmarks_bar;
            ui.close();
        }
        ui.separator();
        if self.bookmarks.items.is_empty() {
            ui.weak("No bookmarks yet");
        }
        let mut open = None;
        let mut delete = None;
        let mut delete_folder = None;
        let pick = |ui: &mut egui::Ui, i: usize, b: &crate::bookmarks::Bookmark, open: &mut Option<(usize, bool)>, delete: &mut Option<usize>| {
            let r = ui.add(egui::Button::new(truncate(&b.title, 48)).truncate()).on_hover_text(&b.url);
            if r.clicked() {
                *open = Some((i, false));
            } else if r.middle_clicked() {
                *open = Some((i, true));
            }
            egui::Popup::context_menu(&r).style(crate::theme::menu).show(|ui| {
                if ui.button("Delete").clicked() {
                    *delete = Some(i);
                }
            });
        };
        for folder in self.bookmarks.folders() {
            let row = ui.menu_button(format!("📁 {folder}"), |ui| {
                egui::ScrollArea::vertical().max_height(480.0).show(ui, |ui| {
                    for (i, b) in self.bookmarks.items.iter().enumerate().filter(|(_, b)| b.folder == folder) {
                        pick(ui, i, b, &mut open, &mut delete);
                    }
                });
            });
            // On right-click only, so one slip can't remove a whole import.
            egui::Popup::context_menu(&row.response).style(crate::theme::menu).show(|ui| {
                if ui.button("Delete folder and its bookmarks").clicked() {
                    delete_folder = Some(folder.clone());
                }
            });
        }
        egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
            for (i, b) in self.bookmarks.items.iter().enumerate().filter(|(_, b)| b.folder.is_empty()) {
                pick(ui, i, b, &mut open, &mut delete);
            }
        });
        if let Some(i) = delete {
            self.bookmarks.remove(i);
        }
        if let Some(f) = delete_folder {
            self.bookmarks.remove_folder(&f);
        }
        ui.separator();
        ui.menu_button("Import bookmarks", |ui| self.import_menu(ui));
        ui.separator();
        ui.horizontal(|ui| {
            ui.weak(format!("rBrowser v{}", crate::updater::CURRENT_VERSION));
            if ui.button("Check for updates").clicked() {
                self.update_dismissed = None;
                self.updater.check_now(ui.ctx().clone());
            }
        });
        match self.updater.state() {
            UpdateState::Checking => drop(ui.weak("Checking for updates...")),
            UpdateState::UpToDate => drop(ui.weak("You are up to date.")),
            _ => {}
        }
        if let Some((i, new_tab)) = open {
            let url = self.bookmarks.items[i].url.clone();
            self.open(&url, new_tab);
            ui.close();
        }
    }

    fn bookmarks_bar(&mut self, ui: &mut egui::Ui) {
        let mut action = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 14.0;
            let more_width = 34.0;
            let mut hidden = Vec::new();
            for (i, b) in self.bookmarks.items.iter().enumerate().filter(|(_, b)| b.folder.is_empty()) {
                let text = truncate(&b.title, 24);
                let width = ui.fonts_mut(|f| f.layout_no_wrap(text.clone(), egui::FontId::proportional(13.0), TEXT).size().x) + 30.0;
                if !hidden.is_empty() || width > ui.available_width() - more_width {
                    hidden.push(i);
                    continue;
                }
                let r = ui.add(egui::Button::new(egui::RichText::new(text).size(13.0).color(TEXT)).frame(false).min_size(vec2(0.0, 24.0))).on_hover_text(&b.url);
                bookmark_actions(&r, i, &mut action);
            }
            if !hidden.is_empty() {
                let more = ui.add(egui::Button::new(egui::RichText::new("»").size(15.0).color(TEXT)).frame(false).min_size(vec2(28.0, 24.0))).on_hover_text("More bookmarks");
                egui::Popup::menu(&more).style(crate::theme::menu).show(|ui| {
                    for i in hidden {
                        let b = &self.bookmarks.items[i];
                        let r = ui.add(egui::Button::new(truncate(&b.title, 48)).truncate()).on_hover_text(&b.url);
                        bookmark_actions(&r, i, &mut action);
                    }
                });
            }
        });
        match action {
            Some(BookmarkAction::Open(i, new_tab)) => {
                let url = self.bookmarks.items[i].url.clone();
                self.open(&url, new_tab);
            }
            Some(BookmarkAction::Delete(i)) => self.bookmarks.remove(i),
            None => {}
        }
    }

    fn page(&mut self, ui: &mut egui::Ui) {
        let rect = ui.max_rect();
        self.page_rect = rect;
        let resp = ui.interact(rect, self.page_id, Sense::click_and_drag());
        if resp.clicked() || resp.drag_started() || resp.secondary_clicked() {
            resp.request_focus();
        }
        let focused = resp.has_focus();
        if focused {
            // Keep Tab, arrows and Escape for the page instead of egui focus navigation.
            ui.memory_mut(|m| m.set_focus_lock_filter(self.page_id, EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true }));
        }

        // Track the viewport; push it to the engine once the size has settled.
        let scale = ui.ctx().pixels_per_point();
        let wanted = (rect.width().round().max(1.0) as u32, rect.height().round().max(1.0) as u32);
        if wanted != self.viewport_wanted || scale != self.scale {
            if scale != self.scale {
                self.viewport = (0, 0); // sent again even if the size in points stays
            }
            self.viewport_wanted = wanted;
            self.scale = scale;
            self.viewport_changed = Instant::now();
        }
        if self.viewport != self.viewport_wanted {
            let settle = Duration::from_millis(120);
            if self.viewport_changed.elapsed() >= settle || self.viewport == (0, 0) {
                self.viewport = self.viewport_wanted;
                let sessions: Vec<String> = self.tabs.iter().filter_map(|t| t.session.clone()).collect();
                for s in sessions {
                    self.set_metrics(&s);
                }
            } else {
                ui.ctx().request_repaint_after(settle);
            }
        }

        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, CornerRadius::ZERO, Color32::WHITE);
        if let Some(why) = &self.fatal {
            painter.text(rect.center(), egui::Align2::CENTER_CENTER, format!("The engine stopped: {why}"), egui::FontId::proportional(16.0), Color32::DARK_RED);
            return;
        }
        if let Some(edge) = self.active_edge() {
            // Seen while Edge starts, fails, or is hidden for a menu.
            painter.rect_filled(rect, CornerRadius::ZERO, TOOLBAR_BG);
            let text = match edge.error() {
                Some(e) => format!("Edge could not show this page: {e}\nReload (F5) tries again."),
                None if edge.ready() => String::new(),
                None => "Starting Edge…".into(),
            };
            painter.text(rect.center(), egui::Align2::CENTER_CENTER, text, egui::FontId::proportional(16.0), TEXT);
            return;
        }
        if let Some(tab) = self.tabs.get_mut(self.active) {
            if let Some(tex) = &tab.texture {
                let size = if tab.frame_css.x > 0.0 { tab.frame_css } else { tex.resolution_vec2() / scale };
                let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                // Frame pixels to screen points.
                let k = size / tex.resolution_vec2();
                let to_screen = |r: [f32; 4]| Rect::from_min_size(rect.min + vec2(r[0] * k.x, r[1] * k.y), vec2(r[2] * k.x, r[3] * k.y));
                for layer in &tab.layers {
                    let clip = to_screen(layer.clip).intersect(rect);
                    painter.rect_filled(clip, CornerRadius::ZERO, Color32::BLACK);
                    if let Some(pic) = crate::media_backend::layer_picture(layer.key) {
                        let fresh = tab.video_textures.get(&layer.key).is_some_and(|(pts, _)| *pts == pic.pts_us);
                        if !fresh {
                            let img = egui::ColorImage::from_rgba_unmultiplied([pic.width as usize, pic.height as usize], &pic.rgba);
                            match tab.video_textures.get_mut(&layer.key) {
                                Some((pts, t)) => {
                                    t.set(img, TextureOptions::LINEAR);
                                    *pts = pic.pts_us;
                                }
                                None => {
                                    let t = ui.ctx().load_texture(format!("video-{}", layer.key), img, TextureOptions::LINEAR);
                                    tab.video_textures.insert(layer.key, (pic.pts_us, t));
                                }
                            }
                        }
                    }
                    if let Some((_, t)) = tab.video_textures.get(&layer.key) {
                        painter.with_clip_rect(clip).image(t.id(), to_screen(layer.rect), uv, Color32::WHITE);
                    }
                }
                painter.image(tex.id(), Rect::from_min_size(rect.min, size), uv, Color32::WHITE);
                if !tab.layers.is_empty() {
                    // shortcut: repaints every display frame while a video is on the page, also
                    // when it is paused. Upgrade: ask the player when its next picture is due.
                    ui.ctx().request_repaint();
                }
            }
        }
        self.forward_input(ui, rect, focused);
    }
}

impl eframe::App for BrowserApp {
    /// Unlike `ui` this also runs while the window is minimized, where a link from another program must open too.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        const EVERY: Duration = Duration::from_secs(1);
        ctx.request_repaint_after(EVERY);
        if self.requests_polled.elapsed() < EVERY {
            return;
        }
        self.requests_polled = Instant::now();
        for arg in self.profile.as_deref().map(crate::store::take_open_requests).unwrap_or_default() {
            self.open_argument(ctx, &arg);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        self.window = match frame.window_handle().map(|h| h.as_raw()) {
            Ok(RawWindowHandle::Win32(h)) => Some((h.hwnd.get(), ui.ctx().clone())),
            _ => None,
        };
        self.show(ui);
    }

    fn on_exit(&mut self) {
        // The engine saves the profile when a connection closes; open tabs' connections never do.
        obscura_cdp::save_shared_profile();
    }
}

impl BrowserApp {
    /// Starts the background update checks, if the settings allow them.
    pub fn start_update_checks(&self, ctx: &egui::Context) {
        if self.settings.auto_update {
            self.updater.start_background_checks(ctx.clone());
        }
    }

    fn update_bar(&mut self, ui: &mut egui::Ui) {
        const MB: f64 = 1024.0 * 1024.0;
        let state = self.updater.state();
        // What "Later" or "Dismiss" hides: this version, or this error.
        let (text, dismiss) = match &state {
            UpdateState::Available(info) => (format!("rBrowser {} is available", info.version), Some(&info.version)),
            UpdateState::Downloading { version, downloaded, total, bytes_per_sec } => {
                let of = if *total > 0 { format!(" / {:.1}", *total as f64 / MB) } else { String::new() };
                (format!("Downloading rBrowser {version}: {:.1}{of} MB ({:.1} MB/s)", *downloaded as f64 / MB, bytes_per_sec / MB), None)
            }
            UpdateState::Verifying { version } => (format!("Verifying and installing {version}..."), None),
            UpdateState::ReadyToRestart { version } => (format!("rBrowser {version} installed."), Some(version)),
            UpdateState::Error(msg) => (format!("Update error: {msg}"), Some(msg)),
            _ => return,
        };
        if dismiss.is_some() && self.update_dismissed.as_ref() == dismiss {
            return;
        }
        let failed = matches!(state, UpdateState::Error(_));
        let fill = if failed { Color32::from_rgb(0x4a, 0x23, 0x29) } else { TAB_SELECTED };
        let bar = egui::Panel::top("update-bar").frame(egui::Frame::new().fill(fill).inner_margin(egui::Margin::symmetric(10, 5)));
        bar.show_separator_line(false).show(ui, |ui| ui.horizontal(|ui| {
            let ctx = ui.ctx().clone();
            if matches!(state, UpdateState::Verifying { .. }) {
                ui.add(egui::Spinner::new().size(14.0).color(ACCENT));
            }
            ui.label(egui::RichText::new(text).color(TEXT));
            match &state {
                UpdateState::Available(info) => {
                    if ui.button("Update now").clicked() {
                        self.updater.install_update(ctx, info.clone());
                    }
                    if !info.html_url.is_empty() && ui.button("Release notes").clicked() {
                        self.open(&info.html_url, true);
                    }
                }
                UpdateState::Downloading { downloaded, total, .. } => {
                    let done = if *total > 0 { *downloaded as f32 / *total as f32 } else { 0.0 };
                    ui.add(egui::ProgressBar::new(done).desired_width(180.0).show_percentage());
                }
                UpdateState::ReadyToRestart { .. } => {
                    if ui.button("Restart to update").clicked() {
                        crate::updater::request_restart();
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                    }
                }
                UpdateState::Error(_) => {
                    if ui.button("Retry").clicked() {
                        match self.updater.last_info() {
                            Some(info) => self.updater.install_update(ctx, info),
                            None => self.updater.check_now(ctx),
                        }
                    }
                }
                _ => {}
            }
            if let Some(what) = dismiss && ui.button(if failed { "Dismiss" } else { "Later" }).clicked() {
                self.update_dismissed = Some(what.clone());
            }
        }));
    }

    /// One frame of the whole window.
    pub fn show(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if !self.themed {
            crate::theme::apply(&ctx);
            self.themed = true;
        }
        self.pump(&ctx);
        self.poll_titles(&ctx);
        self.unload_idle_tabs();
        self.sync_addons();
        self.pump_edge(&ctx);
        self.shortcuts(&ctx);
        self.resize_edges(&ctx);

        egui::Panel::top("tabs")
            .frame(egui::Frame::new().fill(STRIP_BG).inner_margin(egui::Margin { left: 6, right: 6, top: 6, bottom: 2 }))
            .show_separator_line(false)
            .show(ui, |ui| self.tab_strip(ui));
        egui::Panel::top("toolbar")
            .frame(egui::Frame::new().fill(TOOLBAR_BG).inner_margin(egui::Margin::symmetric(6, 4)))
            .show_separator_line(false)
            .show(ui, |ui| self.toolbar(ui));
        if self.show_bookmarks_bar && self.bookmarks.items.iter().any(|b| b.folder.is_empty()) {
            egui::Panel::top("bookmarks")
                .frame(egui::Frame::new().fill(TOOLBAR_BG).inner_margin(egui::Margin { left: 8, right: 8, top: 0, bottom: 4 }))
                .show_separator_line(false)
                .show(ui, |ui| self.bookmarks_bar(ui));
        }
        self.update_bar(ui);
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(Color32::WHITE))
            .show(ui, |ui| self.page(ui));

        self.addons_window(&ctx);
        if let Some(msg) = self.import_status.clone() {
            egui::Area::new(egui::Id::unique("import-status")).anchor(egui::Align2::CENTER_BOTTOM, vec2(0.0, -16.0)).show(&ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(msg);
                        if ui.button("OK").clicked() {
                            self.import_status = None;
                        }
                    });
                });
            });
        }

        self.place_edge(&ctx);

        let title = match self.tabs.get(self.active) {
            Some(t) if !t.title.is_empty() => format!("{} — rBrowser", t.title),
            _ => "rBrowser".to_string(),
        };
        if title != self.window_title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.window_title = title;
        }
    }
}

/// Asked before unloading a tab: is it playing media, or holding form input not yet sent?
/// Compares with the HTML attributes, not `defaultValue`/`defaultChecked`: Obscura lacks those.
const UNLOAD_CHECK: &str = "(() => {
  const media = [...document.querySelectorAll('video, audio')].some(m => !m.paused && !m.ended);
  const form = [...document.querySelectorAll('input, textarea, select')].some(e => {
    if (e.tagName === 'SELECT') {
      const d = [...e.options].findIndex(o => o.hasAttribute('selected'));
      return e.selectedIndex !== (d < 0 ? (e.multiple ? -1 : 0) : d);
    }
    if (e.type === 'checkbox' || e.type === 'radio') return e.checked !== e.hasAttribute('checked');
    if (['hidden', 'submit', 'button', 'reset', 'image'].includes(e.type)) return false;
    return e.value !== (e.tagName === 'TEXTAREA' ? e.textContent : e.getAttribute('value') ?? '');
  });
  return { media, form };
})()";

fn new_tab_state(key: u64, target_id: Option<String>, initial_url: String, identity: Identity) -> Tab {
    Tab {
        key,
        target_id,
        session: None,
        title: String::new(),
        url: String::new(),
        initial_url,
        initial_post: None,
        texture: None,
        frame_css: Vec2::ZERO,
        layers: Vec::new(),
        video_textures: HashMap::new(),
        loading: false,
        history: Vec::new(),
        history_index: 0,
        secret: uuid::Uuid::new_v4().simple().to_string() + &uuid::Uuid::new_v4().simple().to_string(),
        loader_id: None,
        loader_gen: None,
        last_active: Instant::now(),
        idle_bonus: Duration::ZERO,
        discarded: false,
        identity,
        edge: None,
    }
}

/// A tab's right-click menu.
fn tab_menu(ui: &mut egui::Ui, tab: &Tab, edge_available: bool) -> Option<TabAction> {
    let mut action = None;
    let real_edge = tab.edge.is_some();
    ui.set_min_width(230.0);
    ui.weak("Identify as");
    for identity in Identity::ALL {
        if ui.add_enabled(!real_edge, egui::RadioButton::new(!real_edge && tab.identity == identity, identity.label())).clicked() {
            action = Some(TabAction::Identify(identity));
        }
    }
    ui.separator();
    let mut on = real_edge;
    let real = ui.add_enabled(edge_available, egui::Checkbox::new(&mut on, "Use the real Edge engine"));
    let real = real.on_disabled_hover_text("Needs Microsoft's WebView2 runtime");
    if real.on_hover_text("Separate cookies; no ad blocker or add-ons").changed() {
        action = Some(TabAction::RealEdge(on));
    }
    ui.weak("The page is loaded again.");
    if action.is_some() {
        ui.close();
    }
    action
}

enum BookmarkAction {
    Open(usize, bool),
    Delete(usize),
}

/// Click opens, middle-click opens in a new tab, right-click offers both plus delete.
fn bookmark_actions(r: &egui::Response, i: usize, action: &mut Option<BookmarkAction>) {
    if r.clicked() {
        *action = Some(BookmarkAction::Open(i, false));
    } else if r.middle_clicked() {
        *action = Some(BookmarkAction::Open(i, true));
    }
    egui::Popup::context_menu(&r).style(crate::theme::menu).show(|ui| {
        if ui.button("Open").clicked() {
            *action = Some(BookmarkAction::Open(i, false));
        }
        if ui.button("Open in new tab").clicked() {
            *action = Some(BookmarkAction::Open(i, true));
        }
        ui.separator();
        if ui.button("Delete").clicked() {
            *action = Some(BookmarkAction::Delete(i));
        }
    });
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max { s.to_string() } else { format!("{}…", s.chars().take(max - 1).collect::<String>()) }
}

fn select_all(ctx: &egui::Context, out: &egui::text_edit::TextEditOutput, len: usize) {
    use egui::text::{CCursor, CCursorRange};
    let mut state = out.state.clone();
    state.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(0), CCursor::new(len))));
    state.store(ctx, out.response.id);
}

fn display_url(url: &str) -> String {
    if url == "about:blank" { String::new() } else { url.to_string() }
}

fn tab_label(url: &str) -> String {
    if url.is_empty() || url == "about:blank" { NEW_TAB_TITLE.into() } else { url.into() }
}

/// Turns address-bar input into a URL: known schemes pass through, host-like text gets a
/// scheme, anything else becomes a search.
pub fn normalize_url(input: &str) -> Option<String> {
    let s = input.trim();
    if s.is_empty() {
        return None;
    }
    // A local path is opened, not sent to the search engine.
    if let Ok(u) = url::Url::from_file_path(s) {
        return Some(u.to_string());
    }
    if let Ok(u) = url::Url::parse(s) {
        if matches!(u.scheme(), "http" | "https" | "about" | "data" | "file") {
            return Some(u.to_string());
        }
    }
    let host = s.split(['/', '?', '#']).next().unwrap_or(s);
    let is_local = host == "localhost" || host.starts_with('[') || host.starts_with("localhost:") || host.parse::<std::net::Ipv4Addr>().is_ok() || host.split(':').next().is_some_and(|h| h.parse::<std::net::Ipv4Addr>().is_ok());
    if !s.contains(char::is_whitespace) && (is_local || (host.contains('.') && !host.starts_with('.') && !host.ends_with('.'))) {
        let scheme = if is_local { "http" } else { "https" };
        if let Ok(u) = url::Url::parse(&format!("{scheme}://{s}")) {
            return Some(u.to_string());
        }
    }
    let q: String = url::form_urlencoded::byte_serialize(s.as_bytes()).collect();
    Some(format!("https://www.google.com/search?q={q}"))
}

fn mouse_button(b: PointerButton) -> Option<(&'static str, u32)> {
    match b {
        PointerButton::Primary => Some(("left", 1)),
        PointerButton::Secondary => Some(("right", 2)),
        PointerButton::Middle => Some(("middle", 4)),
        _ => None,
    }
}

fn cdp_modifiers(m: Modifiers) -> u32 {
    (m.alt as u32) | (m.ctrl as u32) << 1 | (m.mac_cmd as u32) << 2 | (m.shift as u32) << 3
}

/// Non-text keys as CDP needs them: key, code, Windows virtual key code.
/// shortcut: printable keys arrive as Input.insertText only, so page keydown handlers
/// for letters (games, editors) don't fire; map them too if that matters.
fn key_info(key: Key) -> Option<(&'static str, &'static str, u32)> {
    Some(match key {
        Key::Enter => ("Enter", "Enter", 13),
        Key::Backspace => ("Backspace", "Backspace", 8),
        Key::Tab => ("Tab", "Tab", 9),
        Key::Escape => ("Escape", "Escape", 27),
        Key::Delete => ("Delete", "Delete", 46),
        Key::ArrowLeft => ("ArrowLeft", "ArrowLeft", 37),
        Key::ArrowUp => ("ArrowUp", "ArrowUp", 38),
        Key::ArrowRight => ("ArrowRight", "ArrowRight", 39),
        Key::ArrowDown => ("ArrowDown", "ArrowDown", 40),
        Key::Home => ("Home", "Home", 36),
        Key::End => ("End", "End", 35),
        Key::PageUp => ("PageUp", "PageUp", 33),
        Key::PageDown => ("PageDown", "PageDown", 34),
        _ => return None,
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Icon {
    Back,
    Forward,
    Reload,
    Close,
    Plus,
    Star,
    StarFilled,
    Library,
    Puzzle,
    Shield,
    ShieldOff,
    Minimize,
    Maximize,
    Restore,
}

/// Empty title-bar space: drag moves the window, double-click maximizes or restores it.
fn grab_area(ui: &mut egui::Ui, width: f32) {
    let (_, drag) = ui.allocate_exact_size(vec2(width, 32.0), Sense::click_and_drag());
    let ctx = ui.ctx();
    if drag.double_clicked() {
        let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
    } else if drag.drag_started_by(egui::PointerButton::Primary) {
        ctx.send_viewport_cmd(ViewportCommand::StartDrag);
    }
}

fn icon_button(ui: &mut egui::Ui, kind: Icon, enabled: bool, tooltip: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(32.0, 32.0), if enabled { Sense::click() } else { Sense::hover() });
    if enabled && resp.hovered() {
        ui.painter().rect_filled(rect, CornerRadius::same(4), BUTTON_HOVER);
    }
    icon(ui.painter(), rect.shrink(9.0), kind, if enabled { TEXT } else { TEXT_DIM.gamma_multiply(0.6) });
    resp.on_hover_text(tooltip)
}

fn icon(p: &egui::Painter, r: Rect, kind: Icon, color: Color32) {
    let s = Stroke::new(1.6, color);
    let c = r.center();
    match kind {
        Icon::Back | Icon::Forward => {
            let dir = if matches!(kind, Icon::Back) { -1.0 } else { 1.0 };
            let tip = pos2(c.x + dir * r.width() / 2.0, c.y);
            p.line_segment([pos2(c.x - dir * r.width() / 2.0, c.y), tip], s);
            p.line_segment([tip, pos2(tip.x - dir * r.width() * 0.4, c.y - r.height() * 0.4)], s);
            p.line_segment([tip, pos2(tip.x - dir * r.width() * 0.4, c.y + r.height() * 0.4)], s);
        }
        Icon::Reload => {
            let radius = r.width() / 2.0;
            let pts: Vec<Pos2> = (0..=24)
                .map(|i| {
                    let a = -0.9 + i as f32 / 24.0 * 5.2;
                    c + radius * Vec2::angled(a)
                })
                .collect();
            let end = *pts.last().unwrap_or(&c);
            p.add(egui::Shape::line(pts, s));
            let a = -0.9 + 5.2;
            let tangent = Vec2::angled(a + std::f32::consts::FRAC_PI_2);
            p.line_segment([end, end - tangent * 4.5 + Vec2::angled(a) * 3.0], s);
            p.line_segment([end, end - tangent * 4.5 - Vec2::angled(a) * 3.0], s);
        }
        Icon::Close => {
            p.line_segment([r.left_top(), r.right_bottom()], s);
            p.line_segment([r.right_top(), r.left_bottom()], s);
        }
        Icon::Star | Icon::StarFilled => {
            let pts: Vec<Pos2> = (0..10)
                .map(|i| {
                    let radius = if i % 2 == 0 { r.width() / 2.0 } else { r.width() / 4.6 };
                    let a = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::PI / 5.0;
                    c + radius * Vec2::angled(a)
                })
                .collect();
            if matches!(kind, Icon::StarFilled) {
                p.add(egui::Shape::convex_polygon(pts.clone(), color, Stroke::NONE));
                // convex_polygon fills the hull; redraw the outline so the star shape reads
                p.add(egui::Shape::closed_line(pts, s));
            } else {
                p.add(egui::Shape::closed_line(pts, s));
            }
        }
        Icon::Library => {
            for (i, h) in [0.75f32, 1.0, 0.85].iter().enumerate() {
                let x = r.left() + 2.0 + i as f32 * r.width() / 3.2;
                p.line_segment([pos2(x, r.bottom()), pos2(x, r.bottom() - r.height() * h)], s);
            }
            p.line_segment([pos2(r.right() - 4.0, r.bottom()), pos2(r.right(), r.top() + 2.0)], s);
        }
        Icon::Minimize => {
            p.line_segment([pos2(r.left(), c.y), pos2(r.right(), c.y)], Stroke::new(1.0, color));
        }
        Icon::Maximize => {
            p.rect_stroke(r, CornerRadius::ZERO, Stroke::new(1.0, color), StrokeKind::Inside);
        }
        Icon::Restore => {
            let s1 = Stroke::new(1.0, color);
            let front = Rect::from_min_max(pos2(r.left(), r.top() + 2.5), pos2(r.right() - 2.5, r.bottom()));
            p.rect_stroke(front, CornerRadius::ZERO, s1, StrokeKind::Inside);
            p.line_segment([pos2(r.left() + 2.5, r.top() + 0.5), pos2(r.right() - 0.5, r.top() + 0.5)], s1);
            p.line_segment([pos2(r.right() - 0.5, r.top() + 0.5), pos2(r.right() - 0.5, r.bottom() - 2.5)], s1);
        }
        Icon::Shield | Icon::ShieldOff => {
            let q = r.expand(1.0);
            let pts = vec![
                pos2(q.center().x, q.top()),
                pos2(q.right(), q.top() + 2.5),
                pos2(q.right() - 0.5, q.center().y + 1.0),
                pos2(q.center().x, q.bottom()),
                pos2(q.left() + 0.5, q.center().y + 1.0),
                pos2(q.left(), q.top() + 2.5),
            ];
            p.add(egui::Shape::closed_line(pts, s));
            if kind == Icon::ShieldOff {
                p.line_segment([q.left_bottom(), q.right_top()], s);
            }
        }
        Icon::Puzzle => {
            let q = r.shrink(1.0);
            p.rect_stroke(Rect::from_min_max(pos2(q.left(), q.top() + 3.0), pos2(q.right() - 3.0, q.bottom())), CornerRadius::same(2), s, StrokeKind::Middle);
            p.circle_stroke(pos2(q.center().x - 1.5, q.top() + 2.0), 2.2, s);
            p.circle_stroke(pos2(q.right() - 1.0, q.center().y + 1.5), 2.2, s);
        }
        Icon::Plus => {
            p.line_segment([pos2(c.x, r.top()), pos2(c.x, r.bottom())], s);
            p.line_segment([pos2(r.left(), c.y), pos2(r.right(), c.y)], s);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::normalize_url;

    #[test]
    fn address_bar_input() {
        let n = |s: &str| normalize_url(s).unwrap();
        assert_eq!(n("https://example.com"), "https://example.com/");
        assert_eq!(n("example.com/a?b=1"), "https://example.com/a?b=1");
        assert_eq!(n("localhost:3000"), "http://localhost:3000/");
        assert_eq!(n("127.0.0.1:8080/x"), "http://127.0.0.1:8080/x");
        assert_eq!(n("[::1]:8080/x"), "http://[::1]:8080/x");
        assert_eq!(n(r"C:\My Files\a.html"), "file:///C:/My%20Files/a.html");
        assert_eq!(n("about:blank"), "about:blank");
        assert_eq!(n("rust lang"), "https://www.google.com/search?q=rust+lang");
        assert_eq!(n("hello"), "https://www.google.com/search?q=hello");
        assert_eq!(n("a&b"), "https://www.google.com/search?q=a%26b");
        assert_eq!(normalize_url("   "), None);
    }
}
