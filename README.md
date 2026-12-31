# usage-core

Usage collection and pricing shared by Chronicles, CrossBar and Agents Rewind, built on
[tokscale-core](https://github.com/junhoyeo/tokscale) (MIT, Junho Yeo).

Apps depend on this crate only and reach tokscale-core through `usage_core::tokscale_core`, so the
revision is pinned in one place.

## Updating tokscale-core

1. Change `rev` in `Cargo.toml` and `TOKSCALE_CORE` in `src/report.rs`.
2. Run `cargo test`.
3. Push the commit. In each app, set it as `rev` of the `usage-core` dependency, run the app's tests, and compare totals
   with the previous build.

Lock files keep `flate2` at 1.1.9, the version upstream tokscale locks.
