//! MediaSource support for fragmented MP4 (what YouTube, Twitch and DASH players append).
//!
//! A [`TrackBuffer`] takes the bytes of `SourceBuffer.appendBuffer` in any slicing, splits
//! them into the init segment (`ftyp`+`moov`) and media fragments (`moof`+`mdat`), knows
//! which time ranges are buffered, and hands the decoder init + fragments for a time.
//!
//! The init segment's edit list is removed: Media Foundation decodes no video at all from
//! fragments whose init has one. Its offset is applied here instead.

use std::ops::Range;
use std::sync::Arc;

/// A track as described by the init segment.
#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    pub id: u32,
    pub timescale: u32,
    pub video: bool,
    /// Edit list media time, in `timescale` units: subtract from decode times.
    pub edit_offset: i64,
    /// From `trex`: used when fragments give no per-sample durations.
    pub default_sample_duration: u32,
    /// From `trex`: used when fragments give no sample flags.
    pub default_sample_flags: u32,
    /// Display size from `tkhd` (0 for audio).
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug)]
pub struct Init {
    pub tracks: Vec<Track>,
    /// The init segment without its edit list.
    pub bytes: Vec<u8>,
}

/// One `moof`+`mdat` pair.
#[derive(Clone, Debug)]
pub struct Fragment {
    pub track_id: u32,
    /// Decode time of the first sample (`tfdt`), in the track's timescale.
    pub decode_start: u64,
    pub duration: u64,
    /// Earliest and latest presentation time (decode time + composition offset, end of the
    /// last sample), in the track's timescale, before the edit list.
    pub presentation: Range<i64>,
    /// Starts with a sync sample (a key frame), so decoding can begin here. Low-latency
    /// streams cut a segment into parts and only its first part starts with one.
    pub key: bool,
    pub bytes: Vec<u8>,
}

#[derive(Debug)]
pub enum Item {
    Init(Init),
    Fragment(Fragment),
}

/// Splits appended bytes into whole top-level boxes.
#[derive(Default)]
pub struct Splitter {
    pending: Vec<u8>,
    ftyp: Vec<u8>,
    moof: Option<Vec<u8>>,
    tracks: Vec<Track>,
}

impl Splitter {
    pub fn push(&mut self, data: &[u8]) -> Result<Vec<Item>, String> {
        self.pending.extend_from_slice(data);
        let mut items = Vec::new();
        let mut at = 0;
        while let Some((kind, len)) = box_at(&self.pending[at..]) {
            if len > self.pending.len() - at {
                break; // the rest of this box comes in a later append
            }
            let b = &self.pending[at..at + len];
            match &kind {
                b"ftyp" => self.ftyp = b.to_vec(),
                b"moov" => {
                    let init = parse_init(&[self.ftyp.as_slice(), b].concat())?;
                    self.tracks = init.tracks.clone();
                    items.push(Item::Init(init));
                }
                b"moof" => self.moof = Some(b.to_vec()),
                b"mdat" => {
                    let moof = self.moof.take().ok_or("mdat without moof")?;
                    let (track_id, decode_start, duration, presentation, key) = fragment_times(&moof, &self.tracks)?;
                    items.push(Item::Fragment(Fragment { track_id, decode_start, duration, presentation, key, bytes: [moof.as_slice(), b].concat() }));
                }
                _ => {} // styp, sidx, emsg, prft, free: not needed for playback
            }
            at += len;
        }
        self.pending.drain(..at);
        Ok(items)
    }
}

/// A fragment as appended.
struct Buffered {
    fragment: Fragment,
    /// `timestampOffset` then, in seconds.
    offset: f64,
    /// The init segment it belongs to: a quality switch appends another one while older
    /// fragments still wait to be played.
    init: Arc<Init>,
}

impl Buffered {
    fn track(&self) -> Option<&Track> {
        self.init.tracks.iter().find(|t| t.id == self.fragment.track_id)
    }

