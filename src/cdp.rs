//! Minimal CDP client: one connection per tab, each with an I/O thread that owns its WebSocket;
//! the UI sends JSON and receives the events of all of them.

use base64::Engine as _;
use serde_json::{Value, json};
use std::io::ErrorKind;
use std::net::TcpStream;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::Duration;
use tungstenite::{Message, client::IntoClientRequest};

pub struct Frame {
    pub session: String,
    /// Send `Page.screencastFrameAck` with this once the frame is shown. Obscura sends the
    /// next frame only after the ack, so acking late keeps at most one frame queued per tab.
    pub ack: Value,
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
    /// Composited frames (`rbrowserComposite`) are premultiplied and transparent where
    /// `layers` go; JPEG frames are opaque.
    pub premultiplied: bool,
    pub layers: Vec<Layer>,
    /// Page size in CSS pixels, from the frame metadata.
    pub css_width: f32,
    pub css_height: f32,
}

/// A video the window draws under a composited frame, in frame pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layer {
    /// `media_backend::layer_picture` key.
    pub key: u64,
    /// Where the picture goes (x, y, width, height); it shows only inside `clip`.
    pub rect: [f32; 4],
    pub clip: [f32; 4],
}

pub enum Incoming {
    /// A response (`id`) or an event (`method`).
    Msg(Value),
    Frame(Frame),
    Closed(String),
}

type Targets = Arc<Mutex<HashMap<String, Sender<String>>>>;
type Opener = Box<dyn Fn() -> anyhow::Result<Sender<String>> + Send + Sync>;

/// A client of the engine. Each tab gets its own CDP connection, which the engine runs on its own
/// thread, so a busy page stalls only its tab. Commands go to the connection that owns their
/// session or target; replies and events of all connections arrive on one receiver.
#[derive(Clone)]
pub struct Cdp {
    ids: Arc<AtomicU64>,
    router: Arc<Router>,
}

struct Router {
    /// The first connection: browser-wide commands, and everything when no tab connection opens.
    browser: Sender<String>,
    /// Target id -> outgoing queue of the connection that owns it, kept by the I/O threads.
    targets: Targets,
    /// Browser-wide commands that set per-connection state, replayed on every new connection.
    sticky: Mutex<Vec<(String, Value)>>,
    /// Opens the connection for a new tab; `None` for a client made by [`Cdp::from_sender`].
    open: Option<Opener>,
}

impl Cdp {
    /// A client whose commands go to `tx` (for tests).
    pub fn from_sender(tx: Sender<String>) -> Self {
        let router = Router { browser: tx, targets: Default::default(), sticky: Default::default(), open: None };
        Self { ids: Arc::new(AtomicU64::new(1)), router: Arc::new(router) }
    }

    /// Sends a command; `session` targets a page, `None` the browser. Returns the message id.
    pub fn send(&self, method: &str, params: Value, session: Option<&str>) -> u64 {
        let id = self.ids.fetch_add(1, Ordering::Relaxed);
        let text = message(id, method, &params, session);
        if trace() && method != "Page.screencastFrameAck" {
            eprintln!("-> {text}");
        }
        let r = &self.router;
        let owner = |target: &str| r.targets.lock().ok().and_then(|t| t.get(target).cloned());
        let tx = match session {
            // Session ids start with their target's id ("page-3-session-1").
            Some(s) => owner(s.split_once("-session").map_or(s, |(t, _)| t)),
            None if method == "Target.createTarget" => r.open.as_ref().and_then(|open| match open() {
                Ok(tx) => {
                    for (method, params) in r.sticky.lock().map(|s| s.clone()).unwrap_or_default() {
                        let _ = tx.send(message(self.ids.fetch_add(1, Ordering::Relaxed), &method, &params, None));
                    }
                    Some(tx)
                }
                Err(e) => {
                    eprintln!("rbrowser: the new tab shares the browser connection: {e:#}");
                    None
                }
            }),
            None => match params["targetId"].as_str() {
                Some(target) => owner(target),
                None => {
                    if method == "Target.setDiscoverTargets" && let Ok(mut sticky) = r.sticky.lock() {
                        sticky.push((method.to_string(), params.clone()));
                    }
                    None
                }
            },
        };
        let _ = tx.as_ref().unwrap_or(&r.browser).send(text);
        id
    }
}

