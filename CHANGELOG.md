# Changelog

All notable changes to rBrowser are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
- Landing-page README with light/dark animated SVGs, 1080p walkthrough GIF, WebP hero demo, and real Obscura screenshot cards.
- Dedicated documentation guides under `docs/` (`architecture.md`, `addons.md`, `compatibility.md`, `configuration.md`).
- Community templates, `SECURITY.md`, `CONTRIBUTING.md`, `CODE_OF_CONDUCT.md`, root Apache-2.0 `LICENSE`, and GitHub Actions workflows.
- Optional `PROBE_WIDTH` and `PROBE_HEIGHT` overrides in `tests/zz_probe.rs`.

### Changed
- One rBrowser per profile: a second start hands its address or add-on file to the running window. Two at once overwrote each other's bookmarks, cookies and add-ons.
- Releases are tested before they are published, and CI also runs the UI, end-to-end, media, DOM and network tests.
- Quiet tabs wake up far less often.

### Fixed
- Add-ons: extensions with a translated name no longer replace each other, a broken update keeps the installed version, and `storage.sync` / `storage.session` are apart from `storage.local`.
- Sound continues on the new device when headphones are unplugged, and video plays without any sound device.
- Video: quality switches keep what is already buffered, `SourceBuffer.abort()` works, and broken streams neither hang nor stop the tab.
- `Ctrl+Shift+Tab` goes to the previous tab.
- Clicks in menus and the add-ons window no longer also hit the page below.
- Typing in the address bar survives page loads and closing other tabs; iframes no longer change the shown address; local paths and IPv6 addresses open instead of being searched.
- Pages are drawn again at the right scale after moving to a screen with another display scaling.
- `RBROWSER_RUSTLS` works in the real app; settings saved with a byte order mark are read.
- "Restart to update" saves the profile before the new version starts.
- Deferred signed `calc()` insets on `position: absolute` and `position: relative` elements and pseudos.
- Text baseline alignment for single-line `<input>` and `<select>` controls, plus UA `overflow: auto` on `<textarea>`.
- HTML `[popover]` UA hiding rule and live `:popover-open` pseudo-class synchronization across DOM, JS, and render.
- Exact `extra_px` compensation for `stacked_pct` flow siblings beside clearing floats.
- Ratio-only inline `<svg viewBox>` sizing from containing-block width and `text-indent` support on native `<input>` / `<textarea>` labels.
- Dynamic `<script src>` and form action URL resolution against `baseURI` in `about:blank` / `srcdoc` frames.

## [0.1.0] - 2026-12-26

### Added
- Native frameless Windows desktop UI (`egui`/`eframe` on `wgpu`) with dark Proton theme (`src/theme.rs`).
- Embedded Obscura Rust/V8 engine compiled in-process with per-tab engine threads and loopback CDP transport.
- Chrome-like TLS and HTTP/2 transport (`wreq`/BoringSSL) with optional `rustls`-only build (`--no-default-features`).
- Hardware video/audio playback (`MediaSource`, H.264/AAC) via Windows Media Foundation with composited video layers.
- Built-in ad blocker (`adblock-rust`, EasyList + EasyPrivacy, per-site toggle, cosmetic hiding).
- WebExtension content scripts and userscripts manager (`.xpi`, `.zip`, `.crx`, `.user.js`).
- Bookmarks bar, bookmark import (Chrome, Edge, Brave, Vivaldi, Chromium, Opera, Firefox, HTML), and automatic background tab unloading.
- Windows segment heap manifest (`rbrowser.manifest`) for deterministic MediaSource memory release.
