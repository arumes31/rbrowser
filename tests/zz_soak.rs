//! Soak and load runs against the real engine (all ignored; one at a time, `--test-threads=1`).
//! Each prints one JSON line per sample. Local pages come from a server in this process.
//!
//! - `soak_cycles`: open and close a tab SOAK_CYCLES times (default 500) on SOAK_PAGE
//!   (plain | heavy), or with SOAK_MODE=nav navigate one tab back and forth. Memory every
//!   SOAK_EVERY cycles; the slope after SOAK_WARMUP cycles is the leak measure.
//! - `soak_tabs`: SOAK_TABS (default 10,25,50) tabs at once, plus SOAK_SITES (a file with one
//!   URL per line). Memory per tab and `Runtime.evaluate` latency in an idle tab, also while
//!   another tab runs busy timers or an endless loop.
//! - `soak_video`: one tab plays SOAK_URL (default: an endless local MediaSource stream) for
//!   SOAK_MINUTES; samples memory, pictures per second, clock drift and buffered ranges.
//!   SOAK_REMOVE=0 makes the local page never call SourceBuffer.remove().
//! - `soak_video_close`: SOAK_ROUNDS rounds of SOAK_K playing tabs opened and closed;
//!   players, sound, threads and handles must come back.
//! - `soak_busy_neighbour`: a tab whose page computes 90% of the time must not stall another tab,
//!   and storage written in one tab is seen in the other.
//!
//! SOAK_MEDIA_DIR holds `v720.mp4` (fragmented H.264, video only) and `a.mp4` (fragmented
//! AAC) of SOAK_MEDIA_SECONDS (default 60) each; without it the 2 s fixtures are used. Made with
//! `docker run --rm -v <dir>:/out linuxserver/ffmpeg -f lavfi -i testsrc2=size=1280x720:rate=30:duration=60
//! -c:v libx264 -profile:v main -pix_fmt yuv420p -b:v 1500k -g 60 -an
//! -movflags frag_keyframe+empty_moov+default_base_moof /out/v720.mp4` and the same with
//! `-f lavfi -i sine=frequency=440:duration=60:sample_rate=48000 -c:a aac -ac 2 -frag_duration 2000000`.

use rbrowser::cdp::{self, Incoming};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// ---- process counters -------------------------------------------------------------------

#[repr(C)]
#[derive(Default)]
struct MemCounters {
    cb: u32,
    page_faults: u32,
    peak_working_set: usize,
    working_set: usize,
    quota_peak_paged: usize,
    quota_paged: usize,
    quota_peak_nonpaged: usize,
    quota_nonpaged: usize,
    pagefile: usize,
    peak_pagefile: usize,
}

#[repr(C)]
#[derive(Default)]
struct ThreadEntry {
    size: u32,
    usage: u32,
    thread_id: u32,
    owner_pid: u32,
    base_pri: i32,
    delta_pri: i32,
    flags: u32,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentProcess() -> isize;
    fn GetCurrentProcessId() -> u32;
    fn K32GetProcessMemoryInfo(process: isize, counters: *mut MemCounters, cb: u32) -> i32;
    fn GetProcessHandleCount(process: isize, count: *mut u32) -> i32;
    fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> isize;
    fn Thread32First(snap: isize, entry: *mut ThreadEntry) -> i32;
    fn Thread32Next(snap: isize, entry: *mut ThreadEntry) -> i32;
    fn CloseHandle(h: isize) -> i32;
    fn OpenThread(access: u32, inherit: i32, tid: u32) -> isize;
    fn GetThreadDescription(thread: isize, name: *mut *mut u16) -> i32;
    fn LocalFree(mem: *mut u16) -> isize;
    fn VirtualQuery(address: usize, info: *mut MemoryInfo, len: usize) -> usize;
}

#[repr(C)]
#[derive(Default)]
struct MemoryInfo {
    base: usize,
    allocation_base: usize,
    allocation_protect: u32,
    partition: u16,
    _pad: u16,
    size: usize,
    state: u32,
    protect: u32,
    kind: u32,
    _pad2: u32,
}

/// Committed private memory per reservation, largest first: "12.0MB@7ff6..(3)", for finding
/// what holds memory after tabs close. Also the total in reservations below 1 MB.
fn committed_reservations() -> String {
    let mut by_base = HashMap::<usize, (usize, u32)>::new();
    let mut address = 0usize;
    let mut info = MemoryInfo::default();
    // SAFETY: VirtualQuery only reads the address space map into `info`.
    while unsafe { VirtualQuery(address, &mut info, std::mem::size_of::<MemoryInfo>()) } != 0 {
        if info.state == 0x1000 /* MEM_COMMIT */ && info.kind == 0x20000 /* MEM_PRIVATE */ {
            let entry = by_base.entry(info.allocation_base).or_default();
            entry.0 += info.size;
            entry.1 = info.protect;
        }
        let Some(next) = info.base.checked_add(info.size) else { break };
        address = next;
    }
    let mut list: Vec<_> = by_base.into_iter().collect();
    list.sort_by(|a, b| b.1.0.cmp(&a.1.0));
    let small: usize = list.iter().filter(|(_, (s, _))| *s < 1 << 20).map(|(_, (s, _))| s).sum();
    let mb = |b: usize| b as f64 / 1048576.0;
    let top = list.iter().take(12).map(|(base, (s, p))| format!("{:.1}MB@{base:x}/p{p:x}", mb(*s))).collect::<Vec<_>>().join(" ");
    format!("reservations {} small<1MB {:.1}MB top: {top}", list.len(), mb(small))
}

