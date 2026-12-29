//! Sound output: one device stream mixes the sound of every playing media element.
//! The mixer does not need a device, so it can be tested; [`output`] connects one.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};

/// About half a second of sound is decoded ahead.
const AHEAD_SECONDS: f64 = 0.5;

/// One element's sound, in the device's format.
pub struct Track {
    pub(crate) st: Mutex<TrackState>,
    /// Woken when the mixer took samples (room for more) or playback state changed.
    pub(crate) wake: Condvar,
    pub rate: u32,
    pub channels: u16,
}

#[derive(Default)]
pub(crate) struct TrackState {
    pub samples: VecDeque<f32>,
    pub playing: bool,
    pub volume: f32,
    /// Playback rate the queued samples were made for; the clock advances by it.
    pub speed: f64,
    /// Presentation time of the next sample the device plays.
    pub position_us: i64,
    /// The decoder has no more sound (end of file, or of the buffered MediaSource data).
    pub exhausted: bool,
    /// No more data will come (always for files; after `endOfStream()` for MediaSource).
    pub end_of_stream: bool,
    pub seek_to: Option<i64>,
    pub stop: bool,
}

impl Track {
    pub(crate) fn capacity(&self) -> usize {
        (self.rate as f64 * AHEAD_SECONDS) as usize * self.channels as usize
    }
    /// The time of the sound the device plays now, while it plays.
    pub fn clock_us(&self) -> Option<i64> {
        let st = self.st.lock().ok()?;
        (st.playing && !(st.exhausted && st.end_of_stream && st.samples.is_empty())).then_some(st.position_us)
    }
}

/// Mixes tracks into device buffers.
pub struct Mixer {
    pub rate: u32,
    pub channels: u16,
    tracks: Mutex<Vec<Weak<Track>>>,
    /// Frames a playing track had no samples for (gaps in its sound), for diagnostics.
    starved: std::sync::atomic::AtomicU64,
}

impl Mixer {
    pub fn new(rate: u32, channels: u16) -> Arc<Self> {
        Arc::new(Self { rate, channels, tracks: Mutex::new(Vec::new()), starved: Default::default() })
    }

    pub fn track(&self) -> Arc<Track> {
        let t = Arc::new(Track {
            st: Mutex::new(TrackState { volume: 1.0, speed: 1.0, ..Default::default() }),
            wake: Condvar::new(),
            rate: self.rate,
            channels: self.channels,
        });
        if let Ok(mut tracks) = self.tracks.lock() {
            tracks.retain(|t| t.strong_count() > 0);
            tracks.push(Arc::downgrade(&t));
        }
        t
    }

    /// How many tracks are playing now.
    pub fn playing(&self) -> usize {
        self.tracks.lock().map(|t| t.iter().filter_map(Weak::upgrade).filter(|t| t.st.lock().is_ok_and(|s| s.playing)).count()).unwrap_or(0)
    }

    /// Milliseconds of sound playing tracks were short of so far (each track counted).
    pub fn starved_ms(&self) -> u64 {
        self.starved.load(std::sync::atomic::Ordering::Relaxed) * 1000 / self.rate.max(1) as u64
    }

    /// Fills `out` (interleaved, the mixer's format) with the sum of the playing tracks.
    pub fn mix(&self, out: &mut [f32]) {
        out.fill(0.0);
        let tracks: Vec<Arc<Track>> = match self.tracks.lock() {
            Ok(t) => t.iter().filter_map(Weak::upgrade).collect(),
            Err(_) => return,
        };
        for track in tracks {
            let Ok(mut st) = track.st.lock() else { continue };
            if !st.playing {
                continue;
            }
            // Short of samples (decoding behind, or MediaSource data missing): play what there
            // is; the clock only advances by what was played.
            let n = out.len().min(st.samples.len());
            if n < out.len() && !(st.exhausted && st.end_of_stream) {
                self.starved.fetch_add(((out.len() - n) / self.channels as usize) as u64, std::sync::atomic::Ordering::Relaxed);
            }
            let volume = st.volume;
            for (o, s) in out.iter_mut().zip(st.samples.drain(..n)) {
                *o += s * volume;
            }
            st.position_us += ((n / self.channels as usize) as f64 * 1e6 / self.rate as f64 * st.speed) as i64;
            drop(st);
            track.wake.notify_all();
        }
        for o in out.iter_mut() {
            *o = o.clamp(-1.0, 1.0);
        }
    }
}

