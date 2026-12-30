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
  `raw_screencast_frames_waiting` counts frames not taken yet (leak checks in `tests/zz_soak.rs`).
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
- **HTTP/2 header lists** (`obscura-net/src/client.rs`, `obscura-js/src/ops.rs`): up to 256 KiB
  like Chrome; hyper's 16 KiB default reset responses with large CSP headers (gemini.google.com).
- **HTMLDocument, XPathEvaluator** (`bootstrap.js`): the live document is an `HTMLDocument`;
  `XPathEvaluator`, `XPathExpression` and `document.createExpression` wrap `document.evaluate`;
  `navigator.serviceWorker.getRegistration` exists. Found by the 10,000-site crawl.
- **customElements.define** (`bootstrap.js`): the "definition is running" guard covers only
  reading the class, so an upgrade's `connectedCallback` may define further elements.
- **new on a custom element class** (`bootstrap.js`): `new C()` for a defined element creates
  that element; it was a node without a name, so `attachInternals` threw (colab.research.google.com).
- **Classic script encoding** (`obscura-net/src/encoding.rs`, `page.rs`, `bootstrap.js`): BOM, then
  the Content-Type charset, then the `charset` attribute, then the document's encoding; scripts of Shift_JIS pages without a
  charset were decoded as UTF-8 and threw SyntaxErrors. The engine workspace's reqwest gets `http2`.
- **navigator.appName/appCodeName/vendorSub** (`bootstrap.js`): "Netscape", "Mozilla", "".
- **Token list setters** (`bootstrap.js`): `link.sizes`, `relList` and `output.htmlFor` forward an
  assignment to their attribute, `source.sizes` is a string; strict-mode code threw (24tv.ua).
- **Members on their interface** (`bootstrap.js`): 354 members Chrome keeps on a specific
  interface (`HTMLScriptElement.prototype.src`, `HTMLInputElement.prototype.disabled`, ...) are
  mirrored there from the shared prototype the engine defines them on; `navigator`'s members move
  to `Navigator.prototype` (`Object.keys(navigator)` is empty, as in Chrome). Scripts that wrap
  these descriptors threw on undefined (patreon.com, rbc.ua, skechers.com, hse.de).
- **Own intrinsics** (`bootstrap.js`): the bootstrap scope keeps the original `Map`, `Set`,
  `WeakMap`, `WeakSet`, `WeakRef` and `Promise`, so a page replacing them with polyfills does not
  break attributes, events and animation frames (work24.go.kr).
- **Globals** (`bootstrap.js`): `SVGAnimatedString`, `WebKitCSSMatrix` and `WebKitMutationObserver`.
- **Event, File, Request and Response fields as prototype accessors** (`bootstrap.js`): the
  fields stay own data properties of each instance, but `Event.prototype`, `MouseEvent.prototype`,
  `File.prototype`, `Request.prototype`, `Attr.prototype` etc. also carry accessors for them, so code that takes
  `Object.getOwnPropertyDescriptor(Event.prototype, 'type').get` works (Shopify's exit
  interstitial, Transcend airgap.js). `Event.prototype.cancelBubble`; `SubmitEvent.submitter`
  and `ClipboardEvent.clipboardData` from the init dictionary; `requestSubmit` fires a
  `SubmitEvent`. The fields live in symbol slots behind per-field compiled accessors; measured cost against the old
  own-property fields: about +0.1 µs per `new Event`, +1.8 µs per `new MouseEvent` (16 fields), +20 ns
  per field read in a cold loop. `Object.keys(event)` no longer lists the fields, as in Chrome.
- **More event interfaces** (`bootstrap.js`): `NavigateEvent`, `NavigationDestination` and
  `NavigationCurrentEntryChangeEvent` next to `window.navigation`; `SecurityPolicyViolationEvent`,
  `CloseEvent`, `PageTransitionEvent`, `FormDataEvent` and `DragEvent` with their init fields.
- **Engine attribute methods** (`bootstrap.js`): reflected properties and other internal paths
  call the engine's own `setAttribute`/`getAttribute`/`removeAttribute`/`hasAttribute`, captured
  at the end of the bootstrap, not the page's patched `Element.prototype` methods. Consent
  managers (Osano) patch `setAttribute` to assign `el.src`, which recursed through the engine's
  `src` setter (comfrt.com, flickr.com, slideshare.net: "Maximum call stack size exceeded").
- **Net error names** (`obscura-net` `net_error_code`, `obscura-cdp`): `Network.loadingFailed`
  carries Chrome's `net::ERR_*` name of the cause (`ERR_NAME_NOT_RESOLVED`,
  `ERR_CONNECTION_TIMED_OUT`, `ERR_CERT_AUTHORITY_INVALID`, `ERR_HTTP2_PROTOCOL_ERROR`, ...);
  every failure used to be `net::ERR_FAILED`.
- **Missing intermediate certificates** (`obscura-net/src/tls.rs`, Windows): when webpki finds
  no issuer, the Windows verifier decides, which fetches the intermediate from the AIA URL as
  Chrome does (ncert.nic.in, njp.gov.pk failed with `UnknownIssuer`). Same provider, versions,
  roots and ALPN as reqwest's own config; not used when `SSL_CERT_FILE`/`SSL_CERT_DIR` are set.
- **Close-delimited bodies without close_notify** (`client.rs` `read_reqwest_body_into`): an
  HTTP/1.0 or `Connection: close` body with no length that ends with the connection is complete even when the server
  skips TLS close_notify, as in Chrome (cmjornal.pt failed with "error decoding response body").
- **reqwest `http2` feature** in the engine workspace, as in the rBrowser build (the engine's own
  `obscura-net` tests did not compile without it).
- **Script URL of inserted scripts** (`bootstrap.js` `_executeClassicScript`, `ops.rs`
  `op_execute_classic_script`): a script-inserted external script compiles under its response
  URL like a parser script, so `Error.stack` and exceptions name it (Turnstile's api.js
  reported `<anonymous>`); inline code keeps the document base.
- **Frame scripts while the page runs** (`obscura-browser` `page.rs`, `obscura-js` `runtime.rs`):
  a child frame's external script is fetched by a task the page owns, so a CDP command that
  preempts the turn (a screencast ack, many per second) no longer drops and restarts it. While
  it loads, frames queued behind it do not stop the page's timers and fetch callbacks, and the
  pump parks on the fetch instead of spinning. On YouTube the page froze for 15 s to over a
  minute behind Google's sign-in iframe; the later stream refusal has another cause.
- **Window prototype chain, isSecureContext** (`bootstrap.js`): `window`'s first prototype is
  `Window.prototype` (`[object Window]`), then `WindowProperties`, then `EventTarget.prototype`.
  `isSecureContext` (https, wss, file, about and localhost) and `crossOriginIsolated` (false) exist.
- **document.forms, images, links, scripts are HTMLCollections** (`bootstrap.js`): named access
  works, so ASP.NET WebForms' `theForm = document.forms['form1']` finds `<form id="form1">`
  (jugandoonline.com.ar threw reading 'submit' of undefined).
- **captureEvents/releaseEvents** (`bootstrap.js`): the legacy no-ops on `document` and `window`.
- **Tabs on their own threads** (`dispatch.rs`, `server.rs`): the server already ran each CDP
  connection on its own thread; rBrowser now opens one connection per tab. Target ids are unique
  in the process (a static counter), so the embedder routes by them, and
  `OBSCURA_CDP_SHARED_PROFILE=1` makes every connection use one live context (cookies,
  localStorage, IndexedDB) instead of a copy merged back when the connection closes.
  `save_shared_profile()` writes that profile at once; rBrowser calls it on exit, since a process
  that ends does not close its open tabs' connections (before, only a closed connection saved).
- **Stealth transport on every request path** (`wreq_client.rs`, `page.rs`, `context.rs`):
  rBrowser builds with `stealth`. Three gaps showed up when every request kind was measured
  against a ClientHello logger:
  - wreq requests ran on the page thread's runtime. A synchronous XHR blocked on a connection that
    thread drives and timed out after 30 s, and long layouts stalled requests. They now run on
    `net_runtime`, as the rustls client's do.
  - Parser-inserted classic scripts were always fetched with the rustls client. They now use the
    stealth client, like stylesheets and modules.
  - The rustls client of a stealth context blocked trackers no matter what `OBSCURA_BLOCK_TRACKERS`
    said. It now honours `OBSCURA_BLOCK_TRACKERS=0`, as the wreq client does.

  Measured: document, frames, CSS, images, fonts, classic and module scripts, fetch, sync and async
  XHR, workers and media all carry Chrome's JA4 (`t13d1516h2_8daaf6152771_d8a2da3f94cd`) and
  HTTP/2 fingerprint. WebSocket and EventSource open over the same client (see below).
- **Certificates on the stealth transport** (`wreq_client.rs` `stealth_cert_store`,
  `fetch_missing_intermediates`): wreq trusted only the Mozilla roots. It failed on servers that
  leave out their intermediate certificate (incomplete-chain.badssl.com, ncert.nic.in), which the
  rustls client completes through the Windows verifier, and `SSL_CERT_FILE` replaced the Mozilla
  roots instead of adding to them, so setting it broke every public site. The store now holds the
  Mozilla roots, the Windows ROOT store and `SSL_CERT_FILE`/`SSL_CERT_DIR`. A handshake that fails
  for want of an issuer reads the server's leaf once per host (a HEAD request without cookies on an
  unverified connection with the same Chrome handshake), follows its plain-http caIssuers URLs,
  keeps each fetched certificate that signed the one below it and is not self-signed, and retries
  on a client rebuilt with them, as Chrome does. Repairs run one at a time; a request that failed
  meanwhile, or a client built before the repair, rebuilds and retries with what was fetched. A fetched certificate is only a candidate issuer: chain building must still end at a
  trusted root (tested: an intermediate under an untrusted root, and a self-signed certificate
  behind the URL, both stay rejected). Expired, misnamed, self-signed and untrusted-root
  certificates on badssl.com are still rejected.
- **New windows** (`bootstrap.js`, `ops.rs` `op_open_window`, `server.rs`, `target.rs`):
  `window.open` returned `null` and did nothing, and `target=_blank` links navigated the page
  itself. Both now queue a new window, which the server opens as a target whose
  `Target.targetCreated` names the page as `openerId` (as Chrome reports popups). A window needs
  transient user activation (5 s after a trusted click or key press) and consumes it, so scripts
  cannot open windows on their own; only http(s) and about:blank open. Links naming a child frame
  load in that frame. GET forms with `target=_blank` (or a name no frame has) open their
  submission in a new window the same way. The window is a target of the opener's connection, so
  it shares the opener's thread. POST forms with such a target open the window at about:blank
  and submit there (`op_open_window_post`, `target.rs` createTarget with `__method`), urlencoded
  and multipart; they used to submit in place. A multipart body (`__bodyBase64`, `__contentType`)
  was dropped by `page.rs` navigate, so it arrived as a GET; it is now sent as the document request.
  The new window started the request from its own about:blank (`Sec-Fetch-Site: none` or
  `cross-site`, no Referer, `Origin: null`), which CSRF checks reject; the popup now carries the
  opener's URL (`__initiator`), and `Page::navigate_from_document_request_by` sends the request
  as the opener's. Links and `window.open` windows load the same way (Referer and
  Sec-Fetch-Site of the opener; they had none), unless noreferrer (`rel`, `referrerpolicy=no-referrer`
  or the `window.open` feature), which `PendingPopup::referrer` carries. shortcut: noreferrer drops
  the initiator too, so Sec-Fetch-Site says none where Chrome says same-origin or cross-site.
  A body over 8 MiB still opens on the opener's thread: as base64 in `Page.windowOpen` it would
  pass the 16 MiB WebSocket frame limit and end the opener's connection.
- **Form controls by name** (`bootstrap.js`, after `HTMLFormElement`): `form.email`, `form[0]` and
  `this.form.q` were undefined, so scripts that fill or read a form that way threw. A proxy between
  `HTMLFormElement.prototype` and `Element.prototype` now answers keys no member has from
  `form.elements` (several controls of one name give a collection with a radio `value`).
  shortcut: members win over control names (Chrome lets `<input name=submit>` shadow `submit`),
  `in` does not see names, and past names, `img` elements and names starting with `_` are not
  looked up. `document.login` (named forms, embeds, objects, images and iframes) works the same
  way with a proxy under `Document.prototype`; only names window named access already tracks reach
  the tree walk, so a missing member such as `document.webkitFullscreenElement` costs a set lookup.
  Measured: a member read through either proxy costs ~150 ns more, and live YouTube, Twitch and
  The Verge made ~2,200 such reads in 40 s.
