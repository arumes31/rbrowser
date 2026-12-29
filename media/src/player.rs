//! Playback of one media element: a decoder thread keeps a few pictures ahead of the
//! playback position; the page asks for the picture to show at its clock time. Sound has a
//! decoder thread of its own feeding the device mixer (`audio.rs`); while it plays, its
//! position is the element's clock.

use crate::audio::{self, Resampler, Track};
use crate::mse::TrackBuffer;
use crate::{Decoder, Info};
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const AHEAD: usize = 6;

/// One picture ready to show: RGBA, alpha 255.
pub struct Picture {
    pub pts_us: i64,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// The element's clock as the page last set it, for callers off the page thread.
struct Clock {
    playing: bool,
    base_us: i64,
    at: Instant,
    rate: f64,
}

impl Clock {
    fn now_us(&self) -> i64 {
        if self.playing { self.base_us + (self.at.elapsed().as_secs_f64() * 1e6 * self.rate) as i64 } else { self.base_us }
    }
}

/// What [`Player::frame_into`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameResult {
    /// The picture for this time is already shown.
    NoChange,
    /// A new picture was copied.
    NewFrame,
    /// The picture has another size: allocate `width * height * 4` and ask again.
    SizeChanged { width: u32, height: u32 },
    /// Nothing decoded for this time yet (still decoding, or MediaSource data missing).
    Waiting,
    /// Past the last picture.
    Ended,
}

/// Where the decoder gets its bytes.
#[derive(Clone)]
enum Source {
    File { bytes: Arc<Vec<u8>>, mime: String },
    Mse { buffer: Arc<Mutex<TrackBuffer>>, mime: String },
}

impl Source {
    /// A decoder positioned at `us`, the shift to presentation time, and where its data ends.
    fn open(&self, us: i64, video: bool) -> Option<(Decoder, i64, Option<i64>)> {
        match self {
            Source::File { bytes, mime } => {
                let mut d = Decoder::open(bytes, mime).ok()?;
                d.select_only(video);
                if us > 0 {
                    d.seek(us).ok()?;
                }
                Some((d, 0, None))
            }
            Source::Mse { buffer, mime } => {
                let (bytes, shift, end) = buffer.lock().ok()?.media_from(us as f64 / 1e6, 30.0)?;
                // Media Foundation wants decoder time; the run's fragments start at its first key frame.
                let d = Decoder::open(&bytes, mime).ok()?;
                Some((d, shift, Some((end * 1e6) as i64)))
            }
        }
    }
}

#[derive(Default)]
struct State {
    /// The clock time the page last asked for.
    target_us: i64,
    queue: VecDeque<Arc<Picture>>,
    shown_pts: Option<i64>,
    seek_to: Option<i64>,
    /// The decoder ran out and there is nothing more (files), or nothing more buffered yet (MSE).
    exhausted: bool,
    /// MediaSource: no more data will come.
    end_of_stream: bool,
    stop: bool,
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
}

/// Playback of one element: pictures on request, sound to the device.
pub struct Player {
    /// None without pictures (sound only).
    video: Option<Arc<Shared>>,
    /// None without sound, or without an output device.
    sound: Option<Arc<Track>>,
    clock: Mutex<Clock>,
    pub info: Info,
    mse: bool,
}

impl Player {
    /// A whole file in memory.
    pub fn from_file(bytes: Vec<u8>, mime: &str) -> Result<Self, String> {
        let info = Decoder::open(&bytes, mime).map_err(|e| e.to_string())?.info.clone();
        let source = Source::File { bytes: Arc::new(bytes), mime: mime.into() };
        let (video, sound) = (info.has_video.then(|| source.clone()), info.has_audio.then_some(source));
        Ok(Self::start(video, sound, info, false))
    }

