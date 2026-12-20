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
