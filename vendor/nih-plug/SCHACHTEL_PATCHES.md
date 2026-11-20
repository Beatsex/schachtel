# Vendored nih-plug

`nih_plug` and `nih_plug_derive` from https://github.com/robbert-vdh/nih-plug at commit
`de421011f41a6d10fc8c7a6084e4f4dee0143683` (ISC license, see `LICENSE`), used through the
`[patch]` section of the workspace `Cargo.toml`. Upstream is in maintenance mode; the community
fork (nice-plug) has the same two bugs.

Only these files differ from upstream:

- `Cargo.toml`, `nih_plug_derive/Cargo.toml`: upstream `[workspace]`, `[profile.*]`,
  `[dev-dependencies]` sections removed so the crates build inside schachtel's workspace; one
  upstream `unused_imports` warning silenced via `[lints.rust]`.
- `src/wrapper/clap/wrapper.rs`, `ext_state_load`:
  1. Reject state blobs whose length prefix exceeds 64 MiB instead of allocating it. Found by
     clap-validator `state-invalid-random`: random bytes made the plugin abort the host process.
  2. After a successful state load, ask the host to rescan parameter values
     (`CLAP_PARAM_RESCAN_VALUES`). Found by clap-validator `state-reproducibility-*`.

To update: copy `src/`, `LICENSE`, `nih_plug_derive/` from the new upstream commit, re-apply the
two changes (search for `schachtel patch`), bump the rev in the workspace manifest.