/// Names of this process's threads, counted: "name x3, ...".
fn thread_names() -> String {
    let mut names = std::collections::BTreeMap::<String, u32>::new();
    // SAFETY: snapshot and thread handles are closed; the description buffer is LocalFree'd.
    unsafe {
        let pid = GetCurrentProcessId();
        let snap = CreateToolhelp32Snapshot(4, 0);
        if snap == -1 {
            return String::new();
        }
        let mut e = ThreadEntry { size: std::mem::size_of::<ThreadEntry>() as u32, ..Default::default() };
        let mut ok = Thread32First(snap, &mut e);
        while ok != 0 {
            if e.owner_pid == pid {
                let h = OpenThread(0x0800 /* THREAD_QUERY_LIMITED_INFORMATION */, 0, e.thread_id);
                let mut name = String::from("?");
                if h != 0 {
                    let mut p: *mut u16 = std::ptr::null_mut();
                    if GetThreadDescription(h, &mut p) >= 0 && !p.is_null() {
                        let len = (0..).take_while(|&i| *p.add(i) != 0).count();
                        name = String::from_utf16_lossy(std::slice::from_raw_parts(p, len));
                        LocalFree(p);
                    }
                    CloseHandle(h);
                }
                *names.entry(if name.is_empty() { "(unnamed)".into() } else { name }).or_default() += 1;
            }
            ok = Thread32Next(snap, &mut e);
        }
        CloseHandle(snap);
    }
    names.iter().map(|(n, c)| format!("{n} x{c}")).collect::<Vec<_>>().join(", ")
}

#[derive(Clone, Copy, Debug)]
struct Counters {
    ws_mb: f64,
    commit_mb: f64,
    threads: u32,
    handles: u32,
}

fn counters() -> Counters {
    let mut c = MemCounters { cb: std::mem::size_of::<MemCounters>() as u32, ..Default::default() };
    let mut handles = 0u32;
    let mut threads = 0u32;
    // SAFETY: out-parameter calls on the current process; the snapshot handle is closed.
    unsafe {
        K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb);
        GetProcessHandleCount(GetCurrentProcess(), &mut handles);
        let pid = GetCurrentProcessId();
        let snap = CreateToolhelp32Snapshot(4 /* TH32CS_SNAPTHREAD */, 0);
        if snap != -1 {
            let mut e = ThreadEntry { size: std::mem::size_of::<ThreadEntry>() as u32, ..Default::default() };
            let mut ok = Thread32First(snap, &mut e);
            while ok != 0 {
                threads += (e.owner_pid == pid) as u32;
                ok = Thread32Next(snap, &mut e);
            }
            CloseHandle(snap);
        }
    }
    let mb = |b: usize| (b as f64 / 1048576.0 * 10.0).round() / 10.0;
    Counters { ws_mb: mb(c.working_set), commit_mb: mb(c.pagefile), threads, handles }
}

fn env<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name).ok().and_then(|s| s.parse().ok()).unwrap_or(default)
}

/// Least-squares slope of y over x.
fn slope(points: &[(f64, f64)]) -> f64 {
    let n = points.len() as f64;
    if n < 2.0 {
        return 0.0;
    }
    let (mx, my) = (points.iter().map(|p| p.0).sum::<f64>() / n, points.iter().map(|p| p.1).sum::<f64>() / n);
    let num: f64 = points.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum();
    let den: f64 = points.iter().map(|p| (p.0 - mx).powi(2)).sum();
    if den == 0.0 { 0.0 } else { num / den }
}

fn percentile(v: &mut [f64], p: f64) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[((v.len() - 1) as f64 * p).round() as usize]
}

// ---- local server -----------------------------------------------------------------------

const HEAVY: &str = r#"<!doctype html><title>heavy</title><body>
<div id=log></div>
<img src="/img/1.jpg"><img src="/img/2.jpg"><img src="/img/3.jpg"><img src="/img/4.jpg">
<iframe src="/frame?1" width=200 height=100></iframe><iframe src="/frame?2" width=200 height=100></iframe>
<video id=v src="/v.mp4" autoplay muted loop width=320 height=240></video>
<canvas id=c width=200 height=100></canvas>
<script>
let n = 0; const got = {};
const big = Array.from({ length: 20000 }, (_, i) => ({ i, s: 'x' + i }));
setInterval(() => { const d = document.createElement('div'); d.textContent = 'tick ' + (n++) + big.length; log.appendChild(d); if (log.childNodes.length > 50) log.firstChild.remove(); }, 16);
setInterval(() => fetch('/data?f' + n).then((r) => r.json()).then((j) => got.fetch = j.ok), 100);
setInterval(() => { const x = new XMLHttpRequest(); x.open('GET', '/data?x' + n); x.onload = () => got.xhr = true; x.send(); }, 150);
const w = new Worker('/worker.js'); w.onmessage = (e) => got.worker = e.data; w.postMessage(1);
requestAnimationFrame(function f() { c.getContext('2d').fillRect(n % 200, 0, 5, 5); requestAnimationFrame(f); });
v.addEventListener('playing', () => got.video = true);
addEventListener('load', () => got.load = true);
window.ready = () => !!(got.load && got.fetch && got.xhr && got.worker && got.video);
window.missing = () => ['load', 'fetch', 'xhr', 'worker', 'video'].filter((k) => !got[k]).join();
</script>"#;

const FRAME: &str = "<!doctype html><title>frame</title><p id=p>frame</p><script>let i = 0; setInterval(() => p.textContent = 'frame ' + i++, 50)</script>";

const WORKER: &str = "onmessage = () => setInterval(() => postMessage('w'), 50);";