    /// MediaSource buffers of pictures and of sound; they may still be empty.
    pub fn from_mse(video: Option<Arc<Mutex<TrackBuffer>>>, sound: Option<Arc<Mutex<TrackBuffer>>>, mime: &str) -> Self {
        let mut info = video.as_ref().and_then(|b| {
            let t = b.lock().ok()?.init.as_ref()?.tracks.iter().find(|t| t.video)?.clone();
            Some(Info { width: t.width, height: t.height, ..Default::default() })
        }).unwrap_or_default();
        info.has_video = video.is_some();
        info.has_audio = sound.is_some();
        let source = |buffer| Source::Mse { buffer, mime: mime.into() };
        Self::start(video.map(source), sound.map(|b| Source::Mse { buffer: b, mime: mime.replace("video/", "audio/") }), info, true)
    }

    fn start(video: Option<Source>, sound: Option<Source>, info: Info, mse: bool) -> Self {
        Self::start_with(video, sound, info, mse, audio::output())
    }

    fn start_with(video: Option<Source>, sound: Option<Source>, info: Info, mse: bool, mixer: Option<Arc<audio::Mixer>>) -> Self {
        let video = video.map(|source| {
            let shared = Arc::new(Shared { state: Mutex::new(State::default()), wake: Condvar::new() });
            let s = shared.clone();
            std::thread::Builder::new().name("rbrowser-video".into()).spawn(move || decode_loop(source, s)).ok();
            shared
        });
        let sound = sound.and_then(|source| {
            let track = mixer?.track();
            track.st.lock().ok()?.end_of_stream = !mse;
            let t = track.clone();
            std::thread::Builder::new().name("rbrowser-sound".into()).spawn(move || sound_loop(source, t)).ok()?;
            Some(track)
        });
        let clock = Mutex::new(Clock { playing: false, base_us: 0, at: Instant::now(), rate: 1.0 });
        Self { video, sound, clock, info, mse }
    }

    /// Starts or pauses the sound at `time_us` (the page's clock).
    pub fn set_playing(&self, playing: bool, time_us: i64) {
        if let Ok(mut c) = self.clock.lock() {
            (c.playing, c.base_us, c.at) = (playing, time_us, Instant::now());
        }
        let Some(t) = &self.sound else { return };
        if let Ok(mut st) = t.st.lock() {
            if playing && (time_us - st.position_us).abs() > 200_000 {
                st.seek_to = Some(time_us);
            }
            st.playing = playing;
        }
        t.wake.notify_all();
    }

    /// `playbackRate`. The queued sound was made for the old rate, so it restarts where it is.
    pub fn set_rate(&self, rate: f64) {
        if let Ok(mut c) = self.clock.lock() {
            (c.base_us, c.at, c.rate) = (c.now_us(), Instant::now(), rate);
        }
        let Some(t) = &self.sound else { return };
        if let Ok(mut st) = t.st.lock() {
            if st.speed != rate {
                st.speed = rate;
                st.seek_to = Some(st.position_us);
            }
        }
        t.wake.notify_all();
    }

    /// 0.0 to 1.0.
    pub fn set_volume(&self, volume: f32) {
        if let Some(t) = &self.sound {
            if let Ok(mut st) = t.st.lock() {
                st.volume = volume;
            }
        }
    }

    /// The time of the sound playing now: the element's clock while there is sound.
    pub fn audio_clock_us(&self) -> Option<i64> {
        self.sound.as_ref()?.clock_us()
    }

    /// The element's time now: the sound's position while it plays, else the page's clock
    /// carried on. Pictures shown off the page thread follow it.
    pub fn clock_us(&self) -> i64 {
        let Ok(c) = self.clock.lock() else { return 0 };
        if !c.playing {
            return c.base_us;
        }
        self.audio_clock_us().unwrap_or_else(|| c.now_us())
    }

