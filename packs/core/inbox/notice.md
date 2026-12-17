inbox pack: third-party notices

The pack embeds no model, font or dataset. Its two plugins are WebAssembly builds of this Rust code and the
crates listed below, each under the licence shown (SPDX expression, as the crate declares it). The list is
the output of

  cargo tree -e normal --target wasm32-wasip1 --format '{p}|{l}' --prefix none

run in plugins/inbox and plugins/inbox_expiry, so it is the set linked into the modules, not every crate in
Cargo.lock. Where a crate offers a choice (MIT OR Apache-2.0), the pack uses it under either; the full text of
the MIT, Apache-2.0 and Unlicense licences is in each crate's published source
(https://crates.io/crates/<name>) and the Apache-2.0 text is at https://www.apache.org/licenses/LICENSE-2.0.

Crates linked into the plugins

  itoa 1.0.19  MIT OR Apache-2.0
  memchr 2.8.4  Unlicense OR MIT
  serde_core 1.0.230  MIT OR Apache-2.0
  serde_json 1.0.157  MIT OR Apache-2.0
  zmij 1.0.23  MIT