/// An endless MediaSource stream: the same media appended again and again, each copy shifted
/// by `timestampOffset`, like a live stream. Removes what lies 20 s behind the playhead
/// unless REMOVE is false.
const MSE: &str = r#"<!doctype html><title>mse</title><body style="margin:0;background:#000">
<video id=v style="width:100%;height:100vh;display:block"></video><script>
window.st = { appends: 0, removes: 0, errors: [] };
const ms = new MediaSource(); v.src = URL.createObjectURL(ms);
ms.addEventListener('sourceopen', async () => {
  const get = (u) => fetch(u).then((r) => r.arrayBuffer());
  const data = { v: await Promise.all(M.video.map(get)), a: await Promise.all(M.audio.map(get)) };
  const vb = ms.addSourceBuffer('video/mp4; codecs="avc1.4D401F"');
  const ab = M.audio.length ? ms.addSourceBuffer('audio/mp4; codecs="mp4a.40.2"') : null;
  const both = ab ? [vb, ab] : [vb];
  const wait = (sb, start) => new Promise((ok, bad) => { sb.addEventListener('updateend', ok, { once: true }); sb.addEventListener('error', bad, { once: true }); start(); });
  let copy = 0, busy = false, L = M.duration;
  const feed = async () => {
    for (const [sb, list] of [[vb, data.v], [ab, data.a]].filter(([sb]) => sb)) {
      sb.timestampOffset = copy * L;
      for (const d of list) await wait(sb, () => sb.appendBuffer(d));
    }
    copy++; st.appends++;
  };
  await feed();
  // A copy is as long as its longest track: shorter offsets would overlap the previous copy.
  st.copy = both.map((sb) => sb.buffered.end(0)); L = Math.max(...st.copy);
  await feed();
  v.play().catch((e) => st.errors.push('play: ' + e));
  setInterval(async () => {
    if (busy) return; busy = true;
    try {
      const end = vb.buffered.length ? vb.buffered.end(vb.buffered.length - 1) : 0;
      if (end - v.currentTime < L * 1.5) await feed();
      if (REMOVE && v.currentTime > 30) {
        for (const sb of both) if (sb.buffered.length && sb.buffered.start(0) < v.currentTime - 25) await wait(sb, () => sb.remove(0, v.currentTime - 20));
        st.removes++;
      }
    } catch (e) { if (st.errors.length < 20) st.errors.push(String(e)); }
    busy = false;
  }, 500);
});
</script>"#;

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn jpeg(seed: u8) -> Vec<u8> {
    let img = image::RgbImage::from_fn(96, 96, |x, y| image::Rgb([x as u8 * 2 + seed, y as u8 * 2, seed.wrapping_mul(40)]));
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(img).write_to(&mut out, image::ImageFormat::Jpeg).unwrap();
    out.into_inner()
}

fn serve() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let media_dir = std::env::var("SOAK_MEDIA_DIR").ok();
    let manifest = match &media_dir {
        Some(_) => json!({ "video": ["/m/v720.mp4"], "audio": ["/m/a.mp4"], "duration": env("SOAK_MEDIA_SECONDS", 60.0) }),
        None => json!({ "video": ["/dash/init-0.m4s", "/dash/seg-0-1.m4s", "/dash/seg-0-2.m4s"], "audio": ["/dash/init-1.m4s", "/dash/seg-1-1.m4s", "/dash/seg-1-2.m4s"], "duration": 2.0 }),
    };
    let remove = env("SOAK_REMOVE", 1) != 0;
    // SOAK_NO_AUDIO=1: pictures only, so the clock is the wall clock and not the sound device's.
    let mut manifest = manifest;
    if env("SOAK_NO_AUDIO", 0) != 0 {
        manifest["audio"] = json!([]);
    }
    let mse = format!("<script>const M = {manifest}; const REMOVE = {remove};</script>{MSE}");
    let mut files: HashMap<String, (&'static str, Arc<Vec<u8>>)> = HashMap::new();
    let mut put = |p: &str, kind: &'static str, body: Vec<u8>| files.insert(p.to_string(), (kind, Arc::new(body)));
    put("/plain", "text/html", b"<!doctype html><title>plain</title><p>hello</p><script>window.ready = true</script>".to_vec());
    put("/heavy", "text/html", HEAVY.as_bytes().to_vec());
    put("/frame", "text/html", FRAME.as_bytes().to_vec());
    put("/worker.js", "text/javascript", WORKER.as_bytes().to_vec());
    put("/data", "application/json", br#"{"ok":true}"#.to_vec());
    put("/v.mp4", "video/mp4", fixture("red-blue-2s.mp4"));
    put("/mse", "text/html", mse.into_bytes());
    // Sound and pictures from a file, unmuted and looping.
    put("/loop", "text/html", b"<!doctype html><title>loop</title><video id=v src=/v.mp4 autoplay loop width=320 height=240></video>".to_vec());
    for i in 1..=4 {
        put(&format!("/img/{i}.jpg"), "image/jpeg", jpeg(i * 50));
    }
    for name in ["init-0", "init-1", "seg-0-1", "seg-0-2", "seg-1-1", "seg-1-2", "seg-1-3"] {
        put(&format!("/dash/{name}.m4s"), "video/mp4", fixture(&format!("dash/{name}.m4s")));
    }
    if let Some(dir) = media_dir {
        for name in ["v720.mp4", "a.mp4"] {
            put(&format!("/m/{name}"), "video/mp4", std::fs::read(format!("{dir}/{name}")).unwrap());
        }
    }
    let files = Arc::new(files);
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let files = files.clone();
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req.split_whitespace().nth(1).unwrap_or("/");
                let path = path.split('?').next().unwrap_or("/");
                let (kind, body) = files.get(path).cloned().unwrap_or(("text/plain", Arc::new(b"not found".to_vec())));
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all(&body);
            });
        }
    });
    format!("http://127.0.0.1:{port}")
}

// ---- CDP driver -------------------------------------------------------------------------

struct Tab {
    target: String,
    session: String,
}

struct Driver {
    cdp: cdp::Cdp,
    rx: Receiver<Incoming>,
    wanted: HashSet<u64>,
    replies: HashMap<u64, Value>,
    destroyed: HashSet<String>,
    /// The layer of the newest composited frame per session.
    layers: HashMap<String, u64>,
    frames: u64,
    exceptions: u64,
}

