# Architecture

rBrowser compiles [Obscura](https://github.com/h4ckf0r0day/obscura)'s Rust/V8 engine directly into `rbrowser.exe`. There is no Chromium and no separate engine executable. The one exception is opt-in: a tab the user moves to the real Edge engine is a WebView2 child window (`src/edge_view.rs`).

```text
+------------ rbrowser.exe ----------------------------------------+
| egui UI thread   -- 1 CDP connection per tab -->  Obscura engine |
| tabs, toolbar,   <-- screencast frames ---------  thread per tab |
| input forwarding     (loopback WebSocket)         (V8, DOM, CSS) |
+------------------------------------------------------------------+
```

## Process & Thread Model

- **UI thread (`eframe` / `egui` on `wgpu`)**: renders the frameless dark Proton window (`src/theme.rs`), tab strip, toolbar, bookmarks bar, add-ons dialog, and latest frame texture per tab.
- **CDP transport (`src/cdp.rs`)**: speaks the Chrome DevTools Protocol over a `127.0.0.1` WebSocket bound to an ephemeral port with a random per-process bearer token.
- **Engine threads (`engine/obscura/crates/obscura-cdp`)**: each tab runs on its own engine thread and CDP connection. Windows opened via `window.open` without `noopener` share their opener's engine thread (matching Chrome's shared event loop). `noopener` windows, `target=_blank` links, and `target=_blank` form POSTs open as independent tabs on their own thread.
- **Background tab throttling**: hidden tabs emit `visibilitychange`, pause `requestAnimationFrame`, and throttle timers without playing audio to once per second. Idle tabs respond in 4 to 9 ms alongside a tab computing 90% of the time.

## Rendering & Composited Video

- Pages rasterize in `obscura-render` (Taffy layout + cosmic-text shaping + tiny-skia paint) and arrive over `Page.startScreencast`.
- With `rbrowserComposite: true`, `<video>` elements backed by a Windows Media Foundation player layer (`media/`) are left transparent in the page frame; the UI draws video frames directly beneath the page without re-rasterizing it.
- Videos inside iframes or under CSS `opacity`/`transform` layers fall back to normal page painting.
- A `SourceBuffer` keeps at most 150 MB of video and 12 MB of audio (Chromium limits), evicting buffered data more than 10 s behind the playhead.

## Memory Management

- `rbrowser.manifest` opts the executable into the Windows segment heap so freed video buffers return to the OS promptly.
- Inactive background tabs unload after `unload_tabs_after_minutes` (default `15`), preserving title and last frame until selected again. Active tabs and tabs with playing media are never unloaded.
- See [engine/README.md](../engine/README.md) for the full list of embedded Obscura changes.