fn message(id: u64, method: &str, params: &Value, session: Option<&str>) -> String {
    let mut msg = json!({ "id": id, "method": method, "params": params });
    if let Some(s) = session {
        msg["sessionId"] = json!(s);
    }
    msg.to_string()
}

pub fn connect(
    port: u16,
    token: &str,
    interceptor: Arc<crate::intercept::Interceptor>,
    wake: impl Fn() + Send + Sync + 'static,
) -> anyhow::Result<(Cdp, Receiver<Incoming>)> {
    let (in_tx, in_rx) = mpsc::channel::<Incoming>();
    let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
    let ids = Arc::new(AtomicU64::new(1));
    let targets = Targets::default();
    // One hook per process: the connections share the interceptor, which knows every target.
    let sync = interceptor.clone();
    obscura_js::ops::set_sync_intercept_hook(Box::new(move |request| sync.answer_sync(request)));
    let link = Link { port, token: token.to_string(), interceptor, events: in_tx, wake, targets: targets.clone(), ids: ids.clone() };
    let browser = link.open(false)?;
    let open: Opener = Box::new(move || link.open(true));
    let router = Router { browser, targets, sticky: Default::default(), open: Some(open) };
    Ok((Cdp { ids, router: Arc::new(router) }, in_rx))
}

/// What every connection's I/O thread shares.
struct Link {
    port: u16,
    token: String,
    interceptor: Arc<crate::intercept::Interceptor>,
    events: Sender<Incoming>,
    wake: Arc<dyn Fn() + Send + Sync>,
    targets: Targets,
    ids: Arc<AtomicU64>,
}