impl Driver {
    fn start() -> Self {
        Self::start_with(None)
    }

    fn start_with(storage: Option<std::path::PathBuf>) -> Self {
        let engine = rbrowser::engine::start(storage).expect("engine starts");
        let (cdp, rx) = cdp::connect(engine.port, &engine.token, Default::default(), || {}).expect("CDP connects");
        Driver { cdp, rx, wanted: HashSet::new(), replies: HashMap::new(), destroyed: HashSet::new(), layers: HashMap::new(), frames: 0, exceptions: 0 }
    }

    fn pump(&mut self, wait: Duration) {
        match self.rx.recv_timeout(wait) {
            Ok(Incoming::Closed(why)) => panic!("engine closed: {why}"),
            Ok(Incoming::Frame(f)) => {
                self.cdp.send("Page.screencastFrameAck", json!({ "sessionId": f.ack }), Some(&f.session));
                self.frames += 1;
                if let Some(l) = f.layers.first() {
                    self.layers.insert(f.session.clone(), l.key);
                }
            }
            Ok(Incoming::Msg(v)) => {
                if let Some(id) = v["id"].as_u64() {
                    if self.wanted.remove(&id) {
                        self.replies.insert(id, v);
                    }
                } else if v["method"] == "Target.targetDestroyed" {
                    self.destroyed.insert(v["params"]["targetId"].as_str().unwrap_or_default().to_string());
                } else if v["method"] == "Runtime.exceptionThrown" {
                    self.exceptions += 1;
                }
            }
            Err(_) => {}
        }
    }

    fn send(&self, method: &str, params: Value, session: Option<&str>) -> u64 {
        self.cdp.send(method, params, session)
    }

    fn call(&mut self, method: &str, params: Value, session: Option<&str>, timeout: Duration) -> Option<Value> {
        let id = self.cdp.send(method, params, session);
        self.wanted.insert(id);
        self.reply(id, timeout)
    }

    fn reply(&mut self, id: u64, timeout: Duration) -> Option<Value> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(v) = self.replies.remove(&id) {
                return Some(v);
            }
            if Instant::now() > deadline {
                return None;
            }
            self.pump(Duration::from_millis(5));
        }
    }

    fn eval(&mut self, tab: &Tab, expr: &str, timeout: Duration) -> Option<Value> {
        let v = self.call("Runtime.evaluate", json!({ "expression": expr, "returnByValue": true }), Some(&tab.session), timeout)?;
        Some(v["result"]["result"]["value"].clone())
    }

    /// Round trip of a trivial evaluation, in ms (None on timeout).
    fn ping(&mut self, tab: &Tab, timeout: Duration) -> Option<f64> {
        let t = Instant::now();
        self.eval(tab, "1", timeout).map(|_| t.elapsed().as_secs_f64() * 1000.0)
    }

    fn wait_true(&mut self, tab: &Tab, expr: &str, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if self.eval(tab, expr, Duration::from_secs(10)) == Some(json!(true)) {
                return true;
            }
            let pause = Instant::now() + Duration::from_millis(50);
            while Instant::now() < pause {
                self.pump(Duration::from_millis(5));
            }
        }
        false
    }

    /// Settles for `d` while answering frames.
    fn idle(&mut self, d: Duration) {
        let end = Instant::now() + d;
        while Instant::now() < end {
            self.pump(Duration::from_millis(10));
        }
    }

    fn open(&mut self, url: &str, screencast: bool) -> Tab {
        let created = self.call("Target.createTarget", json!({ "url": "about:blank" }), None, Duration::from_secs(30)).expect("createTarget");
        let target = created["result"]["targetId"].as_str().expect("targetId").to_string();
        let attached = self.call("Target.attachToTarget", json!({ "targetId": target, "flatten": true }), None, Duration::from_secs(30)).expect("attach");
        let session = attached["result"]["sessionId"].as_str().expect("sessionId").to_string();
        let s = Some(session.as_str());
        self.send("Page.enable", json!({}), s);
        self.send("Runtime.enable", json!({}), s);
        self.send("Emulation.setDeviceMetricsOverride", json!({ "width": 1280, "height": 720, "deviceScaleFactor": 1, "mobile": false }), s);
        if screencast {
            self.send("Page.startScreencast", json!({ "format": "jpeg", "rbrowserComposite": true }), s);
        }
        self.send("Page.navigate", json!({ "url": url }), s);
        Tab { target, session }
    }

    fn navigate(&mut self, tab: &Tab, url: &str) {
        self.send("Page.navigate", json!({ "url": url }), Some(&tab.session));
    }

    fn close(&mut self, tab: Tab) -> bool {
        self.layers.remove(&tab.session);
        self.call("Target.closeTarget", json!({ "targetId": tab.target }), None, Duration::from_secs(30));
        let deadline = Instant::now() + Duration::from_secs(10);
        while !self.destroyed.remove(&tab.target) {
            if Instant::now() > deadline {
                return false;
            }
            self.pump(Duration::from_millis(5));
        }
        true
    }
}

const READY: &str = "typeof window.ready === 'function' ? window.ready() : window.ready === true";

fn sample(extra: Value) -> Value {
    let c = counters();
    let mut v = json!({ "ws_mb": c.ws_mb, "commit_mb": c.commit_mb, "threads": c.threads, "handles": c.handles,
        "players": rbrowser::media_backend::live_players(),
        "sources": rbrowser::media_backend::live_sources(),
        "runtimes": obscura_js::runtime::live_runtimes(),
        "sounds": rbrowser_media::audio::output().map(|m| m.playing()),
        "starved_ms": rbrowser_media::audio::output().map(|m| m.starved_ms()),
        "raw_frames": obscura_cdp::raw_screencast_frames_waiting() });
    if let (Some(o), Value::Object(e)) = (v.as_object_mut(), extra) {
        o.extend(e);
    }
    println!("{v}");
    let _ = std::io::stdout().flush();
    v
}

