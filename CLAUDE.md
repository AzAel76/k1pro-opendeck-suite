# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Project overview

This is a monorepo of five independent [OpenDeck](https://github.com/nekename/OpenDeck) plugins (Rust) for the **HOTSPOTEK / Mirabox Stream Dock K1 Pro** stream-controller device (6 LCD keys, 3 knobs, RGB ring), including reseller rebrands such as the Kogan Australia variant (USB `6603:1015`). There is no root `Cargo.toml`/workspace — each plugin directory is a fully standalone crate with its own `Cargo.toml`, `Cargo.lock`, `justfile`, `manifest.json`, and `pi/` (Property Inspector HTML) folder:

- `opendeck-k1pro-plugin` — the device driver (only one that talks to the K1 Pro's USB/HID protocol).
- `opendeck-gif-player`, `opendeck-menu-navigator`, `opendeck-key-macro`, `opendeck-tradingview` — generic plugins that work with any OpenDeck device.

Always `cd` into the specific plugin directory before running cargo/just commands — there is no top-level build.

## How to run

Build/package a plugin (run from inside the plugin's directory):

```bash
just package          # build-linux + collect + zip -> build/<id>.sdPlugin/ and build/<name>.plugin.zip
just build-linux       # cargo build --release --target x86_64-unknown-linux-gnu --target-dir target/plugin-linux
just clean             # rm -rf target/ build/
```

Only the Linux target is actually built by `just` (see the comment at the top of every `justfile`); the Windows/macOS entries in `manifest.json` and the `CodePathMac`/`CodePathWin` fields are declared but unimplemented/untested — there is no cross-compilation set up.

For iterating without packaging: `cargo check` / `cargo build` inside a plugin directory works normally. There are no automated tests in this repo (no `#[test]` anywhere) and no CI config — verification is manual, on real hardware, via OpenDeck's plugin logs (run OpenDeck from a terminal to see this plugin's `log::info!`/`log::error!` output).

To install a built plugin: OpenDeck → Plugins → Install from file → the generated `.zip`. `opendeck-k1pro-plugin` additionally needs its udev rules installed (`40-opendeck-k1pro.rules`, see its README).

## How to test

- No automated tests or CI (no `#[test]` anywhere). Per plugin: `cargo check` / `cargo build`, then `just package`
  and install the zip in OpenDeck; verify on the real device, with OpenDeck started from a terminal to read the
  plugin's log output. The K1 Pro driver also needs its udev rules installed.

## Architecture

### Common plugin shape

Every plugin uses the `openaction` crate (the OpenDeck plugin SDK — same role as Elgato's Stream Deck SDK) with the same skeleton in `main.rs`:

- A `GlobalEventHandler` and `ActionEventHandler` (from `openaction::*`) are implemented and passed to `init_plugin(...)`.
- `#[tokio::main]` runs `tokio::select!` between `connect()` (calls `init_plugin`) and `sigterm()` (Unix signal handling; a no-op `pending()` future on Windows), so the process exits cleanly on SIGTERM.
- A `TaskTracker` (from `tokio_util`) tracks spawned background tasks and is drained (`close()` + `wait()`) on shutdown so no orphaned tasks survive plugin teardown.
- Cross-task shared state is held in `static ... LazyLock<Mutex/RwLock<HashMap<...>>>` globals keyed by device/context id, rather than passed through the handler structs.

### `opendeck-k1pro-plugin` (the driver)

The most complex plugin; split across `src/`:

- `main.rs` — event handlers, global state (`DEVICES`, `TOKENS`, `STANDALONE` mode map, flush/animation state), and the RGB-ring "cycle" actions (color/effect/brightness/speed).
- `device.rs` — device handshake/keepalive and the image-flush pipeline.
- `inputs.rs` — raw HID input-report byte codes for the 3 knobs (rotation + press) mapped to OpenDeck encoder events.
- `mappings.rs` — `K1PRO_VID_PID_PAIRS`, the list of known (VID, PID) rebrands (all currently mapped to the single `Kind::K1Pro`), and the `Kind`/image-format mapping (JPEG 64×64, `Rot270`).
- `watcher.rs` — USB hotplug/device discovery loop.
- `anim.rs` — RGB ring animation engine (firmware effects vs. software-driven animations).
- `vendor-mirajazz/` — a vendored, path-dependency copy of the [`mirajazz`](https://github.com/nekename) crate (async-hid based hard fork of `elgato-streamdeck`) providing the low-level, device-agnostic USB/HID transport; device-specific protocol quirks live in this plugin, not in the vendored crate.

Two behaviors worth knowing before touching this plugin:

1. **Single-flight, debounced image flush** (globals `FLUSH_RUNNING`/`FLUSH_DIRTY`/`LAST_QUEUED`, `FLUSH_DEBOUNCE_MS` in `main.rs`): OpenDeck can call `set_image` many times in a burst for the same key; sending each as its own flush overlaps firmware writes and corrupts the display. Only one flush per device runs at a time; concurrent `set_image` calls just update a cache and mark the flush dirty so it re-sends once, with a debounce window that has a hard ceiling (so a continuously-animating GIF still flushes periodically instead of waiting forever for a quiet gap).
2. **Standalone ↔ software mode toggle**: triple-tapping knob1 within `TOGGLE_WINDOW` (constants in `device.rs`) switches the device between OpenDeck ("software") control and the K1 Pro's native firmware menus ("standalone") without unplugging it. Knob1's press is reserved for this gesture and is never forwarded to OpenDeck as an encoder event; its rotation and knobs 2/3 are unaffected.

The plugin recognizes multiple (VID, PID) pairs at once via `K1PRO_VID_PID_PAIRS` in `mappings.rs` — currently the Kogan Australia rebrand (`6603:1015`) and the original HOTSPOTEK/Mirabox device (`5548:1025`). To support another rebrand, add its pair there (and a matching hidraw rule pair in `40-opendeck-k1pro.rules`) — no other code changes are needed unless that variant's protocol genuinely differs, in which case it needs its own `Kind` variant rather than reusing `Kind::K1Pro`.

### The four generic plugins

Each solves one specific OpenDeck/Linux-Wayland gap and is independent of the K1 Pro protocol:

- `opendeck-gif-player` — OpenDeck only sends a single static frame for a `.gif` action icon, so this plugin decodes the GIF itself and drives its own `setImage` loop at native per-frame delay. `MIN_FRAME_DELAY_MS` in `main.rs` is a deliberate floor (not the GIF's real speed) worked around against an upstream OpenDeck core bug where very frequent `setImage` calls cause unbounded memory-allocation churn (see the comment above the constant for the linked upstream issues) — don't remove/lower it without checking whether that bug is still present upstream. Its optional key-press action can also simulate a hotkey via the same persistent-`dotool` mechanism as `opendeck-key-macro` (see below).
- `opendeck-menu-navigator` — cycles OpenDeck's native Profiles with two knobs (group/submenu, split by a `" - "` prefix convention in the Profile name) and dedicates the third knob to volume; reads/writes OpenDeck's on-disk profile state directly under `~/.config/opendeck/profiles/`.
- `opendeck-key-macro` — OpenDeck's built-in "Simulated Input" action uses `enigo`, which on Linux only works via X11/XTest and is invisible to native Wayland windows. This plugin shells out to `dotool` (uinput-level injection) instead, plus a `KEY_ALIASES` table so users can type combos like `ctrl+del`. `dotool` is kept running as a single persistent child process (stdin fed one `key <combo>` line per keypress) rather than spawned fresh per press — an earlier `ydotool`-based version spawned (and never reaped) a new process on every single keystroke, which was the actual source of flakiness under fast/repeated presses on some setups (KWin/Wayland included), not just `ydotool` itself. Holding a key down auto-repeats it (500ms initial delay, then every 40ms) via a cancellable `CancellationToken`/`TaskTracker` loop started on `key_down` and stopped on `key_up`/`will_disappear` — the same pattern `opendeck-gif-player`'s animation loop uses. The key icon has three styles picked via `iconStyle` in settings, all pre-rendering both an unpressed and pressed variant, cached per context in `ICON_CACHE` and swapped by `set_image` on `key_down`/`key_up`: `"keycap"` (default) procedurally draws a colored keycap with `imageproc` primitives (rounded rects built from filled rects + corner circles, since `imageproc` has no rounded-rect primitive); `"keycap3d"` models an actual Stream Deck key: the LCD sits recessed a few mm below the button's outer surface, so it's drawn as a square, *axis-aligned* screen (not tilted/skewed — an earlier version rotated it into an isometric diamond via a projective warp, which just read as broken perspective at real icon size, not "3D") positioned with an asymmetric bezel — thick at the near/bottom-left margin (52px of the 256px canvas), almost none at the far/top-right margin (10px) — which is what actually sells "recessed screen viewed from below-left", with a second, darker offset copy of the screen (the "wall") peeked out along just its near edges on top of that for an inner-bevel accent; `"image"` is the older behavior (a single user-uploaded background, unaffected by press state). `draw_rounded_rect_mut` (shared by both keycap styles) guards against zero-size "middle strip" rects — `imageproc::rect::Rect::of_size` panics on a zero (not just negative) dimension, which a small `h` relative to `radius` can hit exactly; keep that guard if touching that helper. Both keycap styles also take a `backlit` bool (settings key `"backlit"`) and an independent glow color (settings key `"backlightColor"`, falling back to the keycap's own `base_color` when unset): `add_backlight_glow` draws a shape/text in a brightened `glow_color(glow_base)` onto an otherwise-black same-size layer, Gaussian-blurs it (`image::imageops::blur`), and additively (`saturating_add`, never darkens) blends it onto the canvas — called once for the edge glow *before* the opaque screen/cap shape is drawn (so only the outward bleed into the housing survives) and once for the legend glow *after* the opaque shape but *before* the final crisp text (so the halo sits behind the letters). `render_keycap_3d`'s edge glow deliberately bleeds further into the bezel than the opaque "wall" accent does (offset by `near * 3/5` px instead of the wall's own few px, with a larger blur sigma) since the asymmetric bezel leaves real room there — the thick near/bottom-left margin, not the thin far/top-right one.
- `opendeck-tradingview` — a fixed table (`shortcut_combo` in `main.rs`) of TradingView's official, non-customizable keyboard shortcuts, dispatched the same way via a persistent `dotool` process, with the same key-repeat behavior as `opendeck-key-macro`.

All three `dotool`-based plugins spawn it lazily (on first use) and reap it on shutdown; if a write to its stdin fails, the dead child is dropped and respawned once before giving up and logging a warning.

## Current state to be aware of

- All plugin source comments, READMEs, `manifest.json` display strings, and property-inspector HTML have been translated from Spanish to English. `CHANGELOG.md` (in `opendeck-k1pro-plugin`) is intentionally left in Spanish where it quotes historical commit messages — it's generated by `git-cliff` from commit history and regenerating/translating it is a separate task, not part of source-comment cleanup. `README-es.md` and `CREDITS-es.md` at the repo root are deliberate Spanish counterparts to the English originals, not untranslated source — leave them as-is. The vendored `opendeck-k1pro-plugin/vendor-mirajazz/` crate is third-party and out of scope for this project's translation effort.
- The root `README.md`/`README-es.md` are the suite-level docs; each plugin also has its own `README.md` with plugin-specific install/build/troubleshooting detail — check both when working on a given plugin.

## Conventions

- Always `cd` into a plugin's directory first; each is a standalone crate (no workspace).
- Leave `README-es.md`, `CREDITS-es.md` and the Spanish quotes in `CHANGELOG.md` as they are; `vendor-mirajazz/` is
  third-party (protocol quirks belong in the plugin, not the vendored crate).
- Don't lower `MIN_FRAME_DELAY_MS` (gif-player) without checking the upstream OpenDeck bug it works around.

## Where I left off

- Latest work: key-macro icons got an independent backlight colour and wider glow; the root banner was translated
  and credits the fork; the driver supports several K1 Pro rebrands (Kogan `6603:1015`, HOTSPOTEK `5548:1025`) and
  more RGB ring effects; key-macro moved from ydotool to a persistent dotool process with key repeat.
- Open: Windows/macOS builds are declared in the manifests but not implemented; `CHANGELOG.md` stays in Spanish where
  it quotes history (separate task).
