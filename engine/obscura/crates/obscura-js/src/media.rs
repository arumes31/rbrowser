//! `<video>`/`<audio>` playback and MediaSource. Decoding is the embedder's job: it
//! installs a [`MediaBackend`] once per process. Without one, media stays unsupported
//! (`canPlayType` answers "").
//!
//! Pictures reach the page through the canvas surface path: the element's script owns an
//! RGBA buffer registered for its node, `op_media_frame` copies the picture for the clock
//! time into it, and `op_canvas_paint_damage` asks for a repaint.

use deno_core::{op2, JsBuffer, OpState};
use std::cell::RefCell;
use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

/// What `frame_into` did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameStatus {
    NoChange,
    NewFrame,
    /// The picture has this size: give a buffer of `width * height * 4` bytes.
    SizeChanged(u32, u32),
    Waiting,
    Ended,
}

#[derive(Clone, Debug, Default)]
pub struct MediaInfo {
    /// Seconds; `f64::NAN` when unknown (MediaSource sets it from script).
    pub duration: f64,
    pub width: u32,
    pub height: u32,
    pub has_video: bool,
    pub has_audio: bool,
}

pub trait MediaPlayer: Send + Sync {
    fn info(&self) -> MediaInfo;
    /// Copies the picture for `time` (seconds) into `rgba` when it is not shown yet.
    fn frame_into(&self, time: f64, rgba: &mut [u8]) -> FrameStatus;
    fn seek(&self, time: f64);
    /// Starts or pauses sound at `time`.
    fn set_playing(&self, _playing: bool, _time: f64) {}
    /// 0.0 to 1.0; 0 when muted.
    fn set_volume(&self, _volume: f64) {}
    /// `playbackRate` for the sound.
    fn set_rate(&self, _rate: f64) {}
    /// A process-wide key under which a compositor outside the page can show this player's
    /// pictures; 0 when there is none.
    fn layer(&self) -> u64 {
        0
    }
    /// The sound clock in seconds while sound plays; pictures follow it.
    fn audio_clock(&self) -> Option<f64> {
        None
    }
}

/// One `MediaSource` and its `SourceBuffer`s.
pub trait MediaSourceBuffers: Send + Sync {
    fn add(&self, mime: &str) -> Result<u32, String>;
    /// Returns the buffer's buffered ranges after the append.
    fn append(&self, buffer: u32, data: &[u8]) -> Result<Vec<(f64, f64)>, String>;
    fn remove(&self, buffer: u32, start: f64, end: f64) -> Vec<(f64, f64)>;
    /// `SourceBuffer.abort()`: the next append starts a new segment.
    fn abort(&self, buffer: u32);
    fn set_timestamp_offset(&self, buffer: u32, offset: f64);
    fn end_of_stream(&self, ended: bool);
    /// The player of the element this source is attached to.
    fn player(&self) -> Result<Arc<dyn MediaPlayer>, String>;
}

pub trait MediaBackend: Send + Sync {
    /// "probably", "maybe" or "".
    fn can_play_type(&self, mime: &str) -> &'static str;
    fn open(&self, bytes: Vec<u8>, mime: &str) -> Result<Arc<dyn MediaPlayer>, String>;
    fn media_source(&self) -> Arc<dyn MediaSourceBuffers>;
}

static BACKEND: OnceLock<Box<dyn MediaBackend>> = OnceLock::new();

/// Installs the decoder. Returns false if one was installed already.
pub fn set_media_backend(backend: Box<dyn MediaBackend>) -> bool {
    BACKEND.set(backend).is_ok()
}

fn backend() -> Option<&'static dyn MediaBackend> {
    BACKEND.get().map(|b| b.as_ref())
}

/// Players and media sources of one runtime; dropped with it, which stops their threads.
#[derive(Default)]
struct MediaTable {
    next: u32,
    players: HashMap<u32, Arc<dyn MediaPlayer>>,
    sources: HashMap<u32, Arc<dyn MediaSourceBuffers>>,
    /// rbrowser: the frame each id belongs to.
    frames: HashMap<u32, u32>,
}

impl MediaTable {
    fn of(state: &mut OpState) -> &mut MediaTable {
        if !state.has::<MediaTable>() {
            state.put(MediaTable::default());
        }
        state.borrow_mut::<MediaTable>()
    }
    fn id(&mut self) -> u32 {
        self.next += 1;
        self.next
    }
}

/// rbrowser: stops what a removed frame was playing.
pub(crate) fn close_frame_players(state: &mut OpState, frame_id: u32) {
    let table = MediaTable::of(state);
    let (closed, kept) = std::mem::take(&mut table.frames).into_iter().partition(|(_, frame)| *frame == frame_id);
    table.frames = kept;
    let closed: HashMap<u32, u32> = closed;
    for id in closed.keys() {
        table.players.remove(id);
        table.sources.remove(id);
    }
}