- **YouTube's app shell rendered** (`bootstrap.js`): the watch page stayed a grey skeleton under a
  playing video (no title, channel, comments or related videos) because `ytd-app` kept
  `disable-upgrade`. Two engine faults stopped YouTube's `appLoad`. ShadyDOM sets
  `window.ShadowRoot` to its `ShadyRoot`, whose roots are plain fragments, and the engine's
  `instanceof ShadowRoot` checks read that global, so inserting one threw `HierarchyRequestError`;
  `ShadowRoot` is now a binding of the bootstrap like `Map` and `Set`. And tag-specific getters
  without a setter on the shared Element prototype (`labels`, `options`, `elements`, `control`,
  `files`, `sandbox`, `contentDocument`, `contentWindow`, `sheet`, `validity`, `willValidate`,
  `validationMessage`) threw on assignment in strict code where Chrome makes an own property
  (Polymer binds `labels` on a custom element); other elements now get the own property.
  shortcut: `classList` and `outerHTML` still have no setter.
- **YouTube's text and consent dialog** (`bootstrap.js`): with the shell up, every Polymer-bound
  text (video title, channel, the EU consent dialog) stayed empty. Three faults:
  - polymer-resin classifies a binding on a custom element with `name in
    document.createElement("polyresinuncustomized")`; the engine's shared Element prototype had
    `text`, `value`, `src` and 80 more tag-specific members, so resin found no contract and wrote
    `"zClosurez"`. Those members now sit on a prototype only the named HTML interfaces inherit;
    custom, unknown, plain HTMLElement and SVG elements lack them, as in Chrome.
  - `cloneNode` and `importNode` did not upgrade defined custom elements before returning, so
    Polymer's bindings after stamping became own data properties that shadowed the components'
    accessors. They now upgrade like Chrome's CEReactions (template contents and other documents
    excepted).
  - ShadyDOM gives events a prototype with a getter-only `target`; dispatch's store between
    listeners threw. Dispatch writes `target`/`currentTarget`/`eventPhase` through the engine's
    setters.
  shortcut: the tag-member prototype sits where Chrome has HTMLElement.prototype (Element.prototype
  here), so `Object.getPrototypeOf(HTMLDivElement.prototype) === HTMLElement.prototype` is false.
- **Percentage heights under deferred cyclic flex widths** (`obscura-render` `dom.rs`):
  `resolve_inline_percentage_heights` ran before `resolve_deferred_flex_inline_sizes`, when a
  deferred cyclic percentage width was still `0`, pinning descendant `height: 100%` elements at
  `0` (YouTube related-video thumbnails were 1 px tall). Both branches of `layout_dom_once` now
  re-run it (and recompute layout only when a height actually changes) after deferred cyclic
  widths resolve.
- **AVIF decoding** (`obscura-render` `Cargo.toml`, `lib.rs`, `paint.rs`, `obscura-net`
  `client.rs`): YouTube serves `Content-Type: image/avif` for related-video thumbnails regardless
  of the `Accept` header, so images stayed undecoded and `visibility: hidden`. `obscura-render`
  now decodes AVIF stills with pure-Rust `avif-decode` (`rav1d`) and reads header dimensions via
  `imagesize` (`heif`), caches AVIF without the `avis` sequence brand as static rasters, and
  advertises `image/avif` in `source_type_supported` and image `Accept` headers (JPEG-XL remains
  excluded). shortcut: AVIF dimensions come from the `ispe` box without a full AV1 decode, and
  each uncached decode creates a `rav1d` decoder with `available_parallelism()` threads.
- **Shadow-scope lookup and derived-layout fast paths** (`obscura-dom` `tree.rs`,
  `obscura-render` `dom.rs`): YouTube's watch-page icons appear only once `yt.scheduler` drains
  its ~20 cards, which stalled while retained layouts took 140-400 ms each. `Node` now caches its
  containing `shadow_root` (making `containing_shadow_root` O(1)) and `DomTree` exposes
  `has_connected_shadow_roots()`. `obscura-render` adds `first_document_element`,
  `for_each_rendered_child` (no per-node `Vec` when no connected shadow roots exist), skips
  `script`/`style`/`title`/`template` and `display: none` subtrees in `document_needs_emoji_font`,
  computes each node's transform once and omits `None` entries in `resolve_clip_rects`, shares a
  single `rendered_descendants` list across `derived_layout_state`/`scroll_tree_in`/`sticky_layout_with_geometry_in`,
  and replaces per-node `HashMap`s there with dense `Vec`s plus empty-style early exits. In a
  30 s live YouTube `V8 --prof` + `/MAP` profile, `containing_shadow_root` (2.5%) and
  `text_may_need_emoji_font` (0.5%) dropped out of the top 30 symbols; 2-round wall-clock A/B was
  noisy (~140-340 ms/layout, still dominated by `SipHash` on `NodeId` maps and `str::split`).
- **Fast engine-ID maps, container-query index, and layout allocation trims** (`obscura-render`
  `Cargo.toml`, `lib.rs`, `css.rs`, `dom.rs`, `inline.rs`, `paint.rs`): adds `rustc-hash = "2"`
  (already in both lockfiles) and exports `FxHashMap`/`FxHashSet`/`NodeMap`/`NodeSet` for
  engine-assigned opaque integer IDs (`NodeId`, `taffy::NodeId`, `usize`) while keeping SipHash
  for all author-controlled string keys and preserving external `&HashMap` signatures
  (`layout_dom_with_images`, `layout_dom_with_resources`, `accessibility_styles_without_layout`,
  `resolve_scroll_state*`). Adds a separate `ContainerQueryIndex` on `Stylesheet` and
  `PseudoRuleMap` so `has_container_queries` is O(1) and `node_matches_container_query_rule` skips
  non-container rules and `class`/attribute splits. Makes `Stylesheet::apply_internal` generic
  over `AsRef<str>` so `cascade_node_style` passes borrowed `Vec<&str>` classes (and
  `retained_style_plan` diffs borrowed `HashSet<&str>`). Guards shadow walks in `cascade_walk`,
  early-exits `resolve_css_counters` when no counters exist, walks siblings directly without
  `tree.children()` allocations, removes tag `to_string()` in table helpers, shares
  `font_family`/`font_variation_settings`/`container_names` via `Rc` in `Inherited` with
  `collect_style_children` leaf skipping and a `settle_pseudo` guard, replaces `flat_map` in
  `build()` with a plain loop, and outlines `finalize_inline_taffy_node` /
  `finalize_built_taffy_node` with `#[inline(never)]` so 128-deep trees pass on the default 2 MB
  Windows debug stack. In a live YouTube `V8 --prof` + `/MAP` profile (`ytprof2` 13,913 ticks vs
  `ytprof3` 12,089 ticks), `RandomState::hash_one` (486 ticks) and
  `node_matches_container_query_rule` (110 ticks) vanished from the top 35, `Sip13Rounds::write`
  fell 288->112 (-61%), `HashMap<NodeId>::insert` fell 215->121 (-44%), `DomTree::children` fell
  192->99 (-48%), `SplitWhitespace` fell 480->330 (-31%), `layout_dom_once` fell 637->508 (-20%),
  and `cascade_node_style` fell 131->91 (-31%); in 2-round live YouTube 25 s A/B, `r2-new` reached
  all 20 lockups, all 10 dialog SVGs, and masthead `Sign in` within 25 s.
- **Functional percentage padding and Taffy block padding axis** (`obscura-render` `dom.rs`,
  vendored `taffy` `src/compute/block.rs`): YouTube's `#player-container-inner` uses
  `padding-top: calc(var(--ytd-watch-flexy-height-ratio)/var(--ytd-watch-flexy-width-ratio)*100%)`
  inside a flex column (`880 px` final width, `1248 px` pre-flex width), which left a 207 px
  vertical gap (`702 px` instead of `495 px`) and pushed the title off screen. `layout_dom_once`
  now preserves pure percentage `calc()` padding expressions via `functional_percentage_factor`
  in `style.padding_percent` (clamped at 0) so Taffy resolves them against the final flex/grid
  width. In addition, Taffy's `generate_item_list` passed `node_inner_size` (`Size<Option<f32>>`)
  to `padding().resolve_or_zero` and `border().resolve_or_zero`, resolving vertical percentage
  padding/border against parent height instead of width (900 * 0.5625 = 506 px in the unit test);
  it now passes `node_inner_size.width`. Verified with
  `functional_percentage_padding_resolves_against_final_flex_item_width` (both mutants caught:
  675 px and 506 px vs 450 px), `obscura-render` 700/2, and live YouTube post-consent probe
  (`#player-container-inner` and `<video>` both `[16, 68, 880, 495]` with `top: 0px`, revealing
  the title, avatar, Subscribe, actions, and description card inside the 1280x800 viewport).
- **Legacy form and document members** (`bootstrap.js`): a probe of 80 members against Chrome's
  values found `form.enctype`/`encoding`/`noValidate`/`acceptCharset`, `input.defaultChecked`,
  `fieldset.elements`, `element.dir`, `select.options` as an `HTMLOptionsCollection`
  (`selectedIndex`, `add`, `remove`) and `document.anchors`/`embeds`/`plugins`/`dir`/`designMode`/
  `lastModified` missing; they now exist, gated on their tag like the other shared `Element`
  members. shortcut: `designMode=on` does not make the document editable, `lastModified` is the
  current time, and `document.caretRangeFromPoint` and `window.find` are still missing.
- **Popups and their opener** (`bootstrap.js` `_OpenedWindow`, `ops.rs` `op_post_window_message`,
  `server.rs` `take_live_pending_popups`, `target.rs`, `dispatch.rs` `WindowLink`): `window.open`
  always returned `null`, which sign-in libraries read as a blocked popup, and the popup had no
  `window.opener`. Now `window.open` (unless `noopener`/`noreferrer`) returns a window with
  `postMessage`, `closed`, `close()`, `focus()` and a `location` that navigates the popup and reads
  its URL while same-origin. The popup's `window.opener` comes from an owned preload, so it
  survives redirects, and a script-opened tab may `close()` itself. The server routes messages
  only within a recorded opener/popup pair, checks `targetOrigin` against the receiver at
  delivery, pushes `closed` when either side's target closes and the popup URL after each change.
  Tested end to end in the app (open, redirect, post to opener, self-close). shortcut: no
  `document` access, no MessagePort transfer between tabs, named targets do not reuse an open
  window, and a popup opened after the opener navigated takes over an older popup's token.
  An embedder that sets `NOOPENER_WINDOWS_AS_EVENTS` gets windows the opener cannot reach
  (noopener, `_blank` links) as `Page.windowOpen` events instead, as Chrome reports them, and
  opens them as tabs on their own connection; CDP clients keep `Target.targetCreated`. A form
  POST into such a window carries its `Page.navigate` parameters (`__method`, `__body` or
  `__bodyBase64` and `__contentType`) in the event, and `server.rs` now takes a form body from an
  embedder's `Page.navigate` too. shortcut: private browser contexts still open on the opener's
  connection.
- **API surface checked against Chromium** (`bootstrap.js`): a member-by-member diff on a neutral
  page (Docker Chromium, fresh profile). Fixed so far: interface operations, attributes and
  constants are enumerable as in WebIDL (`for (k in document)` saw nothing). `Location`, `MediaCapabilities`,
  `Permissions`, `PermissionStatus` and `VideoPlaybackQuality` are real interfaces.
  `mediaCapabilities.decodingInfo` asks the decoder (as `MediaSource.isTypeSupported` does)
  instead of reporting every codec supported, and `encodingInfo` says unsupported, as there is no
  encoder. Still open: about 330 globals Chromium has (Web Audio nodes, CSS Typed OM, WebCodecs,
  Navigation API, TouchEvent and others), members that live on instances instead of prototypes
  (CanvasRenderingContext2D, WebSocket, DOMRect, Blob, `performance.now`), and every node's own
  enumerable `_nid` property, so `Object.keys(element)` is `["_nid"]` where Chromium gives `[]`.
  The reverse diff shows more: `Element.prototype` carries the members of every element type
  (`'value' in div` is true, and since members are enumerable `for (k in video)` lists `checked`
  or `href`), `HTMLElement` is not in an element's prototype chain, window-only handlers
  (`onhashchange`, `onpopstate`) sit on `document`, and `window` has own properties `0` to `49`.
