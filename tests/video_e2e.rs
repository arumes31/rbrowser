//! `<video>` playback against the real engine: a progressive MP4 and a MediaSource stream
//! (the way YouTube feeds its player) both play, end and seek, and the pictures reach the
//! screencast (red first second, blue second second).
//! (Its own test binary: one embedded engine per process.)

use rbrowser::cdp::{self, Incoming};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

const EVENTS: &str = "const v = document.getElementById('v'); window.log = [];
for (const e of ['loadstart','durationchange','loadedmetadata','loadeddata','canplay','canplaythrough','play','playing','pause','ended','seeking','seeked','error','waiting'])
  v.addEventListener(e, () => log.push(e));";

fn page(body: &str) -> String {
    format!("<!doctype html><title>video</title><body style='margin:0;background:#000'>\
<video id=v {body} style='width:320px;height:240px;display:block'></video><script>{EVENTS}</script>")
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn serve() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
            let mse = "const ms = new MediaSource(); v.src = URL.createObjectURL(ms);
ms.addEventListener('sourceopen', async () => {
  const get = (u) => fetch(u).then((r) => r.arrayBuffer());
  const append = (sb, data) => new Promise((done) => { sb.addEventListener('updateend', done, { once: true }); sb.appendBuffer(data); });
  const video = ms.addSourceBuffer('video/mp4; codecs=\"avc1.4D400D\"');
  const audio = ms.addSourceBuffer('audio/mp4; codecs=\"mp4a.40.2\"');
  // Players abort on seeks: neither the running append nor half a segment may stay.
  video.appendBuffer(await get('/dash/init-1.m4s')); video.abort();
  await append(video, await get('/dash/init-0.m4s'));
  await append(video, (await get('/dash/seg-0-1.m4s')).slice(0, 2000)); video.abort();
  for (const u of ['init-0', 'seg-0-1', 'seg-0-2']) await append(video, await get('/dash/' + u + '.m4s'));
  for (const u of ['init-1', 'seg-1-1', 'seg-1-2', 'seg-1-3']) await append(audio, await get('/dash/' + u + '.m4s'));
  window.ranges = [video.buffered.length, video.buffered.end(0), audio.buffered.end(0)];
  ms.endOfStream();
  v.play();
});";
            let (kind, body): (&str, Vec<u8>) = match path.as_str() {
                "/file" => ("text/html", page("src=/v.mp4 autoplay muted").into_bytes()),
                "/mse" => ("text/html", (page("muted") + "<script>" + mse + "</script>").into_bytes()),
                // Video buffered to 1 s, sound to 2 s, more to come: playback waits at 1 s.
                "/short" => ("text/html", (page("muted") + "<script>" + &mse.replace("'seg-0-1', 'seg-0-2'", "'seg-0-1'").replace("ms.endOfStream();", "") + "</script>").into_bytes()),
                // YouTube's player structure: the video sits in a zero-height stacking context.
                "/nested" => ("text/html", format!("<!doctype html><title>video</title><body style='margin:0'>\
<div style='position:relative;z-index:0;background:#000;width:320px;height:240px;overflow:hidden'>\
<div style='position:relative;z-index:10'><video id=v src=/v.mp4 autoplay muted style='position:absolute;left:0;top:0;width:320px;height:240px'></video></div>\
<div style='position:absolute;z-index:20;left:0;top:0;right:0;bottom:0;pointer-events:none'>\
<div style='position:absolute;left:10px;top:10px;width:20px;height:20px;background:#fff'></div></div></div><script>{EVENTS}</script>").into_bytes()),
                "/loop" => ("text/html", page("src=/v.mp4 autoplay loop").into_bytes()),
                "/v.mp4" => ("video/mp4", fixture("red-blue-2s.mp4")),
                p if p.starts_with("/dash/") => ("video/mp4", fixture(&p[1..])),
                _ => ("text/plain", b"not found".to_vec()),
            };
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = stream.write_all(&body);
        }
    });
    format!("http://127.0.0.1:{port}")
}

struct Tab<'a> {
    cdp: &'a cdp::Cdp,
    rx: &'a Receiver<Incoming>,
    session: String,
    /// The centre pixel of each screencast frame, in order.
    centers: Vec<[u8; 3]>,
    last: Option<cdp::Frame>,
}

