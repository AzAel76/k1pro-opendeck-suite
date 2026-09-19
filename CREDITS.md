# Credits and sources

## K1 Pro protocol

The HOTSPOTEK / Mirabox Stream Dock K1 Pro's own USB/HID protocol is **not publicly documented** by the manufacturer (confirmed by their staff in their official Discord: there are no plans to publish specifications). The "CRT" protocol used in `opendeck-k1pro-plugin` was obtained by **reverse engineering**, mainly through:

- Capturing and de-minifying the official WebHID configurator (the web app the manufacturer uses to configure the device from the browser).
- Comparison against the already-documented protocol of sibling devices in the same family (Mirabox/Ajazz "akp1xx"/"akp0xx") in the `mirajazz` project.

## `opendeck-k1pro-plugin` (the driver)

- It is a **fork of `opendeck-akp153`**, by **Andrey Viktorov ([4ndv](https://github.com/4ndv))** — GPL-3.0. Adapted to the K1 Pro's specific layout and PID (see the plugin's `README.md` for details on what was changed).
- It uses **[`mirajazz`](https://github.com/4ndv/mirajazz)** (vendored in `vendor-mirajazz/`), also by 4ndv — **MPL-2.0**, compatible with the project's GPL-3.0. `mirajazz` is in turn a hard-fork of
  [`elgato-streamdeck`](https://github.com/streamduck-org/elgato-streamdeck) (streamduck-org), with Elgato-specific code removed and support for Mirabox/Ajazz devices added.

## `opendeck-key-macro`

- It uses **`dotool`** to simulate keyboard input at the kernel level (`/dev/uinput`), necessary because OpenDeck's standard alternative (`enigo`, via X11/XTest) does not reach native Wayland windows — see the `dotool` project's own repository for authorship/license details. (An earlier version of this plugin used `ydotool` instead; it was replaced because spawning a fresh `ydotool` process per keystroke was a source of flakiness under fast/repeated presses on some setups.)
- The fonts embedded in `assets/fonts/` (`Regular.ttf`, `Bold.ttf`, `Italic.ttf`, `BoldItalic.ttf`) are **DejaVu Sans**, derived from Bitstream Vera — Copyright (c) 2003 Bitstream, Inc.; DejaVu changes are public domain, distributed under the Bitstream Vera license (free redistribution; the only requirement is not to call a modified font "Bitstream" or "Vera" — these were not modified here). Source: [dejavu-fonts.github.io](https://dejavu-fonts.github.io/).

## `opendeck-tradingview`

- It uses **`dotool`**, the same mechanism as `opendeck-key-macro` (see above).
- The **keyboard shortcuts** (which key does what) are the official ones published by TradingView at [tradingview.com/support/shortcuts](https://es.tradingview.com/support/shortcuts/).
- The **icons** for the 54 actions are illustrations from **TradingView, Inc.**, extracted live from the real DOM of the desktop app (chart toolbar and shortcuts page) via the Chrome DevTools Protocol — they are not packaged with the app, and TradingView does not publish an asset pack of its icons. They are used here only to visually identify each action within this interoperability plugin. **"TradingView" is a registered trademark of TradingView, Inc.** This project is not affiliated with, endorsed by, or sponsored by TradingView, Inc.
- The 34 actions that do not have their own icon in TradingView use the same DejaVu Sans font (`Bold.ttf`) from `opendeck-key-macro` (see above).

## All plugins

- **[`openaction`](https://crates.io/crates/openaction)**: a Rust crate that implements the communication protocol (WebSocket) between a plugin and OpenDeck/Stream Deck — used as the base for the five plugins (handling events like `keyDown`, `willAppear`, `setImage`, `setTitle`, etc.).
- **[OpenDeck](https://github.com/nekename/OpenDeck)** (nekename): the host software for which all these plugins are written.
- The rest of the Rust dependencies (`image`, `imageproc`, `ab_glyph`, `tokio`, `serde`, `base64`, `simplelog`, etc.): each is under its own MIT/Apache-2.0 dual license, standard in the Rust ecosystem — see each plugin's `Cargo.lock` for the full dependency tree and exact versions.
