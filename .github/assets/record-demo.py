"""Compose rBrowser's 1080p walkthrough GIF, fast WebP hero demo, and screenshot cards.

Usage:
    python .github/assets/record-demo.py <captures-dir>

Expects <captures-dir>/{docsrs,wikipedia,guardian,github}/capture.png captured at
1920x982 (1920x1080 minus 98 px rBrowser Proton Dark chrome).
"""

from __future__ import annotations

import math
import sys
from pathlib import Path
from PIL import Image, ImageDraw, ImageFont

# Exact palette from src/theme.rs (Firefox dark Proton theme)
PANEL_BG = (0x2B, 0x2A, 0x33)
FIELD_BG = (0x1C, 0x1B, 0x22)
POPUP_BG = (0x42, 0x41, 0x4D)
BORDER = (0x52, 0x52, 0x5E)
ACTIVE_TAB = (0x42, 0x41, 0x4D)
TEXT = (0xFB, 0xFB, 0xFE)
MUTED = (0xB5, 0xB5, 0xC4)
ACCENT = (0x00, 0xDD, 0xFF)
INDIGO = (0x7C, 0x5C, 0xFF)
WARN = (0xFF, 0xBD, 0x4F)

LIGHT_PANEL = (0xF2, 0xF4, 0xF8)
LIGHT_BORDER = (0xD5, 0xDC, 0xE8)
LIGHT_TEXT = (0x1C, 0x1B, 0x22)
LIGHT_ACCENT = (0x00, 0x77, 0x99)

W, H = 1920, 1080
TAB_H = 34
NAV_H = 38
BM_H = 26
CHROME_H = TAB_H + NAV_H + BM_H  # 98 px
PAGE_H = H - CHROME_H            # 982 px

TABS = [
    ("docs.rs/serde/latest/serde/", "serde - Rust"),
    ("en.wikipedia.org/wiki/Rust_(programming_language)", "Rust - Wikipedia"),
    ("www.theguardian.com/europe", "The Guardian"),
    ("github.com/arumes31/rbrowser", "arumes31/rbrowser"),
]

BOOKMARKS = ["docs.rs", "Wikipedia", "The Guardian", "GitHub", "MDN", "Lobsters"]


def load_font(size: int, bold: bool = False) -> ImageFont.FreeTypeFont | ImageFont.ImageFont:
    candidates = (
        ["C:/Windows/Fonts/segoeuib.ttf", "C:/Windows/Fonts/arialbd.ttf", "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf"]
        if bold
        else ["C:/Windows/Fonts/segoeui.ttf", "C:/Windows/Fonts/arial.ttf", "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"]
    )
    for path in candidates:
        if Path(path).exists():
            return ImageFont.truetype(path, size)
    return ImageFont.load_default()


FONT_SM = load_font(13)
FONT_SM_B = load_font(13, bold=True)
FONT_MD = load_font(15)
FONT_MD_B = load_font(15, bold=True)
FONT_XS = load_font(11, bold=True)


def ease_in_out(t: float) -> float:
    return 0.5 - 0.5 * math.cos(math.pi * max(0.0, min(1.0, t)))


def load_page(path: Path) -> Image.Image:
    im = Image.open(path).convert("RGB")
    if im.width != W:
        new_h = max(PAGE_H, round(im.height * W / im.width))
        im = im.resize((W, new_h), Image.Resampling.LANCZOS)
    if im.height < PAGE_H:
        canvas = Image.new("RGB", (W, PAGE_H), (255, 255, 255))
        canvas.paste(im, (0, 0))
        return canvas
    return im


def draw_cursor(draw: ImageDraw.ImageDraw, x: int, y: int) -> None:
    pts = [
        (x, y),
        (x, y + 26),
        (x + 6, y + 20),
        (x + 11, y + 30),
        (x + 15, y + 28),
        (x + 10, y + 18),
        (x + 18, y + 18),
    ]
    draw.polygon([(px + 2, py + 2) for px, py in pts], fill=(0, 0, 0, 120))
    draw.polygon(pts, fill=(255, 255, 255), outline=(20, 20, 28))


