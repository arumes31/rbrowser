//! `cargo run --manifest-path media/Cargo.toml --example probe -- <file> [mime]`: decodes a file and
//! prints what came out.
fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("file");
    let mime = args.next().unwrap_or_else(|| "video/mp4".into());
    let bytes = std::fs::read(&path).unwrap();
    let mut d = rbrowser_media::Decoder::open(&bytes, &mime).expect("open");
    println!("info {:?}", d.info);
    let (mut n, mut first, mut last) = (0, None, 0);
    while let Some(f) = d.next_video().unwrap() {
        n += 1;
        first.get_or_insert(f.pts_us);
        last = f.pts_us;
    }
    println!("video frames {n}, pts {first:?}..{last} us");
    let (mut samples, mut peak) = (0usize, 0f32);
    while let Some(a) = d.next_audio().unwrap() {
        samples += a.samples.len() / a.channels.max(1) as usize;
        peak = a.samples.iter().fold(peak, |p, s| p.max(s.abs()));
    }
    println!("audio sample frames {samples}, peak {peak}");
}