- **Layout diagnostics** (`ops.rs` `LayoutDebug`): `RB_LAYOUT_DEBUG=1` prints every 2 s how many
  layouts ran, how many were retained or caused only by the animation clock, and their time;
  `RB_LAYOUT_DEBUG=2` also names each layout's style mutations (attribute, inserted node with its
  attributes, text). On theverge.com most layouts follow one inserted node (ad slots filled one by
  one) and each costs a full layout of about 0.7 s, since layout is not incremental.
- **Cheaper cascade** (`style.rs` `split_declarations`, `css.rs` `apply_internal`): declaration
  blocks split over bytes into a lazy iterator, lowercase names skip an allocation, and an element
  whose own custom properties equal its parent's (Tailwind's `*,::before,::after{--tw-*}`) shares
  the parent's map instead of rebuilding it. Layout of a saved Tailwind page went from 1.68 s to
  1.18 s (median, interleaved, `tests/zz_layout_bench.rs`); pages without such rules are unchanged.
- **Only used font families load** (`paint.rs` `load_font_sources`): with the cascade at hand the
  renderer fetches faces only for families an element, its `::before` or its `::after` uses, plus
  every face script added to `document.fonts`; each layout pass rescans, and pages with inline SVG
  text keep every face (resvg resolves those families itself). Before, unused faces were fetched after the used ones
  (an unused icon font with a redirect loop held huid.manakonline.in's load event).
- **Synchronous XMLHttpRequest** (`ops.rs` `op_fetch_url_sync`, `bootstrap.js` `#sendSync`):
  `open(method, url, false)` blocks `send()` until the response is complete; the page thread waits
  (`block_on`, bounded by `xhr.timeout` or two minutes) while the I/O runs on the network runtime,
  and the CORS preflight moved there too. When Fetch interception covers the URL the CDP server would
  have to answer on the blocked thread. An embedder can install `ops::set_sync_intercept_hook`:
  such a request then goes to that hook, which must resolve it before returning; rBrowser answers it
  with the same add-on and blocker rules as `Fetch.requestPaused`. Without a hook it stays
  asynchronous, as before.
- **iframes paint their documents** (`runtime.rs` `paint_child_frames`, `paint.rs`): before a page
  paints, each live child frame (fetched, srcdoc or blank, also inside shadow roots) is laid out and
  painted at its iframe's content box and drawn like a canvas bitmap, nested frames first. Before,
  iframes painted nothing at all. A frame document's mutations count in the page's activity
  generation, so the screencast repaints when they change.
- **iframe viewports follow their box** (`runtime.rs` `child_frame_viewports`, `frame.rs`,
  `page.rs` `sync_frame_viewports`): the frame pump gives each frame its iframe's content-box size
  from the current layout (without forcing one); a change updates `innerWidth`/`innerHeight`,
  re-evaluates media queries and fires `resize`. Frames used to keep 300x150 (or their size at load).
- **Replaced elements are inline** (`style.rs` `ua_style`): canvas, video, iframe, embed and object
  default to `display: inline` like img; as blocks, adjacent ones each took a line. Inline svg stays
  a block (its paint path assumes one).
- **document.all** (`ops.rs` `op_undetectable_object`, `bootstrap.js` `HTMLAllCollection`): a V8
  undetectable object (`typeof` is `"undefined"`, falsy) whose prototype Proxy serves indexes, names,
  `length`, `item` and `namedItem`. The v8 crate binds neither `MarkAsUndetectable` nor
  `SetCallAsFunctionHandler`, so both are linked by their mangled names. Calling `document.all(name)`
  returns undefined.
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
- **One font format at a time** (`obscura-render` `paint.rs` `load_font_sources`, `obscura-browser`
  `page.rs` CSS warmup, `runtime.rs`): an `@font-face` `src` list is tried in order; the next
  format is requested only after the current one fails, as in Chrome. The warmup and the renderer
  used to fetch every listed format at once (woff2, woff and ttf of the same font). A failed font
  load now triggers a new layout so the next format is found.
- **`NaNpx` and `infpx` are invalid** (`style.rs` `partition_declarations`, number parsing): Rust
  parses `NaN` and `inf` as floats, so `inset-inline-start: NaNpx` (Twitch writes it from failed
  arithmetic) laid a box out at x NaN. Such a declaration is now dropped when its rule or inline
  style is partitioned (once per rule, so the cascade does not pay for it; strings and `url()` are
  skipped), so an earlier valid one stays, and number parsing rejects non-finite values. The calc
  constant `infinity` resolves to 33554428px (Blink clamps the same way), so
  `border-radius: calc(infinity * 1px)` (Tailwind `rounded-full`) now applies; before, the
  infinite radius was rejected as not finite.
- **CSSOM rule edits keep retained styles** (`css.rs` `StylesheetDelta`, `StylesheetCache::take_delta`;
  `dom.rs` `RetainedStyleMutation::Stylesheet`; `ops.rs` `invalidate_cssom_render`): `insertRule` and
  `deleteRule` used to drop the prepared render, so every rule a page added (styled-components adds
  one per new component style) cost a full cascade. The cache now cuts the changed region of the
  sources at top-level rule boundaries, parses only that region, and recascades the elements a
  removed or added rule matches (selectors are matched against the current tree, so `:has()` and
  `nth-child` stay exact), with their subtrees and pseudo-elements. DOM mutations in the same batch
  are also planned against the removed rules, whose dependencies the new sheet no longer lists.
  `@media` blocks are allowed; any other at-rule, counters, or more than one changed source takes
  the full path, and so do loaded or removed external sheets that are not plain or exceed 256 KiB.
  `OBSCURA_RENDER_TIMING=1` prints the reason; `OBSCURA_STYLESHEET_ORACLE=1` compares every such
  retained prepare with a full one (`[stylesheet-oracle] styles_differ= rects_differ=`). On Twitch
  9 delta prepares in 25 s all matched; a delta prepare cascades in 7-14 ms instead of 55-80 ms.
- **`navigator.sendBeacon` sends** (`bootstrap.js`, `ops.rs` destination `Ping`): it returned
  `true` and sent nothing. It now POSTs through the page fetch path (cookies included, interception
  and the ad blocker see it as `Ping`), refuses non-HTTP(S) URLs with a `TypeError` and returns
  `false` above 64 KiB, as Chrome does; a FormData body is measured as the multipart body it is sent as.
- **Custom properties declared on every element** (`css.rs` `apply_internal`,
  `record_custom_property_source`, `DeclarationStreamFlags::only_custom_properties`): design systems
  declare hundreds of `--x: initial` / `--x: var(--y)` on `:root,:where(:root *)`, so each element
  cloned and re-resolved a 600-entry map, then substituted and parsed the same 182 declarations
  again in the property pass. An element whose custom declaration list equals the one its parent's
  map was built from now shares that map (no `@property` registrations, no `inherit`/`unset`/
  `revert` values), and rules made only of custom properties skip the property pass. The cascade
  of a saved nytimes.com page went from 5.3 s to 1.2 s; every style, custom property and box of
  its 5962 elements is unchanged.
- **1 ms timer resolution on Windows** (`runtime.rs` `raise_timer_resolution`): Windows wakes
  sleeping threads on a 15.6 ms tick, so the 16 ms frame timer took two ticks. `requestAnimationFrame`
  ran at 34 fps and a `setTimeout(0)` chain at 65 per second; IntersectionObserver tests failed when
  run alone. The first runtime calls `timeBeginPeriod(1)` for the life of the process (Chromium does so on AC
  power while short timers are pending, 4 ms on battery): 54-58 fps
  and about 200 timer turns per second.
- **Layout is the same on every run** (`dom.rs` `retain_reachable_boxes`, the right-float
  bar in the float builder): a bar made only of right floats (menu lists, `li { float:right }`)
  built every float, found no inline flow, and built them all again on the general path. The
  first copies stayed in the DOM-to-box map, and every reverse map built from it picked one of
  the two copies in HashMap order, so absolutely positioned boxes inside lost or gained their
  rects between two layouts of the same document (52 of ~4,500 rects on tgju.ir's snapshot).
  The bar now builds its floats only when it has inline flow, and after the box tree is built
  the map keeps only boxes the root reaches, for any other builder that falls back the same
  way. Snapshots of tgju.ir, nova and theverge.com give identical rects in five layouts each.
- **Container query passes recascade only what their rules reach** (`dom.rs` the pass loop in
  `layout_dom_with_web_fonts_pass_limit_and_query_seed`, the intrinsic-image loop in
  `layout_dom_once`): every pass after the first ran the whole cascade again, about 65 ms on
  theverge.com's snapshot. A pass can only change elements a conditional rule's selector matches,
  their subtrees and ancestor chains, so those and the nodes with animation state are cascaded
  and every other element keeps the previous pass's style (unless they are half the document, or
  with shadow sheets or style queries). Average cascade time per layout: theverge.com 76 to 37 ms,
  nova 295 to 65 ms (whole layout 619 to 409 ms). A full-cascade comparison on both snapshots and
  across the render suite (137 passes, reuse forced) found no differing style, rect, custom
  property, decision or animation state. It showed one older bug: a same-size image swap updates
  only the final layout's ratio, and a later layout from the query seed kept the first image's
  ratio. The intrinsic loop now also replaces a ratio it installed itself.
- **Custom properties are split once per rule** (`css.rs` `Rule::normal_custom`,
  `apply_internal`): for every element the cascade re-split the declaration text of each matched
  rule with custom properties and copied every `--x: value` pair into two new strings, then
  cloned the whole resolved map again as the environment for `var()` inside its own values.
  Rules now keep their custom declarations split at parse time, the element borrows them and
  allocates only when it builds a new map, and its own values are resolved against the map before
  any is written back. nytimes.com's snapshot (5,962 elements, 6,142 rules): full cascade 1.9 to
  2.4 s before, 1.08 to 1.31 s after (interleaved runs); styles, custom properties and rects are
  identical on it and on the theverge.com, nova and tgju.ir snapshots.
- **Stylesheet scans walk bytes** (`css.rs` `denest`, `invalidation_compounds`,
  `compound_local_name`, `split_selector_list`; `style.rs` `partition_declarations`): every rule
  body and selector was copied into a `Vec<char>` and rebuilt char by char. They now slice the
  source at ASCII delimiters, decoding a char only for the Unicode whitespace test, and the
  declaration stream is allocated once. The CSS of a YouTube watch page (3.2 MB, 25,736 rules),
  parsed again on every stylesheet change: 700 to 780 ms before, 550 to 620 ms after (interleaved
  runs). Rules, index and invalidation maps are identical on it, on the nytimes, theverge, nova and
  tgju styles and on a fixture with escapes, namespaces, Unicode whitespace and unclosed nested
  blocks.
- **Appended stylesheets continue the cached sheet** (`css.rs` `StylesheetCache::get_or_parse`,
  `Stylesheet::append_sources`, `ParseContinuation`): every stylesheet miss parsed all sources again,
  although pages that add `<style>` elements only append to them. The cache now keeps the parse
  state that crosses sources (rule order, layer names, winning `@keyframes`) and continues the
  cached sheet with just the new sources; edits elsewhere still parse in full. A YouTube watch
  page adds a few KB to 3.8 MB of CSS: such a miss took ~700 ms and now 4.7 ms live. A sheet still
  shared with a layout is cloned first (61 ms for 25,736 rules). Checked by a unit test that
  resumes after every source of a fixture with later `@keyframes`, `@layer`, `@property`,
  `@container` and pseudo-element rules, and by resuming after every source of the YouTube,
  theverge, tgju and nova styles: all equal to a full parse.
- **Surface-sized paint buffers are reused within a paint** (`paint.rs` `surface_mask`,
  `surface_pixmap`, `SurfaceBufferScope`): a clip mask is one byte per surface pixel and an opacity
  layer four, and each came from the system allocator as fresh pages that zeroing faults in, about
  0.47 M cycles per 1280x720 mask however small the clip (Twitch builds about 400 per frame, many of
  them for 1x1 and 94x15 clips). Masks evicted from the overflow clip cache and composited opacity
  layers hand their buffers back with the rows they wrote (a clip mask its clip rows, a layer its
  painted rows), and the next buffer of the same size zeroes only those rows: zeroing a whole cold
  1280x720 mask costs about 0.3 M cycles, as much as a fresh one. At most 4
  buffers and 16 MiB are kept, and only until the outermost paint call returns. Paint thread
  cycles per frame of saved 1280x720 pages (fastest of 10, two interleaved rounds), before, with
  reuse, and with row-only zeroing: Twitch 413-427 M, 254-301 M, 229-258 M; a Nova page 167-182 M,
  108-112 M, 97-101 M; YouTube 169-181 M unchanged by reuse, then 149-156 M; dell.com and
  theverge.com unchanged. Frame hashes of 10 saved pages unchanged.
- **Rectangular clip masks set their inside directly** (`paint.rs` `box_clip_mask`): every
  overflow clip, and every box with a clip and no radius, rasterized its rectangle through
  tiny-skia's anti-aliased path filler, about 0.56 M cycles for a 1000x500 clip on a 1280x720
  surface (0.08 M now). Whole pixels inside the rectangle are now set to full coverage directly,
  and only the four edge strips with partial coverage are filled by tiny-skia. A test compares
  20,000 random rectangles, fractional, half- and whole-pixel, partly off the surface, against one
  fill of the whole rectangle. On five saved pages (Twitch, YouTube, dell.com, theverge.com, a Nova
  page) the change is within noise: their clips are small, and the mask cost there was allocation
  (next entry). Frame hashes of 10 saved pages unchanged.
- **Opacity groups composite only where they painted** (`paint.rs` `composite_group_layer`):
  an element with `opacity < 1` paints into a viewport-sized layer, and `draw_pixmap` blended the
  whole layer back in tiny-skia's float pipeline, about 20 M cycles at 1280x720 however small the
  group (a button, a tooltip, or nothing at all). Only the rectangle holding its non-transparent
  pixels is blended now, and an empty group is skipped; outside it the layer is transparent, so the
  pixels are the same. Paint thread cycles per frame of a saved YouTube watch page at 1280x720
  (fastest of 10, two interleaved rounds): 274-284 M to 171-181 M; Twitch, dell.com, theverge.com
  and a Nova page within noise. The frame hashes of 10 saved pages are unchanged. A unit test
  compares against `draw_pixmap` of the whole layer on a translucent base.
- **Font caches outlive one layout** (`inline.rs` `FONT_CACHE_POOL`, `vendor/cosmic-text`
  `FontSystem::take_caches`): every layout builds a new `TextEngine` and with it a new
  `FontSystem`, so every layout loaded its fonts, matched every font request and shaped every text
  again; the shaped-run cache never outlived one layout. A dropped engine now leaves its loaded
  fonts, font matches, codepoint support and shaped runs to the next engine built from the same
  font database (the static base databases, or a cached web font set held by `Arc`, so its
  address cannot be reused); at most 4 per thread. Engines whose web fonts are not cached keep
  nothing. Twitch, 60 s, two interleaved rounds, per layout: text shaping in the box build 43-44 M
  to 13.4-13.8 M cycles, box build 67-70 M to 31-32 M, the whole layout 272-279 M to 218-226 M.
  Checked by a unit test (another database takes nothing, a measured width matches the cold one), a
  mutation check, and identical pixels for a cold and two pooled paints of 9 saved pages.
- **Invalidation noting allocates less** (`css.rs` `note_compound_dependencies`,
  `invalidation_compounds`, `InvalidationMap::push`): compounds are slices of the selector instead
  of copies, a key is copied only when it is new, and compounds of ASCII names, `.` and `#` only
  (`.a.b`, `div#x`) are read from the bytes instead of a char vector. Checked by a unit test, a
  mutation check and a fingerprint of the whole invalidation map (every key, dependency, relational
  and structural entry, rule facts and flags) for Twitch's and YouTube's CSS and a fixture of escapes,
  namespaces, `:has()`/`:is()`/`:nth-child(of)`, nesting and malformed selectors, in both quirks
  modes: identical to the old build. Cold parse of YouTube's 25,739 rules, median of 7, three
  interleaved rounds: 490-538 ms to 458-478 ms; Twitch's 4,955 rules about equal (within noise).
- **One-value `margin` and `padding` parse their value once** (`style.rs` `margin_side`,
  `padding_side`): reset rules give every element `margin:0;padding:0`, and the shorthand parsed the
  same value for each of the four sides. The side is now parsed once and copied; the per-side rules
  are unchanged (an ignored padding value keeps the side and drops only its expression). Twitch,
  40 s, 200 cascades: margin 0.9-1.2 µs to 0.54-0.59 µs per declaration, padding 0.8-1.07 to
  0.45-0.47 µs, about 0.06 s per 40 s (~68k of each; per-declaration timing adds its own cost). Checked by a unit test against
  the longhands and fixed values, and a mutation check.
- **Repeated full stylesheet parses reuse rule texts** (`css.rs` `RULE_TEXT_MEMO`): from a document's
  second full parse on, compiled selectors and split declarations are kept by their text and reused
  by the next full parse, which then keeps only what it used. Both depend only on the text and the
  quirks mode, and a quirks change starts an empty memo. A page parsed in full once keeps no copy
  (YouTube parses each document in full once and then appends; The Verge parses 463 KB four times
  while loading, Twitch about 70 times a minute). Reparsing Twitch's dumped 790 KB of CSS fell from a median
  of about 131 ms to about 103 ms; every rule matched a cold parse in that benchmark.
- **Stylesheet parsing notes rules in linear time** (`css.rs` `InvalidationMap::push`,
  `mark_conservative`): each invalidation dependency searched every earlier dependency of the same
  key (`div`, `hover`, a shared class) for its rule, and each conservative rule searched the whole
  list, so noting grew with the square of the rules sharing a key. Rules are noted in order, so only
  the last entry can belong to the current rule. Selectors without `+` or `~` skip the sibling
  scan, and pseudo-element suffixes are compared without building strings. Parsing Twitch's
  790 KB of CSS (4,955 rules, reparsed on every styled-components insert) went from 138 ms to
  102 ms in a local benchmark.
- **Custom-property maps are reused across cascades** (`css.rs` `CUSTOM_PROPERTY_MEMO`): retained
  styles rebuild every ancestor of a restyled element, so the root's map with hundreds of variables
  was cloned and resolved again on each layout (about 1 ms on YouTube, 1.7 ms on Twitch per such
  element). A resolved map depends only on the parent map, the element's own custom declarations and
  the `@property` registrations, so the cascade now reuses the earlier map when all three are the
  same. Parents are keyed by address while the memo holds them; entries no retained style refers to
  are dropped after each cascade, and registrations that change clear it. YouTube cascade cycles fell
  by about a quarter. The oracle shares the memo, so a separate build computed every hit afresh and
  compared: 1,793 hits on YouTube, Twitch and The Verge, none different. Only the cascade, which
  hands over the parent map it passes and takes the hit, uses the memo, and one parent keeps at
  most 16 entries.
- **Stylesheet deltas compare rule sequences** (`css.rs` `rule_sequence_delta`): the rule delta took
  the text between the common start and end of the changed source, so styled-components inserting
  rules into two groups of a 280 KB sheet gave a region over the 256 KB limit, and new style
  elements inserted before an unchanged last sheet were refused outright; both fell back to a full
  cascade. The changed region, or each inserted and removed source on its own (so an open comment at
  the end of one cannot hide the next), is now split into top-level rules, and only rules outside one common in-order subsequence form the
  delta: kept rules keep their relative order, and a moved rule appears on both sides. Twitch used
  the delta for 18 of 21 sheet changes instead of about 8 of 20, its cascade cycles fell by about a
  quarter, and the retained-vs-full oracle stayed equal on every sheet change.
  A selector whose compound split is malformed (an unsplit list) marks sibling targets unkeyed and
  reads no structural ancestor keys, so merged keys cannot demand too much of a target.
- **Structural subjects need an ancestor with the previous compound's keys** (`css.rs`
  `StructuralInvalidation::ancestor_keys`): `.panel>:last-child` has no subject key, so every child
  insertion anywhere restyled the old and new last children. The plain keys of the compound before a
  child or descendant combinator are now recorded, also for structural pseudos inside an `:is()` or
  `:not()` subject, and a candidate must have an ancestor showing them all; without one the selector
  stays false under any boolean nesting. Twitch restyled 1.3k instead of 3.5k elements in 60 s, YouTube
  2.2k instead of 4.2k; the retained-vs-full oracle stayed equal on YouTube (59) and Twitch (85).
  The keys are read only for compounds that hold a structural or functional pseudo, so stylesheet
  parsing stays at its earlier cost.
