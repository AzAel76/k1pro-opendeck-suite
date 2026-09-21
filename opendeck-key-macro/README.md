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

This plugin uses **`dotool`**, which injects at the kernel level (`/dev/uinput`), working
the same way on X11 and Wayland regardless of the compositor. It replaced an earlier
`ydotool`-based version: `ydotool`'s CLI is one-shot (a fresh process spawned per
keystroke, never reaped by the old code), which turned out to be the actual source of
flakiness under fast/repeated presses on some setups (KWin/Wayland included). `dotool`
reads commands from stdin, so this plugin keeps a single persistent `dotool` process
running and just writes one line per keypress to it instead.

## Key repeat

Holding the key down (past ~500ms) auto-repeats the combo about every 40ms until
released, similar to a physical keyboard — the K1 Pro driver reports genuine press and
release events, so the plugin can tell "held" apart from "tapped". A quick tap only ever
sends the combo once.

## Syntax

Separate keys with `+`:

- **Modifiers**: `ctrl`, `alt`, `shift`, `win`/`meta`/`cmd`.
- **Special key aliases**: `del`, `ins`, `pgup`, `pgdn`/`pgdw`, `home`, `end`,
  `esc`, `enter`, `space`, `tab`, `backspace`.
- **Letters, numbers, single symbols** (`@`, `v`, `5`) and **F1**–**F24**: written as
  they are, with no alias.

Examples: `ctrl+del`, `ctrl+alt+t`, `ctrl+v`, `pgdn`.

Internally, the plugin translates those short aliases to the exact key name it sends to
`dotool` (e.g. `pgdw` → `PageDown`) — typing the short alias without this translation
doesn't cause an error, but it doesn't do anything either. **Note**: this key-name table
(`KEY_ALIASES` in `src/main.rs`) was carried over from the previous `ydotool`-based
version and hasn't been re-verified against `dotool`'s own key-naming convention on real
hardware — if a combo silently does nothing, check `dotool --help`/its docs for the name
it actually expects.

## Customizable icon

Three icon styles, picked in the property inspector:

- **Keycap (default)**: a procedurally drawn keycap in a color you pick — no image needed.
  It automatically renders two variants and swaps between them live: a raised look at rest
  (full-brightness color, a lighter "sheen" band near the top) and a darker, smaller,
  pushed-in look while the key is held. Text/outline color is chosen automatically for
  contrast against your chosen color.
- **Keycap 3D**: models how a real Stream Deck key actually works — the LCD sits recessed a
  few mm below the button's outer surface, so viewed from below-left the screen appears
  pushed toward the top-right of the frame: a thick bezel stays visible at the near
  (bottom-left) side, almost none at the far (top-right) side. The screen itself stays flat
  and axis-aligned (not tilted or skewed): an earlier version rotated it into an isometric
  diamond, which just looked like broken perspective at real icon size rather than "3D". A
  darker "wall" peeking out along the screen's near edges adds an inner-bevel accent on top
  of that. Same pressed/unpressed distinction as "Keycap" (the wall shrinks and the screen
  darkens when held).
- **Custom image**: your own image (uploaded from the property inspector, cropped
  "cover"-style to the key's square) or plain black by default — same image on press and
  release, matching this plugin's original behavior.

Both keycap styles also have a **Backlit** checkbox, which reveals a separate **Backlight
color** picker: a soft glow, independent of the keycap's own plastic color, bleeding out
around the cap's edges and behind its legend — like an RGB-backlit mechanical keyboard key
where the light color and the keycap color aren't the same thing. It defaults to matching
the keycap color until you pick something else. Implemented by drawing the glow shape/text
in the backlight color on a separate black layer, Gaussian blurring it, and additively
blending the result onto the canvas before the opaque cap/crisp text are drawn on top — so
the blur only ever brightens, matching how a light source behaves. On "Keycap 3D" the near
(bottom-left) bezel is much thicker than the far (top-right) one, so the glow's source shape
reaches further into that margin than the screen's own small "wall" accent does, giving it
noticeably more room to spread on that side.

All styles share:
- **Font size**: 12 to 96px.
- **Bold** and **italic**, combinable.
- The text is drawn with an automatic outline so it reads over any background, with
  automatic line wrapping if the combo doesn't fit on a single line.

## Requirements

- `dotool` installed and able to access `/dev/uinput` (same general permission model as
  `ydotool` — typically group membership or a udev rule; some distro packages instead
  ship a setuid helper). Follow `dotool`'s own install/setup instructions for your distro
  (e.g. the `dotool` AUR package on Arch/CachyOS) — this wasn't re-verified here since
  `dotool` wasn't available to test against in the environment this was written in.

The plugin spawns `dotool` itself (lazily, on first keypress) and keeps it running for
the life of the plugin process — there's no separate daemon service to set up, unlike
the previous `ydotool`/`ydotoold` version.

## Build

```bash
just package
```

Generates `build/com.community.opendeck-key-macro.sdPlugin/` and the installable `.zip`.
Includes the DejaVu Sans fonts embedded in the binary (see `CREDITS.md` at the repo
root).

## Install

In OpenDeck: **Plugins → Install from file**, choose the `.zip`.
