<div align="center"><a name="readme-top"></a>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/assets/banner-dark.svg">
  <img alt="rBrowser - Native Windows desktop browser in Rust with Obscura's engine compiled in-process" src=".github/assets/banner-light.svg" width="100%">
</picture>

**Native Windows desktop browser in Rust with Obscura's engine compiled in-process.**

[Docs][docs-arch] &middot; [Engine][engine-readme] &middot; [Roadmap][roadmap] &middot; [Changelog][changelog] &middot; [Discussions][discussions]

[![Release][release-badge]][release-url]
[![CI][ci-badge]][ci-url]
[![License][license-badge]][license-url]
[![Platform][platform-badge]][release-url]
[![Rust][rust-badge]][rust-url]
[![Stars][stars-badge]][stars-url]

</div>

<p align="center">
  <a href=".github/assets/demo.gif">
    <img alt="rBrowser 1080p walkthrough across docs.rs, Wikipedia, The Guardian, and GitHub" src=".github/assets/demo.gif" width="100%">
  </a>
  <br>
  <sub>Composed from real 1920&times;1080 page captures &middot; <a href=".github/assets/demo.webp">Lightweight WebP demo</a> &middot; <a href=".github/assets/README.md">Regeneration script</a></sub>
</p>

<!-- Optional MP4 upload placeholder: drop a GitHub user-attachments MP4 link here if desired. -->

<details>
<summary><strong>Table of Contents</strong></summary>

