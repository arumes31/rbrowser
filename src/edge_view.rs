//! A tab that runs in the real Edge engine: a WebView2 child window over the page area.
//! It has its own cookies (`<profile>/edge`); the ad blocker and add-ons do not reach it.

use eframe::egui::{self, Key, Modifiers, Rect};
use std::cell::RefCell;
use std::path::Path;
use std::rc::{Rc, Weak};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::*;
use windows::Win32::Foundation::{E_POINTER, HWND, RECT};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, SetFocus, VK_CONTROL, VK_MENU, VK_SHIFT};
use windows::core::{BOOL, Interface, PCWSTR, PWSTR};

#[derive(Debug, PartialEq)]
pub enum EdgeEvent {
    /// The page opened a window without a size (target=_blank): a tab of its own.
    NewTab(String),
    /// A browser shortcut pressed while the page had the keyboard.
    Shortcut(Key, Modifiers),
    /// `window.close()`.
    Close,
    /// The page took the keyboard (egui does not see clicks there).
    Focused,
}

#[derive(Default)]
struct State {
    view: Option<(ICoreWebView2Controller, ICoreWebView2)>,
    /// Where to go once the view exists.
    waiting_url: String,
    focus_wanted: bool,
    events: Vec<EdgeEvent>,
    title: String,
    url: String,
    loading: bool,
    history: (bool, bool),
    error: Option<String>,
}

pub struct EdgeView {
    parent: HWND,
    state: Rc<RefCell<State>>,
    placed: Option<(RECT, bool)>,
    window_pos: Option<egui::Pos2>,
}

/// Whether Edge's WebView2 runtime is installed (it is part of Windows 11).
pub fn available() -> bool {
    static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        let mut version = PWSTR::null();
        // SAFETY: `version` receives a string that `take_pwstr` frees.
        unsafe { GetAvailableCoreWebView2BrowserVersionString(PCWSTR::null(), &mut version) }.is_ok() && !take_pwstr(version).is_empty()
    })
}

/// Gives the keyboard back to our own window; egui gets no keys while the child window has it.
pub fn focus_window(parent: isize) {
    // SAFETY: SetFocus only takes a handle; a stale one is an error, not undefined behaviour.
    let _ = unsafe { SetFocus(Some(HWND(parent as _))) };
}

fn read(get: impl FnOnce(*mut PWSTR) -> windows::core::Result<()>) -> String {
    let mut text = PWSTR::null();
    if get(&mut text).is_ok() { take_pwstr(text) } else { String::new() }
}

/// The browser shortcuts that must work while the page has the keyboard. Edge does the others
/// (reload, history, find, zoom) itself.
fn shortcut(vk: u32, modifiers: Modifiers) -> Option<Key> {
    let Modifiers { ctrl, shift, alt, .. } = modifiers;
    Some(match (vk, ctrl, shift, alt) {
        (0x54, true, false, false) => Key::T,
        (0x57, true, false, false) => Key::W,
        (0x4c, true, false, false) => Key::L,
        (0x44, true, false, false) => Key::D,
        (0x09, true, _, false) => Key::Tab,
        (0x41, true, true, false) => Key::A,
        (0x42, true, true, false) => Key::B,
        (0x75, false, false, false) => Key::F6,
        _ => return None,
    })
}

