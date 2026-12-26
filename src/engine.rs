//! Runs Obscura's CDP engine (V8 + DOM + layout + raster) inside this process.

use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Same defaults as `obscura serve` (crates/obscura-cli/src/main.rs).
const V8_FLAGS: &str = "--max-old-space-size=4096 --max-semi-space-size=32";
/// V8 takes its stack guard from the native thread; the CLI reserves 512 MiB too.
const ENGINE_STACK_BYTES: usize = 512 * 1024 * 1024;
/// One connection per tab, plus the browser's own.
const MAX_CONNECTIONS: usize = 1024;

/// Windows fonts that cover scripts Obscura's bundled fonts lack (CJK, emoji, symbols, Indic).
const SYSTEM_FONTS: &[&str] = &[
    "msyh.ttc", "YuGothR.ttc", "malgun.ttf", "seguiemj.ttf", "seguisym.ttf", "Nirmala.ttc", "Nirmala.ttf",
];

/// A folder holding only [`SYSTEM_FONTS`]: Obscura loads whole directories, and all of
/// `C:\Windows\Fonts` would cost hundreds of MB. Hard links on the same drive, copies otherwise.
fn font_dir() -> Option<PathBuf> {
    let windows = PathBuf::from(std::env::var_os("WINDIR")?).join("Fonts");
    let dir = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("rBrowser").join("fonts");
    std::fs::create_dir_all(&dir).ok()?;
    for name in SYSTEM_FONTS {
        let (src, dst) = (windows.join(name), dir.join(name));
        if src.exists() && !dst.exists() && std::fs::hard_link(&src, &dst).is_err() {
            let _ = std::fs::copy(&src, &dst);
        }
    }
    Some(dir)
}

pub struct Engine {
    pub port: u16,
    /// Bearer token: any web page can open a WebSocket to a loopback port, so CDP needs one.
    pub token: String,
}

/// Starts the engine on a random loopback port and waits until V8 is initialised, with the
/// Chrome-like transport when the build has it.
pub fn start(storage_dir: Option<PathBuf>) -> anyhow::Result<Engine> {
    // RBROWSER_RUSTLS=1 lets tests compare against the rustls transport.
    start_with(storage_dir, std::env::var_os("RBROWSER_RUSTLS").is_none())
}

/// Like `start`; `chrome_network` false connects through rustls even in a `chrome-network` build.
pub fn start_with(storage_dir: Option<PathBuf>, chrome_network: bool) -> anyhow::Result<Engine> {
    let stealth = chrome_network && cfg!(feature = "chrome-network");
    let token = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
    // SAFETY: called from main before any other thread exists; the engine reads these at startup.
    unsafe {
        std::env::set_var("OBSCURA_CDP_TOKEN", &token);
        // A desktop browser must reach localhost and the LAN; Obscura blocks them by default.
        std::env::set_var("OBSCURA_ALLOW_PRIVATE_NETWORK", "1");
        // Each tab is its own connection (see cdp.rs); they share one live profile.
        std::env::set_var("OBSCURA_CDP_SHARED_PROFILE", "1");
        // The engine's own tracker list would block behind the shield button's back (no badge,
        // no "Off for this site"); the ad blocker decides alone.
        std::env::set_var("OBSCURA_BLOCK_TRACKERS", "0");
    }
    obscura_js::set_v8_flags(V8_FLAGS);
    // Windows their opener cannot reach open as ordinary tabs, each on its own connection and thread.
    obscura_cdp::NOOPENER_WINDOWS_AS_EVENTS.store(true, std::sync::atomic::Ordering::Relaxed);
    #[cfg(windows)]
    crate::media_backend::install();
    if let Some(dir) = font_dir() {
        obscura_js::configure_font_directories(vec![dir]);
    }

    let ready = std::env::temp_dir().join(format!("rbrowser-ready-{}.json", std::process::id()));
    let _ = std::fs::remove_file(&ready);
    let ready_for_thread = ready.clone();
    let (err_tx, err_rx) = std::sync::mpsc::channel::<String>();
    std::thread::Builder::new()
        .name("obscura-engine".into())
        .stack_size(ENGINE_STACK_BYTES)
        .spawn(move || {
            let result = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(anyhow::Error::from)
                .and_then(|rt| {
                    rt.block_on(obscura_cdp::start_with_serve_options_and_platform(
                        0,
                        "127.0.0.1",
                        None,
                        stealth,
                        None,
                        false,
                        storage_dir,
                        true,
                        MAX_CONNECTIONS,
                        obscura_net::StealthPlatform::default(),
                        Some(&ready_for_thread),
                    ))
                });
            let _ = err_tx.send(match result {
                Ok(()) => "engine stopped".into(),
                Err(e) => format!("{e:#}"),
            });
        })?;

    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Ok(err) = err_rx.try_recv() {
            anyhow::bail!("Obscura engine failed to start: {err}");
        }
        if let Ok(text) = std::fs::read_to_string(&ready) {
            let _ = std::fs::remove_file(&ready);
            let record: serde_json::Value = serde_json::from_str(&text)?;
            let port = record["port"].as_u64().ok_or_else(|| anyhow::anyhow!("bad ready file: {text}"))? as u16;
            return Ok(Engine { port, token });
        }
        if Instant::now() > deadline {
            anyhow::bail!("Obscura engine did not start within 60 s");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}
