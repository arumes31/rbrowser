# Configuration

## Profile Folder

Persistent state lives in `%LOCALAPPDATA%\rBrowser` (override with `RBROWSER_PROFILE`):

| File / Folder | Purpose |
| --- | --- |
| `settings.json` | User settings, created with defaults on first launch |
| `bookmarks.json` | Saved bookmarks and imported folders |
| `extensions/` | Installed add-ons and userscripts, and what they stored |
| `storage/` | Per-origin cookies and `localStorage` |
| `adblock/` | Downloaded EasyList and EasyPrivacy filter lists (refreshed weekly) |
| `lock`, `open-request.*` | Keep one rBrowser per profile: a second start hands its address or add-on file to the running window |

`%LOCALAPPDATA%\rBrowser\fonts` is a cache of links to the system fonts, whatever the profile. Do not put files there.

## Environment Variables

| Variable | Default | Required | Description |
| --- | --- | --- | --- |
| `RBROWSER_PROFILE` | `%LOCALAPPDATA%\rBrowser` | No | Override the profile directory path |
| `RBROWSER_RUSTLS` | unset | No | Force rustls transport instead of BoringSSL (`chrome-network`) |
| `RBROWSER_TRACE` | unset | No | Log CDP traffic (`1` = truncated, `full` = complete payloads) |
| `LIBCLANG_PATH` | `C:\Program Files\LLVM\bin` | Build only | Path to `libclang` for V8/bindgen builds |
| `CARGO_TARGET_DIR` | `C:/cargo-target/rbrowser` | Build only | Override output directory (keep on the same drive as `CARGO_HOME`) |

## `settings.json`

```json
{
  "unload_tabs_after_minutes": 15,
  "keep_tabs_playing_media": true,
  "keep_tabs_with_unsaved_forms": true,
  "chrome_like_network": true,
  "auto_update": true
}
```

Set `unload_tabs_after_minutes` to `0` to disable automatic background tab unloading.
Set `auto_update` to `false` to disable background update checks against GitHub Releases (manual checks stay available under **Bookmarks → Check for updates**).

## Ad Blocker

- Uses Brave's [adblock-rust](https://github.com/brave/adblock-rust) engine with EasyList and EasyPrivacy.
- Lists are downloaded on first start rather than bundled due to their licenses (GPL-3 / CC BY-SA).
- Click the shield icon in the address bar to toggle blocking globally, disable it for the current site, or update lists.
- Site-specific cosmetic hiding rules (`##`) are injected as CSS after navigation. Generic hiding rules and scriptlets (`##+js`) are not applied.

## Keyboard Shortcuts

| Action | Shortcut |
| --- | --- |
| New tab / close tab | `Ctrl+T` / `Ctrl+W` |
| Switch tabs | `Ctrl+Tab` / `Ctrl+Shift+Tab` |
| Focus address bar | `Ctrl+L` or `F6` |
| Back / forward | `Alt+Left` / `Alt+Right` |
| Reload | `F5` or `Ctrl+R` |
| Bookmark current page | `Ctrl+D` |
| Toggle bookmarks bar | `Ctrl+Shift+B` |
| Open add-ons manager | `Ctrl+Shift+A` |
