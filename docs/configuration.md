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
| `edge/` | Cookies, logins and cache of tabs in the real Edge engine |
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
  "identify_as": "chrome",
  "auto_update": true
}
```

Set `unload_tabs_after_minutes` to `0` to disable automatic background tab unloading.
Set `auto_update` to `false` to disable background update checks against GitHub Releases (manual checks stay available under **Bookmarks → Check for updates**).
Set `identify_as` to `"chrome"`, `"edge"` or `"firefox"`: the browser new tabs say they are. See below.

## Which browser a tab is

Right-click a tab:

- **Identify as Chrome, Edge or Firefox**: the page still runs in rBrowser's own engine, but the tab sends that browser's User-Agent, headers and TLS/HTTP2 handshake, and scripts see its `navigator` values. Tabs opened from the page stay the same browser. Tabs share their cookies. With `chrome_like_network: false` the handshake stays rBrowser's own. It is an imitation: a site that looks closely (at JavaScript engine details, for example) can still tell.
- **Use the real Edge engine**: this tab runs in Microsoft Edge (WebView2, part of Windows 11). For sites that do not work in rBrowser's engine. The ad blocker, add-ons and tab unloading do not work there, and its cookies and logins are separate, in `<profile>/edge/`. Chrome and Firefox offer no engine that another program can embed.

A change loads the page again and lasts until the tab is closed.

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
