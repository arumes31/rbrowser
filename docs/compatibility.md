# Website Compatibility

rBrowser embeds Obscura with a Chrome-like TLS and HTTP/2 transport (`wreq`/BoringSSL) enabled by default (`chrome_like_network: true` in `settings.json`). Every request type shares it: documents, scripts, fonts, XHR, workers, WebSockets, and media.

## Network Transport

- Tabs present Chrome 148, Edge 148 or Firefox 151: User-Agent, client hints, `Accept` headers and TLS/HTTP/2 fingerprint (right-click a tab, or `identify_as`; Chrome's handshake is the same from 132 to 148). The fingerprint needs BoringSSL (`--no-default-features` or `RBROWSER_RUSTLS=1` switches to rustls, which changes only the headers).
- Trusts Mozilla root certificates, the Windows certificate store, and `SSL_CERT_FILE` / `SSL_CERT_DIR`.
- Fetches missing intermediate certificates via AIA automatically on Windows, matching Chrome.
- Supports `EventSource` and real `WebSocket` connections (e.g., live Twitch chat).

## Large-Scale Crawl Summary

In December 2026, `tests/zz_crawl.rs` loaded **10,299 popular sites** (one per process, rustls transport) with zero crashes and zero hangs:

- 26% loaded cleanly
- 14% ended at a network error
- 18% hit a bot-protection page
- ~33% did not reach `complete` within the crawl timeout

Re-testing 39 bot-protected sites with the BoringSSL transport allowed 5 additional sites to load; the remaining 34 depend on signals beyond TLS/HTTP/2. On 24 clean sites, both transports reached `complete` identically (median 2.9 to 3.3 s).

## Media Playback

- Windows Media Foundation decodes MP4 (H.264, AAC; HEVC where installed) both for progressive files and `MediaSource` streams.
- Verified off-screen with `tests/zz_soak.rs`: 30 minutes of 720p MSE playback at 30 fps without stalls, 10 minutes with audio keeping clock drift under 0.02 s, and 24 minutes of live Twitch 720p60 playback at ~52 fps.
- YouTube watch pages play in real time for roughly 45 to 60 s before YouTube returns `ump.spsrejectfailure` (stream protection/BotGuard attestation, not network fingerprinting).

## Engine Fix Log

Detailed engine-level CSS, DOM, JS, layout, and paint fixes live in [engine/README.md](../engine/README.md).