- [Features](#features)
- [How It Works](#how-it-works)
- [Quick Start](#quick-start)
- [Installation](#installation)
- [Configuration](#configuration)
- [Documentation](#documentation)
- [Contributing](#contributing)
- [Community and Support](#community-and-support)
- [Star History](#star-history)
- [License](#license)

</details>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/assets/divider-dark.svg">
  <img alt="" src=".github/assets/divider-light.svg" width="100%">
</picture>

## Features

<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/assets/features-dark.svg">
  <img alt="rBrowser features: embedded Rust/V8 engine, isolated tab threads, Chrome-like TLS and HTTP/2, hardware Media Foundation video, built-in ad blocker, and add-ons/userscripts" src=".github/assets/features-light.svg" width="100%">
</picture>

<table>
  <tr>
    <td width="50%" valign="top">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset=".github/assets/shot-docsrs-dark.webp">
        <img alt="docs.rs rendered in rBrowser at 1920x982" src=".github/assets/shot-docsrs-light.webp" width="100%">
      </picture>
      <br><strong>Developer Docs</strong><br>
      Crisp rustdoc layout, aligned SVG toolbars, and baseline-matched search input icons.
    </td>
    <td width="50%" valign="top">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset=".github/assets/shot-guardian-dark.webp">
        <img alt="The Guardian Europe rendered in rBrowser at 1920x982" src=".github/assets/shot-guardian-light.webp" width="100%">
      </picture>
      <br><strong>Complex News Grids</strong><br>
      Full CSS Grid, aspect-ratio transfers, inline SVG sizing, and ad/tracker blocking via EasyList.
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset=".github/assets/shot-wikipedia-dark.webp">
        <img alt="Wikipedia Rust article rendered in rBrowser at 1920x982" src=".github/assets/shot-wikipedia-light.webp" width="100%">
      </picture>
      <br><strong>Dense Articles and Tables</strong><br>
      Sidebar TOC chevrons, infobox tables, typography, and real-world HTML rendered by Obscura.
    </td>
    <td width="50%" valign="top">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset=".github/assets/shot-github-dark.webp">
        <img alt="GitHub repository page rendered in rBrowser at 1920x982" src=".github/assets/shot-github-light.webp" width="100%">
      </picture>
      <br><strong>Modern Web Apps</strong><br>
      GitHub navigation, icons, repository trees, and interactive JS executed in-process on V8.
    </td>
  </tr>
</table>

Right-click a tab to make it identify as Chrome, Edge or Firefox, or to run that tab in the real Edge engine for sites rBrowser cannot show. See [docs/configuration.md][docs-config].

## How It Works

<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/assets/how-it-works-dark.svg">
  <img alt="Architecture flow: egui UI thread to loopback CDP WebSocket to per-tab Obscura engine thread to live composite output" src=".github/assets/how-it-works-light.svg" width="100%">
</picture>

1. The frameless `egui` UI thread sends input and navigation commands over a token-protected loopback CDP WebSocket (`127.0.0.1`), where `adblock-rust` filters requests.
2. Each tab runs its own embedded Obscura engine thread (V8, DOM, Taffy layout, cosmic-text, tiny-skia, and BoringSSL or rustls).
3. Screencast textures return to the UI while Windows Media Foundation draws playing `<video>` layers directly underneath without repainting the page.

## Quick Start

Run from a **Developer PowerShell for VS 2022** on Windows x64:

```powershell
git clone https://github.com/arumes31/rbrowser.git
cd rbrowser
$env:LIBCLANG_PATH = "C:\Program Files\LLVM\bin"
cargo run --release
```

Pass a URL or add-on file directly: `cargo run --release -- example.com`.

## Installation

<details open>
<summary><strong>Windows x64 from source (default: Chrome-like TLS / HTTP/2)</strong></summary>

Requirements: Rust toolchain from `rust-toolchain.toml` (MSVC), Visual Studio 2022 Build Tools (C++), LLVM (`libclang`), and CMake + NASM (bundled with Strawberry Perl) for BoringSSL.

```powershell
$env:LIBCLANG_PATH = "C:\Program Files\LLVM\bin"
$env:PATH = "C:\Strawberry\c\bin;$env:PATH"
cargo build --release
```

Binary output: `C:/cargo-target/rbrowser/release/rbrowser.exe` (set in `.cargo/config.toml` so V8 build links stay on the same drive as `CARGO_HOME`).

</details>

<details>
<summary><strong>Windows x64 from source (rustls only, no BoringSSL)</strong></summary>

Skip CMake and NASM by disabling the default `chrome-network` feature:

```powershell
$env:LIBCLANG_PATH = "C:\Program Files\LLVM\bin"
cargo build --release --no-default-features
```

</details>

<details>
<summary><strong>Prebuilt GitHub Releases (auto-updating)</strong></summary>

Every commit to `main` automatically builds and publishes a Windows x64 release on the [Releases][release-url] page with `rbrowser-windows-x64.exe`, a versioned `.zip` archive, and `checksums.txt`. Download `rbrowser-windows-x64.exe` (or extract the zip) and run it; the browser checks GitHub Releases for updates automatically, verifies SHA-256 and PE64 headers, and replaces itself on restart.

</details>

## Configuration

| Variable | Default | Required | Description |
| --- | --- | --- | --- |
| `RBROWSER_PROFILE` | `%LOCALAPPDATA%\rBrowser` | No | Profile folder path |
| `RBROWSER_RUSTLS` | unset | No | Use `rustls` instead of BoringSSL |
| `RBROWSER_TRACE` | unset | No | Log CDP traffic (`1` or `full`) |
| `LIBCLANG_PATH` | `C:\Program Files\LLVM\bin` | Build | `libclang` path for V8/bindgen |
| `CARGO_TARGET_DIR` | `C:/cargo-target/rbrowser` | Build | Cargo build output directory |

<details>
<summary><strong><code>settings.json</code> defaults and shortcuts</strong></summary>

First launch writes `<profile>/settings.json` with `unload_tabs_after_minutes: 15`, `keep_tabs_playing_media: true`, `keep_tabs_with_unsaved_forms: true`, `chrome_like_network: true`, `identify_as: "chrome"`, and `auto_update: true`. See [docs/configuration.md][docs-config] for full details and keyboard shortcuts.

</details>

## Documentation

- [Architecture][docs-arch] - process model, per-tab engine threads, composited video, segment heap
- [Add-ons & Userscripts][docs-addons] - supported WebExtension/GM APIs and security boundary
- [Website Compatibility][docs-compat] - 10,299-site crawl results, TLS transport, media playback
- [Configuration][docs-config] - profile layout, `settings.json`, ad blocker, shortcuts
- [Engine Changes][engine-readme] - detailed changelog of modifications inside `engine/obscura/`
- [Roadmap][roadmap] - long-term milestones and site scoreboard

<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/assets/divider-dark.svg">
  <img alt="" src=".github/assets/divider-light.svg" width="100%">
</picture>

## Contributing

Contributions are welcome. Read [CONTRIBUTING.md][contributing] for setup, testing, and PR conventions, or browse [good first issues][good-first-issues].

<a href="https://github.com/arumes31/rbrowser/graphs/contributors">
  <img alt="Contributors" src="https://contrib.rocks/image?repo=arumes31/rbrowser">
</a>

## Community and Support

- Ask questions or share compatibility findings in [GitHub Discussions][discussions].
- Report bugs or request features via [GitHub Issues][issues].
- Report security vulnerabilities privately per [SECURITY.md][security].

## Star History

<a href="https://star-history.com/#arumes31/rbrowser&Date">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/svg?repos=arumes31/rbrowser&type=Date&theme=dark">
    <img alt="Star History Chart" src="https://api.star-history.com/svg?repos=arumes31/rbrowser&type=Date" width="100%">
  </picture>
</a>

## License

Licensed under the [Apache License 2.0][license-url]. Embeds a fork of [Obscura][obscura-upstream] (Apache-2.0).

[release-badge]: https://img.shields.io/github/v/release/arumes31/rbrowser?style=flat-square&labelColor=black&logo=github&color=00ddff
[release-url]: https://github.com/arumes31/rbrowser/releases
[ci-badge]: https://img.shields.io/github/actions/workflow/status/arumes31/rbrowser/ci.yml?style=flat-square&labelColor=black&logo=githubactions&label=CI
[ci-url]: https://github.com/arumes31/rbrowser/actions/workflows/ci.yml
[license-badge]: https://img.shields.io/badge/license-Apache--2.0-00ddff?style=flat-square&labelColor=black&logo=apache
[license-url]: LICENSE
[platform-badge]: https://img.shields.io/badge/platform-Windows%20x64-7c5cff?style=flat-square&labelColor=black&logo=windowsterminal
[rust-badge]: https://img.shields.io/badge/Rust-2024%20edition-f74c00?style=flat-square&labelColor=black&logo=rust
[rust-url]: rust-toolchain.toml
[stars-badge]: https://img.shields.io/github/stars/arumes31/rbrowser?style=flat-square&labelColor=black&logo=github&color=00ddff
[stars-url]: https://github.com/arumes31/rbrowser/stargazers
[docs-arch]: docs/architecture.md
[docs-addons]: docs/addons.md
[docs-compat]: docs/compatibility.md
[docs-config]: docs/configuration.md
[engine-readme]: engine/README.md
[roadmap]: docs/ROADMAP.md
[changelog]: CHANGELOG.md
[contributing]: CONTRIBUTING.md
[security]: SECURITY.md
[discussions]: https://github.com/arumes31/rbrowser/discussions
[issues]: https://github.com/arumes31/rbrowser/issues
[good-first-issues]: https://github.com/arumes31/rbrowser/labels/good%20first%20issue
[obscura-upstream]: https://github.com/h4ckf0r0day/obscura
