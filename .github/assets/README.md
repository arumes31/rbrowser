# rBrowser Visual Assets

All visuals in `.github/assets/` are self-hosted and optimized for GitHub Markdown rendering (no external banner generators, system fonts only, `prefers-reduced-motion` on every animated SVG).

## Contents

| File | Purpose |
| --- | --- |
| `banner-{light,dark}.svg` | Animated `1280x320` hero banner |
| `features-{light,dark}.svg` | Animated `1200x440` 3x2 feature grid |
| `how-it-works-{light,dark}.svg` | Animated `1200x220` 4-step flow diagram |
| `divider-{light,dark}.svg` | Animated `1200x8` gradient section rule |
| `social-preview.svg` | Source for `.github/social-preview.png` (`1280x640`) |
| `demo.gif` | Full `1920x1080` (1080p) walkthrough GIF of rBrowser |
| `demo.webp` | Fast `1200x675` animated WebP hero demo |
| `shot-*-{light,dark}.webp` | Real Obscura render screenshot cards (`900x560`) |
| `record-demo.py` | Regeneration script for `demo.gif`, `demo.webp`, and screenshot cards |

## Regenerating the 1080p Demo & Screenshot Cards

1. Build `zz_probe` in release mode and capture 4 pages at `1920x982` (1080p minus 98 px rBrowser chrome):

```powershell
cargo test --release --test zz_probe --no-run
$probe = (Get-ChildItem C:\cargo-target\rbrowser\release\deps\zz_probe-*.exe | Sort-Object LastWriteTime -Descending | Select-Object -First 1).FullName

$sites = @(
  @{ name = "docsrs"; url = "https://docs.rs/serde/latest/serde/"; secs = 5 },
  @{ name = "wikipedia"; url = "https://en.wikipedia.org/wiki/Rust_(programming_language)"; secs = 6 },
  @{ name = "guardian"; url = "https://www.theguardian.com/europe"; secs = 8 },
  @{ name = "github"; url = "https://github.com/arumes31/rbrowser"; secs = 6 }
)
foreach ($s in $sites) {
  $out = "$env:TEMP\rbrowser-demo\$($s.name)"
  New-Item -ItemType Directory -Force -Path $out | Out-Null
  $env:PROBE_OUT = $out
  $env:PROBE_URL = $s.url
  $env:PROBE_SECS = $s.secs
  $env:PROBE_WIDTH = 1920
  $env:PROBE_HEIGHT = 982
  & $probe --ignored --nocapture
}
```

2. Compose `demo.gif` (1080p), `demo.webp`, and `shot-*-{light,dark}.webp`:

```powershell
python .github/assets/record-demo.py "$env:TEMP\rbrowser-demo"
```

## Regenerating `.github/social-preview.png`

Render `.github/assets/social-preview.svg` at `1280x640` with headless Chromium:

```bash
chromium --headless --no-sandbox --disable-gpu --window-size=1280,640 \
  --screenshot=.github/social-preview.png file:///$(pwd)/.github/assets/social-preview.svg
```

Then upload `.github/social-preview.png` under **GitHub -> Settings -> General -> Social preview**.

## Optimizing SVGs

Run `svgo` with animation preservation (`preset-default` minus `minifyStyles`/`cleanupIds` conflicts) and keep every asset under `1 MB`.
