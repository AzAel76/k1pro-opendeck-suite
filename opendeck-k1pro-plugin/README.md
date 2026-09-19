# OpenDeck — Stream Dock K1 Pro (unofficial plugin)

OpenDeck plugin for the **HOTSPOTEK / Mirabox Stream Dock K1 Pro** (firmware V3, "CRT" protocol)
and its reseller rebrands. Fork of 4ndv's `opendeck-akp153` plugin, adapted to:

- **2×3 = 6 LCD keys + 3 knobs** layout (the akp153 is 3×6 with no knobs).
- Multiple (VID, PID) pairs mapped to `Kind::K1Pro`, protocol v3 — see `K1PRO_VID_PID_PAIRS` in
  `src/mappings.rs`: currently `5548:1025` (original HOTSPOTEK/Mirabox) and `6603:1015`
  (Kogan Australia rebrand). To add another rebrand, add its pair there and a matching
  line pair in `40-opendeck-k1pro.rules`; nothing else needs to change unless that
  variant's protocol genuinely differs, in which case it needs its own `Kind` variant.
- **64×64 JPEG** image (the akp153 uses 85/95).
- Sending `CONNECT` on startup + keepalive every 2s (without this the firmware falls back to standalone).
- Mapping of the 3 knobs to encoders (twist = EncoderTwist, press = EncoderDown/Up).

## Build requirements

- Rust 1.87+ with the `x86_64-unknown-linux-gnu` target:
  ```
  rustup target add x86_64-unknown-linux-gnu
  ```
- `just` (https://just.systems) and `zip`.

## Build

```
just package
```

Generates `build/com.community.opendeck-k1pro.sdPlugin/` and the zip
`build/opendeck-k1pro.plugin.zip`.

If you'd rather not use `just`:
```
cargo build --release --target x86_64-unknown-linux-gnu --target-dir target/plugin-linux
mkdir -p build/com.community.opendeck-k1pro.sdPlugin
cp -r assets manifest.json build/com.community.opendeck-k1pro.sdPlugin/
cp target/plugin-linux/x86_64-unknown-linux-gnu/release/opendeck-k1pro \
   build/com.community.opendeck-k1pro.sdPlugin/opendeck-k1pro-linux
```

## Install

1. In OpenDeck: **Plugins → Install from file** and pick the `.zip` (or copy the
   `.sdPlugin` folder to OpenDeck's plugins directory).
2. Copy the udev rules and reload them:
   ```
   sudo cp 40-opendeck-k1pro.rules /etc/udev/rules.d/
   sudo udevadm control --reload-rules && sudo udevadm trigger
   ```
3. Unplug and replug the keyboard. Restart OpenDeck.

## Status / known risks (read before testing)

This fork was put together from reverse-engineering the protocol and could NOT be compiled
or tested on hardware before being handed off to you. Points where it may fail and how to diagnose:

1. **Detection.** The first thing to confirm: that OpenDeck lists "Stream Dock K1 Pro". If it says
   "No devices detected", check the udev rules and that your device's VID:PID (`lsusb`) is one of
   the pairs in `K1PRO_VID_PID_PAIRS` (`src/mappings.rs`) — if it's a rebrand not listed there yet,
   add it (plus a matching rule pair in `40-opendeck-k1pro.rules`) and rebuild.

2. **CONNECT/handshake.** mirajazz v3 sends `DIS`+`LIG` on startup and `CONNECT` in keep_alive().
   We added `keep_alive()` on startup + every 2s. If the keys show up but do NOT trigger
   actions (they keep showing the firmware's internal menu), part of the handshake may be
   missing (in our Python driver we also sent WEB/LAYER/RGBS). In that case the
   `initialize()` needs to be extended — flag it and we'll fix it.

3. **Knobs.** The code mapping (0x50/0x51/0x60/0x61/0x90/0x91 twist; 0x25/0x30/0x31 press)
   is in `src/inputs.rs`. If one knob behaves like another, or the twist direction is reversed, adjust it there.

4. **64×64 image / rotation.** If the icons come out rotated or glitched, change `Rot270`
   and/or `ImageMirroring` in `src/mappings.rs` (`get_image_format_for_key`).

5. **Logs.** OpenDeck stores plugin logs; run OpenDeck from a terminal to see this plugin's
   `log::info!`/`log::error!` output (especially "Processing input: 0x..").

## Future work

- **Per-LED ring control.** Firmware effects like Pixel (matrix), Wave, Halo, Torrent, Grid,
  Ripple, and On-touch (reactive) clearly draw spatial patterns across individual LEDs, so the
  ring hardware is almost certainly individually addressable — but no host-facing command for
  that has been found. Every ring command implemented so far (`LMOD`/`COLOR`/`LLUM`/`LSPD`/
  `BASECO`, see `src/anim.rs` and `vendor-mirajazz/src/device.rs`) came from the official
  Mirabox VSD configurator's source maps plus hardware sweep tests. If that configurator has a
  per-LED/"DIY" custom editor mode, finding its wire command would need the same approach
  (source maps) or USB-sniffing (Wireshark/usbmon) traffic while using that editor against real
  hardware — neither has been done yet.

## Based on

- `opendeck-akp153` and `mirajazz` by Andrey Viktorov (4ndv) — GPL-3.0.

## Standalone ↔ software toggle (knob gesture)

As of v0.4.0 the plugin switches between software mode (OpenDeck) and the keyboard's
native standalone mode **without external scripts**, using a gesture:

- **Triple-press of knob1** (3 quick presses, < 0.9 s) while in software
  → the keyboard goes back to its native menus (dedicated Insert/Home/PgUp/PgDn/End/Delete keys).
  The plugin stops sending keepalive but keeps listening.
- **Triple-tap of knob1/knob2** while in standalone (the firmware emits DEVCFG)
  → the plugin redoes the handshake and OpenDeck takes back control, resending the images.

Notes:
- **Pressing knob1 is reserved** for the toggle (it isn't resent to OpenDeck as an
  encoder action). **Twisting knob1** and knobs 2 and 3 remain available.
- Adjustable parameters in `src/device.rs`: `TOGGLE_TAPS` (number of taps) and
  `TOGGLE_WINDOW` (time window).
