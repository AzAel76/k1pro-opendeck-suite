# opendeck-tradingview

[OpenDeck](https://github.com/nekename/OpenDeck) plugin that maps **54 official keyboard
shortcuts from [TradingView](https://www.tradingview.com/)** to buttons, each with its own
icon: drawing tools (Trend Line, Fibonacci, Rectangle...), chart controls
(zoom, undo, screenshots), Trading (buy/sell, DOM), Alerts and Watchlist/Screener.

**Generic**: doesn't depend on the K1 Pro protocol or any specific hardware. Works
with any device supported by OpenDeck.

## Why only these 54 and not "all the shortcuts"

TradingView **doesn't allow assigning custom keyboard shortcuts** — only the ones that
already come fixed from the factory can be automated. This plugin covers the ones from the
Chart, Drawing tools and indicators, Trading, Alerts and Watchlist/Screener sections of the
[official shortcuts page](https://www.tradingview.com/support/shortcuts/), excluding:

- **Mouse alternatives** (click, double-click, drag, wheel) — not automatable via
  keyboard.
- **A single standalone modifier** (e.g. "Shift" alone) — these are mouse+modifier gestures, not
  real keyboard shortcuts.
- **Actions without a fixed combo** (e.g. "Change symbol" = any letter key) — there's no
  single key to assign.
- **Pine Script® Editor** (code-editing shortcuts, ~50) and
  **Desktop Application** (tabs/zoom of the Electron app, generic and not trading-specific)
  are left out — no actions were built for those two sections.
- Some actions from different sections share the same physical combo depending on which panel
  is focused in TradingView (e.g. "Add alert" appears in both Chart and Alerts with the
  same `Alt+A`) — these are deduped into a single action, because they send exactly the same
  key.

**Text** (the drawing tool) isn't included either: it has no factory shortcut and
TradingView doesn't let you assign it a custom one, so there's nothing to automate.

## Included actions

### Drawing tools and indicators (7) — with the official toolbar icon

| Action | Shortcut |
|---|---|
| Trend line | `Alt+T` |
| Horizontal line | `Alt+H` |
| Horizontal ray | `Alt+J` |
| Vertical line | `Alt+V` |
| Cross line | `Alt+C` |
| Fibonacci retracement | `Alt+F` |
| Rectangle | `Shift+Alt+R` |

### Chart (32)

| Action | Shortcut |
|---|---|
| Quick search | `Ctrl+K` |
| Open indicators | `/` |
| Open data window | `Alt+D` |
| Save chart layout | `Ctrl+S` |
| Switch between sessions | `Alt+Shift+E` |
| Move chart 1 bar to the left | `Left` |
| Move chart 1 bar to the right | `Right` |
| Zoom in | `Ctrl+Up` |
| Zoom out | `Ctrl+Down` |
| Play replay/pause | `Shift+Down` |
| Play forward | `Shift+Right` |
| Move further left | `Ctrl+Left` |
| Move further right | `Ctrl+Right` |
| Move chart to the first bar | `Alt+Shift+Left` |
| Move chart to the last bar | `Alt+Shift+Right` |
| Undo | `Ctrl+Z` |
| Redo | `Ctrl+Y` |
| Switch between charts in multi-chart layouts | `Tab` |
| Toggle chart maximization | `Alt+Enter` |
| Add alert | `Alt+A` |
| Go to date | `Alt+G` |
| Add text note for the symbol | `Alt+N` |
| Save chart image | `Alt+Ctrl+S` |
| Copy chart image | `Shift+Ctrl+S` |
| Copy link to the chart image | `Alt+S` |
| Reset chart view | `Alt+R` |
| Invert scale | `Alt+I` |
| Enable/disable logarithmic scale | `Alt+L` |
| Enable/disable percentage scale | `Alt+P` |
| Add symbol to active watchlist | `Alt+W` |
| Add symbol to watchlist… | `Ctrl+Alt+W` |
| Fullscreen mode | `Shift+F` |

### Trading (6)

| Action | Shortcut |
|---|---|
| Open/close the order ticket | `Shift+T` |
| Place buy order | `Shift+B` |
| Place sell order | `Shift+S` |
| Place limit buy order | `Shift+Alt+B` |
| Place limit sell order | `Shift+Alt+S` |
| Open/close DOM | `Shift+D` |

### Alerts (5)

| Action | Shortcut |
|---|---|
| Save changes in the Edit alert dialog | `Ctrl+Enter` |
| Previous alert/event | `Up` |
| Select all alerts/events | `Ctrl+A` |
| Select previous alert/event | `Shift+Up` |
| Delete alert without confirmation | `Shift+Backspace` |

### Watchlist (1)

| Action | Shortcut |
|---|---|
| Switch watchlist | `Shift+W` |

### Screener (3)

| Action | Shortcut |
|---|---|
| Create a new screener | `Shift+N` |
| Add new column | `Shift+C` |
| Maximize screener | `Shift+M` |

## How the icons were obtained

None of these icons are bundled in the TradingView desktop app (confirmed with
`dpkg -L tradingview`: the chart is rendered live from the web, there are no
tool assets in the local package). They were extracted **live from the actual DOM**:

1. The desktop app was launched with `--remote-debugging-port` (Chrome DevTools Protocol).
2. Via WebSocket + `Runtime.evaluate`, the real DOM of the chart toolbar was read
   (for the 7 drawing tools) and of the official shortcuts page (for the rest, which has its
   own icon set per shortcut, `class="icon-Hn8odmOy"`).
   The `outerHTML` of each item's `<svg>` was extracted.
3. Each SVG was recolored to white (`currentColor` → `#FFFFFF`), rasterized with `inkscape`
   and composited over the same dark background (`#1e1e23`) used by the other plugins in this
   suite.
4. Actions that don't have their own icon anywhere in TradingView (34 of the 54)
   carry an icon generated from the shortcut text, same style as
   [`opendeck-key-macro`](../opendeck-key-macro).

The icons are illustrations by **TradingView, Inc.**, used here solely to
visually identify each shortcut within this interoperability plugin — with no
affiliation with TradingView. "TradingView" is a trademark of TradingView, Inc.

## Requirements

- `dotool` installed and able to access `/dev/uinput` (kernel-level keyboard injection,
  works the same on X11 and Wayland). Same requirement as
  [`opendeck-key-macro`](../opendeck-key-macro) — see its README for setup notes. This
  plugin spawns `dotool` itself (lazily, on first keypress) and keeps it running for the
  life of the plugin process; there's no separate daemon service to set up.
- Holding a key down (past ~500ms) auto-repeats its shortcut about every 40ms until
  released, same as [`opendeck-key-macro`](../opendeck-key-macro) — useful for shortcuts
  like moving the chart or zooming.

## Build

```bash
just package
```

Generates `build/com.community.opendeck-tradingview.sdPlugin/` and the installable `.zip`.

## Install

In OpenDeck: **Plugins → Install from file**, choose the `.zip`. Then drag the
actions you want to use from the "TradingView" plugin list onto the keys you prefer.