impl Link {
    /// Opens a connection and its I/O thread. A tab connection closes once its last target is
    /// gone; if it fails, its targets are reported destroyed. The browser connection failing is fatal.
    fn open(&self, tab: bool) -> anyhow::Result<Sender<String>> {
        let mut req = format!("ws://127.0.0.1:{}/devtools/browser", self.port).into_client_request()?;
        req.headers_mut().insert("Authorization", format!("Bearer {}", self.token).parse()?);
        let stream = TcpStream::connect(("127.0.0.1", self.port))?;
        stream.set_nodelay(true)?;
        let (mut ws, _) = tungstenite::client(req, stream).map_err(|e| anyhow::anyhow!("CDP handshake: {e}"))?;
        ws.get_mut().set_nonblocking(true)?;

        let (out_tx, out_rx) = mpsc::channel::<String>();
        let own = out_tx.clone();
        let (interceptor, in_tx, wake, targets, ids) =
            (self.interceptor.clone(), self.events.clone(), self.wake.clone(), self.targets.clone(), self.ids.clone());
        std::thread::Builder::new().name(if tab { "cdp-io-tab" } else { "cdp-io" }.into()).spawn(move || {
            let mut owned = std::collections::HashSet::<String>::new();
            // Set when a tab connection's last target is gone: replies still in flight (closeTarget's
            // own) are read until then, and the socket closes with its engine thread and pages.
            let mut closing: Option<std::time::Instant> = None;
            let close = |why: String, owned: &std::collections::HashSet<String>| {
                if tab {
                    for target in owned {
                        if let Ok(mut t) = targets.lock() {
                            t.remove(target);
                        }
                        let _ = in_tx.send(Incoming::Msg(json!({ "method": "Target.targetDestroyed", "params": { "targetId": target } })));
                    }
                    eprintln!("rbrowser: a tab connection ended: {why}");
                } else {
                    let _ = in_tx.send(Incoming::Closed(why));
                }
                wake();
            };
            // Acks go straight to this connection's socket, queued behind the outgoing commands.
            let reply = |method: &str, params: Value, session: Option<&str>| {
                let _ = own.send(message(ids.fetch_add(1, Ordering::Relaxed), method, &params, session));
            };
            let mut last_busy = std::time::Instant::now();
            let mut next = None;
            loop {
                if closing.is_some_and(|at| std::time::Instant::now() >= at) {
                    let _ = ws.close(None);
                    let _ = ws.flush();
                    return;
                }
                let mut busy = false;
                loop {
                    match next.take().map_or_else(|| out_rx.try_recv(), Ok) {
                        Ok(text) => {
                            busy = true;
                            if let Err(e) = ws.write(Message::text(text)) {
                                if !is_would_block(&e) {
                                    return close(format!("CDP write: {e}"), &owned);
                                }
                            }
                        }
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => return, // UI is gone
                    }
                }
                if let Err(e) = ws.flush() {
                    if !is_would_block(&e) {
                        return close(format!("CDP write: {e}"), &owned);
                    }
                }
                match ws.read() {
                    Ok(Message::Text(text)) => {
                        busy = true;
                        let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
                        if trace() && v["method"] != "Page.screencastFrame" {
                            eprintln!("<- {}", text.chars().take(trace_len()).collect::<String>());
                        }
                        if v["method"] == "Fetch.requestPaused" {
                            // Answered here, not on the UI thread: a paused request blocks the page.
                            let (method, params) = interceptor.answer(v["sessionId"].as_str().unwrap_or_default(), &v["params"]);
                            reply(method, params, v["sessionId"].as_str());
                            continue;
                        }
                        // Record this connection's targets before the UI hears of them, so its next
                        // command is routed here: the createTarget reply, and pages a page opened.
                        let created = match v["method"].as_str() {
                            None => v["result"]["targetId"].as_str(),
                            // Every connection also announces the browser itself; that is no tab.
                            // shortcut: a page's popups are created on its connection, so they share
                            // its engine thread, as linked windows share one event loop in Chrome;
                            // noopener windows arrive as Page.windowOpen and get their own (app.rs).
                            Some("Target.targetCreated" | "Target.attachedToTarget") if v["params"]["targetInfo"]["type"] != "browser" => {
                                v["params"]["targetInfo"]["targetId"].as_str()
                            }
                            _ => None,
                        };
                        if let Some(target) = created {
                            if owned.insert(target.to_string()) && let Ok(mut t) = targets.lock() {
                                t.insert(target.to_string(), own.clone());
                            }
                            closing = None;
                        }
                        if v["method"] == "Target.targetDestroyed" && let Some(target) = v["params"]["targetId"].as_str() {
                            if owned.remove(target) && let Ok(mut t) = targets.lock() {
                                t.remove(target);
                            }
                            if let Ok(mut sessions) = interceptor.sessions.write() {
                                sessions.remove(target);
                            }
                            if tab && owned.is_empty() {
                                closing = Some(std::time::Instant::now() + Duration::from_secs(1));
                            }
                        }
                        if v["method"] == "Target.attachedToTarget" {
                            let (target, session) = (v["params"]["targetInfo"]["targetId"].as_str(), v["params"]["sessionId"].as_str());
                            if let (Some(target), Some(session), Ok(mut sessions)) = (target, session, interceptor.sessions.write()) {
                                sessions.insert(target.to_string(), session.to_string());
                            }
                        }
                        if v["method"] == "Target.detachedFromTarget" {
                            if let (Some(session), Ok(mut sessions)) = (v["params"]["sessionId"].as_str(), interceptor.sessions.write()) {
                                sessions.retain(|_, s| s != session);
                            }
                        }
                        if v["method"] == "Page.frameNavigated" && v["params"]["frame"]["parentId"].is_null() {
                            let frame = &v["params"]["frame"];
                            let (id, url) = (frame["id"].as_str().unwrap_or_default(), frame["url"].as_str().unwrap_or_default());
                            interceptor.blocker.frame_committed(v["sessionId"].as_str().unwrap_or_default(), id, url);
                        }
                        let msg = if v["method"] == "Page.screencastFrame" {
                            let session = v["sessionId"].as_str().unwrap_or_default().to_string();
                            match decode_frame(&v["params"], session.clone()) {
                                Some(f) => Incoming::Frame(f),
                                None => {
                                    // Undecodable: ack anyway, or the engine stops sending frames.
                                    reply("Page.screencastFrameAck", json!({ "sessionId": v["params"]["sessionId"] }), Some(&session));
                                    continue;
                                }
                            }
                        } else {
                            Incoming::Msg(v)
                        };
                        if in_tx.send(msg).is_err() {
                            return;
                        }
                        wake();
                    }
                    Ok(Message::Close(_)) => return close("CDP connection closed".into(), &owned),
                    Ok(_) => {}
                    Err(e) if is_would_block(&e) => {}
                    Err(e) => return close(format!("CDP read: {e}"), &owned),
                }
                if busy {
                    last_busy = std::time::Instant::now();
                } else if last_busy.elapsed() < Duration::from_secs(1) {
                    std::thread::sleep(Duration::from_millis(2));
                } else {
                    // A quiet tab looks for events less often: with many tabs the 2 ms polls add up.
                    // A command ends the wait at once.
                    next = out_rx.recv_timeout(Duration::from_millis(16)).ok();
                }
            }
        })?;
        Ok(out_tx)
    }
}

