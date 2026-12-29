# Contributing to rBrowser

Thank you for helping improve rBrowser.

## Development Setup

Requirements on Windows x64:

- Rust toolchain pinned in `rust-toolchain.toml` (MSVC target required for V8 prebuilts)
- Visual Studio 2022 Build Tools (Desktop development with C++)
- LLVM (`libclang`, default `C:\Program Files\LLVM\bin`)
- CMake and NASM for BoringSSL (included with Strawberry Perl) when building the default `chrome-network` feature

Run builds from a Developer PowerShell for VS 2022:

```powershell
$env:LIBCLANG_PATH = "C:\Program Files\LLVM\bin"
cargo run --release
```

Pass `--no-default-features` to build with `rustls` only (no BoringSSL/CMake/NASM needed).

## Testing

Debug builds abort inside V8 on startup; run rBrowser tests in release mode:

```powershell
cargo test --release
cargo test --release --manifest-path media/Cargo.toml  # a package of its own
```

For targeted engine tests inside `engine/obscura`, run crate tests directly (for example `-p obscura-render --features paint --lib` or `-p obscura-js --features render --lib`).

## Pull Requests

1. Branch from `main` (never commit directly to `main`).
2. Keep changes small and focused; avoid unrelated formatting churn.
3. Mark modifications inside `engine/obscura/` with an `rbrowser:` comment so upstream merges stay easy.
4. Add a unit or runtime test for every non-trivial fix, and verify the test fails without your fix.
5. Update `engine/README.md` for engine behavior changes and `CHANGELOG.md` for user-facing changes.
6. Never commit site dumps, credentials, profile folders, or `engine/obscura/render-repros/`.

By participating in this project you agree to follow our [Code of Conduct](CODE_OF_CONDUCT.md).
