# Vendored rust-glass 0.4.0 (prototype only)

Copied unchanged from crates.io `rust-glass` 0.4.0 (MIT OR Apache-2.0, see LICENSE-*), with one
patch for the schachtel embedding spike:

- `src/surface_host.rs` (new) + `pub mod surface_host;` in `src/lib.rs`: a public host that
  draws into a window someone else owns (a plugin's child view), fed with `input::Event`s and
  driven by the owner's frame timer. Uses the crate's own `Gpu`/`Renderer`/`run_ui`.

Upstream does not take contributions yet; a real adoption would need this upstreamed or a fork.
