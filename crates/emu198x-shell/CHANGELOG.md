# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.45.13](https://github.com/emu198x/platform/compare/emu198x-shell-v0.45.12...emu198x-shell-v0.45.13) - 2027-01-02

### Fixed

- *(shell)* let typed text wait for a machine that is still busy

## [0.45.12](https://github.com/emu198x/platform/compare/emu198x-shell-v0.45.11...emu198x-shell-v0.45.12) - 2027-01-02

### Added

- *(shell)* find DMS disks in a zip, the Open dialog and by drag and drop

## [0.45.11](https://github.com/emu198x/platform/compare/emu198x-shell-v0.45.10...emu198x-shell-v0.45.11) - 2027-01-02

### Added

- *(shell)* open disks and other media packed with gzip

## [0.45.10](https://github.com/emu198x/platform/compare/emu198x-shell-v0.45.9...emu198x-shell-v0.45.10) - 2026-12-30

### Fixed

- let Open and drag and drop take every type a zip can hold

## [0.45.9](https://github.com/emu198x/platform/compare/emu198x-shell-v0.45.8...emu198x-shell-v0.45.9) - 2026-12-30

### Fixed

- *(shell)* open zipped media for every type a machine loads

## [0.45.8](https://github.com/emu198x/platform/compare/emu198x-shell-v0.45.7...emu198x-shell-v0.45.8) - 2026-12-27

### Performance

- *(shell)* scan captured colours without allocating an RGBA image

## [0.45.7](https://github.com/emu198x/platform/compare/emu198x-shell-v0.45.6...emu198x-shell-v0.45.7) - 2026-12-26

### Performance

- *(shell)* trim a picture's edges a row at a time

## [0.45.6](https://github.com/emu198x/platform/compare/emu198x-shell-v0.45.5...emu198x-shell-v0.45.6) - 2026-12-25

### Added

- *(ui)* insert blank media and export disks from the window

## [0.45.5](https://github.com/emu198x/platform/compare/emu198x-shell-v0.45.4...emu198x-shell-v0.45.5) - 2026-12-24

### Added

- offer the shell and pointer crates under MIT or Apache-2.0

## [0.45.4](https://github.com/emu198x/platform/compare/emu198x-shell-v0.45.3...emu198x-shell-v0.45.4) - 2026-12-24

### Added

- *(shell)* look up symbols in the memory bank that is switched in

## [0.45.3](https://github.com/emu198x/platform/compare/emu198x-shell-v0.45.2...emu198x-shell-v0.45.3) - 2026-12-23

### Fixed

- load a zipped cartridge whatever the ROM inside is called

## [0.45.2](https://github.com/emu198x/platform/compare/emu198x-shell-v0.45.1...emu198x-shell-v0.45.2) - 2026-12-23

### Added

- give each gamepad its own player

## [0.45.1](https://github.com/emu198x/platform/compare/emu198x-shell-v0.45.0...emu198x-shell-v0.45.1) - 2026-12-23

### Added

- *(shell)* recognise ROMs split over pairs of chips

## [0.45.0](https://github.com/emu198x/platform/compare/emu198x-shell-v0.44.16...emu198x-shell-v0.45.0) - 2026-12-22

### Added

- *(shell)* [**breaking**] stop at an address only when a condition holds

## [0.44.16](https://github.com/emu198x/platform/compare/emu198x-shell-v0.44.15...emu198x-shell-v0.44.16) - 2026-12-22

### Fixed

- *(shell)* read up to 64 KiB of memory in one call

## [0.44.15](https://github.com/emu198x/platform/compare/emu198x-shell-v0.44.14...emu198x-shell-v0.44.15) - 2026-12-22

### Fixed

- *(shell)* poke words in the CPU's own byte order

## [0.44.14](https://github.com/emu198x/platform/compare/emu198x-shell-v0.44.13...emu198x-shell-v0.44.14) - 2026-12-22

### Fixed

- *(shell)* steer up when a gamepad stick is pushed up

## [0.44.13](https://github.com/emu198x/platform/compare/emu198x-shell-v0.44.12...emu198x-shell-v0.44.13) - 2026-12-22

### Added

- *(shell)* open zipped cartridges for every machine that takes one

## [0.44.12](https://github.com/emu198x/platform/compare/emu198x-shell-v0.44.11...emu198x-shell-v0.44.12) - 2026-12-21

### Fixed

- *(shell)* count only completed fields in headless runs
- *(shell)* keep headless runs going while video is inactive

## [0.44.11](https://github.com/emu198x/platform/compare/emu198x-shell-v0.44.10...emu198x-shell-v0.44.11) - 2026-12-17

### Added

- *(shell)* let a machine say which part of its frame to show

### Fixed

- *(shell)* play recordings in the machine's own shape

## [0.44.10](https://github.com/emu198x/platform/releases/tag/emu198x-shell-v0.44.10) - 2026-12-16

### Changed

- The crate now lives in https://github.com/emu198x/platform, and its crates.io
  links say so. No code changes.

## [0.44.9](https://github.com/emu198x/emu198x/compare/emu198x-shell-v0.44.8...emu198x-shell-v0.44.9) - 2026-12-16

### Added

- *(web)* let a page read and write a machine's memory

### Fixed

- Find conventional firmware through USERPROFILE when HOME is absent, preserving
  HOME priority and explicit ROM overrides for launch and variant switching.

### Added

