# opendeck-menu-navigator

[OpenDeck](https://github.com/nekename/OpenDeck) plugin for navigating OpenDeck's
native **Profiles** by turning the knobs/encoders, instead of having to touch the
screen or open the editor.

**Generic**: works with any OpenDeck device that has at least one assignable
encoder (knob/dial). Doesn't depend on the K1 Pro protocol.

## What it does

- Doesn't invent its own menu system: it uses the **Profiles** that already exist in OpenDeck.
- Naming convention: a Profile called `"Work - Editing"` belongs to the group
  `"Work"`, submenu `"Editing"` (separator `" - "`).
- **Knob 1**: cycles between groups (the prefix before `" - "`).
- **Knob 2**: cycles between the submenus within the current group.
- **Knob 3**: raises/lowers overall volume (press = mute/unmute), via `wpctl`
  (PipeWire).
- Since v1.1.0: can create new Profiles directly from the plugin itself
  (writes OpenDeck's Profile JSON).
- Since v1.1.9: knob1/knob2/knob3 are always synced with what's configured in the
  "Default" Profile — just assign them once there and they propagate on their own
  to any new Profile, without having to reassign them by hand in every menu.
- Since v1.1.10: knob1/knob2 have debounce. The physical encoder fires one rotation
  event per detent it passes, so a single gesture (e.g. half a turn) generated
  several events in a row and the menu would jump 5, 6 or more positions in one
  pass. Now the ticks of the same gesture are accumulated and the navigation only
  executes once 250ms pass with no new tick from that knob — always a single menu
  step per gesture. This adds ~250ms of delay between finishing the turn and the
  menu reacting; the value lives in `ROTATE_QUIET_PERIOD` (`src/main.rs`). Knob3
  (volume) doesn't have this debounce: it responds to every tick immediately, as
  expected of a continuous control.
- Internally uses OpenDeck's `switchProfile` event, which isn't publicly
  documented — found by reverse-engineering OpenDeck's binaries.

## Build

```bash
just package
```

Generates `build/com.community.opendeck-menu-navigator.sdPlugin/` and the installable `.zip`.

## Install

In OpenDeck: **Plugins → Install from file**, pick the `.zip`.

## Known state

If turning a knob doesn't trigger the menu change, confirm that the device's
driver (e.g. `opendeck-k1pro-plugin`) has the `"Encoder"` block +
`TriggerDescription` in its `manifest.json` — without that, OpenDeck doesn't
expose the encoder's rotation event to any plugin, no matter which one.
