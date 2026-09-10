# opendeck-gif-player

[OpenDeck](https://github.com/nekename/OpenDeck) plugin that loops a `.gif` animation, at
its native speed, on any key with an LCD screen.

**Generic**: it does not depend on the K1 Pro protocol or on any specific hardware — it
just calls `setImage` like any other plugin (clock, hardware graph, etc.). The device
driver (`opendeck-k1pro-plugin` or another) is what receives those images and sends them
to the physical screen.

## Why it exists

OpenDeck doesn't animate a `.gif` assigned as a static icon: it sends a single frame and
never more. This plugin decodes the full GIF and runs its own loop, sending each frame
with `setImage` and honoring each frame's native delay.

## What it does

- You pick a `.gif` file from the key's property inspector; it plays in a loop
  indefinitely.
- Optional action on key press (does not affect the animation, which keeps its own loop):
  - Open a URL.
  - Run a command or launch an app.
  - Simulate a key combination via `ydotool` (free-form syntax, e.g. `ctrl+alt+t`,
    `alt+F4` — no special-key aliases; for that use `opendeck-key-macro`).

## Requirements

- For the "hotkey" action: `ydotool` installed and accessible on the `PATH` (doesn't need
  `ydotoold` running if you're going to use `ydotool` with xdotool/X11 — on Wayland you do
  need the daemon, see the `opendeck-key-macro` README for the full setup).

## Build

```bash
just package
```

Generates `build/com.community.opendeck-gif-player.sdPlugin/` and the installable `.zip`.

## Install

In OpenDeck: **Plugins → Install from file**, pick the `.zip`.