- **Sibling insertions and removals restyle only possible combinator targets** (`css.rs`
  `InvalidationMap::sibling_target_filter`, `dom.rs` `add_removed_sibling_scopes`,
  `add_inserted_sibling_scopes`): once a stylesheet held any `+` or `~`, every removal restyled all
  element siblings with their subtrees, and every insertion all following siblings. The map now records
  the plain keys of each compound right of a sibling combinator, also inside `:is()`/`:not()`; only
  siblings showing all keys of one such compound are restyled, and an unkeyed target keeps the old
  scope. Twitch restyled 3.5k instead of 8.9k elements in 60 s, YouTube 4.2k instead of 6.0k; the
  retained-vs-full oracle stayed equal on YouTube (65) and Twitch (120).
- **Structural pseudos inside `:not()` or `:is()` keep the outer compound's key** (`css.rs`
  `StructuralInvalidation::subject_key`): `.item:not(:last-child)` recorded no subject key, so every
  insertion or removal restyled the whole subtree of the old and new boundary siblings, whatever they
  were. YouTube appends scripts to `body`, whose last element child holds about 1100 elements. The key
  now falls back to the enclosing compound's key, as `:has()` anchors do: a compound is a conjunction,
  so an element without that key cannot change its match. YouTube restyled 6.0k instead of 8.7k
  elements in 60 s; the retained-vs-full oracle stayed equal on YouTube (70) and Twitch (95).
- **Attribute changes skip rules whose attribute conditions keep their result** (`css.rs`
  `InvalidationMap::attribute_change_keeps_rule_match`, `selector_attribute_conditions`): a rule with
  `[class$=x]` or `[class*=x]` restyled the whole subtree of every element whose class changed. Each
  `[name op value flag]` condition of the rule is now evaluated on the old and the new value; when all
  agree, the dependency is dropped. Without an `i`/`s` flag both case readings must agree, and
  conditions with escapes, empty substring values or unreadable brackets keep the dependency, as does
  any `attr()` read of that attribute in the rule's declarations. Subject keys and attribute
  conditions are read lazily from the stored selector text, so stylesheet parsing does not pay for
  them, and duplicate rule orders are merged before descendants are checked against subjects bucketed
  by one key. YouTube planning cycles fell from about 0.7-1.1 G to 0.16-0.37 G per 30 s; the
  retained-vs-full oracle on every prepare stayed equal on YouTube (67) and Twitch (92).
- **Attribute changes restyle only descendants that can be a rule's subject** (`dom.rs`
  `add_rule_subject_subtrees`, `css.rs` `InvalidationMap::rule_subject_may_match`): a dependency that
  reaches descendants (`.a .b` when class `a` changes) restyled the changed element's whole subtree.
  Each rule now records the plain keys of every selector's subject compound; only descendants showing
  all keys of one subject are restyled, with their subtrees for inheritance. Rules whose subject has no
  plain keys, and selectors with `::part()`, `::slotted()` or `:host`, keep the whole subtree. Class
  changes also look up only the classes that were added or removed: a class on both sides matches the
  same rules before and after, and YouTube's player keeps `html5-video-player` on every change. The
  retained-vs-full oracle on every prepare stayed equal on YouTube (77) and Twitch (132 of 133, the last
  an animation time sample).
- **Insertions and removals under `:has()` look for the argument's subject** (`css.rs`
  `RelationalInvalidation::subtree_node_may_match`): an inserted or removed subtree counted as a possible
  match when any element in it showed any key of the argument, including keys inside `:not()`, so every
  SVG icon with `aria-hidden` matched `:has(>[role=dialog]:not([aria-hidden=true]) .host)`. With
  child and descendant combinators only, every element of a match is an ancestor of its subject, so a
  match that starts or ends with the change has its subject inside the subtree: the subtree must now
  hold an element with all plain keys of some alternative's subject compound. Alternatives with sibling
  combinators, a subject without plain keys or a nested `:has()` keep the old check. On a YouTube watch
  page the restyled-element total in 45 s went from 14,700 to 9,300; the retained-vs-full oracle on every
  prepare stayed equal on YouTube (69) and Twitch (112).