// ---- scenarios --------------------------------------------------------------------------

#[test]
#[ignore]
fn soak_cycles() {
    let base = serve();
    let cycles: u64 = env("SOAK_CYCLES", 500);
    let every: u64 = env("SOAK_EVERY", 25);
    let warmup: u64 = env("SOAK_WARMUP", 100);
    let page: String = env("SOAK_PAGE", "heavy".to_string());
    let nav = env("SOAK_MODE", "close".to_string()) == "nav";
    let mut d = Driver::start();
    let mut points: Vec<(f64, f64, f64, f64)> = Vec::new();
    let (mut not_ready, mut not_closed) = (0u64, 0u64);
    let mut missing: HashMap<String, u64> = HashMap::new();
    let mut ms_sum = 0.0;
    // Where a cycle's time goes: opening, until the page is ready, closing; and an idle ping.
    let mut phase = [0.0f64; 4];
    let nav_tab = nav.then(|| d.open(&format!("{base}/plain"), true));
    sample(json!({ "cycle": 0, "page": page, "nav": nav }));
    for i in 1..=cycles {
        let t = Instant::now();
        // Navigating: every other load is the plain page, so each heavy page is left behind.
        let url = if nav && i % 2 == 0 { format!("{base}/plain?{i}") } else { format!("{base}/{page}?{i}") };
        let tab = match &nav_tab {
            Some(tab) => {
                d.navigate(tab, &url);
                Tab { target: tab.target.clone(), session: tab.session.clone() }
            }
            None => d.open(&url, true),
        };
        phase[0] += t.elapsed().as_secs_f64() * 1000.0;
        let t_ready = Instant::now();
        let marker = if url.contains("/plain") { "plain" } else { page.as_str() };
        let ok = d.wait_true(&tab, &format!("document.title === '{marker}' && location.search === '?{i}' && ({READY})"), Duration::from_secs(15));
        if !ok {
            not_ready += 1;
            if let Some(m) = d.eval(&tab, "typeof missing === 'function' ? missing() : document.readyState + ' ' + location.href", Duration::from_secs(5)) {
                *missing.entry(m.as_str().unwrap_or("?").to_string()).or_default() += 1;
            }
        }
        phase[1] += t_ready.elapsed().as_secs_f64() * 1000.0;
        // A heavy page lives a little: timers, the worker and the video run.
        d.idle(Duration::from_millis(env("SOAK_DWELL_MS", 300)));
        phase[3] += d.ping(&tab, Duration::from_secs(30)).unwrap_or(30_000.0);
        let t_close = Instant::now();
        if nav_tab.is_none() && !d.close(tab) {
            not_closed += 1;
        }
        phase[2] += t_close.elapsed().as_secs_f64() * 1000.0;
        ms_sum += t.elapsed().as_secs_f64() * 1000.0;
        if i % every == 0 {
            d.idle(Duration::from_millis(500));
            let s = sample(json!({ "cycle": i, "cycle_ms": (ms_sum / every as f64).round(), "open_ready_close_ping_ms": phase.map(|p| (p / every as f64).round()), "not_ready": not_ready, "not_closed": not_closed, "missing": missing, "exceptions": d.exceptions }));
            ms_sum = 0.0;
            phase = [0.0; 4];
            if i >= warmup {
                points.push((i as f64, s["commit_mb"].as_f64().unwrap(), s["ws_mb"].as_f64().unwrap(), s["handles"].as_f64().unwrap()));
            }
        }
    }
    if let Some(tab) = nav_tab {
        d.close(tab);
    }
    d.idle(Duration::from_secs(3));
    let per100 = |f: fn(&(f64, f64, f64, f64)) -> f64| (slope(&points.iter().map(|p| (p.0, f(p))).collect::<Vec<_>>()) * 1000.0).round() / 10.0;
    sample(json!({ "done": true, "commit_mb_per_100": per100(|p| p.1), "ws_mb_per_100": per100(|p| p.2), "handles_per_100": per100(|p| p.3), "not_ready": not_ready, "not_closed": not_closed }));
}

