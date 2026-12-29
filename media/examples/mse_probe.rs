//! `cargo run --manifest-path media/Cargo.toml --example mse_probe -- <mime> <time> <init> <segment>...`:
//! appends the files like a MediaSource player and decodes from `time`.
fn main() {
    let mut args = std::env::args().skip(1);
    let mime = args.next().expect("mime");
    let time: f64 = args.next().expect("time").parse().unwrap();
    let mut sb = rbrowser_media::mse::TrackBuffer::default();
    for f in args {
        sb.append(&std::fs::read(&f).unwrap()).unwrap();
    }
    println!("buffered {:?}", sb.buffered());
    let (bytes, shift, _) = sb.media_from(time, 30.0).expect("buffered at time");
    let mut d = rbrowser_media::Decoder::open(&bytes, &mime).expect("open");
    let (mut n, mut first, mut last) = (0, None, 0);
    while let Some(f) = d.next_video().unwrap() {
        n += 1;
        first.get_or_insert(f.pts_us + shift);
        last = f.pts_us + shift;
    }
    let mut audio = 0;
    while let Some(a) = d.next_audio().unwrap() {
        audio += a.samples.len() / a.channels.max(1) as usize;
    }
    println!("video frames {n}, presentation {first:?}..{last} us; audio sample frames {audio}");
}
