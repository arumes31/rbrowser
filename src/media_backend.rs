//! Connects the engine's `<video>`/MediaSource ops to rbrowser-media (Media Foundation).

use obscura_js::media::{FrameStatus, MediaBackend, MediaInfo, MediaPlayer, MediaSourceBuffers};
use rbrowser_media::mse::TrackBuffer;
use rbrowser_media::player::{FrameResult, Picture, Player};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

/// Installs the decoder for every page of this process.
pub fn install() {
    obscura_js::media::set_media_backend(Box::new(Backend));
}

struct Backend;

impl MediaBackend for Backend {
    fn can_play_type(&self, mime: &str) -> &'static str {
        rbrowser_media::can_play_type(mime)
    }
    fn open(&self, bytes: Vec<u8>, mime: &str) -> Result<Arc<dyn MediaPlayer>, String> {
        Ok(Video::new(Player::from_file(bytes, mime)?))
    }
    fn media_source(&self) -> Arc<dyn MediaSourceBuffers> {
        LIVE_SOURCES.fetch_add(1, Ordering::Relaxed);
        Arc::new(Source::default())
    }
}

/// MediaSources alive (for leak checks: closed tabs must release their buffers).
static LIVE_SOURCES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub fn live_sources() -> usize {
    LIVE_SOURCES.load(Ordering::Relaxed)
}

impl Drop for Source {
    fn drop(&mut self) {
        LIVE_SOURCES.fetch_sub(1, Ordering::Relaxed);
    }
}

/// A player, known to the compositor by its layer key.
struct Video(Player, u64);

/// Players by layer key: the screencast names the key where it left a video's place open,
/// and the window draws the player's picture there.
static LAYERS: Mutex<Option<HashMap<u64, Weak<Video>>>> = Mutex::new(None);

impl Video {
    fn new(player: Player) -> Arc<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let v = Arc::new(Video(player, NEXT.fetch_add(1, Ordering::Relaxed)));
        if let Ok(mut layers) = LAYERS.lock() {
            let layers = layers.get_or_insert_with(HashMap::new);
            layers.retain(|_, v| v.strong_count() > 0);
            layers.insert(v.1, Arc::downgrade(&v));
        }
        v
    }
}

/// The picture to show now for a video layer, or None when it has none (yet) or is gone.
pub fn layer_picture(key: u64) -> Option<Arc<Picture>> {
    let video = LAYERS.lock().ok()?.as_ref()?.get(&key)?.upgrade()?;
    video.0.current_picture()
}

/// Players still alive (for leak checks: closed tabs must release theirs).
pub fn live_players() -> usize {
    LAYERS.lock().ok().and_then(|l| l.as_ref().map(|l| l.values().filter(|v| v.strong_count() > 0).count())).unwrap_or(0)
}

fn us(seconds: f64) -> i64 {
    (seconds * 1e6) as i64
}

impl MediaPlayer for Video {
    fn info(&self) -> MediaInfo {
        let i = &self.0.info;
        MediaInfo {
            duration: if i.duration_us > 0 { i.duration_us as f64 / 1e6 } else { f64::NAN },
            width: i.width,
            height: i.height,
            has_video: i.has_video,
            has_audio: i.has_audio,
        }
    }
    fn frame_into(&self, time: f64, rgba: &mut [u8]) -> FrameStatus {
        match self.0.frame_into(us(time), rgba) {
            FrameResult::NoChange => FrameStatus::NoChange,
            FrameResult::NewFrame => FrameStatus::NewFrame,
            FrameResult::SizeChanged { width, height } => FrameStatus::SizeChanged(width, height),
            FrameResult::Waiting => FrameStatus::Waiting,
            FrameResult::Ended => FrameStatus::Ended,
        }
    }
    fn seek(&self, time: f64) {
        self.0.seek(us(time));
    }
    fn set_playing(&self, playing: bool, time: f64) {
        self.0.set_playing(playing, us(time));
    }
    fn set_volume(&self, volume: f64) {
        self.0.set_volume(volume as f32);
    }
    fn set_rate(&self, rate: f64) {
        self.0.set_rate(rate);
    }
    fn layer(&self) -> u64 {
        self.1
    }
    fn audio_clock(&self) -> Option<f64> {
        self.0.audio_clock_us().map(|t| t as f64 / 1e6)
    }
}

