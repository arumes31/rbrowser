//! Connects the engine's `<video>`/MediaSource ops to rbrowser-media (Media Foundation).

use obscura_js::media::{FrameStatus, MediaBackend, MediaInfo, MediaPlayer, MediaSourceBuffers};
use rbrowser_media::mse::TrackBuffer;
use rbrowser_media::player::{FrameResult, Player};
use std::sync::{Arc, Mutex};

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
        Ok(Arc::new(Video(Player::from_file(bytes, mime)?)))
    }
    fn media_source(&self) -> Arc<dyn MediaSourceBuffers> {
        Arc::new(Source::default())
    }
}

struct Video(Player);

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
        let ranges = {
            let mut b = b.lock().map_err(|e| e.to_string())?;
            b.append(data)?;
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
        let with_init = |kind: &str| buffers.iter()
            .find(|(mime, b)| mime.starts_with(kind) && b.lock().is_ok_and(|b| b.init.is_some()))
            .map(|(_, b)| b.clone());
        let (video, sound) = (with_init("video/"), with_init("audio/"));
        if video.is_none() && sound.is_none() {
            return Err("no init segment yet".into());
        }
        let p = Arc::new(Video(Player::from_mse(video, sound, "video/mp4")));
        *slot = Some(p.clone());
        Ok(p)
    }
}