    /// The picture for the clock now, for a compositor that shows it outside the page; also
    /// moves playback on, so it keeps up while the page thread is busy.
    pub fn current_picture(&self) -> Option<Arc<Picture>> {
        let time_us = self.clock_us();
        let video = self.video.as_ref()?;
        let mut st = video.state.lock().ok()?;
        advance(&mut st, time_us);
        video.wake.notify_all();
        let p = st.queue.front()?.clone();
        // Up to one frame early is fine (see frame_into).
        if p.pts_us > time_us + early_us(&st, time_us) {
            return None;
        }
        st.shown_pts = Some(p.pts_us);
        Some(p)
    }

    /// Copies the picture for `time_us` into `rgba` when it is not shown yet.
    /// `rgba` must be `width * height * 4` of the picture's size.
    pub fn frame_into(&self, time_us: i64, rgba: &mut [u8]) -> FrameResult {
        let Some(video) = &self.video else { return FrameResult::Ended };
        let Ok(mut st) = video.state.lock() else { return FrameResult::Waiting };
        advance(&mut st, time_us);
        video.wake.notify_all();
        let done = if !self.mse || st.end_of_stream { FrameResult::Ended } else { FrameResult::Waiting };
        let Some(p) = st.queue.front() else {
            return if st.exhausted { done } else { FrameResult::Waiting };
        };
        // The last picture there is has been shown and its time is over.
        if st.queue.len() == 1 && st.shown_pts == Some(p.pts_us) && time_us > p.pts_us + 100_000 {
            // The decoder is behind, or there is nothing more.
            return if st.exhausted { done } else { FrameResult::Waiting };
        }
        // Up to one frame early is fine: the clock and the frame rate never line up exactly.
        if p.pts_us > time_us + early_us(&st, time_us) {
            return if st.shown_pts.is_some() { FrameResult::NoChange } else { FrameResult::Waiting };
        }
        if st.shown_pts == Some(p.pts_us) {
            return FrameResult::NoChange;
        }
        if rgba.len() != p.rgba.len() {
            return FrameResult::SizeChanged { width: p.width, height: p.height };
        }
        rgba.copy_from_slice(&p.rgba);
        let pts = p.pts_us;
        st.shown_pts = Some(pts);
        FrameResult::NewFrame
    }

    /// Restarts decoding at `time_us` (`currentTime = ...`).
    pub fn seek(&self, time_us: i64) {
        if let Ok(mut c) = self.clock.lock() {
            (c.base_us, c.at) = (time_us, Instant::now());
        }
        if let Some(video) = &self.video {
            if let Ok(mut st) = video.state.lock() {
                st.seek_to = Some(time_us);
                st.target_us = time_us;
                st.queue.clear();
                st.shown_pts = None;
                st.exhausted = false;
            }
            video.wake.notify_all();
        }
        if let Some(t) = &self.sound {
            if let Ok(mut st) = t.st.lock() {
                st.seek_to = Some(time_us);
                st.samples.clear();
                st.position_us = time_us;
                st.exhausted = false;
            }
            t.wake.notify_all();
        }
    }

