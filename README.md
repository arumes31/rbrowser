# rBrowser

A native Windows desktop browser written in Rust. It has a familiar dark browser layout: tabs
and the window buttons share the top row (no Windows title bar), then back / forward / reload
and an address bar. Pages are rendered by
[Obscura](https://github.com/h4ckf0r0day/obscura)'s engine (V8, its own DOM, CSS layout and
raster), which is **compiled into the same executable**. There is no Chromium, no WebView and
no separate `obscura.exe`.

```
┌──────────── rbrowser.exe ─────────────────────────────────────┐
│ egui UI thread      ── one CDP connection per tab ──▶  an Obscura engine     │
│ tabs, toolbar,      ◀── screencast frames ───────────   thread per tab       │
│ input forwarding        (loopback WebSocket)            (obscura-cdp, V8)    │
└───────────────────────────────────────────────────────────────┘
```

## Why this design

- **Not Rattle.** The original idea was to write it in [Rattle](https://github.com/anthropics/rattle).
  Rattle only targets x86-64 Linux (no Windows, no glibc), has no GUI library and needs a
  4–6 hour compiler bootstrap, so a Windows-native window was out of reach. Rust it is.
- **Obscura in-process, still spoken to over CDP.** Obscura's public Rust facade (`obscura`
  crate) has no pixels, input or history. All of that lives in its CDP layer, so the app runs
  `obscura_cdp`'s server on an internal thread, bound to `127.0.0.1` on a random port with a
  random bearer token, and drives it with the same protocol Puppeteer uses.
- **Pixels.** Obscura sends JPEG screencast frames. The I/O thread acks and decodes them, and
  the UI shows the latest one as a texture. Mouse, wheel and keyboard input goes back through
  `Input.dispatch*`.

## Build and run

Requirements: Windows x64, the Rust toolchain from `rust-toolchain.toml` (MSVC, because V8
ships Windows prebuilts only for MSVC), Visual Studio 2022 Build Tools, LLVM (`libclang`), and
CMake and NASM for BoringSSL (Strawberry Perl ships both). Run the first build from a Developer
PowerShell for VS 2022: BoringSSL's bindings need the MSVC include paths it sets.
`cargo build --release --no-default-features` builds without BoringSSL (rustls only).

```powershell
$env:LIBCLANG_PATH = "C:\Program Files\LLVM\bin"
cargo run --release              # opens a blank tab
cargo run --release -- example.com
cargo test --release             # unit, headless UI and engine tests (debug builds abort in V8, see Limits)
```

The first build compiles Obscura and links V8, which takes a while. `.cargo/config.toml` puts
the build output in `C:/cargo-target/rbrowser`: V8's build script links files from the cargo
registry, which only works when both are on the same drive (no symlink privilege needed).

## Using it

