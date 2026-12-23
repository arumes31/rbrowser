fn main() {
    // Embed rbrowser.manifest (segment heap) in the program and in the test binaries that
    // measure its memory. MSVC only; other targets keep their defaults.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("rbrowser.manifest");
        for kind in ["bins", "tests"] {
            println!("cargo:rustc-link-arg-{kind}=/MANIFEST:EMBED");
            println!("cargo:rustc-link-arg-{kind}=/MANIFESTINPUT:{}", manifest.display());
        }
        println!("cargo:rerun-if-changed=rbrowser.manifest");
    }
}
