hyprland pack: third-party notices

The pack's own code (the `hyprland` plugin and the `plugins/hyprland/` workspace) is
licensed under the Apache License 2.0.

The plugin (plugins/hyprland.afb) links these crates, unmodified, from
crates.io (`cargo tree -e normal --format '{p}|{l}'`):

  block-buffer 0.10, cfg-if 1, cpufeatures 0.2, crypto-common 0.1, digest 0.10,
  itoa 1, libc 0.2, serde 1, serde_core 1, serde_json 1, sha2 0.10,
  thiserror 2, typenum 1                      MIT OR Apache-2.0
  generic-array 0.14, zmij 1                  MIT
  memchr 2                                    Unlicense OR MIT
  unicode-ident 1                             (MIT OR Apache-2.0) AND Unicode-3.0
  proc-macro2, quote, syn, serde_derive,
  thiserror-impl (build time only)            MIT OR Apache-2.0

The native daemon in plugins/hyprland/ is built and installed separately. Its own
dependency licences are checked by `cargo deny check licenses`
(plugins/hyprland/deny.toml: permissive licences and MPL-2.0 only; GPL, LGPL and AGPL
are refused).