/// A stream to the default device, its mixer (`mixer`, or a new one in the device's format), and
/// a receiver that hears when the device is gone.
fn open_device(mixer: Option<&Arc<Mixer>>) -> Option<(cpal::Stream, Arc<Mixer>, std::sync::mpsc::Receiver<()>)> {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    let device = cpal::default_host().default_output_device()?;
    let mut config: cpal::StreamConfig = device.default_output_config().ok()?.into();
    config.channels = config.channels.clamp(1, 2);
    if let Some(m) = mixer {
        // Tracks are already made for this format; Windows converts it for the new device.
        (config.sample_rate, config.channels) = (m.rate, m.channels);
    }
    let mixer = mixer.cloned().unwrap_or_else(|| Mixer::new(config.sample_rate, config.channels));
    let (m, (lost, on_lost)) = (mixer.clone(), std::sync::mpsc::channel());
    let stream = device
        .build_output_stream(
            config,
            move |data: &mut [f32], _: &cpal::OutputCallbackInfo| m.mix(data),
            move |e| {
                eprintln!("audio output: {e}");
                if !matches!(e.kind(), cpal::ErrorKind::Xrun | cpal::ErrorKind::RealtimeDenied | cpal::ErrorKind::DeviceChanged) {
                    let _ = lost.send(());
                }
            },
            None,
        )
        .ok()?;
    stream.play().ok()?;
    Some((stream, mixer, on_lost))
}

/// Plays into nothing at the speed of the wall clock, so elements go on without a device.
fn play_silently(mixer: &Mixer, time: std::time::Duration) {
    let start = std::time::Instant::now();
    let mut played = 0u64;
    let mut buf = Vec::new();
    while start.elapsed() < time {
        std::thread::sleep(std::time::Duration::from_millis(10));
        let due = (start.elapsed().as_secs_f64() * mixer.rate as f64) as u64;
        buf.resize((due - played) as usize * mixer.channels as usize, 0.0);
        mixer.mix(&mut buf);
        played = due;
    }
}

/// The process's sound output, opened on first use. It moves to the new default device when the
/// old one goes away (headphones unplugged), and plays silently while there is none.
pub fn output() -> Option<Arc<Mixer>> {
    static OUT: OnceLock<Option<Arc<Mixer>>> = OnceLock::new();
    OUT.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel();
        // The stream lives on its own thread for the life of the process.
        std::thread::Builder::new()
            .name("rbrowser-audio".into())
            .spawn(move || {
                let mut opened = open_device(None);
                let mixer = opened.as_ref().map_or_else(|| Mixer::new(48_000, 2), |o| o.1.clone());
                let _ = tx.send(mixer.clone());
                loop {
                    if let Some((_stream, _, lost)) = opened {
                        let _ = lost.recv();
                    }
                    play_silently(&mixer, std::time::Duration::from_secs(1));
                    opened = open_device(Some(&mixer));
                }
            })
            .ok()?;
        rx.recv().ok()
    })
    .clone()
}

/// Converts decoded sound to the device's rate and channels (linear interpolation), and
/// plays it `speed` times as fast.
/// shortcut: the pitch moves with the speed (no time stretching); fine for the small catch-up
/// rates live players use, wrong for 2x podcasts. Upgrade: WSOLA when preservesPitch matters.
pub(crate) struct Resampler {
    in_rate: u32,
    speed: f64,
    in_channels: u16,
    out_rate: u32,
    out_channels: u16,
    /// Position of the next output frame, in input frames after `prev`.
    pos: f64,
    prev: Vec<f32>,
}

impl Resampler {
    pub fn new(in_rate: u32, in_channels: u16, out_rate: u32, out_channels: u16, speed: f64) -> Self {
        Self { in_rate, speed, in_channels, out_rate, out_channels, pos: 0.0, prev: vec![0.0; out_channels as usize] }
    }

    /// Whether it was made for this input format.
    pub fn takes(&self, rate: u32, channels: u16) -> bool {
        self.in_rate == rate && self.in_channels == channels
    }

