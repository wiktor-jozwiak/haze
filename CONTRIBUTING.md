# Contributing to Haze

## Before a pull request

```sh
cargo fmt --all --check
cargo test --release --workspace --locked
```

These are what CI runs on Linux. On Debian / Ubuntu install `libasound2-dev libfontconfig1-dev libxkbcommon-dev` first. Windows and macOS are built in CI.

- One topic per pull request. Branch from `main`.
- Commit subjects follow the history: `fix(gen3): …`, `feat: …`, `test: …`, `ci: …`.
- In the description say what was broken or added, how you tested it, and on which hardware (or that you had none).
- A bug fix comes with a test that fails without it.
- Code, comments and docs are in English.

## Code

- Follow the surrounding code. `rustfmt` decides formatting.
- Comments explain why, or what the numbers mean; do not repeat the code.
- Change `Cargo.lock` only when the dependencies change.

### Light on resources

- The UI uses Slint's software renderer. Do not add OpenGL, Vulkan or another GPU context.
- Redraw and wake up on events, not by polling. Nothing hidden should do work every frame.
- The audio callback never allocates or blocks. A test fails on the first allocation.

### KATANA MkII and Gen 3

- The two generations differ in block names, parameter names, type numbers and type labels (`PITCH SHIFTER` on MkII is `PITCH SHIFT` on Gen 3).
- Resolve parameters for the patch's model; `Patch::value` with a MkII name returns 0 on a Gen 3 patch.
- Test both models when a change touches patch data.
- `map_gen.rs`, `convert_gen.rs` and the other `@generated` files are not edited by hand; change the script in `tools/`.

### Other

- The plugin copies items out of the app in `crates/haze-plugin/build.rs`. A new helper used by those items has to be listed there.
- `vendor/cpal` is patched; see [HAZE-PATCH.md](vendor/cpal/HAZE-PATCH.md) before touching it.

## UI changes

Add a screenshot to the pull request. `haze --png out.png --size 1600x1000` renders the window offscreen, and `haze snapshot-check crates/katana-studio/tests/golden` compares it with the golden images.

## Hardware

Nothing in a test may need an amp; use the fake KATANA of the MIDI tests. If your change writes to an amp, say which model and firmware you tried it on. For a model Haze does not support yet, attach a `haze sysex-dump` report to an issue.