- Add `Family::TandyCoco`, named `tandy-coco` in `machine.family` queries, for
  the Tandy CoCo family that is separating from the Dragon.
- Add the shared `--fullscreen` launch option for desktop machine binaries.

- Add optional typed CPU, blitter and disk-DMA provenance to shared
  memory-write watch records while preserving CPU-only family JSON
- Add optional source and inclusive CCK filters to memory-write watch logs so
  long DMA captures can isolate one hardware agent and time window

### Changed

- Allow bounded `DebugTarget::step_instruction` implementations to report
  consumed complete ticks without implying that an instruction boundary was
  crossed; zero ticks can represent partial progress by a faster CPU
- Add an explicit optional monotonic boundary counter to `DebugTarget` and
  count only completed instructions in shared script and MCP observations;
  targets without a counter retain the exact-step guarantee

### Fixed

- Advance `run_frames` one native boundary at a time so fractional frame
  lengths cannot accumulate into a missing frame on large requests

## [0.44.5] - 2026-12-01

### Added

- Recognize PZX tapes and TRD disks in single-image ZIP archives.

## [0.44.4] - 2026-11-07

### Fixed

- Prime native playback with up to 50 ms of audio after startup, clear and
  underrun so brief packet-delivery delays do not insert gaps; retain whole
  channel frames and bound storage before accepting oversized packets

## [0.44.3] - 2026-11-04

### Fixed

- Reject unknown script fields, including fields on actions with no arguments,
  so misspelled optional limits cannot silently fall back to defaults

## [0.2.0](https://github.com/emu198x/emu198x/releases/tag/emu198x-shell-v0.2.0) - 2026-06-04

### Added

- 68000 disassembler — full ISA + effective-address strictness
- *(dragon)* wire the 6809 debug target — first 6809 isa-disasm consumer
- *(debug)* disassemble the 6502 family via the Asm198x isa_disasm spec crate
- debug-target macros + SG-1000 on the shared debug tools
- shared DebugTarget MCP debug tools + MSX/VIC-20 pilot
- *(colecovision)* operational parity — runtime crate, MCP server, shell-backed script
- *(msx)* operational parity — runtime crate, MCP server, shell-backed script
- sub-frame tick step for cycle-exact MCP debugging
- shared MCP tool registry in emu198x-shell
- type_string MCP tool for Spectrum

### Fixed

- *(spectrum)* three Code198x-authoring speed bumps

### Other

- *(release)* independent per-machine versioning, baseline 0.2.0
- *(debug)* frame the Amiga/68000 gap as a revisit trigger, not a permanent state
- *(debug)* record the two debug-surface tiers (shared DebugTarget vs bespoke)
- *(debug)* make the debug-target macros storage-agnostic
- *(z80)* collapse per-machine stepping into a shared Z80Stepper trait
- cargo fmt + clippy clean across the workspace
- press_key — single-step replacement for press / wait / release
- watch_ay_* — AY register-write tracer
- port_read / port_write — direct bus-level Z80 I/O
- step / run_until_pc / disasm — second half of Z80 debug suite
- query_cpu — read every Z80 register in one MCP call
- full-trace memory_read / poke / watch_memory tools
- Add ScriptStep::QueryAy — decoded AY-3-8912 register state in one call
- Add start/stop audio recording — mirrors video-recording ergonomics
- Spectrum follow-ups: generalise autoload helpers + frame-tick hook
- Add Reset { kind: hard|soft } across ScriptStep, MCP, and script binaries
- cargo fmt --all across the workspace
- Open Emu198x for public release
- Bump cpal 0.15 → 0.17
- Bump png 0.17 → 0.18
- Restore CI: cargo fmt + clippy --all-targets clean across the workspace
- route .sna / .z80 / .zip through portable parsers
- Add MCP server dispatcher + stdio loop
- Add shell-side MCP framework: wire types, Tool trait, registry
- Add ScriptStep::LoadBasicProgram with system-specific dispatch
- Trim pre-recording audio and fade recording boundaries
- Wire video recording into HeadlessSession + ScriptStep vocabulary
- Add shell-side VideoRecorder driving ffmpeg for MP4 capture
- Add SetMachine and AutoloadTape ScriptStep variants
- Fix new clippy lints introduced by Rust 1.95.0
- Add initial DragonDOS VDK disk support
- Add DragonDOS BIN program loading
- Add continuous Dragon gamepad axes
- directed-test passes on actionable workspace gaps
- Add Dragon cartridge and PAK snapshot media
- Add Dragon XRoar-compatible smoke screenshots
- Implement Dragon cassette playback
- Add Dragon machine runtime and native shell
- share native gamepad button mapping
- share native audio output
- preserve stereo in native audio conversion
- Add runtime-nintendo-game-boy: Game Boy at the host boundary
- Tighten 1541 IEC behavior and trace helpers
- Add C64 D64 container import support
- Add C64 VIC colour-write trace
- Add C64 tape autoload and T64 import
- Add C64 host-side program import
- Add shared query-bool waits and tape-stop alias
- Add Spectrum tape autoload workflow
- Add Spectrum UI verifier shell
- Add shared boot wait workflow
- Add Spectrum family query namespace
- Add shared session queries and script observations
- Add shared headless session and JSON scripts
- Add shared headless capture helpers
- Formalize firmware bootstrap and media transport control
- Add stable Rust CI
- Bootstrap workspace and documentation baseline
