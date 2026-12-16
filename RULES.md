# Platform rules

Binding on every change here. Emu198x's
[RULES.md](https://github.com/emu198x/emu198x/blob/main/RULES.md) applies too.

1. **Unsafe code lives in `emu198x-win-menu` only,** and only in its `attach`
   module: one call, which hands the menu bar to a Win32 window. Every other
   crate keeps `unsafe_code = "forbid"`. A second unsafe block needs its own
   decision. `crates/emu198x-win-menu/tests/lint_exception.rs` enforces this,
   and the reasons are in the
   [Windows menu decision](https://github.com/emu198x/emu198x/blob/main/decisions/windows-menu-unsafe-exception.md).
2. **`emu198x-shell` never depends on Asm198x.** The assembler writes
   `.debug198x` files and the shell reads them, through the `debug198x` crate.
3. **No crate here depends on a machine, a chip or a CPU.** Every machine
   depends on these, so a tie the other way would give them versions they
   haven't earned.
4. **No crate reads another's files.** Each keeps its own version, changelog
   and test data, because each is to have its own repository later
   ([the plan](https://github.com/emu198x/emu198x/blob/main/docs/plans/2026-12-16-platform-crates.md)).
5. **Linux builds don't link GTK.** The GTK window is a separate program in
   emu198x/emu198x, for the reasons in the
   [GTK window decision](https://github.com/emu198x/emu198x/blob/main/decisions/gtk-window-process.md).
