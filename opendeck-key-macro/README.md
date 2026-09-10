# opendeck-key-macro

[OpenDeck](https://github.com/nekename/OpenDeck) plugin to assign a key or keyboard
combination to a button **by typing it directly as text**, with the icon
generated automatically showing that combination.

**Generic**: doesn't depend on the K1 Pro protocol or any specific hardware.

## Why it exists (instead of using OpenDeck's "Simulated Input")

OpenDeck's native action for simulating keyboard input uses the `enigo` crate, which on
Linux by default injects events via X11/XTest. In a native **Wayland** session those
events only reach XWayland windows, not native Wayland windows, and several compositors
block them for security — the result is that the key simply does nothing.

This plugin uses **[`ydotool`](https://github.com/ReimuNotMoe/ydotool)**, which injects
at the kernel level (`/dev/uinput`), working the same way on X11 and Wayland regardless
of the compositor.

## Syntax

Separate keys with `+`:

- **Modifiers**: `ctrl`, `alt`, `shift`, `win`/`meta`/`cmd`.
- **Special key aliases**: `del`, `ins`, `pgup`, `pgdn`/`pgdw`, `home`, `end`,
  `esc`, `enter`, `space`, `tab`, `backspace`.
- **Letters, numbers, single symbols** (`@`, `v`, `5`) and **F1**–**F24**: written as
  they are, with no alias.

Examples: `ctrl+del`, `ctrl+alt+t`, `ctrl+v`, `pgdn`.

Internally, the plugin translates those short aliases to the exact key name that
`ydotool` needs to receive (e.g. `pgdw` → `PageDown`) — typing the short alias without
this translation doesn't cause an error, but it doesn't do anything either, because
`ydotool` doesn't validate key names.

## Customizable icon

- **Background**: your own image (uploaded from the property inspector, cropped
  "cover"-style to the key's square) or plain black by default.
- **Font size**: 12 to 96px.
- **Bold** and **italic**, combinable.
- The text is drawn with an automatic black outline so it reads over any
  background, with automatic line wrapping if the combo doesn't fit on a single line.

## Requirements

- `ydotool` installed.
- `ydotoold` (the daemon) running. On Wayland it's mandatory; on X11 it can work
  without it but with more latency.

### Setting up `ydotool`/`ydotoold` on Linux

```bash
sudo apt install -y ydotool ydotoold   # Debian/Ubuntu; equivalent package on other distros

# Daemon as a systemd user service (no sudo required on every startup):
mkdir -p ~/.config/systemd/user
cat > ~/.config/systemd/user/ydotoold.service <<'EOF'
[Unit]
Description=ydotool daemon

[Service]
ExecStart=/usr/bin/ydotoold
Restart=on-failure

[Install]
WantedBy=default.target
EOF

systemctl --user daemon-reload
systemctl --user enable --now ydotoold
```

The user must belong to the `input` group for `/dev/uinput` to be accessible without
sudo (usually it already is; if not: `sudo usermod -aG input $USER` and log back in).

## Build

```bash
just package
```

Generates `build/com.community.opendeck-key-macro.sdPlugin/` and the installable `.zip`.
Includes the DejaVu Sans fonts embedded in the binary (see `CREDITS.md` at the repo
root).

## Install

In OpenDeck: **Plugins → Install from file**, choose the `.zip`.
