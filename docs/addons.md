# Add-ons & Userscripts

rBrowser implements a subset of the WebExtensions API for **content scripts** and **userscripts**.

Install add-ons from the puzzle button (`Ctrl+Shift+A`) via *Install from file* (`.xpi`, `.zip`, `.crx`, `.user.js`) or *Install unpacked folder*, by dropping files onto the window, or by passing a path on the command line:

```powershell
rbrowser.exe path\to\addon.xpi
```

Changes apply on the next navigation (*Reload all tabs*).

## Supported APIs

| Area | Supported |
| --- | --- |
| `content_scripts` | `matches`, `exclude_matches`, `exclude_globs`, `js`, `css`, `run_at`, `all_frames` |
| `runtime` | `id`, `getURL`, `getManifest`, `sendMessage`, `onMessage` |
| `storage` | `local`, `sync` (kept on disk, apart from each other), `session` (until rBrowser closes): `get`, `set`, `remove`, `clear`, `onChanged` |
| `i18n` | `getMessage` (numbered and named placeholders), `getUILanguage`, `__MSG_*__` in manifests |
| Add-on files | Served from `https://<id>.ext.rbrowser.invalid/` via `runtime.getURL` |
| Userscripts | `@match`, `@include`, `@exclude`, `@exclude-match`, `@run-at`, `@noframes`, `GM_getValue`, `GM_setValue`, `GM_deleteValue`, `GM_listValues`, `GM_addStyle`, `GM_openInTab`, `GM_xmlhttpRequest` (plain `fetch`), `GM_info`, `GM.*`, `unsafeWindow` |

Both callback (`chrome.*`) and promise (`browser.*`) styles are supported.

## Not Yet Supported (Tier 4)

- Background pages and service workers
- Browser toolbar popups (`browser_action`)
- `runtime.connect`
- `tabs.*` other than `create`
- `webRequest`, `contextMenus`, `scripting` / `tabs.executeScript`

## Security Model

Content scripts currently execute in the page's JavaScript world because Obscura does not yet provide isolated worlds. Each tab loader holds a random secret and ignores add-on bridge calls without it, preventing pages from reading or writing add-on storage directly. However, a hostile page can still monkey-patch built-in prototypes (`Array.prototype`, DOM methods) seen by content scripts, and add-on files served from the reserved origin can be fetched by any page.
