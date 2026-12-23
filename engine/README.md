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
- **Network runtime for page HTTP** (`obscura-net` `client.rs` `net_runtime`, `runtime.rs`
  render loads): connections and image/font loads run on the `obscura-net` threads, not the
  page thread (a document body is still read by the navigation, so a cancelled one keeps it). A 2 s layout or script no longer stalls every request of the page, and
  a finished load gives back its concurrency permit at once. The engine workspace enables
  reqwest `http2`, which `http2_max_header_list_size` needs (only the app enabled it).
- **Render-resource permits** (`ops.rs` `RenderResourceFetcher::fetch`): the 16 transfer
  permits cover the transfer only. An intercepted image or font waits for the client's answer
  without one, so all paused loads reach the client in one round trip, not 16 per round trip.
- **Document activity generations** (`runtime.rs` `set_dom`): each document's activity
  generation starts from its own process-wide base instead of 0. A screencast that saw 0 on a
  bot-check page never painted the document the page's reload brought in.
- **Primary session** (`dispatch.rs` `primary_session`): a navigation the page starts itself,
  its background events and intercepted requests go to a screencasting or explicitly attached
  session, not to whichever of it and the managed `{id}-session` the HashMap gave first.
- **Restated custom properties** (`css.rs` `apply_internal`): an element whose `--x`
  declarations only repeat the inherited plain values shares its parent's map instead of
  cloning it.