    fn map(&self, frame: &[f32], out: &mut Vec<f32>) {
        let (i, o) = (self.in_channels as usize, self.out_channels as usize);
        match (i, o) {
            (a, b) if a == b => out.extend_from_slice(frame),
            (1, _) => out.extend(std::iter::repeat_n(frame[0], o)),
            (_, 1) => out.push(frame.iter().sum::<f32>() / i as f32),
            // 5.1 (L R C LFE Ls Rs) to stereo.
            (6, 2) => {
                let c = frame[2] * 0.707;
                out.push((frame[0] + c + frame[4] * 0.707) * 0.6);
                out.push((frame[1] + c + frame[5] * 0.707) * 0.6);
            }
            _ => out.extend((0..o).map(|c| frame.get(c).copied().unwrap_or(0.0))),
        }
    }

    /// Converts interleaved input in the input format; appends to `out`.
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        let ic = self.in_channels.max(1) as usize;
        let oc = self.out_channels as usize;
        let mut frames = Vec::with_capacity(input.len() / ic * oc);
        for f in input.chunks_exact(ic) {
            self.map(f, &mut frames);
        }
        let n = frames.len() / oc;
        if n == 0 {
            return;
        }
        if self.in_rate == self.out_rate && self.speed == 1.0 {
            out.extend_from_slice(&frames);
            self.prev.copy_from_slice(&frames[(n - 1) * oc..]);
            return;
        }
        let step = self.in_rate as f64 * self.speed / self.out_rate as f64;
        // Frame k of the sequence [prev, frames...].
        let at = |k: usize, c: usize| if k == 0 { self.prev[c] } else { frames[(k - 1) * oc + c] };
        while self.pos < n as f64 {
            let k = self.pos as usize;
            let frac = (self.pos - k as f64) as f32;
            for c in 0..oc {
                out.push(at(k, c) * (1.0 - frac) + at(k + 1, c) * frac);
            }
            self.pos += step;
        }
        self.pos -= n as f64;
        self.prev.copy_from_slice(&frames[(n - 1) * oc..]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resampler_keeps_duration_and_maps_channels() {
        let mut r = Resampler::new(44_100, 1, 48_000, 2, 1.0);
        let mut out = Vec::new();
        for _ in 0..10 {
            r.process(&vec![0.5; 4410], &mut out);
        }
        let frames = out.len() / 2;
        assert!((frames as i64 - 48_000).abs() <= 2, "one second in, one second out: {frames}");
        assert!(out[100..].iter().all(|s| (s - 0.5).abs() < 1e-6), "mono copied to both channels");
        let mut fast = Resampler::new(48_000, 2, 48_000, 2, 2.0);
        let mut out = Vec::new();
        fast.process(&vec![0.5; 9600], &mut out);
        assert!((out.len() as i64 - 4800).abs() <= 4, "2x: 0.1 s in, 0.05 s out: {}", out.len());
        let mut down = Resampler::new(48_000, 6, 48_000, 2, 1.0);
        let mut out = Vec::new();
        down.process(&[1.0, 0.0, 0.0, 0.0, 0.0, 0.0], &mut out);
        assert_eq!(out.len(), 2);
        assert!(out[0] > 0.5 && out[1] == 0.0, "front left stays left: {out:?}");
    }

    #[test]
    fn mixer_sums_playing_tracks_and_advances_their_clocks() {
        let mixer = Mixer::new(1000, 1);
        let (a, b) = (mixer.track(), mixer.track());
        for (t, v) in [(&a, 0.25), (&b, 0.5)] {
            let mut st = t.st.lock().unwrap();
            st.samples.extend(std::iter::repeat_n(v, 500));
            st.playing = true;
        }
        b.st.lock().unwrap().volume = 0.5;
        let mut out = vec![0.0; 100];
        mixer.mix(&mut out);
        assert!(out.iter().all(|s| (s - 0.5).abs() < 1e-6), "0.25 + 0.5 * 0.5");
        assert_eq!(a.clock_us(), Some(100_000), "100 samples at 1 kHz");
        a.st.lock().unwrap().playing = false;
        mixer.mix(&mut out);
        assert!(out.iter().all(|s| (s - 0.25).abs() < 1e-6), "a paused");
        assert_eq!(a.clock_us(), None);
        b.st.lock().unwrap().speed = 2.0;
        let before = b.clock_us().unwrap();
        mixer.mix(&mut out);
        assert_eq!(b.clock_us().unwrap() - before, 200_000, "at 2x, 100 samples are 0.2 s of media");
        drop(a);
        mixer.mix(&mut out); // a dropped track is skipped
    }
}