def draw_chrome(
    frame: Image.Image,
    active_idx: int,
    url_text: str,
    url_focused: bool = False,
    blocked_count: int = 0,
    shield_open: bool = False,
    tab_count: int = 4,
) -> None:
    d = ImageDraw.Draw(frame, "RGBA")
    # Tab strip
    d.rectangle([0, 0, W, TAB_H], fill=FIELD_BG)
    tab_w = 240
    for i in range(tab_count):
        tx = 8 + i * (tab_w + 4)
        is_active = i == active_idx
        if is_active:
            d.rounded_rectangle([tx, 4, tx + tab_w, TAB_H], radius=6, fill=ACTIVE_TAB)
            d.rectangle([tx + 12, 4, tx + tab_w - 12, 6], fill=ACCENT)
        else:
            d.rounded_rectangle([tx, 5, tx + tab_w, TAB_H - 2], radius=6, fill=(43, 42, 51, 160))
        # Colored favicon dot
        dot_color = [ACCENT, INDIGO, (255, 189, 79), (80, 210, 160)][i % 4]
        d.ellipse([tx + 12, 13, tx + 24, 25], fill=dot_color)
        d.text((tx + 32, 10), TABS[i][1], font=FONT_SM_B if is_active else FONT_SM, fill=TEXT if is_active else MUTED)
        # Close x
        d.text((tx + tab_w - 20, 9), "x", font=FONT_SM, fill=MUTED)
    # New tab + button
    plus_x = 12 + tab_count * (tab_w + 4)
    d.text((plus_x + 8, 8), "+", font=FONT_MD_B, fill=MUTED)
    # Window buttons (min / max / close)
    for idx, sym in enumerate(["-", "[]", "x"]):
        bx = W - (3 - idx) * 44
        if idx == 2:
            d.rectangle([bx, 0, bx + 44, TAB_H], fill=(0, 0, 0, 0))
        d.text((bx + 17, 9), sym, font=FONT_SM, fill=TEXT)

    # Navigation toolbar
    ny = TAB_H
    d.rectangle([0, ny, W, ny + NAV_H], fill=PANEL_BG)
    for i, sym in enumerate(["<", ">", "R"]):
        bx = 12 + i * 32
        d.rounded_rectangle([bx, ny + 6, bx + 26, ny + 32], radius=4, fill=(207, 207, 216, 22))
        d.text((bx + 9, ny + 9), sym, font=FONT_SM_B, fill=TEXT if i != 1 else MUTED)

    # Address bar
    ax0, ax1 = 120, W - 156
    d.rounded_rectangle(
        [ax0, ny + 5, ax1, ny + 33],
        radius=6,
        fill=FIELD_BG,
        outline=ACCENT if url_focused else BORDER,
        width=2 if url_focused else 1,
    )
    # Lock badge + URL
    d.ellipse([ax0 + 12, ny + 14, ax0 + 22, ny + 24], outline=(80, 210, 160), width=2)
    d.text((ax0 + 32, ny + 10), f"https://{url_text}", font=FONT_MD, fill=TEXT)
    if url_focused:
        tw = int(d.textlength(f"https://{url_text}", font=FONT_MD))
        cx = min(ax1 - 12, ax0 + 34 + tw)
        d.line([(cx, ny + 10), (cx, ny + 28)], fill=ACCENT, width=2)
    # Bookmark star inside right end
    d.text((ax1 - 26, ny + 9), "*", font=FONT_MD_B, fill=ACCENT if active_idx == 0 else MUTED)

    # Toolbar right icons: shield, bookmarks, addons
    rx = ax1 + 14
    shield_bg = (82, 82, 94, 255) if shield_open else (207, 207, 216, 26)
    d.rounded_rectangle([rx, ny + 6, rx + 38, ny + 32], radius=5, fill=shield_bg)
    d.polygon(
        [(rx + 19, ny + 10), (rx + 28, ny + 13), (rx + 28, ny + 20), (rx + 19, ny + 28), (rx + 10, ny + 20), (rx + 10, ny + 13)],
        fill=(0, 221, 255, 60),
        outline=ACCENT,
    )
    if blocked_count > 0:
        d.rounded_rectangle([rx + 21, ny + 4, rx + 40, ny + 17], radius=6, fill=INDIGO)
        d.text((rx + 25, ny + 4), str(blocked_count), font=FONT_XS, fill=TEXT)

    d.rounded_rectangle([rx + 48, ny + 6, rx + 78, ny + 32], radius=5, fill=(207, 207, 216, 22))
    d.text((rx + 56, ny + 9), "B", font=FONT_SM_B, fill=TEXT)
    d.rounded_rectangle([rx + 86, ny + 6, rx + 116, ny + 32], radius=5, fill=(207, 207, 216, 22))
    d.text((rx + 94, ny + 9), "A", font=FONT_SM_B, fill=TEXT)

    # Bookmarks bar
    by = TAB_H + NAV_H
    d.rectangle([0, by, W, by + BM_H], fill=PANEL_BG)
    d.line([(0, CHROME_H - 1), (W, CHROME_H - 1)], fill=BORDER, width=1)
    bx = 16
    for i, bm in enumerate(BOOKMARKS):
        col = [ACCENT, INDIGO, WARN, (80, 210, 160), (255, 132, 139), ACCENT][i % 6]
        d.ellipse([bx, by + 7, bx + 10, by + 17], fill=col)
        d.text((bx + 16, by + 5), bm, font=FONT_SM, fill=TEXT)
        bx += int(d.textlength(bm, font=FONT_SM)) + 44

    # Ad-blocker shield popup
    if shield_open:
        px, py = rx - 252, ny + NAV_H + 4
        pw, ph = 300, 164
        d.rounded_rectangle([px + 4, py + 8, px + pw + 4, py + ph + 8], radius=10, fill=(0, 0, 0, 110))
        d.rounded_rectangle([px, py, px + pw, py + ph], radius=10, fill=POPUP_BG, outline=BORDER, width=1)
        d.text((px + 18, py + 16), "Ad Blocker  (EasyList + EasyPrivacy)", font=FONT_SM_B, fill=TEXT)
        d.line([(px + 16, py + 44), (px + pw - 16, py + 44)], fill=BORDER, width=1)
        d.rounded_rectangle([px + 18, py + 56, px + 36, py + 74], radius=4, fill=ACCENT)
        d.text((px + 46, py + 56), "Block ads and trackers", font=FONT_SM, fill=TEXT)
        d.text((px + 18, py + 92), f"Blocked on this page: {blocked_count} requests", font=FONT_SM_B, fill=ACCENT)
        d.rounded_rectangle([px + 18, py + 122, px + 148, py + 148], radius=5, fill=(207, 207, 216, 36))
        d.text((px + 30, py + 126), "Off for this site", font=FONT_SM, fill=TEXT)
        d.rounded_rectangle([px + 160, py + 122, px + pw - 18, py + 148], radius=5, fill=(207, 207, 216, 36))
        d.text((px + 178, py + 126), "Update lists", font=FONT_SM, fill=TEXT)


