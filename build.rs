fn main() {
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
