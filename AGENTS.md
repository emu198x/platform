# platform

> Read [`PRINCIPLES.md`](PRINCIPLES.md) first. [`MANIFESTO.md`](MANIFESTO.md) is why the project exists.

The crates every Emu198x machine builds on: the shared shell and its host contracts, the desktop window and GPU video, pointer capture, the Windows menu bar, the application icon, and how a test says its fixture is missing. They moved out of
[emu198x/emu198x](https://github.com/emu198x/emu198x) with their history under that
repository's [workspace-shape decision](https://github.com/emu198x/emu198x/blob/main/decisions/workspace-shape.md),
and are published so machines and siblings take them from crates.io.

## Binding rules

[`RULES.md`](RULES.md) is binding: where unsafe code may live, and what these
crates may depend on.

These crates carry pictures, sound and input between a machine and its host.
They model no hardware, but the family's accuracy rule reaches them: a
machine's frames, samples and timing pass through unaltered unless the user
chose an effect. Emu198x's
[RULES.md](https://github.com/emu198x/emu198x/blob/main/RULES.md) has the rule
itself.

## Working here

- Rust pinned in `rust-toolchain.toml`. Before pushing: `cargo fmt --all --check`,
  `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`.
- Hardware facts cite the published source by name: title, publisher or author,
  year, and page or section. Never cite a path into the private reference
  library, and never another emulator's code.
- Issues live on `emu198x/emu198x`. A rule that binds how this repository is
  built goes in `RULES.md`, with the reasoning in the commit and pull request;
  this repository adds no `decisions/` files. A rule that binds several
  families is a decision in `emu198x/emu198x`'s `decisions/`.
- `cargo test --workspace` on Linux needs `pkg-config libasound2-dev
  libudev-dev`. The GTK window needs `libgtk-4-dev` as well and is behind its
  `gtk` feature: `cargo test -p emu198x-gtk-window --features gtk`.
  Run the browser test with `wasm-pack test --headless --chrome --release
  crates/emu198x-native-video`.
- Land work through pull requests, rebase-merged. Every commit subject and PR
  title is a conventional commit; `feat`, `fix`, `perf` and `revert` earn a release.
- A change to the public API is a change for every machine that uses it. Say
  what an existing caller has to do, and mark a breaking one `!`. release-plz
  raises the versions, including those of the crates here built on it.
- `emu198x-win-menu` shares `muda` and `winit` with `emu198x-ui`, and a
  dependency update alone doesn't release it. If the Shell semver job says the
  published one no longer fits, its message says what to add to the pull
  request.
- Nothing here runs the machines. Before releasing a breaking change, or one
  that alters timing, audio or video, open a draft pull request on
  `emu198x/emu198x` that points Cargo at the branch with `[patch.crates-io]`,
  and read its results. The patch is never merged.
