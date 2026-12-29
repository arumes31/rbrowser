fn main() {
    let version = std::env::var("RBROWSER_VERSION")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            std::fs::read_to_string("VERSION")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
    let repo = std::env::var("RBROWSER_UPDATE_REPO")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "arumes31/rbrowser".to_string());
    println!("cargo:rustc-env=RBROWSER_VERSION={version}");
    println!("cargo:rustc-env=RBROWSER_UPDATE_REPO={repo}");
    println!("cargo:rerun-if-env-changed=RBROWSER_VERSION");
    println!("cargo:rerun-if-env-changed=RBROWSER_UPDATE_REPO");
    println!("cargo:rerun-if-changed=VERSION");

    // Embed rbrowser.manifest (segment heap) in the program and in the test binaries that
    // measure its memory. MSVC only; other targets keep their defaults.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        // Read when the script runs, not when it was compiled: a worktree sharing this target
        // directory would otherwise link the manifest of the tree that built the script first.
        let dir = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR");
        let manifest = std::path::Path::new(&dir).join("rbrowser.manifest");
        for kind in ["bins", "tests"] {
            println!("cargo:rustc-link-arg-{kind}=/MANIFEST:EMBED");
            println!("cargo:rustc-link-arg-{kind}=/MANIFESTINPUT:{}", manifest.display());
        }
        println!("cargo:rerun-if-changed=rbrowser.manifest");
        println!("cargo:rerun-if-env-changed=CARGO_MANIFEST_DIR");
    }
}
