//! Minimal CDP client: one I/O thread owns the WebSocket; the UI sends JSON and receives events.

use base64::Engine as _;
use serde_json::{Value, json};
use std::io::ErrorKind;
use std::net::TcpStream;
use std::sync::Arc;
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

#[derive(Clone)]
pub struct Cdp {
    tx: Sender<String>,
    ids: Arc<AtomicU64>,
}

impl Cdp {
    /// A client whose commands go to `tx` (for tests).
    pub fn from_sender(tx: Sender<String>) -> Self {
        Self { tx, ids: Arc::new(AtomicU64::new(1)) }
    }

    /// Sends a command; `session` targets a page, `None` the browser. Returns the message id.
    pub fn send(&self, method: &str, params: Value, session: Option<&str>) -> u64 {
        let id = self.ids.fetch_add(1, Ordering::Relaxed);
        let mut msg = json!({ "id": id, "method": method, "params": params });
        if let Some(s) = session {
            msg["sessionId"] = json!(s);
        }
        let text = msg.to_string();
        if trace() && method != "Page.screencastFrameAck" {
            eprintln!("-> {text}");
        }
        let _ = self.tx.send(text);
        id
    }
}

pub fn connect(
    port: u16,
    token: &str,
    interceptor: Arc<crate::intercept::Interceptor>,
    wake: impl Fn() + Send + 'static,
) -> anyhow::Result<(Cdp, Receiver<Incoming>)> {
    let mut req = format!("ws://127.0.0.1:{port}/devtools/browser").into_client_request()?;
    req.headers_mut().insert("Authorization", format!("Bearer {token}").parse()?);
    let stream = TcpStream::connect(("127.0.0.1", port))?;
    stream.set_nodelay(true)?;
    let (mut ws, _) = tungstenite::client(req, stream).map_err(|e| anyhow::anyhow!("CDP handshake: {e}"))?;
    ws.get_mut().set_nonblocking(true)?;

    let (out_tx, out_rx) = mpsc::channel::<String>();
    let (in_tx, in_rx) = mpsc::channel::<Incoming>();
    let ids = Arc::new(AtomicU64::new(1));
    // shortcut: the engine keeps one hook per process, so the first connection's interceptor
    // answers synchronous XHRs of every later one; fine with one window, per-connection if not.
    let sync = interceptor.clone();
    obscura_js::ops::set_sync_intercept_hook(Box::new(move |request| sync.answer_sync(request)));
    let cdp = Cdp { tx: out_tx, ids: ids.clone() };
    let acker = cdp.clone();

    std::thread::Builder::new().name("cdp-io".into()).spawn(move || {
        let close = |why: String| {
            let _ = in_tx.send(Incoming::Closed(why));
            wake();
        };
        loop {
            let mut busy = false;
            loop {
                match out_rx.try_recv() {
                    Ok(text) => {
                        busy = true;
                        if let Err(e) = ws.write(Message::text(text)) {
                            if !is_would_block(&e) {
                                return close(format!("CDP write: {e}"));
                            }
                        }
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return, // UI is gone
                }
            }
            if let Err(e) = ws.flush() {
                if !is_would_block(&e) {
                    return close(format!("CDP write: {e}"));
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
                        acker.send(method, params, v["sessionId"].as_str());
                        continue;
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
                                acker.send("Page.screencastFrameAck", json!({ "sessionId": v["params"]["sessionId"] }), Some(&session));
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
                Ok(Message::Close(_)) => return close("CDP connection closed".into()),
                Ok(_) => {}
                Err(e) if is_would_block(&e) => {}
                Err(e) => return close(format!("CDP read: {e}")),
            }
            if !busy {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    })?;
    Ok((cdp, in_rx))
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