#[derive(Default)]
struct Source {
    buffers: Mutex<Vec<(String, Arc<Mutex<TrackBuffer>>)>>,
    player: Mutex<Option<Arc<Video>>>,
}

impl Source {
    fn buffer(&self, id: u32) -> Result<(String, Arc<Mutex<TrackBuffer>>), String> {
        self.buffers.lock().map_err(|e| e.to_string())?.get(id as usize).cloned().ok_or_else(|| "no such SourceBuffer".into())
    }
    fn changed(&self, ended: bool) {
        if let Some(p) = self.player.lock().ok().and_then(|p| p.clone()) {
            p.0.data_changed(ended);
        }
    }
}

impl MediaSourceBuffers for Source {
    fn add(&self, mime: &str) -> Result<u32, String> {
        let mut b = self.buffers.lock().map_err(|e| e.to_string())?;
        b.push((mime.to_ascii_lowercase(), Arc::default()));
        Ok(b.len() as u32 - 1)
    }
    fn append(&self, buffer: u32, data: &[u8]) -> Result<Vec<(f64, f64)>, String> {
        let (_, b) = self.buffer(buffer)?;
        // shortcut: data ahead of the playhead has no limit, so a page may keep a whole film in
        // memory; let appendBuffer throw QuotaExceededError when a real page does that.
        // Played data may go once the buffer is over Chromium's limits; keep a few seconds for
        // small seeks back.
        let playhead = self.player.lock().ok().and_then(|p| p.as_ref().map(|p| p.0.clock_us() as f64 / 1e6));
        let ranges = {
            let mut b = b.lock().map_err(|e| e.to_string())?;
            b.append(data)?;
            if let Some(t) = playhead {
                let video = b.init.as_ref().is_some_and(|i| i.tracks.iter().any(|t| t.video));
                b.evict(if video { 150 << 20 } else { 12 << 20 }, t - 10.0);
            }
            b.buffered()
        };
        self.changed(false);
        Ok(ranges)
    }
    fn remove(&self, buffer: u32, start: f64, end: f64) -> Vec<(f64, f64)> {
        let Ok((_, b)) = self.buffer(buffer) else { return Vec::new() };
        let Ok(mut b) = b.lock() else { return Vec::new() };
        b.remove(start, end);
        b.buffered()
    }
    fn abort(&self, buffer: u32) {
        if let Some(mut b) = self.buffer(buffer).ok().as_ref().and_then(|(_, b)| b.lock().ok()) {
            b.reset_parser();
        }
    }
    fn set_timestamp_offset(&self, buffer: u32, offset: f64) {
        if let Ok((_, b)) = self.buffer(buffer) {
            if let Ok(mut b) = b.lock() {
                b.timestamp_offset = offset;
            }
        }
    }
    fn end_of_stream(&self, ended: bool) {
        self.changed(ended);
    }
    fn player(&self) -> Result<Arc<dyn MediaPlayer>, String> {
        let mut slot = self.player.lock().map_err(|e| e.to_string())?;
        if let Some(p) = slot.as_ref() {
            return Ok(p.clone());
        }
        let buffers = self.buffers.lock().map_err(|e| e.to_string())?;
        // The tracks in each buffer's init segment say what it holds: sites declare sound
        // buffers as `video/mp4; codecs=mp4a...` too. Wait until every buffer has one, so a
        // player does not start without the picture or the sound.
        let mut kinds = Vec::new();
        for (_, b) in buffers.iter() {
            let guard = b.lock().map_err(|e| e.to_string())?;
            let Some(init) = guard.init.as_ref() else { return Err("no init segment yet".into()) };
            kinds.push((b.clone(), init.tracks.iter().any(|t| t.video), init.tracks.iter().any(|t| !t.video)));
        }
        let video = kinds.iter().find(|k| k.1).map(|k| k.0.clone());
        let sound = kinds.iter().find(|k| k.2).map(|k| k.0.clone());
        if video.is_none() && sound.is_none() {
            return Err("no tracks yet".into());
        }
        let p = Video::new(Player::from_mse(video, sound, "video/mp4"));
        *slot = Some(p.clone());
        Ok(p)
    }
}
