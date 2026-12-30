# Changelog

All notable changes to rBrowser are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
- Landing-page README with light/dark animated SVGs, 1080p walkthrough GIF, WebP hero demo, and real Obscura screenshot cards.
- Dedicated documentation guides under `docs/` (`architecture.md`, `addons.md`, `compatibility.md`, `configuration.md`).
- Community templates, `SECURITY.md`, `CONTRIBUTING.md`, `CODE_OF_CONDUCT.md`, root Apache-2.0 `LICENSE`, and GitHub Actions workflows.
- Right-click a tab to make it identify as Chrome, Edge or Firefox (`identify_as` in `settings.json` sets the default), or to run it in the real Edge engine.
- Optional `PROBE_WIDTH` and `PROBE_HEIGHT` overrides in `tests/zz_probe.rs`.

### Security
- A page can no longer read other sites by forging its origin or using odd fetch modes, open popups without a real click, or receive messages meant for another site.
- Hostile CSS, SVG, selectors, console output and stored data can no longer use up all memory and end the browser.

### Changed
- One rBrowser per profile: a second start hands its address or add-on file to the running window. Two at once overwrote each other's bookmarks, cookies and add-ons.
- Releases are tested before they are published, and CI also runs the UI, end-to-end, media, DOM and network tests.
- The address bar searches with Google instead of DuckDuckGo.
- Quiet tabs wake up far less often.
- Release builds work again on GitHub's current Windows image, and pull requests that touch them build the shipped version.

### Fixed
- Add-ons: extensions with a translated name no longer replace each other, a broken update keeps the installed version, and `storage.sync` / `storage.session` are apart from `storage.local`.
- Sound continues on the new device when headphones are unplugged, and video plays without any sound device.
- Video: quality switches keep what is already buffered, `SourceBuffer.abort()` works, and broken streams neither hang nor stop the tab.
- `Ctrl+Shift+Tab` goes to the previous tab.
- Clicks in menus and the add-ons window no longer also hit the page below.
- Typing in the address bar survives page loads and closing other tabs; iframes no longer change the shown address; local paths and IPv6 addresses open instead of being searched.
- Pages are drawn again at the right scale after moving to a screen with another display scaling.
- `RBROWSER_RUSTLS` works in the real app; settings saved with a byte order mark are read.
- The `sec-ch-ua` header and `navigator.userAgentData` list the brands in the order Chrome uses, and a changed User-Agent applies to its own tab instead of all tabs.
- "Restart to update" saves the profile before the new version starts.
- Pages: `background` with position and colour in any order, `@import` with `layer` or `;` in the URL (Google Fonts), `inherit`, percent opacity, icons with framework attributes, iframe error pages, `_top`/`_parent` links, search forms, canvas `drawImage`, workers, and duplicate ids.
- Network: answers that stream longer than 30 seconds are no longer cut off, an unread download stops filling memory, one broken cookie no longer blocks a whole site, and cookies, redirects, repeated headers and non-ASCII headers follow the standards.
- Input: Enter presses the focused button or link, a page can cancel Enter, and Delete removes a whole emoji.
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