#[test]
#[ignore]
fn soak_tabs() {
    let base = serve();
    let counts: Vec<usize> = env("SOAK_TABS", "10,25,50".to_string()).split(',').filter_map(|s| s.trim().parse().ok()).collect();
    let sites: Vec<String> = std::env::var("SOAK_SITES").ok().map(|f| std::fs::read_to_string(f).unwrap().lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect()).unwrap_or_default();
    let mut d = Driver::start();
    let idle_tab = d.open(&format!("{base}/plain"), true);
    assert!(d.wait_true(&idle_tab, READY, Duration::from_secs(15)));
    let busy_tab = d.open(&format!("{base}/plain?busy"), false);
    assert!(d.wait_true(&busy_tab, READY, Duration::from_secs(15)));
    d.idle(Duration::from_secs(2));
    let base_c = counters();
    let mut tabs: Vec<Tab> = Vec::new();
    let mut site_i = 0;
    let lat = |d: &mut Driver, tab: &Tab, n: usize| -> Value {
        let mut v: Vec<f64> = Vec::new();
        let mut lost = 0;
        for _ in 0..n {
            match d.ping(tab, Duration::from_secs(30)) {
                Some(ms) => v.push(ms),
                None => lost += 1,
            }
            d.idle(Duration::from_millis(30));
        }
        json!({ "p50": percentile(&mut v, 0.5).round(), "p95": percentile(&mut v, 0.95).round(), "max": percentile(&mut v, 1.0).round(), "timeouts": lost })
    };
    let base_lat = lat(&mut d, &idle_tab, 30);
    sample(json!({ "tabs": 0, "phase": "base", "lat_idle_ms": base_lat }));
    for &n in &counts {
        let t = Instant::now();
        while tabs.len() < n {
            let k = tabs.len();
            let url = if !sites.is_empty() && k % 3 == 2 {
                site_i += 1;
                sites[(site_i - 1) % sites.len()].clone()
            } else if k % 3 == 1 {
                format!("{base}/heavy?{k}")
            } else {
                format!("{base}/plain?{k}")
            };
            tabs.push(d.open(&url, false));
        }
        let mut loaded = 0;
        for tab in &tabs {
            let deadline = Instant::now() + Duration::from_secs(20);
            while Instant::now() < deadline {
                if d.eval(tab, "document.readyState === 'complete'", Duration::from_secs(20)) == Some(json!(true)) {
                    loaded += 1;
                    break;
                }
                d.idle(Duration::from_millis(100));
            }
        }
        let open_s = t.elapsed().as_secs_f64();
        d.idle(Duration::from_secs(5));
        let c = counters();
        let idle = lat(&mut d, &idle_tab, 30);
        // Another tab burns 45 ms slices back to back (heavy timers).
        d.eval(&busy_tab, "window.__b = setInterval(() => { const t = performance.now(); while (performance.now() - t < 45); }, 0); 1", Duration::from_secs(10));
        d.idle(Duration::from_millis(300));
        let timers = lat(&mut d, &idle_tab, 30);
        d.eval(&busy_tab, "clearInterval(window.__b); 1", Duration::from_secs(30));
        sample(json!({ "tabs": n, "loaded": loaded, "open_s": (open_s * 10.0).round() / 10.0,
            "per_tab_commit_mb": ((c.commit_mb - base_c.commit_mb) / n as f64 * 10.0).round() / 10.0,
            "per_tab_ws_mb": ((c.ws_mb - base_c.ws_mb) / n as f64 * 10.0).round() / 10.0,
            "lat_idle_ms": idle, "lat_busy_timers_ms": timers, "frames": d.frames }));
    }
    let n = tabs.len();
    let mut not_closed = 0;
    for tab in tabs {
        not_closed += !d.close(tab) as u32;
    }
    // Blocking-pool threads idle out after 10 s: look again later.
    for settle in [5, 20] {
        d.idle(Duration::from_secs(if settle == 5 { 5 } else { 15 }));
        let c = counters();
        sample(json!({ "phase": "closed", "settle_s": settle, "closed": n, "not_closed": not_closed, "commit_over_base_mb": ((c.commit_mb - base_c.commit_mb) * 10.0).round() / 10.0, "threads_over_base": c.threads as i64 - base_c.threads as i64, "handles_over_base": c.handles as i64 - base_c.handles as i64 }));
    }
    // An endless loop in one tab: does every tab stop answering, and does the loop get stopped?
    let looping = d.send("Runtime.evaluate", json!({ "expression": "while (true) {}" }), Some(&busy_tab.session));
    d.wanted.insert(looping);
    d.idle(Duration::from_millis(200));
    let t = Instant::now();
    let first = d.ping(&idle_tab, Duration::from_secs(60));
    let loop_reply = d.reply(looping, Duration::from_secs(60));
    let busy_back = d.ping(&busy_tab, Duration::from_secs(30));
    sample(json!({ "phase": "endless_loop", "idle_tab_answer_ms": first.map(f64::round), "loop_ended_after_ms": t.elapsed().as_millis() as u64,
        "loop_reply": loop_reply.map(|v| v.get("error").cloned().unwrap_or(v["result"]["exceptionDetails"]["text"].clone())), "busy_tab_answers_ms": busy_back.map(f64::round) }));
    if busy_back.is_none() {
        return; // the engine does not answer any more
    }
    // Same from a page timer (no CDP command to bound it). Last: it may never end.
    d.eval(&busy_tab, "setTimeout(() => { while (true) {} }, 0); 1", Duration::from_secs(10));
    d.idle(Duration::from_millis(200));
    let t = Instant::now();
    let first = d.ping(&idle_tab, Duration::from_secs(90));
    let busy_back = d.ping(&busy_tab, Duration::from_secs(30));
    sample(json!({ "phase": "endless_timer", "idle_tab_answer_ms": first.map(f64::round), "waited_ms": t.elapsed().as_millis() as u64, "busy_tab_answers_ms": busy_back.map(f64::round) }));
}

const VIDEO_STATE: &str = "(() => { const v = document.querySelector('video'); if (!v) return { none: true, title: document.title.slice(0, 60) };
const r = (b) => { const o = []; for (let i = 0; i < b.length; i++) o.push([+b.start(i).toFixed(1), +b.end(i).toFixed(1)]); return o; };
const q = v.getVideoPlaybackQuality ? v.getVideoPlaybackQuality() : {};
return { t: v.currentTime, paused: v.paused, ended: v.ended, rs: v.readyState, err: v.error && (v.error.code + ' ' + v.error.message), buf: r(v.buffered),
  rate: v.playbackRate, w: v.videoWidth, h: v.videoHeight, st: window.st || null, dropped: q.droppedVideoFrames, total: q.totalVideoFrames,
  title: document.title.slice(0, 60), videos: document.querySelectorAll('video').length,
  text: v.readyState ? undefined : (document.body.innerText || '').replace(/\\s+/g, ' ').slice(0, 300) }; })()";