- **`:has()` inside `:not()`, `:is()` or `:where()` keeps the outer element's key** (`css.rs`
  `InvalidationMap::inherited_anchor_key`): the nested argument was noted as a selector of its own, so
  `ytd-app[masthead-hidden]:not(:has(...))` got no anchor key and every ancestor of a change, up to
  `html`, counted as an anchor. A `:has()` in the subject compound of such an argument now uses the
  outer compound's key; inside a `:has()` argument, an `:nth-child(of ...)` list or `:host()` the
  key is dropped. The retained-vs-full oracle on every prepare stayed equal on YouTube (73) and Twitch
  (133).
- **Attribute changes under `:has()` check the changed element against the argument's keys**
  (`css.rs` `RelationalInvalidation::attribute_change_may_match`): an attribute change that a `:has()`
  argument depends on restyled every anchor candidate, and an unkeyed anchor
  (`:has(>[role=dialog]:not([aria-hidden=true]) .host)`) made that the whole document for any
  `aria-hidden` change. Each compound of the argument now records its plain keys (type, id, class,
  attribute name, outside functional pseudos); when the changed element fails, in every compound, a key
  the change cannot touch, it cannot start or stop matching and no anchor is restyled. Compounds without
  plain keys and nested `:has()` keep the old path. On a YouTube watch page the restyled-element total
  went from 29,500 in 20 s to 15,100 in 45 s (the `aria-hidden` changes, ~1,970 elements each, are
  gone); the retained-vs-full oracle on every prepare stayed equal on YouTube (61) and Twitch (93).
  Page-thread cycles in 20 s runs did not differ beyond noise.
- **DOM changes away from style elements reuse the sheet without collecting it** (`dom.rs`
  `mutation_may_change_stylesheet_sources`): every retained layout after a DOM change walked the document
  and copied all `<style>` and `<link>` sources (3.2 MB on a YouTube watch page) only to find them equal
  to the cached ones. A batch that touches no `<style>` or `<link>` element, no child of one and no
  subtree holding one, and has no CSSOM edit, now takes the cached sheet; loaded external sheets still
  invalidate it through the external generation. On YouTube the stylesheet step went from 14 to 15 M to
  10 M cycles per layout and the whole prepare from 60 to 66 M to 55 to 57 M (three interleaved runs); the
  retained-vs-full oracle on every prepare stayed equal on YouTube (77 of 77) and Twitch (171 of 172, the
  last an animation time sample).
- **Keyframe tracks are ordered** (`css.rs` `Keyframes::tracks`): a `BTreeMap` instead of a
  `HashMap`, so sampling order and the stylesheet oracle's Debug comparison no longer depend on hash
  seeds (65 of 73 oracle differences on Twitch were this order).
- **Removals check the removed subtree against `:has()`** (`dom.rs` `add_relational_tree_invalidation`,
  `removed_subtree_changed`): every removal counted as a possible `:has()` match, and a rule with an
  unkeyed anchor (`:not(:has(...))`, `:has(>[role=dialog])`) then restyled the whole document from
  `html`. A removal is now checked like the insertion it undoes: the detached subtree must show one of
  the relative selector's keys, unless a sibling, structural or unkeyed side effect applies. The
  subtree counts as changed, and so as a match, when it is gone, back in the document, or touched by any
  other change of the same batch. On YouTube the cascade took 15 to 34 % fewer cycles per layout (three
  interleaved runs).
- **Attribute changes under `:has()` stay incremental** (`css.rs` `InvalidationReaches::RELATIONAL`,
  `dom.rs` `add_relational_attribute_invalidation`): a dependency inside a `:has()` argument was
  only CONSERVATIVE, so one rule such as `.ytp-volume-area:has(>.ytp-mute-button[style*="display: none"])`
  turned every inline-style write in the document into a full cascade. Such dependencies now also carry
  RELATIONAL, and the planner restyles only that rule's anchors among the ancestors and preceding
  siblings of the changed element. Nested `:has()` and anchors behind a mixed outer path keep the full
  fallback. On a YouTube watch page the full-cascade fallbacks during start-up went from 50 to 1 in 16 s.
  A `:has()` argument with a selector list that holds a combinator (`:has(:is(.outer .inner))`) can
  match the anchor or elements outside its subtree; `RelationalInvalidation::escapes_anchor` sends it,
  and the same shape after a DOM insert or removal (a gap that predates this change), to the full cascade.
- **The emoji-font check skips ASCII** (`inline.rs` `text_may_need_emoji_font`): every layout
  decoded every char of every text node, inline scripts and JSON included, to decide whether to load
  the color emoji face. Every candidate starts with the UTF-8 lead byte C2, E2, E3, EF or F0, so
  ASCII text is rejected by one SIMD check and other text decodes only at those bytes. It was 13 %
  of the engine samples while a YouTube watch page started (V8 `--prof`, symbolized); with the
  stylesheet continuation the video was ready after 10 to 14 s instead of 14 to 20 s (3 interleaved
  runs each, headless probe).
- **`link.href` resolves** (`bootstrap.js` `get href`): `<link>` returned its raw attribute, so
  pages that read their own stylesheet or preload URLs got `/s/a.css` instead of an absolute URL.
- **In-flow text paints under positioned layers** (`paint.rs` `paint_laid_dom_scrolled`,
  `paint_shaped_inline_text`): shaped paragraph text was drawn after everything else in its
  stacking context, so the text of the page showed through fixed banners, dialogs and every
  other positioned box with `z-index` >= 0 (seen through a cookie banner on theverge.com).
  CSS paints the in-flow inline content before those layers; the text pass now runs where the
  z >= 0 layers start and skips their subtrees, which paint their own text.
  Positioned boxes with `z-index: auto` and opacity or transform roots without a z-index now
  paint with the z = 0 layers too, after that text (CSS 2 appendix E). A positioned
  `z-index: auto` box is not atomic: positioned descendants and real stacking contexts inside
  it stay in the outer layers, while its floats and effect roots paint inside it, followed by
  its own text. Tests cover text under each kind of box, a `z-index: 5` menu inside a
  `position: relative` wrapper above a later `z-index: 1` sibling, and a float inside a
  positioned box. amazon.com's delivery-country popover was hidden by later in-flow content
  before and shows now.
- **Text with inline edges or text-indent is shaped once per layout** (`inline.rs`
  `shape_with_text_indent`, `vendor/cosmic-text` `BufferLine::split_off`,
  `ShapeLine::split_at_word`): text whose lines carry inline padding, borders, margins or a
  text-indent is measured by cloning an unshaped source buffer and splitting it into visual lines,
  so every measurement (taffy asks several widths per item, in every pass) reshaped every line, and
  every split reshaped the rest of the paragraph. The source is now shaped once, and a split
  between two words of a left-to-right line keeps the shaping of both halves (words are shaped one
  at a time, so this is what reshaping gives; a test compares both at every word boundary).
  Right-to-left levels, tabs and splits inside a word still reshape. theverge.com spent 149 of
  ~170 ms of shaping per layout there; a one-text-node change on its snapshot takes 316 instead of
  420 ms (median of 24) with identical rects.
- **One container-query pass fewer** (`dom.rs` container loop, `css.rs`
  `ContainerDecisionSignature::holds_for`): when a query-enabled pass resized a query container,
  the loop ran another whole-document pass (cascade, boxes, text, taffy) only to confirm it. The
  decisions that pass applied are now re-evaluated against the geometry it produced; when all
  hold, its layout is the fixed point and the loop ends. Size queries of the document sheet only
  (style queries and shadow sheets keep the confirming pass); `cq*` units are not supported, so
  decisions are the cascade's only snapshot input. theverge.com did 3 passes on 15 of 17 live
  layouts; on its snapshot a one-text-node change takes 482 instead of 783 ms (median of 6) with
  identical rects and styles.
- **Unused font faces on real pages** (`dom.rs` `document_may_use_font_families`, `page.rs`
  warmup): the warmup skipped a face no rule uses only on documents of at most 256 nodes without
  shadow roots, and checked at most 2 families, so on real pages every face was fetched. The check
  now searches shadow trees (their `<style>`, adopted sheets and `style` attributes) instead of
  counting any shadow root as a use, and runs on documents up to 65,536 nodes under an 8 ms budget
  per warmup (about 1 ms per family on a 7,000-node page). A local page with a closed shadow root
  no longer requests its unused face.
- **Same-origin frames reach their parent** (`bootstrap.js` `__obscura_linkSameOriginFrame`,
  `frame.rs`): a loaded frame's `parent` and `top` were always the cross-origin stand-in, so a
  same-origin frame writing `parent.x` got a SecurityError (Chrome allows it; iframe resizers and
  widgets rely on it). Once a frame of the page's origin is published, its `parent`, `top` and
  `frameElement` are the real objects. shortcut: below a cross-origin frame, a same-origin frame
  keeps the stand-ins.
- **WebSocket connects** (`obscura-net` `ws.rs`, `ops.rs` `op_ws_*`, `bootstrap.js`): `WebSocket`
  faked an open and dropped every `send`, so chats and pushed updates never arrived. It now opens a
  real socket: with the stealth client through wreq's `ws` feature (Chrome TLS, its certificate
  store, proxy and SSRF-guarded resolver), otherwise through tokio-tungstenite over rustls with the
  engine's verifier. The handshake carries Chrome's socket headers (Origin, User-Agent, Pragma and
  Cache-Control `no-cache`, Accept-Encoding, Accept-Language; not the client's navigation defaults
  such as `Sec-Fetch-Dest: document`), the jar's cookies for the same-site context and the
  subprotocols; Set-Cookie is stored. Blocked-URL patterns, the tracker list and the SSRF check
  apply, and the handshake is offered to request interception as resource type `WebSocket`, so
  the ad blocker's `$websocket` rules see it (Fail or Fulfill refuses the socket). The handshake
  is bounded to 60 s. The class follows the spec: CONNECTING/OPEN/CLOSING/
  CLOSED, `send` while connecting throws, close codes and reasons are validated, `binaryType`
  `blob`/`arraybuffer`, `CloseEvent`, `error` then `close` 1006 on failure, and `ws://` from an https
  page is a SecurityError. Dropping the runtime (navigation, tab discard, tab close) closes the
  socket with 1001; frames use their own origin and base URL.
  The receive op stays referenced like a timer, because the browser stops pumping idle pages.
  shortcut: `bufferedAmount` is always 0, sockets opened by a child frame live until the page
  navigates, no permessage-deflate, interception cannot rewrite the URL, and the rustls path
  refuses proxies; revisit if a site depends on one of these.
- **Fetch metadata and Referer on page fetches** (`ops.rs` `page_fetch_metadata`): `fetch()`,
  XHR, EventSource and iframe documents went out with the Chrome transport's navigation defaults
  (`Sec-Fetch-Mode: navigate`, `Sec-Fetch-Site: none`, an HTML Accept) and no Referer, on both
  transports. They now carry their own `Sec-Fetch-Site` (same-origin, same-site or cross-site,
  the most cross-site hop of a redirect chain), `Sec-Fetch-Mode`, `Sec-Fetch-Dest` (`iframe`
  for frames), a default Accept and the default-policy Referer; a cross-origin no-cors GET and a
  frame load no longer send Origin. YouTube embeds answered the missing Referer with error 153.
  shortcut: referrerpolicy attributes, meta referrer and fetch()'s `referrer` option are not applied.
- **Frames know where they are embedded** (`frame.rs`, `page.rs`): a frame's `document.referrer`
  is what its request sent and `location.ancestorOrigins` lists the embedding origins; its
  scripts are fetched as script subresources of the frame document (they were fetched as
  referrer-less navigations); and promise jobs queued by one frame script run before the next
  script, as after any script, so a bundle that defines its entry point in a microtask works
  (YouTube's embed called `writeEmbed` before it existed and stayed black).
- **Percentage heights in inset-sized absolute boxes** (`dom.rs`): an absolutely positioned box
  with `height: auto` and both `top` and `bottom` has a definite height (CSS 2.1 10.6.4), so a
  child's `height: 100%` fills it instead of computing to auto (overlay and thumbnail layers
  collapsed to 0 px).
