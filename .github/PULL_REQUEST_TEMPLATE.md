## Summary

<!-- Describe what changed and why. -->

## Area

- [ ] Desktop UI (`src/`)
- [ ] Media (`media/`)
- [ ] Embedded Obscura engine (`engine/obscura/`)
- [ ] Docs / assets (`.github/`, `docs/`, `README.md`)

## Verification

- [ ] `cargo test --release` (or targeted crate tests for engine edits)
- [ ] Added a unit/runtime test for non-trivial behavior changes
- [ ] Verified the new test fails without the fix
- [ ] Updated `engine/README.md` / `CHANGELOG.md` when behavior changed
- [ ] Confirmed no site dumps, secrets, or `engine/obscura/render-repros/` are included