#[test]
#[ignore]
fn soak_video() {
    let base = serve();
    let minutes: f64 = env("SOAK_MINUTES", 30.0);
    let every: u64 = env("SOAK_EVERY_S", 30);
    let url = std::env::var("SOAK_URL").unwrap_or(format!("{base}/mse"));
    let mut d = Driver::start();
    let tab = d.open(&url, true);
    // A 60 Hz consumer of the video layer, as the window's paint loop.
    let layer = Arc::new(AtomicU64::new(0));
    let shown = Arc::new(Mutex::new((0u64, i64::MIN, Duration::ZERO, Instant::now())));
    let ticks = Arc::new(AtomicU64::new(0));
    {
        let (layer, shown, ticks) = (layer.clone(), shown.clone(), ticks.clone());
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_micros(16_667));
            ticks.fetch_add(1, Ordering::Relaxed);
            let Some(p) = rbrowser::media_backend::layer_picture(layer.load(Ordering::Relaxed)) else { continue };
            let mut s = shown.lock().unwrap();
            if p.pts_us != s.1 {
                let now = Instant::now();
                let gap = now - s.3;
                if s.1 != i64::MIN {
                    s.2 = s.2.max(gap);
                }
                *s = (s.0 + 1, p.pts_us, s.2, now);
            }
        });
    }
    let started = Instant::now();
    // SOAK_SETUP: script run until it returns true (e.g. to accept a cookie banner).
    if let Ok(setup) = std::env::var("SOAK_SETUP") {
        let ok = d.wait_true(&tab, &format!("(() => {{ try {{ return !!({setup}); }} catch (e) {{ return false; }} }})()"), Duration::from_secs(30));
        sample(json!({ "setup": ok }));
    }
    let playing = d.wait_true(&tab, "(() => { const v = document.querySelector('video'); return !!v && v.currentTime > 0.5 && !v.paused; })()", Duration::from_secs(60));
    sample(json!({ "url": url, "playing": playing, "after_s": started.elapsed().as_secs() }));
    let t0 = Instant::now();
    let mut first_t: Option<f64> = None;
    let (mut last_pics, mut last_at, mut last_ticks) = (0u64, Instant::now(), 0u64);
    let mut stalls = 0;
    let mut last_t = -1.0;
    let mut points = Vec::new();
    while t0.elapsed().as_secs_f64() < minutes * 60.0 {
        let next = Instant::now() + Duration::from_secs(every);
        while Instant::now() < next {
            d.pump(Duration::from_millis(10));
            if let Some(k) = d.layers.get(&tab.session) {
                layer.store(*k, Ordering::Relaxed);
            }
        }
        let ping = d.ping(&tab, Duration::from_secs(30));
        let st = d.eval(&tab, VIDEO_STATE, Duration::from_secs(30)).unwrap_or(Value::Null);
        let wall = t0.elapsed().as_secs_f64();
        let t = st["t"].as_f64();
        if let (Some(t), None) = (t, first_t) {
            first_t = Some(t - wall);
        }
        if t.is_some_and(|t| t <= last_t + 0.1) {
            stalls += 1;
        }
        last_t = t.unwrap_or(last_t);
        let (pics, max_gap) = {
            let mut s = shown.lock().unwrap();
            let g = s.2;
            s.2 = Duration::ZERO;
            (s.0, g)
        };
        let secs = last_at.elapsed().as_secs_f64();
        let fps = (pics - last_pics) as f64 / secs;
        // The consumer's own rate: low with low fps means the host is busy, not the decoder.
        let tick_hz = (ticks.load(Ordering::Relaxed) - last_ticks) as f64 / secs;
        (last_pics, last_at, last_ticks) = (pics, Instant::now(), ticks.load(Ordering::Relaxed));
        let s = sample(json!({ "min": (wall / 6.0).round() / 10.0, "pics_per_s": (fps * 10.0).round() / 10.0, "poll_hz": tick_hz.round(), "max_picture_gap_ms": max_gap.as_millis() as u64,
            "drift_s": t.zip(first_t).map(|(t, f)| ((t - wall - f) * 100.0).round() / 100.0), "stalled_samples": stalls,
            "ping_ms": ping.map(f64::round), "layer": layer.load(Ordering::Relaxed), "frames": d.frames, "video": st }));
        points.push((wall / 60.0, s["commit_mb"].as_f64().unwrap()));
    }
    let after = points.len() / 4; // the first quarter is warm-up
    sample(json!({ "done": true, "commit_mb_per_min": (slope(&points[after..]) * 100.0).round() / 100.0, "stalled_samples": stalls }));
    d.close(tab);
    d.idle(Duration::from_secs(3));
    sample(json!({ "phase": "closed" }));
}