    /// Presentation time range, in seconds.
    fn seconds(&self) -> Range<f64> {
        let (scale, edit) = self.track().map_or((1.0, 0), |t| (t.timescale.max(1) as f64, t.edit_offset));
        let at = |t: i64| (t - edit) as f64 / scale + self.offset;
        at(self.fragment.presentation.start)..at(self.fragment.presentation.end)
    }

    /// Whether one decoder can go on from `self` to `next`.
    fn joins(&self, next: &Self) -> bool {
        self.offset == next.offset && Arc::ptr_eq(&self.init, &next.init)
    }
}

/// The buffer of one `SourceBuffer` (one track).
#[derive(Default)]
pub struct TrackBuffer {
    splitter: Splitter,
    /// The newest init segment.
    pub init: Option<Arc<Init>>,
    fragments: Vec<Buffered>,
    /// `SourceBuffer.timestampOffset`, in seconds, applied to fragments as they arrive.
    pub timestamp_offset: f64,
}

impl TrackBuffer {
    pub fn append(&mut self, data: &[u8]) -> Result<(), String> {
        let items = self.splitter.push(data);
        if items.is_err() {
            self.reset_parser();
        }
        for item in items? {
            match item {
                // Players append the same init segment again; only another one ends a decoder run.
                Item::Init(i) => {
                    if self.init.as_ref().is_none_or(|old| old.bytes != i.bytes) {
                        self.init = Some(Arc::new(i));
                    }
                }
                Item::Fragment(fragment) => {
                    let init = self.init.clone().ok_or("media without an init segment")?;
                    let added = Buffered { fragment, offset: self.timestamp_offset, init };
                    // A fragment replaces what it overlaps, as a re-download after a quality switch does.
                    // One that starts earlier and only overlaps with its end stays: its frames before
                    // the new start are still buffered (MSE removes from the new start on). Players
                    // trim the overlap where a run reopens (see media_from).
                    let new = added.seconds();
                    self.fragments.retain(|g| {
                        let r = g.seconds();
                        r.end <= new.start + 0.001 || r.start >= new.end - 0.001 || (r.start < new.start - 0.001 && r.end < new.end)
                    });
                    let at = self.fragments.iter().position(|g| g.seconds().start > new.start).unwrap_or(self.fragments.len());
                    self.fragments.insert(at, added);
                }
            }
        }
        Ok(())
    }

    /// `SourceBuffer.abort()`: forgets a half appended box, so the next append starts afresh.
    pub fn reset_parser(&mut self) {
        self.splitter.pending.clear();
        self.splitter.moof = None;
    }

    /// Buffered time ranges, merged where fragments touch (gaps under 0.1 s count as touching).
    pub fn buffered(&self) -> Vec<(f64, f64)> {
        let mut out: Vec<(f64, f64)> = Vec::new();
        for r in self.fragments.iter().map(Buffered::seconds) {
            match out.last_mut() {
                Some(last) if r.start <= last.1 + 0.1 => last.1 = last.1.max(r.end),
                _ => out.push((r.start, r.end)),
            }
        }
        out
    }

    /// `SourceBuffer.remove`: drops fragments that lie inside the range.
    pub fn remove(&mut self, start: f64, end: f64) {
        self.fragments.retain(|f| {
            let r = f.seconds();
            !(r.start >= start - 0.001 && r.end <= end + 0.001)
        });
    }

    /// Bytes of media held (fragments, not the init segment).
    pub fn bytes(&self) -> usize {
        self.fragments.iter().map(|f| f.fragment.bytes.len()).sum()
    }

    /// Coded frame eviction: while more than `max_bytes` are held, drops the oldest fragments
    /// that end before `before` (seconds). Browsers do this on append (Chromium keeps 150 MB of
    /// video and 12 MB of sound), and players that never call `remove()` rely on it; hls.js
    /// keeps its whole back buffer by default. Without it a long stream grows without bound.
    pub fn evict(&mut self, max_bytes: usize, before: f64) {
        let mut held = self.bytes();
        let old = self.fragments.iter().take_while(|f| {
            let drop = held > max_bytes && f.seconds().end <= before;
            if drop {
                held -= f.fragment.bytes.len();
            }
            drop
        }).count();
        self.fragments.drain(..old);
    }

