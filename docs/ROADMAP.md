# rBrowser roadmap

The goal is a browser written in Rust that does everything Firefox, Chrome and Edge do. A
complete engine of that kind takes years, so this file tracks what exists and in which order
the rest gets built. Decisions are marked with the date they were made.

## Decisions

- **2026-12-20: own web engine.** It is our own engine, built from Rust crates rather than
  hand-written tokenizers:
  - html5ever for HTML;
  - Stylo (Firefox's CSS engine) for CSS;
  - Taffy for layout;
  - Parley for text;
  - Vello on wgpu for GPU rendering;
  - hyper/h2 plus quinn/h3 with rustls for networking.

  [Blitz](https://github.com/DioxusLabs/blitz) already combines the first five and is the
  reference to read first. WebView2 and CEF were rejected; Servo was considered.
- **2026-12-20: the UI stays on egui with wgpu.** GPUI was considered but rejected: on Windows
  it can only show CPU images, and egui on wgpu can show the engine's GPU texture without a
  copy. eframe 0.38 already renders through wgpu.
- **Obscura stays the default engine** until the new engine passes the same tests:
  `engine.rs`, `addons_e2e`, `blocker_e2e` and `hiding_e2e`. Nothing is removed before its
  replacement passes. The app reaches an engine only through `cdp::Cdp` / `Incoming`, so the
  new engine plugs in behind the same message set, in-process.
- **JavaScript engine is still open.** The options are Boa (pure Rust) and V8 (already linked
  for Obscura). Decide after running the scripts of the sweep sites on Boa and comparing the
  numbers.

## Where things stand

| Area | Status |
|---|---|
| Tabs, address bar, history buttons, frameless window | done (egui) |
| Bookmarks (star, Ctrl+D, toolbar, menu) | done |
| Content scripts, userscripts, add-on manager | done |
| Ad blocker (EasyList, EasyPrivacy, element hiding) | done |
| HTTP/2 | done (enabled in Obscura's HTTP client) |
| HTTP/3, TLS details per connection | needs the new network layer |
| Video, audio, MSE (H.264, AAC) | done (`media/`, Windows Media Foundation) |
| EME, WebGL | not possible on Obscura; new engine |
| Background pages, popups, webRequest (WebExtensions tier 4) | todo |
| Downloads, history, menu, find, zoom, cursors, copy | todo |
| Bookmark import (Chrome, Edge, Brave, Vivaldi, Chromium, Opera, Firefox, HTML) | done |
| Tab unloading (15 min; never the selected tab, playing media or unsent form input) | done (media check sees only `<video>`/`<audio>` in the top document; best is the engine reporting playback per tab) |
| Firefox Proton look for menus, context menus, popups, buttons, fields | done (`src/theme.rs`) |
| HTTP/2/3 lightning and TLS badge with details popup | todo (needs per-connection data) |

## Order

1. **Engine-independent features, each with a test:** history, zoom, find, downloads, menu
   (bookmark import, tab unloading and the theme are done).
2. **Network crate:**
   - HTTP/1.1, HTTP/2 and HTTP/3 over rustls, reporting the protocol, TLS version, cipher,
     key exchange and certificate for every response;
   - testable on its own;
   - feeds the lightning and TLS badge.
3. **Static HTML and CSS rendering on the GPU.** The milestone is example.com and Wikipedia;
   everything else stays on Obscura.
4. **JavaScript:** the engine choice, the DOM bindings, then the event loop.
5. **Media (done):** HTML video and audio through Windows Media Foundation, which decodes in
   hardware, and MSE.
6. **WebExtensions tier 4,** with Bitwarden as the acceptance test.

## Site scoreboard

`tests/zz_sites.rs` is an `#[ignore]`d sweep over a fixed list of well-known sites. It prints
the load time, JS errors, images loaded and media support for each site.

Run it like this:

```powershell
$env:SWEEP_OUT = "<dir>"
$env:SWEEP_SITES = "https://example.com/,..."
cargo test --release --test zz_sites -- --ignored --nocapture
```

Last Obscura run (2026-12-20, 26 URLs):

- **Load:** Wikipedia, Google, Facebook, Instagram, Netflix (start page), Spiegel, BBC,
  DuckDuckGo, Apple, LinkedIn, X and Twitch (no video).
- **Blocked as bots:** Reddit, Microsoft, Stack Overflow and Amazon (interstitial).
- **Broken:** YouTube (skeleton only) and GitHub (empty hero area).
- **Video:** no site plays video.
