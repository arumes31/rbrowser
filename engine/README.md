# engine/obscura

A fork of [Obscura](https://github.com/h4ckf0r0day/obscura) at commit
`d379fd9ce23bf2dc57e27361a075b3d3b53ffa36`, Apache License 2.0 (see `obscura/LICENSE`).
rBrowser embeds it as its page engine.

Changes against upstream are kept small so upstream fixes can be merged:

Every change is marked with an `rbrowser:` comment.

- **Media playback** (`obscura-js/src/media.rs`, `js/bootstrap.js`): a real `HTMLMediaElement`
  (load algorithm, events, clock, seeking, `<source>` selection), `MediaSource`/`SourceBuffer`,
  `TimeRanges`, `MediaError` and blob: URLs for a MediaSource. Decoding is the embedder's: it
  installs a `MediaBackend` (rBrowser: Media Foundation). Pictures reuse the canvas surface path;
  `<video>` surfaces paint like a canvas bitmap with `object-fit: contain`.
- **Fetch destination `Media`** (`ops.rs`): media bytes go to the decoder, never to script, so a
  no-cors cross-origin `<video src>` can be read.
- **Parser-created media** (`obscura-browser/src/page.rs`): `<video>`/`<audio>` in the HTML start
  loading before DOMContentLoaded.
- **Script fetches on a network runtime** (`ops.rs`): `send()` and the body read run on two
  threads of their own; on the page thread they stalled while V8 or paint ran (5 s instead of 0.3 s).
- **Screencast** (`obscura-cdp`): autonomous frames take at most half of the page thread (the next
  frame waits as long as the last one took), and when only video pictures changed, just their
  rect is rasterized into the previous frame (`op_surface_damage`).

- **`importScripts` in workers** (`js/bootstrap.js`): workers run on the page thread, so imports
  are fetched first (string literals before the run, other URLs by restarting it). Twitch's player
  worker starts with `importScripts`.
- **Media `src` after the attribute cache** (`Element.setAttribute`): the load ran before the
  cache of a created element was updated, so the first `src` on a new `<video>` did nothing.
- **Composited video** (`obscura-render` paint, `obscura-cdp` screencast, `media.rs`): with
  `Page.startScreencast {rbrowserComposite: true}` a video tied to a player layer
  (`op_media_layer`) is left transparent in the frame, and the frame lists where
  (`rbrowserLayers`). Frames stay in memory as RGBA (`take_raw_screencast_frame`, no JPEG).
  New pictures of such a video cause no raster; the window draws them from the player. Videos
  in iframes or inside opacity/transform layers keep painting into the page.
- **fetch bodies** (`bootstrap.js` `_fetch`, `ops.rs` `op_fetch_url`): a `ReadableStream` request
  body is read whole and sent (YouTube gzips its API requests that way; it went out as
  `[object Object]`). A POST/PUT without a body carries `Content-Length: 0` (googlevideo
  answered 411). CORS credential errors name the status and headers received.
- **EventTarget** (`bootstrap.js`): its own interface (it was an alias of `Node`), above
  `Node`, `XMLHttpRequestEventTarget` and the end of `window`'s prototype chain, and the only
  holder of `addEventListener`/`removeEventListener`/`dispatchEvent`, which pick each target's
  original implementation. Pages that keep or wrap these methods (YouTube's ShadyDOM threw
  `this.node.__shady_dispatchEvent is not a function` on window) reach every target.
- **Frame scripts while the page runs** (`obscura-browser` `page.rs`, `obscura-js` `runtime.rs`):
  a child frame's external script is fetched by a task the page owns, so a CDP command that
  preempts the turn (a screencast ack, many per second) no longer drops and restarts it. While
  it loads, frames queued behind it do not stop the page's timers and fetch callbacks, and the
  pump parks on the fetch instead of spinning. On YouTube the page froze for 15 s to over a
  minute behind Google's sign-in iframe; the later stream refusal has another cause.
- **Inserted external scripts carry their URL** (`obscura-js` `ops.rs` `op_execute_classic_script`,
  `bootstrap.js`): a `<script src>` added by page code ran as an anonymous script, so its stack
  frames read `<anonymous>:2:24` and `eval at <anonymous> (:3:22)` where browsers show the
  response URL (after redirects). Inline scripts keep the document base. Google's BotGuard reads
  these stacks; the YouTube stream refusal persists without this being the cause.