impl EdgeView {
    /// Starts Edge in `parent`; what goes wrong shows in [`Self::error`]. WebView2 answers through
    /// the window's message loop, so this must be the UI thread.
    pub fn new(parent: isize, data_dir: &Path, url: &str, ctx: &egui::Context) -> Self {
        let parent = HWND(parent as _);
        let state = Rc::new(RefCell::new(State { waiting_url: url.to_string(), url: url.to_string(), loading: true, ..Default::default() }));
        let (weak, ctx) = (Rc::downgrade(&state), ctx.clone());
        let created = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |result, environment| {
            if weak.strong_count() == 0 {
                return Ok(());
            }
            let failed = (weak.clone(), ctx.clone());
            let start = || {
                result?;
                let environment = environment.ok_or(windows::core::Error::from(E_POINTER))?;
                let handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |result, controller| {
                    let ready = result.and_then(|()| controller.ok_or(windows::core::Error::from(E_POINTER)))
                        .and_then(|controller| connect(&weak, controller, &ctx));
                    report(&weak, &ctx, ready);
                    Ok(())
                }));
                // SAFETY: a COM call with live arguments.
                unsafe { environment.CreateCoreWebView2Controller(parent, &handler) }
            };
            report(&failed.0, &failed.1, start());
            Ok(())
        }));
        let dir = CoTaskMemPWSTR::from(data_dir.to_string_lossy().as_ref());
        // SAFETY: the strings outlive the call.
        let started = unsafe {
            CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(), *dir.as_ref().as_pcwstr(), None::<&ICoreWebView2EnvironmentOptions>, &created)
        };
        if let Err(e) = started {
            state.borrow_mut().error = Some(e.message());
        }
        Self { parent, state, placed: None, window_pos: None }
    }

    fn view(&self) -> Option<(ICoreWebView2Controller, ICoreWebView2)> {
        self.state.borrow().view.clone() // cloned: COM calls can run handlers, which borrow the state
    }

    pub fn navigate(&self, url: &str) {
        let Some((_, webview)) = self.view() else {
            self.state.borrow_mut().waiting_url = url.to_string();
            return;
        };
        let target = CoTaskMemPWSTR::from(url);
        // SAFETY: a COM call with live arguments.
        let _ = unsafe { webview.Navigate(*target.as_ref().as_pcwstr()) };
    }

    pub fn go(&self, delta: isize) {
        if let Some((_, webview)) = self.view() {
            // SAFETY: COM calls without arguments.
            let _ = unsafe { if delta < 0 { webview.GoBack() } else { webview.GoForward() } };
        }
    }

    pub fn reload_or_stop(&self) {
        if let Some((_, webview)) = self.view() {
            // SAFETY: COM calls without arguments.
            let _ = unsafe { if self.loading() { webview.Stop() } else { webview.Reload() } };
        }
    }

    /// Gives the page the keyboard, now or when it is ready.
    pub fn focus(&self) {
        match self.view() {
            // SAFETY: a COM call without pointers.
            Some((controller, _)) => drop(unsafe { controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC) }),
            None => self.state.borrow_mut().focus_wanted = true,
        }
    }

    /// Puts the view over `rect` (points of the window's content), or hides it. Returns whether it just appeared.
    pub fn place(&mut self, rect: Rect, scale: f32, visible: bool, window_pos: Option<egui::Pos2>) -> bool {
        let Some((controller, _)) = self.view() else { return false };
        let shown = visible && !self.placed.is_some_and(|(_, was)| was);
        let px = |v: f32| (v * scale).round() as i32;
        let place = (RECT { left: px(rect.left()), top: px(rect.top()), right: px(rect.right()), bottom: px(rect.bottom()) }, visible);
        // SAFETY: COM calls with plain values; SetFocus takes a handle.
        unsafe {
            if self.placed != Some(place) {
                let hidden = self.placed.is_some_and(|(_, was)| was) && !visible;
                self.placed = Some(place);
                let _ = controller.SetBounds(place.0);
                let _ = controller.SetIsVisible(visible);
                if hidden {
                    let _ = SetFocus(Some(self.parent));
                }
            }
            if self.window_pos != window_pos {
                self.window_pos = window_pos;
                let _ = controller.NotifyParentWindowPositionChanged(); // places drop-down lists
            }
        }
        shown
    }

    pub fn take_events(&self) -> Vec<EdgeEvent> {
        std::mem::take(&mut self.state.borrow_mut().events)
    }

    pub fn title(&self) -> String {
        self.state.borrow().title.clone()
    }

    pub fn url(&self) -> String {
        self.state.borrow().url.clone()
    }

    pub fn loading(&self) -> bool {
        self.state.borrow().loading
    }

    /// (can go back, can go forward)
    pub fn history(&self) -> (bool, bool) {
        self.state.borrow().history
    }

    pub fn ready(&self) -> bool {
        self.state.borrow().view.is_some()
    }

    pub fn error(&self) -> Option<String> {
        self.state.borrow().error.clone()
    }
}

impl Drop for EdgeView {
    fn drop(&mut self) {
        let view = self.state.borrow_mut().view.take();
        if let Some((controller, _)) = view {
            // SAFETY: closes a controller we own; the window handle is only passed on.
            unsafe {
                let _ = controller.Close();
                if self.placed.is_some_and(|(_, visible)| visible) {
                    let _ = SetFocus(Some(self.parent)); // a background tab does not have the keyboard
                }
            }
        }
    }
}

fn report(state: &Weak<RefCell<State>>, ctx: &egui::Context, result: windows::core::Result<()>) {
    if let (Err(e), Some(state)) = (result, state.upgrade()) {
        let mut state = state.borrow_mut();
        state.error = Some(e.message());
        state.loading = false;
    }
    ctx.request_repaint();
}

