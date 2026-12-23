#![cfg(windows)]
//! Decodes the red-then-blue fixture made with ffmpeg (see README).

use rbrowser_media::Decoder;

#[test]
fn decodes_pictures_and_sound_with_timestamps() {
    let bytes = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/fixtures/red-blue-2s.mp4")).unwrap();
    let mut d = Decoder::open(&bytes, "video/mp4").expect("opens");
    assert_eq!((d.info.width, d.info.height, d.info.has_video, d.info.has_audio), (160, 120, true, true));
    assert!((1_900_000..2_200_000).contains(&d.info.duration_us), "{:?}", d.info);

    let mut frames = Vec::new();
    while let Some(f) = d.next_video().unwrap() {
        frames.push((f.pts_us, f.bgra[(60 * 160 + 80) * 4..(60 * 160 + 80) * 4 + 4].to_vec()));
    }
    assert!((45..=55).contains(&frames.len()), "{} frames", frames.len());
    let at = |us: i64| frames.iter().find(|(t, _)| *t >= us).unwrap().1.clone();
    let (red, blue) = (at(500_000), at(1_500_000));
    assert!(red[2] > 200 && red[0] < 60, "red at 0.5 s, got BGRA {red:?}");
    assert!(blue[0] > 200 && blue[2] < 60, "blue at 1.5 s, got BGRA {blue:?}");
    assert!(frames.windows(2).all(|w| w[1].0 > w[0].0), "timestamps rise");

    let mut audio = 0usize;
    let mut peak = 0f32;
    while let Some(a) = d.next_audio().unwrap() {
        assert_eq!(a.sample_rate, 44100);
        audio += a.samples.len() / a.channels as usize;
        peak = a.samples.iter().fold(peak, |p, s| p.max(s.abs()));
    }
    assert!((80_000..95_000).contains(&audio), "{audio} sample frames");
    assert!(peak > 0.1, "the 440 Hz tone is audible: peak {peak}");

    d.seek(1_200_000).unwrap();
    let f = d.next_video().unwrap().unwrap();
    assert!(f.pts_us <= 1_200_000 + 40_000, "seek lands at or before the target key frame: {}", f.pts_us);
}

