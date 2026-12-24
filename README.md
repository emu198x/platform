# platform

The crates every Emu198x machine builds on: the shared shell and its host contracts, the desktop window and GPU video, pointer capture, the Windows menu bar, the application icon, and how a test says its fixture is missing.

| Crate | Registry |
|---|---|
| [`emu198x-shell`](crates/emu198x-shell) | [crates.io](https://crates.io/crates/emu198x-shell) |
| [`emu198x-ui`](crates/emu198x-ui) | [crates.io](https://crates.io/crates/emu198x-ui) |
| [`emu198x-native-video`](crates/emu198x-native-video) | [crates.io](https://crates.io/crates/emu198x-native-video) |
| [`emu198x-pointer`](crates/emu198x-pointer) | [crates.io](https://crates.io/crates/emu198x-pointer) |
| [`emu198x-win-menu`](crates/emu198x-win-menu) | [crates.io](https://crates.io/crates/emu198x-win-menu) |
| [`emu198x-app-icon`](crates/emu198x-app-icon) | [crates.io](https://crates.io/crates/emu198x-app-icon) |
| [`emu198x-gtk-window`](crates/emu198x-gtk-window) | [crates.io](https://crates.io/crates/emu198x-gtk-window) |
| [`emu198x-test-skip`](crates/emu198x-test-skip) | [crates.io](https://crates.io/crates/emu198x-test-skip) |

Part of [Emu198x](https://github.com/emu198x/emu198x), a family of
cycle-accurate retro-computing emulators. Used by every Emu198x machine family, binary and web player.

Each crate is versioned on its own and bumps only when it changes. Releases go
through release-plz: merging its release pull request tags the crate and
publishes it.

`emu198x-shell` and `emu198x-pointer` are licensed under MIT or Apache-2.0,
whichever you prefer. `docs/provenance.md` says how we checked them. The other
crates are licensed GPL-2.0-or-later until we've checked them too.