/// Hooks the new view up to `state` and opens the waiting address.
fn connect(state: &Weak<RefCell<State>>, controller: ICoreWebView2Controller, ctx: &egui::Context) -> windows::core::Result<()> {
    let Some(strong) = state.upgrade() else {
        // The tab was closed while Edge started.
        // SAFETY: closes a controller nobody else has.
        return unsafe { controller.Close() };
    };
    // Changes the state from an event; never while a COM call that could raise another event runs.
    let update = {
        let (state, ctx) = (state.clone(), ctx.clone());
        move |change: &dyn Fn(&mut State)| {
            if let Some(state) = state.upgrade() {
                change(&mut state.borrow_mut());
            }
            ctx.request_repaint();
        }
    };
    let mut token = 0;
    // SAFETY: COM calls on live objects; the handlers own what they use.
    unsafe {
        let webview = controller.CoreWebView2()?;
        let f = update.clone();
        webview.add_DocumentTitleChanged(&DocumentTitleChangedEventHandler::create(Box::new(move |view, _| {
            let title = view.map(|v| read(|p| v.DocumentTitle(p))).unwrap_or_default();
            f(&|s| s.title = title.clone());
            Ok(())
        })), &mut token)?;
        let f = update.clone();
        webview.add_SourceChanged(&SourceChangedEventHandler::create(Box::new(move |view, _| {
            let url = view.map(|v| read(|p| v.Source(p))).unwrap_or_default();
            f(&|s| s.url = url.clone());
            Ok(())
        })), &mut token)?;
        let f = update.clone();
        webview.add_HistoryChanged(&HistoryChangedEventHandler::create(Box::new(move |view, _| {
            let (mut back, mut forward) = (BOOL(0), BOOL(0));
            if let Some(v) = view {
                v.CanGoBack(&mut back)?;
                v.CanGoForward(&mut forward)?;
            }
            f(&|s| s.history = (back.as_bool(), forward.as_bool()));
            Ok(())
        })), &mut token)?;
        let f = update.clone();
        webview.add_NavigationStarting(&NavigationStartingEventHandler::create(Box::new(move |_, _| {
            f(&|s| s.loading = true);
            Ok(())
        })), &mut token)?;
        let f = update.clone();
        webview.add_NavigationCompleted(&NavigationCompletedEventHandler::create(Box::new(move |_, _| {
            f(&|s| s.loading = false);
            Ok(())
        })), &mut token)?;
        let f = update.clone();
        webview.add_ProcessFailed(&ProcessFailedEventHandler::create(Box::new(move |_, args| {
            let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
            if let Some(args) = args {
                args.ProcessFailedKind(&mut kind)?;
            }
            // Edge restarts its helper processes (GPU, network) itself.
            if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED || kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED {
                f(&|s| (s.error, s.loading) = (Some("Edge stopped working".into()), false));
            }
            Ok(())
        })), &mut token)?;
        let f = update.clone();
        webview.add_WindowCloseRequested(&WindowCloseRequestedEventHandler::create(Box::new(move |_, _| {
            f(&|s| s.events.push(EdgeEvent::Close));
            Ok(())
        })), &mut token)?;
        let f = update.clone();
        webview.add_NewWindowRequested(&NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            let (mut user, mut sized) = (BOOL(0), BOOL(0));
            args.IsUserInitiated(&mut user)?;
            args.cast::<ICoreWebView2NewWindowRequestedEventArgs>()?.WindowFeatures()?.HasSize(&mut sized)?;
            // A sized window (sign-in popups) stays Edge's own window: it can talk to its opener.
            // shortcut: a new tab cannot; give it this request's NewWindow if a site needs that.
            if user.as_bool() && sized.as_bool() {
                return Ok(());
            }
            args.SetHandled(true)?;
            let url = read(|p| args.Uri(p));
            if user.as_bool() && ["http://", "https://", "about:blank"].iter().any(|s| url.starts_with(s)) {
                f(&|s| s.events.push(EdgeEvent::NewTab(url.clone())));
            }
            Ok(())
        })), &mut token)?;
        let f = update.clone();
        controller.add_GotFocus(&FocusChangedEventHandler::create(Box::new(move |_, _| {
            f(&|s| s.events.push(EdgeEvent::Focused));
            Ok(())
        })), &mut token)?;
        let f = update.clone();
        controller.add_AcceleratorKeyPressed(&AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
            let mut vk = 0;
            args.KeyEventKind(&mut kind)?;
            args.VirtualKey(&mut vk)?;
            let down = |key: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY| GetKeyState(key.0.into()) < 0;
            let ctrl = down(VK_CONTROL);
            let modifiers = Modifiers { alt: down(VK_MENU), ctrl, shift: down(VK_SHIFT), mac_cmd: false, command: ctrl };
            if kind == COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN && let Some(key) = shortcut(vk, modifiers) {
                args.SetHandled(true)?;
                f(&|s| s.events.push(EdgeEvent::Shortcut(key, modifiers)));
            }
            Ok(())
        })), &mut token)?;

        let (url, focus) = {
            let mut s = strong.borrow_mut();
            s.view = Some((controller.clone(), webview.clone()));
            (std::mem::take(&mut s.waiting_url), s.focus_wanted)
        };
        let url = CoTaskMemPWSTR::from(if url.is_empty() { "about:blank" } else { &url });
        webview.Navigate(*url.as_ref().as_pcwstr())?;
        if focus {
            controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_browser_shortcuts_are_taken_from_the_page() {
        let ctrl = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
        let ctrl_shift = Modifiers { shift: true, ..ctrl };
        assert_eq!(shortcut(0x54, ctrl), Some(Key::T));
        assert_eq!(shortcut(0x09, ctrl_shift), Some(Key::Tab));
        assert_eq!(shortcut(0x41, ctrl_shift), Some(Key::A));
        assert_eq!(shortcut(0x41, ctrl), None, "select all is the page's");
        assert_eq!(shortcut(0x54, Modifiers { alt: true, ..ctrl }), None, "AltGr types characters");
        assert_eq!(shortcut(0x54, Modifiers::NONE), None);
    }

    fn wait(what: &str, view: &EdgeView, done: impl Fn(&EdgeView) -> bool) {
        use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage};
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !done(view) {
            assert!(std::time::Instant::now() < deadline && view.error().is_none(), "{what}: {} {:?} {:?}", view.url(), view.title(), view.error());
            let mut msg = MSG::default();
            // SAFETY: an ordinary message loop for this thread's windows.
            unsafe {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// Needs a desktop and the WebView2 runtime: `cargo test --release --lib edge_view -- --ignored`
    #[test]
    #[ignore = "opens a window"]
    fn a_real_edge_page_loads_and_reports_what_the_ui_shows() {
        use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
        use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, WINDOW_EX_STYLE, WS_CLIPCHILDREN, WS_OVERLAPPEDWINDOW, WS_VISIBLE};
        use windows::core::w;
        assert!(available());
        // SAFETY: creates a window that lives as long as the test.
        let window = unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
            CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!("edge_view test"), WS_OVERLAPPEDWINDOW | WS_VISIBLE | WS_CLIPCHILDREN,
                50, 50, 700, 500, None, None, None, None).unwrap()
        };
        let dir = std::env::temp_dir().join(format!("rbrowser-edge-{}", std::process::id()));
        let one = "data:text/html,<script>document.title=navigator.userAgent</script>";
        let two = "data:text/html,<title>two</title><body style='margin:0'><a href='https://example.com/new' target=_blank style='display:block;height:100vh'>open</a>";
        let mut view = EdgeView::new(window.0 as isize, &dir, one, &egui::Context::default());
        wait("starts", &view, EdgeView::ready);
        view.place(Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(600.0, 400.0)), 1.0, true, None);
        wait("first page", &view, |v| v.title().contains("Edg/") && !v.loading());
        assert_eq!(view.history(), (false, false));

        view.navigate(two);
        wait("second page", &view, |v| v.title() == "two" && v.history() == (true, false) && !v.loading());
        view.take_events();
        for kind in ["mousePressed", "mouseReleased"] {
            let args = CoTaskMemPWSTR::from(format!(r#"{{"type":"{kind}","x":99,"y":99,"button":"left","clickCount":1}}"#).as_str());
            let done = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|result, _| result));
            // SAFETY: a COM call with live arguments.
            unsafe { view.view().unwrap().1.CallDevToolsProtocolMethod(w!("Input.dispatchMouseEvent"), *args.as_ref().as_pcwstr(), &done) }.unwrap();
        }
        wait("a clicked link asks for a tab", &view, |v| v.state.borrow().events.contains(&EdgeEvent::NewTab("https://example.com/new".into())));

        view.go(-1);
        wait("back", &view, |v| v.title().contains("Edg/") && v.history() == (false, true));

        // A tab closed while Edge still starts leaves the others working.
        drop(EdgeView::new(window.0 as isize, &dir, one, &egui::Context::default()));
        view.go(1);
        wait("forward", &view, |v| v.title() == "two");
        view.take_events();
        view.focus();
        wait("the page reports that it has the keyboard", &view, |v| v.state.borrow().events.contains(&EdgeEvent::Focused));
    }
}