- **Inline SVG is an atomic inline box** (`style.rs`, `dom.rs`): `<svg>` defaulted to a block, and an
  authored `display: inline` laid its shapes out as CSS children of an inline wrapper, so icons
  beside text each took a line. It is now inline-level like other replaced elements and laid out
  as one atomic inline box; `getComputedStyle` still reports `inline`.
- **`:host(...)` in shadow-tree rules** (`obscura-dom` `selector.rs`): an element inside a shadow tree
  matched its tree's rules without a current host, so `:host(.open) slot` or
  `:host(:not([loaded])) slot { display: none }` never matched and closed web-component menus
  (MDN's theme and language pickers) stayed open.
- **Pseudo-elements have their own visibility and opacity** (`dom.rs`): `::before`/`::after` copied the
  host's invisibility and ignored their own `visibility: hidden` or `opacity: 0`. Labels that reserve
  their bold width with a hidden `::before { content: attr(data-content) }` (GitHub's tabs) drew
  twice. A hidden pseudo keeps its space and its text is drawn transparent.
- **Fixed percentage tables inside flex row items** (`dom.rs`): a percentage width inside a flex row
  item is deferred as cyclic for the intrinsic pass, and the fixed-layout column pass ran in between and
  pinned every column against 0px, so all cells of GitHub's file list stacked at x=0. The columns are
  pinned again once the percentage is restored, and cell percentages (column widths of their table)
  are no longer deferred.
- **Server-rendered web components hydrate** (`bootstrap.js`, `tree.rs`, `ops.rs`): comments and text had no
  `nextElementSibling`/`previousElementSibling` (undefined instead of null), so Lit's hydration threw in
  every component and the next update rendered a second copy (MDN drew its language button twice).
  `attachShadow()` on a host with a declarative root now returns that root emptied, once, as the DOM
  standard says, instead of throwing.
- **Generated content alt text and the static position of absolute pseudos** (`css.rs`, `paint.rs`):
  `content: "x" / "alt"` dropped the whole declaration; the text after the slash is now ignored as
  accessibility-only. An absolute `::before`/`::after` without insets on an inline host sits at the start
  of its first or the end of its last line fragment instead of the host's corner (MDN's external-link
  icons covered the link text). Hidden absolute pseudos (MDN's heading `#` until hover) are no longer
  painted.
- **Button and select labels in web fonts** (`dom.rs`, `inline.rs`): the intrinsic width of an auto-width
  `<button>` and of a `<select>`'s widest option was measured in the bundled fonts, so a wider web font
  wrapped the label (MDN's "English (US)"). They are now measured by the layout's text engine.
- **CSS Shadow Parts** (`selector.rs`, `css.rs`, `dom.rs`): `::part()` did not parse, so rules from a host's
  tree never reached the parts inside its shadow tree (MDN's visually hidden "Log in" label wrapped next
  to its icon). Elements with a `part` attribute now get the matching `::part()` rules of the tree that
  holds their host, after their own normal rules. Not supported: `exportparts`, and the finer ranking
  against the part's style attribute and its tree's `!important` rules.
- **Inline-blocks of atomic inlines wrap** (`dom.rs`): an auto-width inline-block always laid out its
  inline content on one line, so one holding inline-blocks (Wikipedia's `ul.cslist` lists) was as wide as
  its max-content in any line or table cell; infobox rows ran far past the table. It now wraps at its
  available width unless `white-space` is `nowrap` or `pre`.
- **Shrink-to-fit floats** (`dom.rs`, `vendor/taffy/src/compute/block.rs`): an auto-width float was
  always laid out at its max-content width, so a lone float of text ran past its container on one line.
  Both float paths (the escaping float wrapper and taffy's native float layout) now clamp it to the
  available width, never below its min-content width.
- **Frame readyState and script reflection** (`frame.rs`, `bootstrap.js`): a frame document reported
  `readyState` "complete" while its parser scripts ran and never fired `readystatechange` at
  "interactive"; it now goes loading, interactive, complete. `<script>` elements had no `async`, `defer`,
  `noModule` or `integrity` properties (scripts that set `async` only made an expando); they now
  reflect their attributes, and `createElement('script')` reports `async` true until it is assigned
  or gets an `async` attribute. `crossOrigin` on scripts, links, images and media reflects as the
  CORS enumeration (missing null, unknown "anonymous"), and scripts and links reflect `charset`.
- **Seeded container-query pass** (`dom.rs` container loop, `paint.rs` `container_seed`): every
  layout of a page with size container queries ran a query-disabled pass and then a query-enabled
  one, both over the whole document. A retained prepare now starts with the container geometry of
  the previous layout and recascades every element a conditional rule can reach; when the decisions
  of that pass hold for the geometry it produced, it is the fixed point and the second pass is
  skipped, otherwise the query passes continue from it. Document sheets with size queries only.
  theverge.com live: 6 of 9 layouts take one pass, 170-285 instead of 333-620 ms, layout time per
  20 s 4.3-4.5 to 3.2-3.3 s (two interleaved rounds); a full-layout oracle on every retained prepare
  of four sites shows the same differences as the old build.
- **Retained layout of unlisted elements** (`dom.rs` `layout_dom_once`): an element without a retained
  style (connected since the last layout without a reported insertion, or inside a closed `<details>`,
  which the retained map is trimmed away from) is cascaded fresh, but the post-cascade pass treated it
  as reused and skipped its inherited direction, font size and other normalizations. The pass now
  keeps only the styles the cascade walk actually reused. A full-layout oracle on
  developer.mozilla.org went from 4,138 differing styles and 36 boxes to one style (map order only).
- **Controls after a font load** (`dom.rs` `retained_style_plan`): buttons, inputs, selects and textareas
  keep a size measured from their label text in the computed style. A resource-only flush (a web font
  arriving) reused that style, so a select stayed at its fallback-font width (86 instead of 187 px in
  the unit test). Resource damage now restyles native controls; the full-layout oracle on theverge.com
  went from 38 differing boxes to none.
- **Trailing table cell growth on retained styles** (`dom.rs` `grow_trailing_auto_cells`, `lib.rs`
  `trailing_cell_grow`): the repair that lets the last auto-width cell of a row grow wrote `flex-grow:1`
  into the style, so a retained style kept it after the row gained a cell and two cells grew. The
  repair now marks its own value and takes it back before choosing again (seen on news.ycombinator.com
  and Wikipedia infobox rows by the full-layout oracle).
- **Background tabs** (`bootstrap.js` `_throttledTimerDelay`, `ops.rs` `op_page_hidden`,
  `runtime.rs` `set_page_hidden`, CDP `Page.rbrowserSetHidden`, `src/app.rs`): every tab ran its
  timers and animation frames at full rate and reported `document.hidden` false. The window now
  marks inactive tabs hidden: `visibilitychange` fires in every realm, animation frames wait for
  the tab to show, and timers of a page without unmuted playing media wake at most once a second,
  on whole seconds (Chrome's basic throttling). Probe, same binary, 30 s without screencast, two
  interleaved rounds: twitch.tv/directory 12.3-13.0 s CPU visible, 9.7-10.6 s hidden; theverge.com
  unchanged (its load and layout, not timers, cost the time). shortcut: no intensive throttling,
  no exemption for WebRTC or WebSocket pages, a minimized window does not hide its tab.
- **Baseline alignment of atomic inlines** (`dom.rs` `build_any`/`build_mixed_block`, vendored taffy
  `LeafMeasure::first_baseline`, `inline.rs`): inline-blocks, images, form controls and inline SVG sat at
  the top of their line. A line that holds one now aligns baselines: shaped text reports the baseline of
  its first line to taffy, the atom takes its content's baseline (an empty box or image its bottom edge),
  and the line grows below a tall atom. `vertical-align: baseline` is its own value (it was `top`), and
  `sub`, `super` and lengths keep the top of the line, also for the UA styles of `sub`/`sup` and atoms
  inside them. An inline-block whose overflow is hidden or scroll sits on its bottom margin edge
  (taffy `Style::baseline_at_bottom`); otherwise it takes the baseline of its last line
  (`Style::baseline_from_last`, `LayoutOutput::last_baseline`): through nested blocks, skipping blocks
  without lines, using a scroll container child's bottom edge, and in wrapped text the last line, placed
  from the leaf's measured text height (not its box, which may be taller) because its buffer may
  hold a measure at another width. A block
  container reports its first child's baseline (it had none, so it aligned on its bottom edge). Each such line starts with the parent's strut (`Style::line_strut`,
  placed like cosmic-text places shaped text), so an image alone on a line has the descent gap below it,
  except on text-free lines in quirks mode. Shortcuts: a float as an inline-block's last child counts as
  a line; inline elements with their own row and float bands keep their content at the top.
- **Node serialization**: a node's references to other engine objects (tree parent cache, classList, attributes, dataset, handler cache, iframe window) are a symbol key or non-enumerable, so `JSON.stringify(element)` no longer throws a circular-structure error (seen on YouTube's body). Shortcut: primitive fields such as `_nid` stay enumerable, because defining them per node doubled wrapper creation.
- **Flex and grid container baselines** (taffy): a flex container no longer adds its first item's offset twice to the baseline (an inline-flex icon button sat 5px low, an `align-items:flex-end` box far below itself), and a grid container takes its first item's own baseline instead of that item's bottom edge when no item is baseline aligned.
- **Canvas text** (`paint.rs` `canvas_text`, `ops.rs` `op_canvas_text`, `bootstrap.js`): Canvas2D
  `fillText` drew pseudo-random blocks and `measureText` returned 6 px per character at 10 px,
  whatever the font, so chart labels were unreadable and libraries that size text through a
  canvas got wrong widths. With the render feature both now use the bundled fonts the page's
  text falls back to (the CSS `font` shorthand gives size in px/pt/em/rem/%, weight and family):
  anti-aliased glyphs blended with the fill style (colour, gradient or pattern), `globalAlpha`
  and clip, placed by `textAlign` and `textBaseline`; `measureText` reports the advance width and
  the font's ascent and descent. shortcut: no web fonts, italics, shaping or per-glyph fallback,
  `maxWidth` is ignored and `strokeText` fills; this context has no transforms at all.
- **Streamed fetch bodies and EventSource** (`obscura-net` `client.rs` `BodyStream`, `ops.rs`
  `op_fetch_body_stream`/`op_fetch_body_chunk`, `bootstrap.js`): a fetch body reached
  `Response.body` only once it had ended, so an endless stream delivered nothing, and
  `EventSource` faked an open and never received an event. A body read through `Response.body`
  now hands over each chunk as it arrives, on both transports (what arrived before is handed
  over first); `text()`/`arrayBuffer()` and cloned responses still get the whole body. A streamed
  body is not held against the size limit, as in Chrome. `EventSource` reads such a stream:
  `text/event-stream` parsing (BOM, CR/LF/CRLF also split across chunks, comments, `event`,
  `data`, `id`, `retry`), `open`/`message`/custom events with `lastEventId` and `origin`,
  reconnection after `retry` ms (3 s by default) with `Last-Event-ID`, and failure (CLOSED) on a
  non-200 or non `text/event-stream` answer. shortcut: a streamed body reaches network events,
  CDP response bodies and response callbacks only as what arrived before it was streamed
  (usually nothing); keeping a copy would hold endless streams in memory.
- **Row flex scroll-container intrinsic main size** (vendored taffy `src/compute/flexbox.rs`):
  `determine_container_main_size` collapsed every scroll-container flex item to `flex_basis`,
  hiding YouTube's `#upload-info` channel name (`flex: 1; flex-basis: 1e-9px; overflow: hidden`
  inside `fit-content` `#owner`). Matching Chrome, row flex containers now measure the item's
  intrinsic content contribution; only column flex containers keep the `flex_basis` shortcut.
- **Flow button vertical centering** (`obscura-render/src/dom.rs`): HTML `<button>` elements
  using flow display (`block`/`inline-block`, not author `flex`/`grid`) now vertically center
  their in-flow children in `compute_absolute_rects` (leaving `position: absolute` children at
  their computed position) and their shaped text in the `ifc_items.whole` finalize pass
  (overriding `vertical-align`), matching Chrome (YouTube's search magnifier moved from `y=9`
  to `y=16` inside the `40px` button at `y=8`).
- **`classList` and `outerHTML` setters** (`obscura-js/js/bootstrap.js`): added
  `[PutForwards=value]` `set classList(v)` and HTML-spec `set outerHTML(v)` (no-op when
  detached, `NoModificationAllowedError` under a `Document`, `[LegacyNullToEmptyString]`
  fragment replacement via `_parseHTMLFragment`).
- **Windows HTTP test fixture fix** (`obscura-js/src/ops.rs`): `serve_body_once` now drains
  incoming request headers before writing and shutting down, preventing Winsock TCP RST
  (`WSAECONNABORTED` / OS error 10053) in `read_body_capped_reads_body_within_cap`.
- **Deferred abspos vertical `calc()` heights** (`obscura-render/src/lib.rs`, `style.rs`,
  `dom.rs`): `height`/`min-height`/`max-height` `calc()` expressions containing `%` on
  `position: absolute` boxes whose positioned ancestor has auto height (and on abspos
  pseudo-elements) are now stored in `LayoutStyle::abs_height_calc` and resolved by Taffy's
  calc resolver against the final containing block instead of prematurely falling back to
  `viewport.1`. Fixes YouTube's comment `.threadline` (`height: calc(100% - 40px); bottom: 0`),
  which drew `760px` vertical lines up across the description card and video player.
- **Button and growable flex intrinsic widths** (`obscura-render/src/dom.rs`):
  `defer_cyclic_flex_inline_sizes` treated `<button style="width: 100%">` as a zero-width
  replaced element (collapsing Twitch's cookie-banner `Accept`/`Customize`/`Reject` to `8px`);
  `native_button_intrinsic_content` skipped horizontal padding/border/margin on auto-width
  descendants (clipping `Log In`/`Sign Up` by `28px`); and `definite_row_flex_intrinsic_width`
  summed `flex-basis` for `flex-grow > 0` children (collapsing `Recommended For You` to `20px`).
  All three now match Chrome (`sw === cw` on every Twitch directory button).
- **PerformanceResourceTiming** (`obscura-js/js/bootstrap.js`): implemented
  `PerformanceResourceTiming`, `buffers.resource` (default cap 250), `'resource'` in
  `PerformanceObserver.supportedEntryTypes`, `clearResourceTimings()`, and
  `setResourceTimingBufferSize(maxSize)` on `Performance.prototype` (replacing the empty stubs).
  Records `http(s)` requests across dynamic scripts, stylesheets, iframes, `fetch()`, async/sync
  XHR, `sendBeacon`, and media fetches with same-origin/`Timing-Allow-Origin` gating for sizes,
  timing fields, and `responseStatus`. Observers still receive entries when the buffer is full.
  shortcut: streamed `bodyRid` fetches record at header arrival, and `resourcetimingbufferfull`
  is not dispatched.
- **No per-word ellipsis on `display: inline` or word-split fallbacks**
  (`obscura-render/src/inline.rs`, `dom.rs`): `ellipsis_overflow` now requires a block-container
  base (`Display != Inline || is_inline_block`), matching CSS Overflow 3 and Chromium, and
  `build_shaped_word_leaves` resets `token_style.text_overflow` to `Clip` so fallback word
  leaves never stamp `...` onto individual words. Fixes Twitch's bottom-banner heading
  (`"Joi...the Twitc...communit..."` -> `"Join the Twitch community!"`).
- **`window.find`** (`obscura-js/js/bootstrap.js`): implemented `window.find(searchString,
  caseSensitive, backwards, wrapAround, wholeWord)` over document text nodes (skipping
  `script`/`style`/`noscript`/`template`), selecting cross-element matches via `Range`/
  `Selection` (verified against Docker Chromium). shortcut: ignores CSS visibility,
  `searchInFrames`, and `showDialog`; assumes `toLowerCase()` preserves UTF-16 length.
- **Unresolved non-auto width skips `aspect-ratio` transfer** (vendored taffy
  `src/compute/block.rs`, `src/compute/leaf.rs`): during intrinsic sizing, an unresolved
  percentage width (e.g. `width: 100%; height: 100%` or `height: 24px` on an SVG inside a
  `24×24` div in a `12×12` flex container) no longer synthesizes a definite `width` from
  `height * aspect-ratio`. Matches Docker Chromium (`d_pct`/`d_px` shrink to `12px`, `auto`
  keeps `24px`, unresolved `height: 100%` keeps `[48, 48]`), fixing YouTube's verified badge
  overlapping `"Blender"`.
- **Definite pixel-width ancestors stop cyclic flex deferral**
  (`obscura-render/src/dom.rs` `defer_cyclic_flex_inline_sizes`): walking past a definite
  `px`-width ancestor falsely deferred `<svg style="width: 100%">` inside a `24×24` wrapper
  under an outer auto-width flex row to `Px(0.0)`, clearing `zero_inline_min_content` and
  blocking `flex-shrink`. Fixes YouTube's `12×12` verified badge SVG overflowing to `24×24`
  onto `"Blender"`.
- **Clearing same-side floats stack beside following flow** (`obscura-render/src/dom.rs`
  `build_children_with_float_zone`): consecutive same-side floats where each subsequent float
  clears the previous one (e.g. OneTrust `#onetrust-policy-title` `float: left` +
  `#onetrust-policy-text` `float: left; clear: both` beside `.ot-dpd-container`
  `display: inline-block`) now stack in a column flex wrapper beside the following flow
  siblings instead of wrapping into a separate row above them. Matches Docker Chromium
  (`t: [0, 0]`, `txt: [0, 29.8]`, `dpd: [469, 0]`). Only triggers when all floats have definite
  `px` widths or all have `0 < p < 1` percentage widths (without `calc`/percentage padding);
  in the percentage case `stacked_pct` lifts `max_p` and the horizontal `extra_px` edge margin
  onto the `can_escape` wrapper (with `flex_shrink: 0.0`), normalizes each float to `p / max_p`,
  and rescales percentage-width `flow_dom` siblings by `1 / (1 - max_p)`. shortcut: `flow_dom`
  rescaling does not subtract `extra_px` from the remaining row width.
- **Gradient `mask-image` subtree alpha masking** (`obscura-render/src/lib.rs`, `style.rs`,
  `paint.rs`): `mask-image` / `-webkit-mask-image` now parses linear, radial, and conic gradient
  layers into `LayoutStyle::mask_gradient_layers` (cleared by `none` or `url(...)`), isolating
  the element into a stacking-context group layer and multiplying its premultiplied RGBA pixels
  by the rasterized mask alpha before `opacity` compositing. Fixes YouTube's `...more` overlap
  where `#snippet`'s two-layer `linear-gradient` mask hides `#ellipsis` (`w: 0px`) behind
  `#expand` (`more`). shortcut: assumes CSS Masking 1 defaults (`mask-composite: add`,
  `mask-mode: alpha`, `mask-clip`/`mask-origin: border-box`); ignores `mask-size`,
  `mask-repeat`, `mask-position`, `mask-composite`, `mask-mode: luminance`, and clamps negative
  stops before `0%` to `0%` in `paint_linear_gradient_layer`.
- **Block-host inline-level `::after` static position** (`obscura-render/src/inline.rs`,
  `paint.rs`): added `TextEngine::item_last_line_end` and `block_after_inline_static_position`
  so an inset-less `position: absolute` `::after` pseudo whose authored display is inline sits
  after the host's last in-flow inline content (matching CSS 2.1 §10.3.7 and Docker Chromium),
  stopping at preceding block children and leaving `display: block` `::after` at the border-box
  corner. Fixes The Verge's top-nav `/` separators overlapping `T`ech, `R`eviews, `S`cience,
  `E`ntertainment, `A`I, and `P`olicy. shortcut: `::before` on block hosts and block-level
  `::after` keep their border-box corner.
- **Content-box wrapping width in `TextEngine::measure_taffy`**
  (`obscura-render/src/inline.rs:2353`): `taffy::compute_leaf_layout` passes border-box
  `known.width` during `RunMode::ComputeSize` while `available.width` already has padding,
  border, and scrollbar insets subtracted (and min/max clamped). Preferring definite
  `available.width` prevents padded/bordered flex and grid text leaves from under-measuring
  their height against `finalize()` (fixes The Verge's `#onetrust-policy-text` bottom-line
  clip under `#onetrust-policy { overflow-y: hidden }`).
- **Inter-element space tokens in mixed inline word fallbacks**
  (`obscura-render/src/inline.rs:2286`, `dom.rs:11772`/`11850`/`15525`):
  `build_shaped_word_leaves` previously dropped pure-whitespace tokens (such as the leading
  `" "` of `" and"` after `<strong>open web</strong>`), gluing words across inline elements
  on MDN (`"open weband"`) and GitHub (`"122.2kstars"`, `"1.6kwatching"`, `"16.2kforks"`).
  Pure ASCII collapsible whitespace tokens now stay as zero-height leaves sized via
  `TextEngine::measure_space_width` (without leaking a retained item), while `Seg::Run`
  collapses leading/duplicate/trailing ASCII whitespace and preserves non-breaking spaces
  (`\u{00a0}`).
- **Cyclic flex deferral stops at out-of-flow and `display: none` boundaries**
  (`obscura-render/src/dom.rs` `defer_cyclic_flex_inline_sizes`): the candidate filter and
  ancestor walk previously traversed `position: absolute`/`fixed` and `display: none` nodes,
  letting `width: 100%` images inside hidden dropdowns lift outer auto-width flex items via
  `natural_floor`. On GitHub, `Developers` and `Resources` widened to `480px` each, pushing
  `Search / Sign in / Sign up` off-screen (`hdrW: [1280, 1705]`). Skipping those nodes and
  stopping the ancestor walk there keeps outer flex items unaffected while still deferring
  flex rows inside an abspos subtree.
- **Named grid areas resolve inside shadow roots** (`obscura-render/src/dom.rs:9435`
  `resolve_grid_areas`): walking `tree.children(id)` skipped shadow trees and slotted
  children, so grids inside shadow roots never resolved `grid-template-areas` or named grid
  lines (on MDN's top ad banner, `mdn-placement-no` fell into row 2 column 1 at `x=48` instead
  of column 3 under `AD`). Using `rendered_children(tree, id)` fixes shadow grids.
- **No double-subtracted horizontal margin in block and grid intrinsic sizing**
  (`vendor/taffy/src/compute/block.rs:449,749`, `grid/alignment.rs:233`): `compute_leaf_layout`
  and `determine_available_space` subtract their own horizontal margin when `known_dimensions`
  is `None`, so `determine_content_based_container_width` and `align_and_position_item` passing
  margin-reduced `available_space` subtracted child horizontal margins twice. On MDN's top
  ad banner, `a.placement-note` shrank from `12px` content to `8px` (`18×32`), wrapping `"AD"`
  vertically as `"A\nD"`. `compute_block_layout` now subtracts its own `raw_margin_x` once,
  matching `leaf` and `flexbox`.
- **Own custom properties and `calc()` margins/padding on pseudo-elements**
  (`obscura-render/src/css.rs:4779` `pseudo_styles_internal`, `dom.rs:7300` `settle_pseudo`):
  `pseudo_styles_internal` previously substituted `var()` only from the host element's map,
  dropping custom properties declared on `::before`/`::after` rules themselves (such as MDN
  sidebar `summary::before`'s `--calc-width-height`, `--calc-margin-left`, and
  `--calc-margin-right`). It now cascades matched pseudo custom properties and resolves chained
  `var()` values before applying declarations, and `settle_pseudo` now resolves
  `padding_expressions` and `margin_expressions` like normal elements.
- **Unescape CSS string escapes inside quoted `url(...)` values**
  (`obscura-render/src/css.rs:7752` `unescape_css_string`, `style.rs:8593` `parse_url`):
  `parse_url` skipped `\"` while scanning for the closing parenthesis but left the backslash
  escapes intact, breaking SVG XML parsing in `resvg::usvg` (Wikipedia's TOC expand chevrons
  disappeared). Quoted `url("...")`/`url('...')` values now pass through `unescape_css_string`.
- **Child frames load initial linked and imported stylesheets**
  (`obscura-js/src/frame.rs` `with_dom`/`document_base_url`/`install_external_stylesheets`,
  `obscura-browser/src/page.rs` `FrameFetch`/`plan_frame_stylesheets`/`frame_stylesheets`):
  `run_next_pending_frame` previously fetched only a frame's external `<script>` tags and skipped
  initial `<link rel="stylesheet">` and inline `@import` stylesheets (BBC News' Sourcepoint consent
  iframe never loaded `Notice.9cce2.css`, leaving the modal unstyled on the left half). Frame
  initial stylesheets now fetch on the page-owned `FrameFetch` task, install into native DOM state,
  register CSSOM sheets, and delete `__obscura_registerLinkedStylesheet` before frame scripts run.
- **Taffy `ComputeSize` cache checks `RequestedAxis`**
  (`vendor/taffy/src/tree/cache.rs:115,270` `CacheKey::axis_bits`, `Cache::get`):
  `block.rs`/`flexbox.rs`/`grid/mod.rs` short-circuit `RunMode::ComputeSize` with
  `RequestedAxis::Horizontal` to `height: 0.0`, while `Cache::get` compared only
  `x_axis_parent_size()` (which masks out the packed `RequestedAxis` bits). In grids with
  `fr`/`minmax(0, 1fr)` columns, row track sizing (`RequestedAxis::Vertical`) hit the cached
  zero-height `Horizontal` entry and collapsed sections on top of each other (The Guardian's
  `bodyH` collapsed from `21360px` to `6075px` and `#more-top-stories` from `653px` to `40px`).
  `Cache::get` now requires the cached entry's axis bits to cover the requested axis.
- **Taffy `aspect-ratio` transfer from parent-supplied `known_dimensions`**
  (`vendor/taffy/src/compute/common/mod.rs` `apply_preferred_aspect_ratio`, `flexbox.rs`,
  `grid/mod.rs`, `grid/alignment.rs`, `block.rs`, `leaf.rs`):
  `flexbox.rs` and `grid/mod.rs` previously applied `aspect-ratio` only to `style.size()`,
  ignoring parent-supplied definite axes (such as a block container's stretched width on
  `display: flex; width: auto; aspect-ratio: 1.25`), which collapsed containers like The
  Guardian's `DIV.dcr-l97w7y`/`FIGURE.video-container` to `0px` height (`sw: 1670px`).
  All container algorithms now share `apply_preferred_aspect_ratio` on `known_dimensions`,
  treat ratio-derived axes with `overflow: visible` and `min-*: auto` as CSS Sizing 4
  automatic minimum floors (`aspect_ratio_auto_min`, including `ComputeSize` short-circuit
  guards and main-axis `node_inner_size` updates so overflowing items do not shrink), and
  apply `aspect_ratio_adjustment` for `box-sizing: content-box` (also in `leaf.rs`). On
  The Guardian `/europe`, `FIGURE.video-container` is now `620×496`, `DIV.dcr-179wty7`
  `551×496`, and `VIDEO.dcr-9xh1ht` `551×441` (`125/125` imgs, `0` errors).
- **Column-flex pseudos, `display: list-item` markers, and pseudo `content: url(...)` images**
  (`obscura-render/src/dom.rs` `build_in_flow_pseudo`, `style.rs`, `lib.rs`, `css.rs`
  `unescape_css_string`, `paint.rs` `data_url_intrinsic_metadata`/`paint_in_flow_generated_box`):
  authored `flex-direction: column` containers with inline content or in-flow pseudos are no
  longer rewritten to wrapping flex rows (only UA `internal_flex_container` stand-ins are),
  fixing `lobste.rs` single-digit `.upvoter` stacking and `docs.rs` rustdoc toolbar alignment.
  In-flow pseudos in flex/grid containers now always build a single generated box so multi-word
  text stays horizontal inside one item. `LayoutStyle::is_list_item` tracks `<li>` /
  `display: list-item` so overridden `<li style="display: inline-block|block">` suppresses
  markers (stray `◦` bullets on `lobste.rs`). `unescape_css_string` drops CSS Syntax 3 §4.3.4
  escaped line continuations, and in-flow generated pseudo boxes now resolve intrinsic `data:`
  image dimensions and paint `content: url(...)` (fixing `docs.rs` toolbar icons and `Help`).
- **Reflected `HTMLIFrameElement` string attributes**
  (`obscura-js/js/bootstrap.js` `HTMLIFrameElement`):
  added reflected string getters/setters for `width`, `height`, `allow`, `frameBorder`,
  `loading`, `scrolling`, `marginWidth`, `marginHeight`, `align`, and `longDesc` (fixing
  IMDb's `TypeError: Cannot read properties of undefined (reading 'includes')` in
  `rsbm2A7Ftq8Ff7t.js`).
- **Ratio-only inline `<svg viewBox>` sizing and native input `text-indent`**
  (`obscura-render/src/dom.rs`, `inline.rs` `measure_taffy`, `paint.rs`):
  auto/auto inline `<svg>` elements with a `viewBox` (no natural pixel dimensions) now
  register via `register_replaced_intrinsic` with `ratio_only_available_width` from their
  containing block instead of falling back to `300x(300/ratio)` (which blew up The
  Guardian's `BUTTON.play-pause-icon` SVG from `56x56` to `300x300` and overflowed the
  page to `sw: 1395`). `measure_taffy` also guards `stretch_width` with
  `known.height.is_none()` so definite-height `width: auto` boxes still transfer ratio
  from height. `paint.rs` now applies `style.text_indent` when painting single-line
  `<input>` / `<textarea>` labels so negative sprite-replacement indents (Amazon's
  `#nav-search-submit-button` `"Go"` with `text-indent: -1000px`) clip cleanly outside
  the control instead of painting over background icons.
- **Dynamic `<script src>` and form submission base URL in `about:blank`/`srcdoc` frames**
  (`obscura-js/js/bootstrap.js` `__prepareInsertedScript`, `HTMLFormElement.prototype.submit`):
  script URL resolution and form submission now resolve relative and protocol-relative URLs
  against `script.baseURI` / `this.baseURI` (falling back to `_documentBase()`, then
  `globalThis.location?.href`) instead of reading only `location.href`, so `about:blank`
  and `srcdoc` child frames inherit their creator's base URL (fixing NYTimes
  `Dynamic script URL resolve failed (//rumcdn.geoedge.be/.../grumi.js)`).
- **Deferred signed `calc()` insets for absolute and relative boxes**
  (`obscura-render/src/lib.rs` `LayoutStyle::inset_calc`, `style.rs`
  `GridCalcExpression::parse_signed`/`length_percentage_auto`, `dom.rs`, `paint.rs`):
  percentage-bearing `calc()` insets on non-sticky `position: absolute`/`relative` elements
  and pseudos now defer to Taffy (and `paint.rs` absolute pseudo resolution) instead of
  resolving vertical percentages against `viewport.1`, and `parse_signed` preserves negative
  results (fixing The Guardian `BUTTON.play-pause-icon` `top/left: calc(50% - 28px)`).
- **Text baseline for single-line `<input>` / `<select>` and `<textarea>` `overflow: auto`**
  (`vendor/taffy/src/tree/taffy_tree.rs` `MeasureFunction::baselines`, `obscura-render/src/inline.rs`
  `ReplacedItem::control_text_metrics`, `dom.rs` `is_native_text_baseline_control`, `style.rs`):
  single-line text-bearing native controls register a text-baseline measure context (even when
  sized by `Px`), opt out of `baseline_at_bottom`, and return `last_baseline = first_baseline`
  via `f32::INFINITY`; `<textarea>` gets UA `overflow: auto` so it aligns on its bottom edge
  (fixing `docs.rs` top-bar magnifier icon sitting at `y=20` instead of `y=9`).
- **HTML `[popover]` UA rule and `:popover-open` pseudo-class**
  (`obscura-dom/src/tree.rs` `FormControlState::popover_open`, `selector.rs`
  `PseudoClass::PopoverOpen`, `obscura-js/src/ops.rs` `set_popover_open`, `js/bootstrap.js`
  `_DOM_MUTATION_COMMANDS`, `obscura-render/src/dom.rs`):
  wired live `showPopover()`/`hidePopover()` state into native DOM and `:popover-open`, and
  added the UA rule `[popover]:not(:popover-open):not(dialog[open]) { display: none; }`
  (fixing YouTube home's stray `16x16` grey `<yt-popover popover="manual">` box at `(0, 302)`).
- **Exact `extra_px` compensation for `stacked_pct` flow siblings**
  (`obscura-render/src/inline.rs` `TextEngine::retain_calc`, `dom.rs`
  `build_children_with_float_zone`):
  when clearing percentage floats lift an `extra_px` margin onto their wrapper, flow siblings
  now use `calc((fp/rem)*100% + (fp*extra_px/rem)px)` capped at `max-width: 100%` so they keep
  their exact parent-relative percentage width (fixing The Verge `.ot-dpd-container` `410 -> 424 px`).
- **Limits against hostile CSS** (`obscura-render`): `var()` expansion 2 MiB per value, nested selectors
  64 KiB, flattened rules 256 MiB, block nesting 64, 1000 grid tracks and lines, font size 4096 px,
  layout depth 2048, live paint layers 512 MiB. Inline SVG and conic or tiled gradients paint only the
  visible part or a bounded raster. Beyond a limit content is left out; before, a page could end the browser.
- **CSS reading** (`css.rs`, `style.rs`): strings, escapes and unquoted `url()` are text to the sheet
  parser, and the end of the sheet closes open blocks. The `background` shorthand reads position and
  colour in any order; `inherit`/`unset`, `%` alpha and opacity, every angle unit and upper-case
  keywords work. External SVG images use the raster cache.
- **SourceBuffer.abort()** (`bootstrap.js`, `media.rs` `op_mse_abort`): ends only the running append,
  fires `updateend`, and the next append starts a new segment.
- **MCP, WebDriver, CLI** (not used by rBrowser): waits no longer lose a slow navigation; notifications
  get 202; event streams count as connections; navigations from scripts and timers are followed; special
  keys are pressed; `scrape --eval` reports errors; a failed accept does not end a server.
- **Origin checks in Rust** (`ops.rs`): fetch, sync XHR, WebSocket, postMessage targets and iframe access
  use the calling document's origin from Rust, not values the page can forge. Code of a removed frame
  gets an empty opaque document.
- **User activation from the host** (`op_open_window`, `op_navigate_ancestor`): only CDP mouse and key input
  allows a popup (one per input, within 5 s), beforeunload dialogs and `_top`/`_parent` navigation from
  frames of another origin.
- **Limits on page data**: console 64 KiB per message and 1,000 objects, 64 MiB queued binding calls, 8 MiB
  window messages, response bodies 16 MiB (scripts) and 32 MiB (page) per tab, IndexedDB 256 MiB with
  64 MiB per origin, expanded author CSS 64 MiB, selectors 128 levels.
- **Media lifetime**: removed frames close their players; elements removed from the document pause.
- **Stylesheets and documents** (`page.rs`): `@import` honours `layer` and `supports()` and counts only before
  the first rule; stylesheets and frame scripts with an HTTP error are ignored; 204/205 keep the page
  (`net::ERR_ABORTED`); `data:` URLs follow the Fetch standard (a raw `#` starts the fragment); only
  `file:` documents import `file:` modules.
- **Scripted responses**: the 30 s limit covers the wait for the headers only; bodies may run up to 24 h, except
  loads the page itself waits for. `Response.body` has backpressure: at most 32 unread chunks (about 0.5 MiB
  each) are held, then the socket is left alone. Repeated header lines combine.
- **Redirects**: 301/302 turn only POST into GET, the fragment is kept, and `Cookie` / `Proxy-Authorization`
  set by the caller do not cross origins.
- **Cookies**: those with control characters are dropped, also on import; the `Cookie` header is ordered by
  path length, then age; two-digit expiry years count.
- **`wss:`** uses `SSL_CERT_FILE`/`SSL_CERT_DIR` on rustls and repairs incomplete chains on the Chrome-like
  transport.
- **`history.pushState`/`replaceState`** fire no `hashchange`; a clicked hash link navigates like `location.hash`.
- **One browser per page** (`page.rs` `set_user_agent_override`, `stealth_platform.rs` `BrowserFamily`):
  `Emulation.setUserAgentOverride` changed the HTTP client of every page in the context and never reached the
  stealth client. It now belongs to its page and to the windows that page opens. The User-Agent decides the rest:
  handshake profile, `sec-ch-ua` (none for Firefox), `Accept`, and in `bootstrap.js` the brands, `vendor`,
  `oscpu` and the Chromium-only objects. The brand order follows real Chrome: the permutation table says where
  each brand goes. shortcut: V8 itself (error texts, `Error.captureStackTrace`) still tells a Firefox tab apart,
  and CORS preflights go through the rustls client, as before.