#[test]
fn decodes_mediasource_fragments_at_their_presentation_time() {
    let read = |n: &str| std::fs::read(format!("{}/../tests/fixtures/dash/{n}", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let mut sb = rbrowser_media::mse::TrackBuffer::default();
    for n in ["init-0.m4s", "seg-0-1.m4s", "seg-0-2.m4s"] {
        sb.append(&read(n)).unwrap();
    }
    // From 1.5 s: the decoder starts at the fragment holding it, which begins at 1.0 s.
    let (bytes, shift_us, _) = sb.media_from(1.5, 10.0).unwrap();
    let mut d = Decoder::open(&bytes, "video/mp4").expect("fragments without edit list decode");
    let f = d.next_video().unwrap().expect("a picture");
    let t = f.pts_us + shift_us;
    assert!((t - 1_000_000).abs() < 45_000, "first picture at 1.0 s, got {t} us");
    let px = &f.bgra[(60 * 160 + 80) * 4..(60 * 160 + 80) * 4 + 4];
    assert!(px[0] > 200 && px[2] < 60, "blue second, got {px:?}");

    // From 0: red first, presentation time starting at 0; the run ends where the next
    // fragment's key frame starts, and the next run decodes from there.
    let (bytes, shift_us, end) = sb.media_from(0.0, 10.0).unwrap();
    assert!((end - 1.0).abs() < 0.01, "the run ends at the next key frame: {end}");
    let mut d = Decoder::open(&bytes, "video/mp4").unwrap();
    let f = d.next_video().unwrap().unwrap();
    assert!((f.pts_us + shift_us).abs() < 45_000, "starts at 0, got {}", f.pts_us + shift_us);
    let mut n = 1;
    while d.next_video().unwrap().is_some() {
        n += 1;
    }
    assert_eq!(n, 25, "the first fragment decodes whole");
    let (bytes, _, end) = sb.media_from(1.0, 10.0).unwrap();
    let mut d = Decoder::open(&bytes, "video/mp4").unwrap();
    let mut n = 0;
    while d.next_video().unwrap().is_some() {
        n += 1;
    }
    assert_eq!((n, (end * 10.0).round()), (25, 20.0), "the second run holds the second fragment");

    let mut audio = rbrowser_media::mse::TrackBuffer::default();
    for n in ["init-1.m4s", "seg-1-1.m4s", "seg-1-2.m4s", "seg-1-3.m4s"] {
        audio.append(&read(n)).unwrap();
    }
    let (bytes, _, _) = audio.media_from(0.0, 10.0).unwrap();
    let mut d = Decoder::open(&bytes, "audio/mp4").unwrap();
    let mut samples = 0;
    while let Some(a) = d.next_audio().unwrap() {
        samples += a.samples.len() / a.channels as usize;
    }
    assert!(samples > 80_000, "{samples}");
}

/// 854 wide (YouTube 480p): size and colours per row stay right. It does not catch a wrong
/// row pitch: this decoder stores such rows unpadded here (checked by forcing the pitch).
#[test]
fn odd_widths_keep_their_rows_straight() {
    let bytes = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/fixtures/odd-854x480.mp4")).unwrap();
    let mut d = rbrowser_media::Decoder::open(&bytes, "video/mp4").unwrap();
    let f = d.next_video().unwrap().unwrap();
    assert_eq!((f.width, f.height), (854, 480));
    for y in 0..480 {
        let px = |x: usize| &f.bgra[(y * 854 + x) * 4..(y * 854 + x) * 4 + 3];
        let (left, right) = (px(20), px(830));
        assert!(left[2] > 200 && left[0] < 60, "row {y} starts red (BGRA): {left:?}");
        assert!(right[0] > 200 && right[2] < 60, "row {y} ends blue (BGRA): {right:?}");
    }
}

/// Low-latency streams cut each segment into parts; only the first part of a segment starts
/// with a key frame. Playback from inside a later part must decode from that key frame.
#[test]
fn mediasource_runs_start_at_the_part_with_the_key_frame() {
    let bytes = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/fixtures/parts-4s.mp4")).unwrap();
    let mut sb = rbrowser_media::mse::TrackBuffer::default();
    sb.append(&bytes).unwrap();
    for time in [0.7, 2.6, 3.4] {
        let (media, shift, _) = sb.media_from(time, 30.0).unwrap();
        let mut d = rbrowser_media::Decoder::open(&media, "video/mp4").unwrap();
        let first = d.next_video().unwrap().expect("a picture").pts_us + shift;
        let key = if time < 2.0 { 0 } else { 2_000_000 };
        assert!((first - key).abs() < 50_000, "from {time} s the run starts at the key frame: {first} us");
    }
    // A run ends where the next key frame starts, so the following run begins with it.
    let (_, _, end) = sb.media_from(0.7, 30.0).unwrap();
    assert!((end - 2.0).abs() < 0.05, "the first run ends at the second key frame: {end}");
    let (_, _, end) = sb.media_from(2.6, 30.0).unwrap();
    assert!((end - 4.0).abs() < 0.05, "the last group of pictures runs to the end: {end}");
}

/// Decode speed of a real-size clip: `DECODE_BENCH=<mp4> cargo test --release --test decode decode_speed -- --ignored --nocapture`.
#[test]
#[ignore]
fn decode_speed() {
    let mut bytes = std::fs::read(std::env::var("DECODE_BENCH").unwrap()).unwrap();
    // DECODE_RUN_S: decode a MediaSource run of that many seconds instead of the whole file.
    if let Ok(run) = std::env::var("DECODE_RUN_S") {
        let mut sb = rbrowser_media::mse::TrackBuffer::default();
        sb.append(&bytes).unwrap();
        bytes = sb.media_from(10.0, run.parse().unwrap()).unwrap().0;
    }
    let opened = std::time::Instant::now();
    let mut d = rbrowser_media::Decoder::open(&bytes, "video/mp4").unwrap();
    let open = opened.elapsed();
    let start = std::time::Instant::now();
    let mut n = 0;
    let mut first = None;
    while let Ok(Some(f)) = d.next_video() {
        if first.is_none() {
            // Mean of the last rows: padding rows (1080p decodes as 1088) would show up here.
            let row = |y: u32| f.bgra[(y * f.width * 4) as usize..((y + 1) * f.width * 4) as usize].iter().map(|b| *b as u64).sum::<u64>() / (f.width as u64 * 4);
            eprintln!("{}x{}, row means top {} bottom-1 {} bottom {}", f.width, f.height, row(0), row(f.height - 2), row(f.height - 1));
        }
        first.get_or_insert(start.elapsed());
        n += 1;
    }
    eprintln!("open {open:?}, first picture {first:?}; {n} pictures in {:?}: {:.0}/s", start.elapsed(), n as f64 / start.elapsed().as_secs_f64());
}