| Action | How |
|---|---|
| New tab / close tab | `+` button, `Ctrl+T` / `×`, middle-click, `Ctrl+W` |
| Switch tabs | click, `Ctrl+Tab`, `Ctrl+Shift+Tab` |
| Address bar | `Ctrl+L` or `F6`; text that isn't a URL searches DuckDuckGo |
| Back / forward | buttons, `Alt+Left` / `Alt+Right` |
| Reload / stop | button, `F5`, `Ctrl+R` |
| Bookmark page | star in the address bar, `Ctrl+D` (again removes it) |
| Bookmarks | toolbar under the address bar (`Ctrl+Shift+B` hides it), the bookmarks button; middle-click opens in a new tab, right-click to delete |
| Import bookmarks | bookmarks button → Import bookmarks: Chrome, Edge, Brave, Vivaldi, Chromium, Opera (all profiles found), Firefox, or an exported bookmarks HTML file; each import lands in its own folder (the source's subfolders are not kept), URLs you already have are skipped; "Delete this folder" undoes an import |
| Ad blocker | shield button: on/off, off for this site, update lists; the badge counts blocked requests |
| Add-ons | puzzle button, `Ctrl+Shift+A` |
| Window | drag the empty part of the tab row, double-click it to maximize, drag the edges to resize |

Pages that open new windows (`target=_blank` links, `window.open`) open them as new tabs, only
right after a click or key press (Chrome's popup blocker rule). `window.open` returns a window
the page can post messages to, close, navigate and watch for `closed`, and the new tab's
`window.opener` reaches back across its redirects, so sign-in popups that report to the page that
opened them work (`noopener` and `_blank` links still give no link back). WebSocket connects for real (Twitch chat arrives); EventSource is still
a stand-in that opens no connection. A window the page can reach runs on its opener's engine thread,
as linked windows share one event loop in Chrome, so a busy page in one of the two slows the
other; `noopener` windows, `_blank` links and forms with `target=_blank` (also POST, urlencoded or multipart) open as ordinary tabs on their own thread. Cookies and localStorage (`storage\`, written when a tab closes and
on exit) and bookmarks (`bookmarks.json`) are kept in the profile folder,
`%LOCALAPPDATA%\rBrowser`, or in `RBROWSER_PROFILE` if that is set.

**Video and audio.** `<video>` and `<audio>` play MP4 (H.264, AAC; HEVC where Windows has a decoder) from files and through MediaSource, the way YouTube and Twitch stream, with Windows Media Foundation decoding. Sound plays through the default device and follows volume, mute and playback speed (pitch is not kept). The window draws video pictures straight from the player under the page instead of repainting the page for each picture (measured off-screen: YouTube 480p at its 30 pictures/s, Twitch 720p60 at about 55/s; not yet measured on a real display). YouTube plays in real time but stops after about 45–60 s with "Something went wrong": its server then refuses every request for more video (YouTube's stream protection, reported as `ump.spsrejectfailure`). Its attestation answer differs from a fresh Chrome profile's. It is not the network fingerprint: with Chrome's TLS and HTTP/2 handshake the stream stops the same way (42 s of an 11-minute run). A comparison of the Web API surface with Chromium's fixed the deviations it found (see engine/README.md) without changing this either. Twitch plays on. Long playback (`tests/zz_soak.rs`, measured off-screen): a local 720p MediaSource stream ran 30 minutes (without sound) at 30 pictures/s with no stall, and 10 minutes with sound (into a silent test output) with its clock within 0.02 s of the wall clock; a Twitch 720p60 channel ran 24 minutes (until it went offline) at about 52 of its 60 pictures/s, its clock keeping pace. A SourceBuffer keeps at most 150 MB of video and 12 MB of sound (Chromium's limits): beyond that, data more than 10 s behind the playhead is dropped, so players that never call `remove()` (hls.js keeps its whole back buffer by default) stay bounded. An append that overlaps only the end of older data (the next part of a stream placed just before the previous one ends, as sound with an encoder delay is) replaces only that end; before, the whole older part was dropped and playback stalled at the gap (the local 2 s stream stopped at 0.9 s). Not supported: WebM/VP9/AV1, encrypted media (DRM), and picture-in-picture. Videos inside iframes or under CSS opacity/transforms are painted with the page, at a lower rate.

**Tab unloading.** Background tabs that have not been selected for 15 minutes are unloaded: the page is closed to free memory, the tab keeps its title and last picture, and selecting it loads the page again (scroll position, form input and back/forward history of that tab are lost). The selected tab and tabs with a playing `<video>`/`<audio>` are never unloaded. Set `unload_tabs_after_minutes` (0 = off) and `keep_tabs_playing_media` in `settings.json` in the profile folder; the file is written with the defaults on first start.

## Add-ons

rBrowser runs **WebExtension content scripts** and **userscripts**. It is not compatible with
Firefox add-ons in general: Obscura has no WebExtensions runtime, so rBrowser implements a subset
of the API itself.

Install from the add-ons button (`Ctrl+Shift+A`) with *Install from file…* (`.xpi`, `.zip`,
`.crx`, `.user.js`) or *Install unpacked folder…*. You can also drop files onto the window, or
open one with rBrowser (`rbrowser.exe addon.xpi`). Changes apply on the next page load
(*Reload all tabs*).

| Area | Supported |
|---|---|
| `content_scripts` | `matches`, `exclude_matches`, `exclude_globs`, `js`, `css`, `run_at`, `all_frames` |
| `runtime` | `id`, `getURL`, `getManifest`, `sendMessage` (fails until background pages exist), `onMessage` |
| `storage` | `local` / `sync` / `session` (all persistent, per add-on): `get`, `set`, `remove`, `clear`, `onChanged` |
| `i18n` | `getMessage` (numbered and named placeholders), `getUILanguage`; `__MSG_*__` in the manifest |
| Add-on files | served from `https://<id>.ext.rbrowser.invalid/` (`runtime.getURL`) |
| Userscripts | `@match`, `@include`, `@exclude`, `@exclude-match`, `@run-at`, `@noframes`; `GM_getValue` / `setValue` / `deleteValue` / `listValues`, `GM_addStyle`, `GM_openInTab`, `GM_xmlhttpRequest` (plain `fetch`, so CORS applies), `GM_info`, `GM.*` promise versions, `unsafeWindow` |

Both callback (`chrome.*`) and promise (`browser.*`) styles work.

Not there: background pages and service workers, popups and toolbar buttons
(`browser_action`), `runtime.connect`, `tabs.*` other than `create`, `webRequest`, `contextMenus`,
`scripting` / `tabs.executeScript`. Add-ons built around a background page therefore install
but do nothing; **Bitwarden** is one (tested with 2026.11.2: its content scripts start, then
fail on `runtime.connect` and on messages to the missing background page). There are no NPAPI
plugins: Firefox itself removed them in 2017.

**Security model.** Content scripts run in the page's own JavaScript world, because Obscura has
no isolated worlds for injected scripts. Each tab's loader holds a random secret, and the browser
ignores add-on calls without it, so a web page cannot use an add-on's storage or APIs. A hostile
page can still tamper with built-ins (`Array.prototype`, DOM methods) that a content script uses
after the page has loaded. Add-on files on the reserved origin can be read by any page, so pages
can tell which add-ons are installed.

## Ad blocker

Blocks ads and trackers with [EasyList and EasyPrivacy](https://easylist.to/) through Brave's
[adblock-rust](https://github.com/brave/adblock-rust) engine. The lists are downloaded into
`<profile>/adblock/` on first start and refreshed weekly; they are not shipped here because of
their licences (GPL-3 / CC BY-SA). Every request passes `Fetch` interception on the CDP I/O
thread, which fails matches with `BlockedByClient`; site-specific hiding rules (`##`) are added
as CSS after each navigation. Generic hiding rules and scriptlets (`##+js`) are not applied.

Some sites load slower with the blocker on. On The Verge, images arrive 10–30 s late instead of
within a second (they all load in the end). This narrows down to blocking Google's `gpt.js`;
the cause inside the page or Obscura is not known yet. Use *Off for this site* on the shield
button for such sites.

## Website compatibility

`tests/zz_crawl.rs` loads one site per process and records the load state, JavaScript exceptions,
images and how much of the first screen is painted. In December 2026 it ran against 10,299 popular
sites with no crash and no hang: 26% loaded cleanly, a third ended at a network error (14%) or a
bot-protection page (18%), and a third did not reach `complete` within the crawl's time limit.
That crawl connected through rustls. rBrowser now connects with Chrome's TLS and HTTP/2 handshake
(Obscura's wreq/BoringSSL transport, `chrome_like_network` in `settings.json`, on by default),
and every kind of page request carries it, including scripts, fonts, XHR, workers and media.
On 39 of those bot-protected sites, loaded with each transport in turn, 5 now load (among them
zalando.no, lloydsbank.co.uk, elmueble.com) and 34 still show their block page, which then
depends on other signals. On 24 sites that loaded cleanly in that crawl, loaded twice with each
transport in turn, both reach `complete` alike (46 and 45 of 48 loads, median 3.3 and 2.9 s, the
same images). With this transport the browser reports itself as Chrome 145 (rustls: 143). It
trusts Mozilla's root certificates, the Windows certificate store and `SSL_CERT_FILE`, and fetches
an intermediate certificate a server leaves out, as Chrome does. A live Twitch channel used to
stop at 2 s in 9 of 16 loads with this transport (a streamed video segment came in at about
16 KB/s while the page was busy); since that fix it plays in 6 of 6 loads, 22-27 s of video in
45 s, as with rustls (21-23 s). The engine fixes from that
run are listed in [engine/README.md](engine/README.md). On 100 sites that had thrown exceptions, old
and new builds run side by side (6 workers each) give 603-695 exceptions before and 140 after; the
share of pages that reach `complete` did not change (single runs vary by about 10%).

Gaps the crawl found and that are fixed since: synchronous `XMLHttpRequest` ran asynchronously,
iframes were never painted and laid out at 300x150 (which also hid closed shadow roots such as
Cloudflare Turnstile's), `document.all` was missing, faces of unused font families were fetched, and
all tabs shared one engine thread. Still open: bot walls that remain with Chrome's fingerprint, YouTube's
stream refusal, and layout cost: layout is not incremental, so a page that
inserts nodes one at a time (theverge.com fills its ad slots so, as in Chromium) pays a full
layout of about 0.7 s each. The CSS cascade is no longer what costs: on a synthetic page of 9,000
nodes it takes about 15 ms of a 300 ms layout, the rest goes to building the box tree, shaping
text and taffy. A running CSS animation of only `transform` or `opacity` (a loading spinner)
no longer causes a layout per frame: on a page of 3,000 rows with one spinner a frame costs about
45 ms instead of 370 ms. Other animated properties still cost a full layout per frame. On 23 slow sites, loaded by the build before these fixes and the build
after them in turn (2 rounds, one site per process, with other builds running on the machine),
the clear changes are per site: nova.rs completes in about 8 s in both rounds (before: never) and
theguardian.com in 3 s instead of 10 s. The overall count, 35 of 46 loads reaching `complete`
against 31, is within the run-to-run noise.

## Limits

- Obscura is a young, independent engine: long-tail CSS, some Web APIs, and
  font rasterisation differ from Chromium, and heavy sites may render incompletely.
- Printable keys reach the page as text input (`Input.insertText`), so pages that listen for
  `keydown` on letters (games, some editors) won't see them.
- Each tab runs on its own engine thread (its own CDP connection; all share one live profile;
  a tab a page opened shares its opener's),
  so a page that computes for long holds up only its own tab: with one tab running an endless
  loop, or a timer that computes 90% of the time, another tab answers in 4-9 ms. Background tabs
  are hidden to their page and throttled as in Chrome: animation frames wait, and timers of a tab
  without playing sound wake at most once a second. With 25 tabs (one third plain
  pages, one third test pages with timers and a playing video, one third local pages) a command
  to an idle tab took at most 9 ms, against up to 3.6 s when all tabs shared one thread; earlier
  runs with real sites in a third of the tabs used about 150 MB per tab. Closing tabs releases
  their players, sound and threads; about 280 MB stayed
  committed 20 s after closing 50 tabs. The program runs on the Windows segment heap
  (`rbrowser.manifest`): with the default heap, freed video buffers stayed committed in its
  segments, and after closing 4 MediaSource video tabs memory came back to the start level only now
  and then (up to 300 MB). Now 16 rounds of 4 video tabs end at 111-115 MB every round, start 99 MB.
- Debug builds abort inside V8 at startup (`table->address(index) == table->address(encoded_index)`); use `--release`.
- Not built yet: favicons, downloads, history, the menu, find-in-page, zoom, cursor shapes
  from the page, and text selection copy.