impl Tab<'_> {
    fn pump(&mut self, until: impl Fn(&Value) -> bool, id: Option<u64>) -> Value {
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            match self.rx.recv_timeout(Duration::from_millis(100)) {
                Ok(Incoming::Closed(why)) => panic!("engine closed: {why}"),
                Ok(Incoming::Frame(f)) => {
                    let i = ((f.height / 2) * f.width + f.width / 2) as usize * 4;
                    if let Some(p) = f.rgba.get(i..i + 3) {
                        self.centers.push([p[0], p[1], p[2]]);
                    }
                    self.cdp.send("Page.screencastFrameAck", json!({ "sessionId": f.ack }), Some(&f.session));
                    self.last = Some(f);
                }
                Ok(Incoming::Msg(v)) if id.is_some_and(|id| v["id"].as_u64() == Some(id)) || until(&v) => return v,
                _ => {}
            }
        }
        panic!("timed out");
    }
    fn eval(&mut self, expr: &str) -> Value {
        let id = self.cdp.send("Runtime.evaluate", json!({ "expression": expr, "returnByValue": true }), Some(&self.session));
        self.pump(|_| false, Some(id))["result"]["result"]["value"].clone()
    }
    /// Polls `expr` until it is true, collecting frames meanwhile.
    fn wait(&mut self, what: &str, expr: &str) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while self.eval(expr) != json!(true) {
            let state = self.eval("JSON.stringify({log, t: v.currentTime, rs: v.readyState, ns: v.networkState, err: v.error && v.error.message})");
            assert!(Instant::now() < deadline, "timed out waiting for {what}: {state}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    fn open(&mut self, url: &str) {
        self.centers.clear();
        self.cdp.send("Page.navigate", json!({ "url": url }), Some(&self.session));
        self.wait("page", "typeof log === 'object'");
    }
    /// Red frames came before blue frames.
    fn saw_red_then_blue(&self) -> bool {
        let red = |p: &[u8; 3]| p[0] > 180 && p[1] < 80 && p[2] < 80;
        let blue = |p: &[u8; 3]| p[2] > 180 && p[0] < 80 && p[1] < 80;
        self.centers.iter().position(red).is_some_and(|r| self.centers[r..].iter().any(blue))
    }
}