    /// Bytes to decode from `time` on: the init segment and the contiguous fragments from the
    /// one holding `time`, up to `max_seconds` of them. Also returns what to add to the
    /// decoder's timestamps (in microseconds) to get presentation time, and where the
    /// returned run ends (seconds): continue from there when the decoder runs out.
    pub fn media_from(&self, time: f64, max_seconds: f64) -> Option<(Vec<u8>, i64, f64)> {
        let all = &self.fragments;
        let mut first = all.iter().position(|f| f.seconds().end > time + 0.0005)?;
        // Decoding starts at a key frame: go back to the part that begins with one, without
        // crossing a gap (the run would end before `time` and be chosen again).
        let mut k = first;
        while !all[k].fragment.key && k > 0 {
            if !all[k - 1].joins(&all[k]) || all[k - 1].seconds().end + 0.1 < all[k].seconds().start {
                break;
            }
            k -= 1;
        }
        if all[k].fragment.key {
            first = k;
        }
        let run_start = all[first].seconds().start;
        if run_start > time + 0.1 {
            return None; // a gap at `time`
        }
        let mut end = run_start;
        let mut last = first;
        for (i, f) in all.iter().enumerate().skip(first) {
            let r = f.seconds();
            // A part that overlaps the run's end starts a new run, so the decoders drop the overlap.
            if r.start > end + 0.1 || r.start < end - 0.001 || r.start - run_start > max_seconds || !all[first].joins(f) {
                break;
            }
            end = r.end;
            last = i;
        }
        // End the run where a later part starts with a key frame: the next run starts there,
        // instead of decoding the unfinished group of pictures again from its key frame.
        if let Some(k) = (first + 1..=last).rev().find(|&i| all[i].fragment.key) {
            last = k - 1;
            end = all[k].seconds().start;
        }
        let mut bytes = all[first].init.bytes.clone();
        for f in &all[first..=last] {
            bytes.extend_from_slice(&f.fragment.bytes);
        }
        let track = all[first].track()?;
        let shift_us = ((all[first].offset - track.edit_offset as f64 / track.timescale.max(1) as f64) * 1e6) as i64;
        Some((bytes, shift_us, end))
    }
}

/// Type and length of the box at the start of `b`, once its header is complete.
fn box_at(b: &[u8]) -> Option<([u8; 4], usize)> {
    if b.len() < 8 {
        return None;
    }
    let size = u32::from_be_bytes(b[0..4].try_into().unwrap()) as usize;
    let kind: [u8; 4] = b[4..8].try_into().unwrap();
    let len = match size {
        1 if b.len() >= 16 => u64::from_be_bytes(b[8..16].try_into().unwrap()) as usize,
        1 => return None,
        0 => usize::MAX, // to the end: only valid for a last mdat; never complete while streaming
        n => n,
    };
    (len >= if size == 1 { 16 } else { 8 }).then_some((kind, len))
}

/// Child boxes of a container's body.
fn children(body: &[u8]) -> Vec<([u8; 4], &[u8])> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some((kind, len)) = box_at(&body[at..]) {
        if len > body.len() - at {
            break;
        }
        let header = if u32::from_be_bytes(body[at..at + 4].try_into().unwrap()) == 1 { 16 } else { 8 };
        out.push((kind, &body[at + header..at + len]));
        at += len;
    }
    out
}

fn find<'a>(body: &'a [u8], kind: &[u8; 4]) -> Option<&'a [u8]> {
    children(body).into_iter().find(|(k, _)| k == kind).map(|(_, b)| b)
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_be_bytes(b.get(at..at + 8)?.try_into().ok()?))
}

