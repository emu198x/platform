# emu198x-gtk-window

The GTK 4 window that an [Emu198x](https://emu198x.github.io/) emulator opens
on Linux.

You don't run it yourself. Every Linux emulator download includes it, and the
emulator starts it when it needs a window. The emulator keeps the machine;
this program draws the picture and the menus, and sends input back. Keeping
GTK in a program of its own means the emulators' headless modes run where GTK
isn't installed. If the window is missing, the emulator opens a plain one.

To build it, install GTK 4.6 or later with its development files, ALSA's and
udev's:

```sh
cargo install --locked emu198x-gtk-window --features gtk
```

Then point an emulator at it with `EMU198X_GTK_WINDOW`. The two talk in the
messages of `emu198x_ui::window_protocol`, and an emulator from an
incompatible release opens its plain window instead.

[Why it's a separate program](https://github.com/emu198x/emu198x/blob/main/decisions/gtk-window-process.md).

## Licence

GPL-2.0-or-later.