/// rbrowser: whether `frame_id` still has a document that can control a player or read a response.
pub(crate) fn frame_is_live(state: &OpState, frame_id: u32) -> bool {
    frame_id == 0 || state.borrow::<Rc<RefCell<crate::ops::RealmStates>>>().borrow().by_frame_id(frame_id).is_some()
}

fn info_json(id: u32, info: &MediaInfo) -> String {
    serde_json::json!({
        "id": id,
        "duration": if info.duration.is_finite() { serde_json::json!(info.duration) } else { serde_json::Value::Null },
        "width": info.width,
        "height": info.height,
        "hasVideo": info.has_video,
        "hasAudio": info.has_audio,
    })
    .to_string()
}

fn ranges_json(ranges: &[(f64, f64)]) -> String {
    serde_json::to_string(ranges).unwrap_or_else(|_| "[]".into())
}

/// Never let a panic in decoding code unwind into V8.
fn guarded<T>(fallback: T, f: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(fallback)
}

#[op2]
#[string]
pub fn op_media_can_play(#[string] mime: String) -> String {
    guarded(String::new(), || backend().map(|b| b.can_play_type(&mime)).unwrap_or("").to_string())
}

/// Opens a whole media file. Resolves to `{id, duration, width, height, hasVideo, hasAudio}`.
#[op2]
#[string]
pub async fn op_media_open(
    state: Rc<RefCell<OpState>>,
    #[buffer] bytes: JsBuffer,
    #[string] mime: String,
    frame_id: u32,
) -> Result<String, deno_error::JsErrorBox> {
    let backend = backend().ok_or_else(|| deno_error::JsErrorBox::generic("no media backend"))?;
    let bytes = bytes.to_vec();
    let player = tokio::task::spawn_blocking(move || backend.open(bytes, &mime))
        .await
        .map_err(|e| deno_error::JsErrorBox::generic(e.to_string()))?
        .map_err(deno_error::JsErrorBox::generic)?;
    let info = player.info();
    let mut st = state.borrow_mut();
    if !frame_is_live(&st, frame_id) { return Err(deno_error::JsErrorBox::generic("the document is gone")); }
    let table = MediaTable::of(&mut st);
    let id = table.id();
    table.frames.insert(id, frame_id);
    table.players.insert(id, player);
    Ok(info_json(id, &info))
}

/// Status codes for script: 0 no change, 1 new picture, 2 waiting, 3 ended, -1 unknown
/// player; 16 + width * 65536 + height when the buffer has the wrong size.
#[op2(fast)]
pub fn op_media_frame(state: &mut OpState, id: u32, time: f64, #[buffer] rgba: &mut [u8]) -> f64 {
    let Some(player) = MediaTable::of(state).players.get(&id).cloned() else { return -1.0 };
    guarded(-1.0, || match player.frame_into(time, rgba) {
        FrameStatus::NoChange => 0.0,
        FrameStatus::NewFrame => 1.0,
        FrameStatus::Waiting => 2.0,
        FrameStatus::Ended => 3.0,
        FrameStatus::SizeChanged(w, h) => 16.0 + w as f64 * 65536.0 + h as f64,
    })
}

/// `[audioClock or -1]`: the sound position when sound drives the clock.
#[op2(fast)]
pub fn op_media_audio_clock(state: &mut OpState, id: u32) -> f64 {
    let Some(player) = MediaTable::of(state).players.get(&id).cloned() else { return -1.0 };
    guarded(-1.0, || player.audio_clock().unwrap_or(-1.0))
}

#[op2(fast)]
pub fn op_media_seek(state: &mut OpState, id: u32, time: f64) {
    if let Some(player) = MediaTable::of(state).players.get(&id).cloned() {
        guarded((), || player.seek(time));
    }
}

#[op2(fast)]
pub fn op_media_set_playing(state: &mut OpState, id: u32, playing: bool, time: f64) {
    if let Some(player) = MediaTable::of(state).players.get(&id).cloned() {
        guarded((), || player.set_playing(playing, time));
    }
}

/// rbrowser: ties a <video>'s surface to its player's compositor layer (id 0 unties it).
/// The page's own videos only: frames' videos keep painting into the page.
#[op2(fast)]
pub fn op_media_layer(state: &mut OpState, nid: u32, id: u32, frame_id: u32) {
    if frame_id != 0 {
        return;
    }
    let key = MediaTable::of(state).players.get(&id).cloned().map_or(0, |p| guarded(0, || p.layer()));
    let shared = crate::ops::frame_state(state, 0);
    let mut st = shared.borrow_mut();
    let node = obscura_dom::tree::NodeId::new(nid);
    let Some(surface) = st.canvas_surfaces.get_mut(&node) else { return };
    if surface.layer != key {
        surface.layer = key;
        st.composited_surfaces.remove(&node);
        st.activity_generation = st.activity_generation.wrapping_add(1);
    }
}