pub fn parse_init(data: &[u8]) -> Result<Init, String> {
    let top = children(data);
    let moov = top.iter().find(|(k, _)| k == b"moov").map(|(_, b)| *b).ok_or("no moov box")?;
    let mut tracks = Vec::new();
    for (kind, trak) in children(moov) {
        if &kind != b"trak" {
            continue;
        }
        let bad = || format!("broken trak in init segment");
        let tkhd = find(trak, b"tkhd").ok_or_else(bad)?;
        let v1 = tkhd.first() == Some(&1);
        let id = u32_at(tkhd, if v1 { 20 } else { 12 }).ok_or_else(bad)?;
        // 16.16 fixed point at the end of the box.
        let width = u32_at(tkhd, if v1 { 88 } else { 76 }).unwrap_or(0) >> 16;
        let height = u32_at(tkhd, if v1 { 92 } else { 80 }).unwrap_or(0) >> 16;
        let mdia = find(trak, b"mdia").ok_or_else(bad)?;
        let mdhd = find(mdia, b"mdhd").ok_or_else(bad)?;
        let timescale = u32_at(mdhd, if mdhd.first() == Some(&1) { 20 } else { 12 }).ok_or_else(bad)?;
        let handler = find(mdia, b"hdlr").and_then(|h| h.get(8..12)).unwrap_or_default();
        // shortcut: only the first edit counts; an empty edit (media_time -1, a start delay) is ignored. Handle multi-edit lists if a site needs them.
        let edit_offset = find(trak, b"edts").and_then(|e| find(e, b"elst")).and_then(|elst| {
            let v1 = elst.first() == Some(&1);
            let entries = u32_at(elst, 4)?;
            (0..(entries as usize).min(elst.len() / 12)).find_map(|i| {
                let t = if v1 { u64_at(elst, 8 + i * 20 + 8)? as i64 } else { u32_at(elst, 8 + i * 12 + 4)? as i32 as i64 };
                (t >= 0).then_some(t)
            })
        }).unwrap_or(0);
        tracks.push(Track { id, timescale, video: handler == b"vide", edit_offset, default_sample_duration: 0, default_sample_flags: 0, width, height });
    }
    if let Some(mvex) = find(moov, b"mvex") {
        for (kind, trex) in children(mvex) {
            if &kind == b"trex" {
                if let (Some(id), Some(d)) = (u32_at(trex, 4), u32_at(trex, 12)) {
                    if let Some(t) = tracks.iter_mut().find(|t| t.id == id) {
                        t.default_sample_duration = d;
                        t.default_sample_flags = u32_at(trex, 20).unwrap_or(0);
                    }
                }
            }
        }
    }
    if tracks.is_empty() {
        return Err("init segment has no tracks".into());
    }
    Ok(Init { tracks, bytes: without_edits(data, &[b"moov", b"trak"]) })
}

/// Rebuilds boxes without the edit lists found down `path`, fixing the sizes of the containers on
/// the way. Only that deep: a page could nest boxes until the stack overflows.
fn without_edits(data: &[u8], path: &[&[u8; 4]]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut at = 0;
    while let Some((k, len)) = box_at(&data[at..]) {
        if len > data.len() - at {
            break;
        }
        let b = &data[at..at + len];
        if &k != b"edts" {
            if path.first() == Some(&&k) && u32_at(b, 0) != Some(1) {
                let body = without_edits(&b[8..], &path[1..]);
                out.extend_from_slice(&((body.len() + 8) as u32).to_be_bytes());
                out.extend_from_slice(&k);
                out.extend_from_slice(&body);
            } else {
                out.extend_from_slice(b);
            }
        }
        at += len;
    }
    out
}