def compose_frame(
    page: Image.Image,
    active_idx: int,
    url_text: str,
    scroll_y: int = 0,
    cursor: tuple[int, int] | None = None,
    url_focused: bool = False,
    blocked_count: int = 0,
    shield_open: bool = False,
) -> Image.Image:
    frame = Image.new("RGB", (W, H), FIELD_BG)
    sy = max(0, min(scroll_y, max(0, page.height - PAGE_H)))
    crop = page.crop((0, sy, W, sy + PAGE_H))
    frame.paste(crop, (0, CHROME_H))
    draw_chrome(frame, active_idx, url_text, url_focused=url_focused, blocked_count=blocked_count, shield_open=shield_open)
    if cursor is not None:
        d = ImageDraw.Draw(frame, "RGBA")
        draw_cursor(d, cursor[0], cursor[1])
    return frame


def make_card(page: Image.Image, url: str, dark: bool, out_path: Path) -> None:
    cw, ch = 900, 560
    bar_h = 36
    bg = PANEL_BG if dark else LIGHT_PANEL
    border = BORDER if dark else LIGHT_BORDER
    fg = TEXT if dark else LIGHT_TEXT
    accent = ACCENT if dark else LIGHT_ACCENT
    card = Image.new("RGB", (cw, ch), bg)
    d = ImageDraw.Draw(card)
    d.rectangle([0, 0, cw, bar_h], fill=FIELD_BG if dark else (232, 236, 244))
    for i, c in enumerate([(255, 107, 107), (255, 189, 79), (80, 210, 160)]):
        d.ellipse([14 + i * 18, 12, 24 + i * 18, 22], fill=c)
    d.rounded_rectangle([84, 7, cw - 20, bar_h - 7], radius=5, fill=bg, outline=border, width=1)
    d.text((98, 10), f"https://{url}", font=FONT_SM, fill=fg)
    d.rectangle([0, bar_h - 2, cw, bar_h], fill=accent)
    shot_h = ch - bar_h
    scaled = page.crop((0, 0, W, min(page.height, round(W * shot_h / cw)))).resize((cw, shot_h), Image.Resampling.LANCZOS)
    card.paste(scaled, (0, bar_h))
    d.rectangle([0, 0, cw - 1, ch - 1], outline=border, width=1)
    card.save(out_path, "WEBP", quality=84, method=6)