#[test]
fn video_plays_from_a_file_and_from_mediasource() {
    let base = serve();
    let engine = rbrowser::engine::start(None).expect("engine starts");
    let (cdp, rx) = cdp::connect(engine.port, &engine.token, Default::default(), || {}).expect("CDP connects");
    let id = cdp.send("Target.createTarget", json!({ "url": "about:blank" }), None);
    let mut tab = Tab { cdp: &cdp, rx: &rx, session: String::new(), centers: Vec::new(), last: None };
    let target = tab.pump(|_| false, Some(id))["result"]["targetId"].as_str().unwrap().to_string();
    let id = cdp.send("Target.attachToTarget", json!({ "targetId": target, "flatten": true }), None);
    tab.session = tab.pump(|_| false, Some(id))["result"]["sessionId"].as_str().unwrap().to_string();
    let s = Some(tab.session.clone());
    cdp.send("Page.enable", json!({}), s.as_deref());
    cdp.send("Emulation.setDeviceMetricsOverride", json!({ "width": 320, "height": 240, "deviceScaleFactor": 1, "mobile": false }), s.as_deref());
    cdp.send("Page.startScreencast", json!({ "format": "jpeg", "quality": 90 }), s.as_deref());

    assert_eq!(tab.eval("document.createElement('video').canPlayType('video/mp4; codecs=\"avc1.42E01E, mp4a.40.2\"')"), json!("probably"));
    assert_eq!(tab.eval("MediaSource.isTypeSupported('video/webm; codecs=\"vp9\"')"), json!(false));
    // The first src on a created element loads (players set it once on a fresh element).
    assert_eq!(tab.eval("(() => { const a = document.createElement('video'); a.src = URL.createObjectURL(new MediaSource()); const b = document.createElement('audio'); b.setAttribute('src', '/v.mp4'); return [a.networkState, b.networkState].join(); })()"), json!("2,2"));

    // A progressive file with autoplay: plays to the end by itself.
    tab.open(&format!("{base}/file"));
    tab.wait("the file to end", "v.ended");
    let facts = tab.eval("JSON.stringify([v.videoWidth, v.videoHeight, Math.round(v.duration * 10), Math.round(v.currentTime * 10), v.paused])");
    assert_eq!(facts, json!("[160,120,20,20,true]"), "size, duration and end position");
    let log = tab.eval("log.filter((e, i) => log.indexOf(e) === i).join()");
    assert_eq!(log, json!("loadstart,durationchange,loadedmetadata,loadeddata,canplay,canplaythrough,play,playing,pause,ended"));
    assert!(tab.saw_red_then_blue(), "the screencast shows the picture change: {:?}", tab.centers);
    // Seeking back while paused shows the red picture again.
    tab.centers.clear();
    tab.eval("v.currentTime = 0.5");
    tab.wait("seeked", "log.includes('seeked') && !v.seeking");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !tab.centers.last().is_some_and(|p| p[0] > 180 && p[2] < 80) {
        assert!(Instant::now() < deadline, "red after seeking back: {:?}", tab.centers.last());
        tab.eval("1");
    }

    // Inside a zero-height positioned container, as on YouTube.
    tab.open(&format!("{base}/nested"));
    tab.wait("the nested video to end", "v.ended");
    assert!(tab.saw_red_then_blue(), "a video in a zero-height stacking context is painted: {:?}", tab.centers);

    // MediaSource: appended fragments play, endOfStream ends playback.
    tab.open(&format!("{base}/mse"));
    tab.wait("the stream to end", "v.ended");
    let ranges = tab.eval("JSON.stringify(window.ranges.map((x) => Math.round(x * 10)))");
    assert_eq!(ranges, json!("[10,20,20]"), "one buffered range per track, 2 s long");
    assert!(tab.eval("log.includes('playing') && log.includes('ended') && !log.includes('error')") == json!(true), "{}", tab.eval("log.join()"));
    assert!(tab.saw_red_then_blue(), "MediaSource pictures reach the screencast: {:?}", tab.centers);

    // Playback waits where the video data ends, even with sound buffered further.
    tab.open(&format!("{base}/short"));
    tab.wait("waiting at the end of the video data", "log.includes('waiting')");
    std::thread::sleep(Duration::from_millis(1000));
    let t = tab.eval("v.currentTime").as_f64().unwrap();
    assert!((0.8..1.3).contains(&t), "the clock stops at the video data's end: {t}");

    // Composited (the window's mode): the frame leaves the video's place transparent and
    // names the player; the window draws its pictures there. What the page paints above the
    // video stays in the frame, and new pictures need no raster.
    cdp.send("Page.stopScreencast", json!({}), s.as_deref());
    cdp.send("Page.startScreencast", json!({ "format": "jpeg", "rbrowserComposite": true }), s.as_deref());
    tab.open(&format!("{base}/nested"));
    tab.wait("playing", "log.includes('playing')");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !tab.last.as_ref().is_some_and(|f| !f.layers.is_empty()) {
        assert!(Instant::now() < deadline, "a composited frame with the video layer: {:?}", tab.last.as_ref().map(|f| f.layers.clone()));
        tab.eval("1");
    }
    let frame = tab.last.take().unwrap();
    assert!(frame.premultiplied);
    assert_eq!(frame.layers.len(), 1, "{:?}", frame.layers);
    let layer = frame.layers[0];
    assert_eq!(layer.rect.map(f32::round), [0.0, 0.0, 320.0, 240.0], "the picture fills the element (160x120 contained in 320x240)");
    let alpha = |x: usize, y: usize| frame.rgba[(y * frame.width + x) * 4 + 3];
    assert_eq!(alpha(160, 120), 0, "the video's place is open");
    assert_eq!((alpha(20, 20), frame.rgba[(20 * frame.width + 20) * 4]), (255, 255), "the box above the video stays in the frame");
    let frames_before = tab.centers.len();
    let (mut red, mut blue) = (false, false);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !blue {
        assert!(Instant::now() < deadline, "the player's pictures for the window: red then blue");
        if let Some(p) = rbrowser::media_backend::layer_picture(layer.key) {
            let i = ((p.height / 2 * p.width + p.width / 2) * 4) as usize;
            red |= p.rgba[i] > 180 && p.rgba[i + 2] < 80;
            blue |= red && p.rgba[i + 2] > 180 && p.rgba[i] < 80;
        }
        tab.eval("1");
        std::thread::sleep(Duration::from_millis(20));
    }
    let rastered = tab.centers.len() - frames_before;
    assert!(rastered <= 4, "new pictures do not raster the page: {rastered} frames");
    cdp.send("Page.stopScreencast", json!({}), s.as_deref());
    cdp.send("Page.startScreencast", json!({ "format": "jpeg", "quality": 90 }), s.as_deref());

    // Sound stops when the page goes away (navigation; closing and unloading drop the page too).
    if let Some(mixer) = rbrowser_media::audio::output() {
        tab.open(&format!("{base}/loop"));
        tab.wait("looping playback", "log.includes('playing')");
        assert_eq!(mixer.playing(), 1, "the looping video's sound plays");
        // At 2x the sound runs twice as fast, and with it the clock (the video is 2 s long and loops).
        tab.eval("v.playbackRate = 2");
        std::thread::sleep(Duration::from_millis(300));
        let t0 = tab.eval("v.currentTime").as_f64().unwrap();
        std::thread::sleep(Duration::from_millis(500));
        let t1 = tab.eval("v.currentTime").as_f64().unwrap();
        let media = (t1 - t0 + 2.0) % 2.0;
        assert!((0.75..1.25).contains(&media), "0.5 s at 2x is 1 s of media: {t0} -> {t1}");
        tab.cdp.send("Page.navigate", json!({ "url": "about:blank" }), Some(&tab.session));
        let deadline = Instant::now() + Duration::from_secs(10);
        while mixer.playing() > 0 {
            assert!(Instant::now() < deadline, "sound must stop when the page is left");
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}