/// `RBROWSER_TRACE=1` logs CDP traffic to stderr.
fn trace() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("RBROWSER_TRACE").is_some())
}

/// `RBROWSER_TRACE=full` logs whole messages instead of their first 400 characters.
fn trace_len() -> usize {
    if std::env::var_os("RBROWSER_TRACE").is_some_and(|v| v == "full") { usize::MAX } else { 400 }
}

fn is_would_block(e: &tungstenite::Error) -> bool {
    matches!(e, tungstenite::Error::Io(io) if io.kind() == ErrorKind::WouldBlock)
}

fn decode_frame(params: &Value, session: String) -> Option<Frame> {
    // A composited frame stays in the engine's memory (same process): no image decoding.
    let (img, premultiplied) = match params["rbrowserFrame"].as_u64() {
        Some(id) => (obscura_cdp::take_raw_screencast_frame(id)?.as_ref().clone(), true),
        None => {
            let bytes = base64::engine::general_purpose::STANDARD.decode(params["data"].as_str()?).ok()?;
            (image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg).ok()?.to_rgba8(), false)
        }
    };
    let rect = |v: &Value| -> Option<[f32; 4]> {
        let a = v.as_array()?;
        Some([a.first()?.as_f64()? as f32, a.get(1)?.as_f64()? as f32, a.get(2)?.as_f64()? as f32, a.get(3)?.as_f64()? as f32])
    };
    let layers = params["rbrowserLayers"].as_array().into_iter().flatten()
        .filter_map(|l| Some(Layer { key: l["key"].as_u64()?, rect: rect(&l["rect"])?, clip: rect(&l["clip"])? }))
        .collect();
    let meta = &params["metadata"];
    Some(Frame {
        session,
        ack: params["sessionId"].clone(),
        width: img.width() as usize,
        height: img.height() as usize,
        css_width: meta["deviceWidth"].as_f64().unwrap_or(img.width() as f64) as f32,
        css_height: meta["deviceHeight"].as_f64().unwrap_or(img.height() as f64) as f32,
        rgba: img.into_raw(),
        premultiplied,
        layers,
    })
}