    /// MediaSource: new data arrived (retry if waiting) or `endOfStream()` was called.
    pub fn data_changed(&self, end_of_stream: bool) {
        if let Some(video) = &self.video {
            if let Ok(mut st) = video.state.lock() {
                st.end_of_stream = end_of_stream;
                st.exhausted = false;
            }
            video.wake.notify_all();
        }
        if let Some(t) = &self.sound {
            if let Ok(mut st) = t.st.lock() {
                st.end_of_stream = end_of_stream;
                st.exhausted = false;
            }
            t.wake.notify_all();
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        if let Some(video) = &self.video {
            if let Ok(mut st) = video.state.lock() {
                st.stop = true;
            }
            video.wake.notify_all();
        }
        if let Some(t) = &self.sound {
            if let Ok(mut st) = t.st.lock() {
                st.stop = true;
                st.playing = false;
            }
            t.wake.notify_all();
        }
    }
}

/// How early a picture may be shown: one frame, as the clock and the frame rate never line up.
/// At the start (opening, or a seek into the first second) the first picture up to a second
/// early: streams whose first picture comes after 0 (B-frames without an edit list) start with
/// it, as Chromium does (`kSeekToStartFudgeRoom`), instead of waiting at 0 forever.
fn early_us(st: &State, time_us: i64) -> i64 {
    if st.shown_pts.is_none() && time_us < 1_000_000 { 1_000_000 } else { 20_000 }
}

/// Drops pictures whose time has passed, keeping the latest one that is due.
fn advance(st: &mut State, time_us: i64) {
    st.target_us = time_us;
    while st.queue.len() >= 2 && st.queue[1].pts_us <= time_us {
        st.queue.pop_front();
    }
}

/// Keeps the sound track about half a second ahead of what the device plays.
fn sound_loop(source: Source, track: Arc<Track>) {
    let mut decoder: Option<(Decoder, i64, Option<i64>)> = None;
    let mut resampler: Option<Resampler> = None;
    let mut from_us = 0i64;
    // Where the open decoder started.
    let mut opened_us = 0i64;
    // Sound before this time is dropped (after a seek, or where a reopened run overlaps).
    let mut trim_before = Some(0i64);
    let mut speed;
    loop {
        {
            let Ok(mut st) = track.st.lock() else { return };
            speed = st.speed;
            loop {
                if st.stop {
                    return;
                }
                if let Some(t) = st.seek_to.take() {
                    decoder = None;
                    resampler = None;
                    from_us = t;
                    trim_before = Some(t);
                    st.samples.clear();
                    st.position_us = t;
                    st.exhausted = false;
                }
                if st.samples.len() < track.capacity() && !st.exhausted {
                    break;
                }
                st = match track.wake.wait_timeout(st, Duration::from_millis(200)) {
                    Ok((g, _)) => g,
                    Err(_) => return,
                };
            }
        }
        if decoder.is_none() {
            decoder = source.open(from_us, false);
            opened_us = from_us;
            trim_before = Some(trim_before.unwrap_or(from_us).max(from_us));
            if decoder.is_none() {
                if let Ok(mut st) = track.st.lock() {
                    st.exhausted = true;
                }
                continue;
            }
        }
        let (d, shift, run_end) = decoder.as_mut().unwrap();
        match d.next_audio() {
            Ok(Some(c)) if c.channels > 0 && c.sample_rate > 0 => {
                let pts = c.pts_us + *shift;
                let ch = c.channels as usize;
                let frames = c.samples.len() / ch;
                let end = pts + frames as i64 * 1_000_000 / c.sample_rate as i64;
                let mut skip = 0;
                if let Some(t) = trim_before {
                    skip = (((t - pts).max(0) as i128 * c.sample_rate as i128 / 1_000_000) as usize).min(frames);
                    if end > t {
                        trim_before = None;
                    }
                }
                from_us = end;
                if resampler.as_ref().is_some_and(|r| !r.takes(c.sample_rate, c.channels)) {
                    resampler = None;
                }
                let rs = resampler.get_or_insert_with(|| Resampler::new(c.sample_rate, c.channels, track.rate, track.channels, speed));
                let mut out = Vec::new();
                rs.process(&c.samples[skip * ch..], &mut out);
                let Ok(mut st) = track.st.lock() else { return };
                if st.seek_to.is_none() {
                    st.samples.extend(out);
                }
            }
            Ok(Some(_)) => {}
            Ok(None) | Err(_) => match run_end.take() {
                // A MediaSource run is used up: continue from where its sound ended. A run that gave
                // no sound (broken data, or less than one frame left) is skipped, not opened forever.
                Some(end) => {
                    if from_us <= opened_us {
                        from_us = from_us.max(end);
                    }
                    decoder = None;
                }
                None => {
                    decoder = None;
                    if let Ok(mut st) = track.st.lock() {
                        st.exhausted = true;
                    }
                }
            },
        }
    }
}

fn decode_loop(source: Source, shared: Arc<Shared>) {
    let mut decoder: Option<(Decoder, i64, Option<i64>)> = None;
    let mut from_us = 0i64;
    // After a seek: pictures before this time are dropped except the last one.
    let mut trim_before: Option<i64> = None;
    // The newest picture handed to the queue: a reopened run may decode some again.
    let mut last_pushed: Option<i64> = None;
    loop {
        {
            let Ok(mut st) = shared.state.lock() else { return };
            loop {
                if st.stop {
                    return;
                }
                if let Some(t) = st.seek_to.take() {
                    decoder = None;
                    from_us = t;
                    trim_before = Some(t);
                    last_pushed = None;
                }
                // Free room by dropping pictures older than the clock.
                while st.queue.len() >= AHEAD && st.queue.front().is_some_and(|p| p.pts_us < st.target_us) && st.queue.len() >= 2 {
                    st.queue.pop_front();
                }
                if st.queue.len() < AHEAD && !st.exhausted {
                    break;
                }
                st = match shared.wake.wait_timeout(st, Duration::from_millis(200)) {
                    Ok((g, _)) => g,
                    Err(_) => return,
                };
            }
        }
        if decoder.is_none() {
            decoder = source.open(from_us, true);
            if decoder.is_none() {
                // MSE: nothing buffered there yet. File: unreadable. Wait for news.
                if let Ok(mut st) = shared.state.lock() {
                    st.exhausted = true;
                }
                continue;
            }
        }
        let (d, shift, run_end) = decoder.as_mut().unwrap();
        match d.next_video() {
            Ok(Some(f)) => {
                let pts = f.pts_us + *shift;
                let mut rgba = f.bgra;
                rgba.chunks_exact_mut(4).for_each(|p| p.swap(0, 2));
                let Ok(mut st) = shared.state.lock() else { return };
                if st.seek_to.is_some() {
                    continue;
                }
                // After a seek the decoder starts at the key frame before the target: keep only
                // the last picture before it.
                if let Some(t) = trim_before {
                    if pts < t && st.queue.back().is_some_and(|p| p.pts_us < t) {
                        st.queue.pop_back();
                    }
                    if pts >= t {
                        trim_before = None;
                    }
                }
                if last_pushed.is_none_or(|l| l < pts) && st.queue.back().is_none_or(|p| p.pts_us < pts) {
                    st.queue.push_back(Arc::new(Picture { pts_us: pts, width: f.width, height: f.height, rgba }));
                    last_pushed = Some(pts);
                }
            }
            Ok(None) | Err(_) => {
                // A MediaSource run is used up: continue from its end with what is buffered now.
                match run_end.take() {
                    Some(end) => {
                        from_us = end;
                        decoder = None;
                    }
                    None => {
                        decoder = None;
                        if let Ok(mut st) = shared.state.lock() {
                            st.exhausted = true;
                            st.end_of_stream = true;
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(format!("{}/../tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    /// Asks for `us` until a picture comes (the decoder thread needs a moment).
    fn show(p: &Player, us: i64, buf: &mut Vec<u8>) -> FrameResult {
        for _ in 0..3000 { // up to 30 s: other builds may keep the CPU busy
            match p.frame_into(us, buf) {
                FrameResult::SizeChanged { width, height } => *buf = vec![0; (width * height * 4) as usize],
                FrameResult::Waiting => std::thread::sleep(Duration::from_millis(10)),
                r => return r,
            }
        }
        FrameResult::Waiting
    }

    /// Past the end: the last picture may still come once, then it ends.
    fn ends(p: &Player, us: i64, buf: &mut Vec<u8>) -> FrameResult {
        let mut r = show(p, us, buf);
        for _ in 0..3 {
            if r != FrameResult::NewFrame {
                break;
            }
            r = show(p, us, buf);
        }
        r
    }

    /// Broken sound data ends; it is not opened again and again on a full CPU core.
    #[test]
    fn a_sound_run_that_decodes_to_nothing_is_skipped() {
        let mut data = [fixture("dash/init-1.m4s"), fixture("dash/seg-1-1.m4s")].concat();
        let mdat = data.windows(4).position(|w| w == b"mdat").unwrap() + 4;
        data[mdat..].fill(0xff);
        let buffer = Arc::new(Mutex::new(TrackBuffer::default()));
        buffer.lock().unwrap().append(&data).unwrap();
        let source = Source::Mse { buffer, mime: "audio/mp4".into() };
        let mixer = audio::Mixer::new(48_000, 2);
        let track = mixer.track();
        let looped = track.clone();
        std::thread::spawn(move || sound_loop(source, looped));
        let exhausted = (0..500).any(|_| {
            std::thread::sleep(Duration::from_millis(10));
            track.st.lock().unwrap().exhausted
        });
        track.st.lock().unwrap().stop = true;
        assert!(exhausted);
    }

    #[test]
    fn sound_plays_through_the_mixer_and_its_position_is_the_clock() {
        let mixer = audio::Mixer::new(48_000, 2);
        let bytes = fixture("red-blue-2s.mp4");
        let info = Decoder::open(&bytes, "video/mp4").unwrap().info.clone();
        let source = Source::File { bytes: Arc::new(bytes), mime: "video/mp4".into() };
        let p = Player::start_with(None, Some(source), info, false, Some(mixer.clone()));
        assert_eq!(p.audio_clock_us(), None, "paused: no clock");
        p.set_playing(true, 0);
        let mut out = vec![0f32; 960]; // 10 ms
        let mut peak = 0f32;
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while p.audio_clock_us().unwrap_or(0) < 500_000 {
            assert!(std::time::Instant::now() < deadline, "sound reaches 0.5 s");
            mixer.mix(&mut out);
            peak = out.iter().fold(peak, |m, s| m.max(s.abs()));
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(peak > 0.1, "the 440 Hz tone is heard: {peak}");
        p.set_volume(0.0);
        mixer.mix(&mut out);
        assert!(out.iter().all(|s| *s == 0.0), "muted");
        p.seek(1_500_000);
        p.set_playing(true, 1_500_000);
        assert_eq!(p.audio_clock_us(), Some(1_500_000), "the clock jumps with the seek");
        for _ in 0..1000 {
            mixer.mix(&mut out);
            std::thread::sleep(Duration::from_millis(1));
            if p.audio_clock_us().is_none() {
                break;
            }
        }
        assert_eq!(p.audio_clock_us(), None, "after the last sound the clock is the page's again");
        p.set_playing(false, 0);
    }

    fn center(buf: &[u8]) -> [u8; 4] {
        let i = (60 * 160 + 80) * 4;
        buf[i..i + 4].try_into().unwrap()
    }

    /// Without the page asking: the compositor gets the picture for the player's own clock.
    #[test]
    fn current_picture_follows_the_players_clock() {
        let p = Player::start_with(
            Some(Source::File { bytes: Arc::new(fixture("red-blue-2s.mp4")), mime: "video/mp4".into() }),
            None, Decoder::open(&fixture("red-blue-2s.mp4"), "video/mp4").unwrap().info.clone(), false, None);
        let wait = |want: &dyn Fn(&Picture) -> bool| {
            for _ in 0..300 {
                if let Some(pic) = p.current_picture() {
                    if want(&pic) {
                        return pic;
                    }
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("no such picture at {} us", p.clock_us());
        };
        let first = wait(&|_| true);
        assert!(center(&first.rgba)[0] > 200, "paused at 0: red");
        assert_eq!(p.clock_us(), 0, "paused: the clock stands");
        p.set_playing(true, 0);
        let blue = wait(&|pic| center(&pic.rgba)[2] > 200);
        assert!(blue.pts_us >= 960_000 && p.clock_us() >= 960_000, "blue once the clock reached 1 s (a frame early is allowed): {} {}", blue.pts_us, p.clock_us());
        p.set_playing(false, 1_200_000);
        assert_eq!(p.clock_us(), 1_200_000);
        p.seek(300_000);
        let red = wait(&|pic| center(&pic.rgba)[0] > 200);
        assert!(red.pts_us <= 320_000, "after a seek back: red again at {} us (clock {})", red.pts_us, p.clock_us());
    }

    #[test]
    fn file_playback_shows_the_picture_for_the_clock_and_seeks() {
        let p = Player::from_file(fixture("red-blue-2s.mp4"), "video/mp4").unwrap();
        assert_eq!((p.info.width, p.info.height), (160, 120));
        let mut buf = Vec::new();
        assert_eq!(show(&p, 0, &mut buf), FrameResult::NewFrame);
        assert!(center(&buf)[0] > 200 && center(&buf)[2] < 60, "red first (RGBA): {:?}", center(&buf));
        assert_eq!(p.frame_into(0, &mut buf), FrameResult::NoChange);
        for t in (40_000..1_400_000).step_by(40_000) {
            show(&p, t, &mut buf); // playing forward
        }
        assert!(center(&buf)[2] > 200, "blue after 1 s: {:?}", center(&buf));
        p.seek(200_000);
        assert_eq!(show(&p, 200_000, &mut buf), FrameResult::NewFrame);
        assert!(center(&buf)[0] > 200, "red again after seeking back: {:?}", center(&buf));
        p.seek(1_960_000);
        show(&p, 1_960_000, &mut buf);
        assert_eq!(ends(&p, 2_500_000, &mut buf), FrameResult::Ended);
    }

    #[test]
    fn mediasource_playback_waits_for_data_and_continues_across_appends() {
        let buffer = Arc::new(Mutex::new(TrackBuffer::default()));
        buffer.lock().unwrap().append(&[fixture("dash/init-0.m4s"), fixture("dash/seg-0-1.m4s")].concat()).unwrap();
        let p = Player::from_mse(Some(buffer.clone()), None, "video/mp4");
        assert_eq!((p.info.width, p.info.height), (160, 120));
        let mut buf = Vec::new();
        assert_eq!(show(&p, 0, &mut buf), FrameResult::NewFrame);
        assert!(center(&buf)[0] > 200, "red: {:?}", center(&buf));
        for t in (40_000..1_000_000).step_by(40_000) {
            show(&p, t, &mut buf);
        }
        // The second second is not appended yet: the player waits instead of ending.
        assert_eq!(show(&p, 1_300_000, &mut buf), FrameResult::Waiting);
        buffer.lock().unwrap().append(&fixture("dash/seg-0-2.m4s")).unwrap();
        p.data_changed(false);
        assert_eq!(show(&p, 1_300_000, &mut buf), FrameResult::NewFrame);
        assert!(center(&buf)[2] > 200, "blue once appended: {:?}", center(&buf));
        p.data_changed(true);
        show(&p, 1_960_000, &mut buf);
        assert_eq!(ends(&p, 2_400_000, &mut buf), FrameResult::Ended);
    }

    /// ffmpeg's fragmented MP4 without an edit list starts its pictures at 2 frames (67 ms):
    /// playback starts at 0 with the first picture instead of waiting there.
    #[test]
    fn a_stream_whose_first_picture_comes_after_zero_starts() {
        let buffer = Arc::new(Mutex::new(TrackBuffer::default()));
        {
            let mut b = buffer.lock().unwrap();
            b.append(&fixture("dash/init-0.m4s")).unwrap();
            b.timestamp_offset = 0.067;
            b.append(&fixture("dash/seg-0-1.m4s")).unwrap();
        }
        let p = Player::from_mse(Some(buffer), None, "video/mp4");
        let mut buf = Vec::new();
        assert_eq!(show(&p, 0, &mut buf), FrameResult::NewFrame);
        assert!(center(&buf)[0] > 200, "the first (red) picture: {:?}", center(&buf));
        assert_eq!(p.frame_into(0, &mut buf), FrameResult::NoChange, "once shown, later pictures wait for their time");
    }
}