#[test]
#[ignore]
fn soak_video_close() {
    let base = serve();
    let rounds: u32 = env("SOAK_ROUNDS", 20);
    let k: usize = env("SOAK_K", 4);
    let kind: String = env("SOAK_KIND", String::new());
    let mut d = Driver::start();
    // The engine's own threads (pools, audio output) exist before the first round.
    let warm = d.open(&format!("{base}/loop"), true);
    d.wait_true(&warm, "!!document.querySelector('video') && document.querySelector('video').currentTime > 0.3", Duration::from_secs(20));
    d.close(warm);
    d.idle(Duration::from_secs(3));
    let base_c = counters();
    sample(json!({ "round": 0 }));
    let mut points = Vec::new();
    for round in 1..=rounds {
        // SOAK_KIND=mse or loop: only that page; otherwise both, alternating.
        let page = |i: usize| match kind.as_str() { "mse" | "loop" => kind.as_str(), _ if i % 2 == 0 => "mse", _ => "loop" };
        let tabs: Vec<Tab> = (0..k).map(|i| d.open(&format!("{base}/{}?{round}-{i}", page(i)), true)).collect();
        let mut playing = 0;
        for tab in &tabs {
            playing += d.wait_true(tab, "!!document.querySelector('video') && document.querySelector('video').currentTime > 0.5", Duration::from_secs(20)) as u32;
        }
        d.idle(Duration::from_secs(2));
        let open = sample(json!({ "round": round, "phase": "open", "playing": playing }));
        let layers: Vec<u64> = d.layers.values().copied().collect();
        for tab in tabs {
            d.close(tab);
        }
        // SOAK_CLOSE_TRACE=n: print commit memory once a second for n seconds after closing.
        for second in 0..env("SOAK_CLOSE_TRACE", 0u32) {
            d.idle(Duration::from_secs(1));
            let c = counters();
            println!("{{\"round\":{round},\"after_close_s\":{},\"commit_mb\":{},\"threads\":{},\"handles\":{}}}", second + 1, c.commit_mb, c.threads, c.handles);
            if env("SOAK_THREAD_NAMES", 0) != 0 && (second == 0 || second == 12) {
                println!("threads after {}s: {}", second + 1, thread_names());
            }
        }
        // SOAK_CLOSE_IDLE: seconds to idle after closing before sampling (default 3).
        d.idle(Duration::from_secs(env("SOAK_CLOSE_IDLE", 3)));
        let still_shown = layers.iter().filter(|k| rbrowser::media_backend::layer_picture(**k).is_some()).count();
        if env("SOAK_REGIONS", 0) != 0 {
            println!("regions r{round}: {}", committed_reservations());
        }
        let s = sample(json!({ "round": round, "phase": "closed", "players_open": open["players"], "layers_still_shown": still_shown,
            "threads_over_base": counters().threads as i64 - base_c.threads as i64 }));
        points.push((round as f64, s["handles"].as_f64().unwrap(), s["commit_mb"].as_f64().unwrap(), s["threads"].as_f64().unwrap()));
    }
    let c = counters();
    let col = |i: usize| (slope(&points.iter().map(|p| (p.0, [p.1, p.2, p.3][i])).collect::<Vec<_>>()) * 100.0).round() / 100.0;
    sample(json!({ "done": true, "handles_per_round": col(0), "commit_mb_per_round": col(1), "threads_per_round": col(2),
        "threads_over_base": c.threads as i64 - base_c.threads as i64, "handles_over_base": c.handles as i64 - base_c.handles as i64 }));
}

/// `soak_busy_neighbour`: tab A runs a page timer that computes 900 ms of every second; tab B's
/// evaluation round trip shows whether A stalls it. Then a cookie, localStorage and IndexedDB entry
/// written in A must be visible in B (tabs are separate connections sharing one profile).
#[test]
#[ignore]
fn soak_busy_neighbour() {
    let base = serve();
    let storage = std::env::temp_dir().join(format!("rbrowser-soak-profile-{}", std::process::id()));
    std::fs::create_dir_all(&storage).unwrap();
    let mut d = Driver::start_with(Some(storage.clone()));
    // As the app does; replayed on every tab's connection.
    d.send("Target.setDiscoverTargets", json!({ "discover": true }), None);
    let a = d.open(&format!("{base}/plain"), false);
    let b = d.open(&format!("{base}/plain"), false);
    assert!(d.wait_true(&a, READY, Duration::from_secs(15)) && d.wait_true(&b, READY, Duration::from_secs(15)));
    let lat = |d: &mut Driver| {
        let mut v: Vec<f64> = Vec::new();
        let mut lost = 0;
        for _ in 0..40 {
            match d.ping(&b, Duration::from_secs(30)) {
                Some(ms) => v.push(ms),
                None => lost += 1,
            }
            d.idle(Duration::from_millis(200));
        }
        json!({ "p50": percentile(&mut v, 0.5).round(), "p95": percentile(&mut v, 0.95).round(), "max": percentile(&mut v, 1.0).round(), "timeouts": lost })
    };
    let quiet = lat(&mut d);
    d.eval(&a, "setInterval(() => { const t = Date.now(); while (Date.now() - t < 900); }, 1000), 1", Duration::from_secs(10));
    let busy = lat(&mut d);
    println!("{}", json!({ "neighbour_quiet_ms": quiet, "neighbour_busy_ms": busy }));

    let write = "(async () => { document.cookie = 'shared=1; path=/'; localStorage.setItem('shared', '1');
        const db = await new Promise(r => { const q = indexedDB.open('shared', 1); q.onupgradeneeded = () => q.result.createObjectStore('s'); q.onsuccess = () => r(q.result); });
        await new Promise(r => { const t = db.transaction('s', 'readwrite'); t.objectStore('s').put('1', 'k'); t.oncomplete = r; }); return true; })()";
    let id = d.send("Runtime.evaluate", json!({ "expression": write, "awaitPromise": true, "returnByValue": true }), Some(&a.session));
    d.wanted.insert(id);
    d.reply(id, Duration::from_secs(30)).expect("write in A");
    let read = "(async () => { const db = await new Promise(r => { const q = indexedDB.open('shared', 1); q.onupgradeneeded = () => q.result.createObjectStore('s'); q.onsuccess = () => r(q.result); });
        const idb = await new Promise(r => { const q = db.transaction('s').objectStore('s').get('k'); q.onsuccess = () => r(q.result); });
        return [document.cookie.includes('shared=1'), localStorage.getItem('shared'), idb].join(); })()";
    let id = d.send("Runtime.evaluate", json!({ "expression": read, "awaitPromise": true, "returnByValue": true }), Some(&b.session));
    d.wanted.insert(id);
    let seen = d.reply(id, Duration::from_secs(30)).expect("read in B")["result"]["result"]["value"].clone();
    println!("{}", json!({ "seen_in_b": seen }));
    assert_eq!(seen, json!("true,1,1"));
    // What the app does on exit, with both tabs still open.
    obscura_cdp::save_shared_profile();
    let cookies = std::fs::read_to_string(storage.join("cookies.json")).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&storage);
    assert!(cookies.contains("shared"), "the open tabs' cookie is saved: {cookies}");

    let p95 = busy["p95"].as_f64().unwrap_or(f64::MAX);
    assert!(p95 < 300.0, "a busy tab stalls its neighbour: {busy}");
}