def main() -> None:
    if len(sys.argv) != 2:
        raise SystemExit("Usage: python .github/assets/record-demo.py <captures-dir>")
    src = Path(sys.argv[1])
    out_dir = Path(".github/assets")
    out_dir.mkdir(parents=True, exist_ok=True)

    pages = {
        "docsrs": load_page(src / "docsrs" / "capture.png"),
        "wikipedia": load_page(src / "wikipedia" / "capture.png"),
        "guardian": load_page(src / "guardian" / "capture.png"),
        "github": load_page(src / "github" / "capture.png"),
    }

    # Save light/dark screenshot cards
    for key, idx in [("docsrs", 0), ("wikipedia", 1), ("guardian", 2), ("github", 3)]:
        make_card(pages[key], TABS[idx][0], dark=True, out_path=out_dir / f"shot-{key}-dark.webp")
        make_card(pages[key], TABS[idx][0], dark=False, out_path=out_dir / f"shot-{key}-light.webp")

    frames: list[Image.Image] = []
    durations: list[int] = []

    def add(im: Image.Image, ms: int) -> None:
        frames.append(im)
        durations.append(ms)

    # Scene 1: docs.rs landing + cursor move + scroll
    add(compose_frame(pages["docsrs"], 0, TABS[0][0], cursor=(960, 420), blocked_count=2), 900)
    for k in range(1, 5):
        t = ease_in_out(k / 4)
        add(compose_frame(pages["docsrs"], 0, TABS[0][0], scroll_y=int(260 * t), cursor=(int(960 - 120 * t), int(420 + 60 * t)), blocked_count=2), 180)
    add(compose_frame(pages["docsrs"], 0, TABS[0][0], scroll_y=260, cursor=(360, 18), blocked_count=2), 450)

    # Scene 2: switch to Wikipedia tab + address bar typing reveal
    wiki_url = TABS[1][0]
    for k in range(1, 5):
        partial = wiki_url[: max(8, int(len(wiki_url) * k / 4))]
        add(compose_frame(pages["wikipedia"], 1, partial, url_focused=True, cursor=(420 + k * 45, 52), blocked_count=0), 220)
    add(compose_frame(pages["wikipedia"], 1, wiki_url, cursor=(740, 380), blocked_count=0), 1100)

    # Scene 3: switch to The Guardian + click ad-blocker shield popup
    add(compose_frame(pages["guardian"], 2, TABS[2][0], cursor=(640, 18), blocked_count=18), 420)
    add(compose_frame(pages["guardian"], 2, TABS[2][0], cursor=(1796, 54), blocked_count=18), 520)
    add(compose_frame(pages["guardian"], 2, TABS[2][0], cursor=(1796, 54), blocked_count=18, shield_open=True), 1700)

    # Scene 4: switch to GitHub repo tab
    add(compose_frame(pages["github"], 3, TABS[3][0], cursor=(880, 18), blocked_count=4), 400)
    add(compose_frame(pages["github"], 3, TABS[3][0], cursor=(1040, 420), blocked_count=4), 1500)

    # Save full 1920x1080 GIF (1080p)
    gif_frames = [f.convert("P", palette=Image.Palette.ADAPTIVE, colors=96, dither=Image.Dither.NONE) for f in frames]
    gif_path = out_dir / "demo.gif"
    gif_frames[0].save(
        gif_path,
        save_all=True,
        append_images=gif_frames[1:],
        duration=durations,
        loop=0,
        optimize=True,
    )

    # Save crisp 1200x675 animated WebP (<1 MB) for fast hero rendering
    webp_frames = [f.resize((1200, 675), Image.Resampling.LANCZOS) for f in frames]
    webp_path = out_dir / "demo.webp"
    webp_frames[0].save(
        webp_path,
        "WEBP",
        save_all=True,
        append_images=webp_frames[1:],
        duration=durations,
        loop=0,
        quality=72,
        method=4,
    )

    print(f"GIF: {gif_path} {gif_frames[0].size} {gif_path.stat().st_size:,} bytes ({len(frames)} frames, {sum(durations)/1000:.1f}s)")
    print(f"WEBP: {webp_path} {webp_frames[0].size} {webp_path.stat().st_size:,} bytes")
    for p in sorted(out_dir.glob("shot-*.webp")):
        print(f"CARD: {p.name} {p.stat().st_size:,} bytes")


if __name__ == "__main__":
    main()