#[op2(fast)]
pub fn op_media_set_rate(state: &mut OpState, id: u32, rate: f64) {
    if let Some(player) = MediaTable::of(state).players.get(&id).cloned() {
        guarded((), || player.set_rate(if rate.is_finite() { rate.clamp(0.25, 4.0) } else { 1.0 }));
    }
}

#[op2(fast)]
pub fn op_media_set_volume(state: &mut OpState, id: u32, volume: f64) {
    if let Some(player) = MediaTable::of(state).players.get(&id).cloned() {
        guarded((), || player.set_volume(volume.clamp(0.0, 1.0)));
    }
}

/// Stops a player (its element got a new source or left the page).
#[op2(fast)]
pub fn op_media_close(state: &mut OpState, id: u32) {
    let table = MediaTable::of(state);
    table.players.remove(&id);
    table.sources.remove(&id);
    table.frames.remove(&id);
}

/// A new MediaSource; returns its id, or 0 without a backend.
#[op2(fast)]
pub fn op_mse_create(state: &mut OpState, frame_id: u32) -> u32 {
    if !frame_is_live(state, frame_id) { return 0; }
    let Some(backend) = backend() else { return 0 };
    let Some(source) = guarded(None, || Some(backend.media_source())) else { return 0 };
    let table = MediaTable::of(state);
    let id = table.id();
    table.sources.insert(id, source);
    table.frames.insert(id, frame_id);
    id
}

fn source(state: &mut OpState, id: u32) -> Result<Arc<dyn MediaSourceBuffers>, deno_error::JsErrorBox> {
    MediaTable::of(state).sources.get(&id).cloned().ok_or_else(|| deno_error::JsErrorBox::generic("MediaSource is closed"))
}

#[op2(fast)]
pub fn op_mse_add_buffer(state: &mut OpState, id: u32, #[string] mime: &str) -> Result<u32, deno_error::JsErrorBox> {
    let source = source(state, id)?;
    guarded(Err("decoder failed".to_string()), || source.add(mime)).map_err(deno_error::JsErrorBox::generic)
}

/// Appends bytes; returns the buffered ranges as JSON `[[start, end], ...]`.
#[op2]
#[string]
pub fn op_mse_append(state: &mut OpState, id: u32, buffer: u32, #[buffer] data: JsBuffer) -> Result<String, deno_error::JsErrorBox> {
    let source = source(state, id)?;
    guarded(Err("decoder failed".to_string()), || source.append(buffer, &data))
        .map(|r| ranges_json(&r))
        .map_err(|e| deno_error::JsErrorBox::new("QuotaExceededError", e))
}

#[op2]
#[string]
pub fn op_mse_remove(state: &mut OpState, id: u32, buffer: u32, start: f64, end: f64) -> Result<String, deno_error::JsErrorBox> {
    let source = source(state, id)?;
    Ok(ranges_json(&guarded(Vec::new(), || source.remove(buffer, start, end))))
}

#[op2(fast)]
pub fn op_mse_abort(state: &mut OpState, id: u32, buffer: u32) -> Result<(), deno_error::JsErrorBox> {
    let source = source(state, id)?;
    guarded((), || source.abort(buffer));
    Ok(())
}

#[op2(fast)]
pub fn op_mse_set_offset(state: &mut OpState, id: u32, buffer: u32, offset: f64) -> Result<(), deno_error::JsErrorBox> {
    let source = source(state, id)?;
    guarded((), || source.set_timestamp_offset(buffer, offset));
    Ok(())
}

#[op2(fast)]
pub fn op_mse_end_of_stream(state: &mut OpState, id: u32, ended: bool) -> Result<(), deno_error::JsErrorBox> {
    let source = source(state, id)?;
    guarded((), || source.end_of_stream(ended));
    Ok(())
}

/// Attaches a MediaSource to its element: returns the player info JSON (its id is the
/// source id, so closing either stops both).
#[op2]
#[string]
pub fn op_mse_player(state: &mut OpState, id: u32) -> Result<String, deno_error::JsErrorBox> {
    let source = source(state, id)?;
    let player = guarded(Err("decoder failed".to_string()), || source.player()).map_err(deno_error::JsErrorBox::generic)?;
    let info = player.info();
    MediaTable::of(state).players.insert(id, player);
    Ok(info_json(id, &info))
}

pub fn declarations() -> Vec<deno_core::OpDecl> {
    vec![
        op_media_can_play(),
        op_media_open(),
        op_media_frame(),
        op_media_audio_clock(),
        op_media_seek(),
        op_media_set_playing(),
        op_media_set_volume(),
        op_media_set_rate(),
        op_media_layer(),
        op_media_close(),
        op_mse_create(),
        op_mse_add_buffer(),
        op_mse_append(),
        op_mse_remove(),
        op_mse_abort(),
        op_mse_set_offset(),
        op_mse_end_of_stream(),
        op_mse_player(),
    ]
}
