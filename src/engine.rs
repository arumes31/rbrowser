//! Runs Obscura's CDP engine (V8 + DOM + layout + raster) inside this process.

use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Same defaults as `obscura serve` (crates/obscura-cli/src/main.rs).
const V8_FLAGS: &str = "--max-old-space-size=4096 --max-semi-space-size=4 --optimize-for-size --baseline-batch-compilation-threshold=131072";
/// V8 takes its stack guard from the native thread; the CLI reserves 512 MiB too.
const ENGINE_STACK_BYTES: usize = 512 * 1024 * 1024;

pub struct Engine {
    pub port: u16,
    /// Bearer token: any web page can open a WebSocket to a loopback port, so CDP needs one.
    pub token: String,
}

/// Starts the engine on a random loopback port and waits until V8 is initialised.
pub fn start(storage_dir: Option<PathBuf>) -> anyhow::Result<Engine> {
    let token = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
    // SAFETY: called from main before any other thread exists; the engine reads these at startup.
    unsafe {
        std::env::set_var("OBSCURA_CDP_TOKEN", &token);
        // A desktop browser must reach localhost and the LAN; Obscura blocks them by default.
        std::env::set_var("OBSCURA_ALLOW_PRIVATE_NETWORK", "1");
    }
    obscura_js::set_v8_flags(V8_FLAGS);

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
                        false,
                        None,
                        false,
                        storage_dir,
                        true,
                        obscura_cdp::DEFAULT_MAX_CONNECTIONS,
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