/// Track, decode start, total duration, presentation range of a `moof`, and whether its
/// first sample is a sync sample.
fn fragment_times(moof: &[u8], tracks: &[Track]) -> Result<(u32, u64, u64, Range<i64>, bool), String> {
    let bad = || "broken moof".to_string();
    let traf = find(&moof[8..], b"traf").ok_or_else(bad)?;
    let tfhd = find(traf, b"tfhd").ok_or_else(bad)?;
    let flags = u32_at(tfhd, 0).ok_or_else(bad)? & 0xff_ffff;
    let track_id = u32_at(tfhd, 4).ok_or_else(bad)?;
    // shortcut: an absolute base_data_offset (tfhd flag 0x01) breaks once fragments are joined; seen in no site so far.
    let mut at = 8 + if flags & 0x01 != 0 { 8 } else { 0 } + if flags & 0x02 != 0 { 4 } else { 0 };
    let default_duration = if flags & 0x08 != 0 {
        let d = u32_at(tfhd, at).ok_or_else(bad)?;
        at += 4;
        Some(d)
    } else {
        None
    }
    .or_else(|| tracks.iter().find(|t| t.id == track_id).map(|t| t.default_sample_duration))
    .unwrap_or(0);
    if flags & 0x10 != 0 {
        at += 4; // default sample size
    }
    let default_flags = if flags & 0x20 != 0 { u32_at(tfhd, at) } else { None }
        .or_else(|| tracks.iter().find(|t| t.id == track_id).map(|t| t.default_sample_flags))
        .unwrap_or(0);
    let mut first_flags = None;
    let decode_start = find(traf, b"tfdt").and_then(|t| if t.first() == Some(&1) { u64_at(t, 4) } else { u32_at(t, 4).map(u64::from) }).unwrap_or(0);
    let mut duration = 0u64;
    let (mut first, mut last) = (i64::MAX, i64::MIN);
    for (kind, trun) in children(traf) {
        if &kind != b"trun" {
            continue;
        }
        let flags = u32_at(trun, 0).ok_or_else(bad)? & 0xff_ffff;
        let count = u32_at(trun, 4).ok_or_else(bad)? as usize;
        let mut at = 8 + if flags & 0x01 != 0 { 4 } else { 0 };
        if flags & 0x04 != 0 {
            first_flags.get_or_insert(u32_at(trun, at).ok_or_else(bad)?);
            at += 4;
        }
        // Where the sample flags sit inside each sample's fields.
        let flags_at = [0x100, 0x200].iter().filter(|f| flags & **f != 0).count() * 4;
        let per_sample = [0x100, 0x200, 0x400, 0x800].iter().filter(|f| flags & **f != 0).count() * 4;
        // A count the box has no room for (or an absurd one, when samples take none) would loop for ages.
        if count > 1 << 20 || count * per_sample > trun.len() {
            return Err(bad());
        }
        // Where the composition offset sits inside each sample's fields.
        let cto_at = [0x100, 0x200, 0x400].iter().filter(|f| flags & **f != 0).count() * 4;
        for _ in 0..count {
            let d = if flags & 0x100 != 0 { u32_at(trun, at).ok_or_else(bad)? } else { default_duration } as u64;
            // Version 1 offsets are signed; version 0 ones are unsigned but never that large in practice.
            let cto = if flags & 0x800 != 0 { u32_at(trun, at + cto_at).ok_or_else(bad)? as i32 as i64 } else { 0 };
            if flags & 0x400 != 0 && first_flags.is_none() {
                first_flags = Some(u32_at(trun, at + flags_at).ok_or_else(bad)?);
            }
            let t = (decode_start + duration) as i64 + cto;
            first = first.min(t);
            last = last.max(t + d as i64);
            duration += d;
            at += per_sample;
        }
    }
    if first > last {
        (first, last) = (decode_start as i64, decode_start as i64);
    }
    // sample_is_non_sync_sample
    let key = first_flags.unwrap_or(default_flags) & 0x1_0000 == 0;
    Ok((track_id, decode_start, duration, first..last, key))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(format!("{}/../tests/fixtures/dash/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    #[test]
    fn splits_any_slicing_and_tracks_buffered_ranges() {
        let all = [fixture("init-0.m4s"), fixture("seg-0-1.m4s"), fixture("seg-0-2.m4s")].concat();
        let mut sb = TrackBuffer::default();
        for chunk in all.chunks(333) {
            sb.append(chunk).unwrap(); // boxes split across appends
        }
        let init = sb.init.as_ref().unwrap();
        assert_eq!(init.tracks.len(), 1);
        let t = &init.tracks[0];
        assert!(t.video && t.edit_offset > 0, "B-frames give an edit list: {t:?}");
        assert_eq!((t.width, t.height), (160, 120));
        assert!(!init.bytes.windows(4).any(|w| w == b"edts"), "edit list removed");
        let b = sb.buffered();
        assert_eq!(b.len(), 1, "{b:?}");
        assert!(b[0].0.abs() < 0.01 && (b[0].1 - 2.0).abs() < 0.05, "{b:?}");

        sb.remove(0.0, 1.0);
        let b = sb.buffered();
        assert!((b[0].0 - 1.0).abs() < 0.01, "first second removed: {b:?}");
        assert!(sb.media_from(0.5, 10.0).is_none(), "nothing buffered at 0.5 s");
    }

    /// Pages choose these bytes: odd boxes give an error or wait for more data, never a panic.
    #[test]
    fn broken_boxes_do_not_panic() {
        let boxed = |kind: &[u8; 4], body: &[u8]| [&((body.len() + 8) as u32).to_be_bytes()[..], kind, body].concat();
        let trak = boxed(b"moov", &boxed(b"trak", &boxed(b"tkhd", b"")));
        assert!(TrackBuffer::default().append(&trak).is_err(), "an empty tkhd");
        // Size 0 means "to the end of the file", here and as a 64-bit size next to usize::MAX.
        for size in [&b"\0\0\0\0mdat"[..], &b"\0\0\0\x01mdat\xff\xff\xff\xff\xff\xff\xff\xff"[..]] {
            let mut sb = TrackBuffer::default();
            sb.append(&[&boxed(b"styp", b"")[..], size].concat()).unwrap();
            assert!(sb.buffered().is_empty());
        }
        let mut nested = boxed(b"trak", b"");
        for _ in 0..2000 {
            nested = boxed(b"trak", &nested);
        }
        assert_eq!(without_edits(&boxed(b"moov", &nested), &[b"moov", b"trak"]).len(), nested.len() + 8);
    }

    #[test]
    fn abort_and_errors_leave_the_parser_ready_for_the_next_append() {
        let (init, seg) = (fixture("init-0.m4s"), fixture("seg-0-1.m4s"));
        for broken in [&seg[..seg.len() / 2], &b"\0\0\0\x08mdat"[..]] {
            let mut sb = TrackBuffer::default();
            sb.append(&init).unwrap();
            if sb.append(broken).is_ok() {
                sb.reset_parser();
            }
            sb.append(&[&init[..], &seg].concat()).unwrap();
            assert_eq!(sb.buffered().len(), 1);
        }
    }

    /// A quality switch: what is buffered already still decodes with its own init segment.
    #[test]
    fn fragments_keep_the_init_segment_they_came_with() {
        let (first, second) = (fixture("init-0.m4s"), fixture("init-1.m4s"));
        let mut sb = TrackBuffer::default();
        sb.append(&[first.clone(), fixture("seg-0-1.m4s"), first].concat()).unwrap();
        let (old, before) = (sb.init.clone().unwrap(), sb.buffered());
        sb.append(&second).unwrap();
        assert_eq!(sb.buffered(), before);
        sb.timestamp_offset = before[0].1;
        sb.append(&fixture("seg-1-1.m4s")).unwrap();
        let (bytes, _, end) = sb.media_from(0.0, 30.0).unwrap();
        assert!(bytes.starts_with(&old.bytes) && (end - before[0].1).abs() < 0.001, "the run ends at the switch: {end}");
        let (bytes, _, _) = sb.media_from(end + 0.01, 30.0).unwrap();
        assert!(bytes.starts_with(&sb.init.as_ref().unwrap().bytes));
    }

    /// An endless stream that is never `remove()`d stays bounded: played data goes first.
    #[test]
    fn eviction_drops_played_fragments_over_the_limit() {
        let mut sb = TrackBuffer::default();
        sb.append(&fixture("init-0.m4s")).unwrap();
        for copy in 0..50 {
            sb.timestamp_offset = copy as f64 * 2.0;
            sb.append(&[fixture("seg-0-1.m4s"), fixture("seg-0-2.m4s")].concat()).unwrap();
        }
        let all = sb.bytes();
        sb.evict(all / 5, 90.0);
        assert!(sb.bytes() <= all / 5 && sb.bytes() > all / 5 - all / 50, "down to the limit: {} of {all}", sb.bytes());
        let b = sb.buffered();
        assert!((b[0].0 - 80.0).abs() < 1.01 && (b[0].1 - 100.0).abs() < 0.05, "about the newest 20 s are kept: {b:?}");
        sb.evict(0, 85.5);
        assert!((sb.buffered()[0].0 - 85.0).abs() < 0.01, "what plays after the given time stays: {:?}", sb.buffered());
    }

    #[test]
    fn overlapping_append_replaces_and_timestamp_offset_shifts() {
        let mut sb = TrackBuffer::default();
        sb.append(&fixture("init-1.m4s")).unwrap();
        for n in 1..=3 {
            sb.append(&fixture(&format!("seg-1-{n}.m4s"))).unwrap();
        }
        let before = sb.buffered();
        sb.append(&fixture("seg-1-2.m4s")).unwrap(); // the same segment again
        assert_eq!(sb.buffered(), before);
        assert_eq!(sb.fragments.len(), 3);
        assert!(!sb.init.as_ref().unwrap().tracks[0].video);

        // The next copy of a stream shifted to just before the end: only the overlap is replaced.
        let mut sb = TrackBuffer::default();
        sb.append(&[fixture("init-1.m4s"), fixture("seg-1-1.m4s"), fixture("seg-1-2.m4s")].concat()).unwrap();
        let end = sb.buffered()[0].1;
        sb.timestamp_offset = end + 0.003;
        sb.append(&[fixture("seg-1-1.m4s"), fixture("seg-1-2.m4s")].concat()).unwrap();
        let b = sb.buffered();
        assert_eq!(b.len(), 1, "no gap before the next copy: {b:?}");
        assert!(b[0].1 > 2.0 * end - 0.1, "{b:?}");
        let mut ends = vec![];
        let mut t = 0.5;
        for _ in 0..20 {
            let Some((_, _, e)) = sb.media_from(t, 30.0) else { break };
            ends.push(e);
            t = e;
        }
        assert!(ends.iter().any(|e| (e - end).abs() < 0.001), "a run ends where the overlap starts: {ends:?} vs {end}");
        assert!(*ends.last().unwrap() > 2.0 * end - 0.1, "runs continue into the next copy: {ends:?}");

        // Parts that overlap under one offset: each run still ends further on.
        let mut sb = TrackBuffer::default();
        sb.append(&[fixture("init-1.m4s"), fixture("seg-1-1.m4s"), fixture("seg-1-2.m4s")].concat()).unwrap();
        let scale = sb.init.as_ref().unwrap().tracks[0].timescale as i64;
        sb.fragments[1].fragment.presentation.start -= scale / 50;
        let (_, _, a) = sb.media_from(0.0, 30.0).unwrap();
        let (_, _, b) = sb.media_from(a, 30.0).unwrap();
        assert!(b > a + 0.5, "{a} then {b}");

        let mut shifted = TrackBuffer::default();
        shifted.timestamp_offset = 10.0;
        shifted.append(&[fixture("init-0.m4s"), fixture("seg-0-1.m4s")].concat()).unwrap();
        assert!((shifted.buffered()[0].0 - 10.0).abs() < 0.01, "{:?}", shifted.buffered());
    }
}
