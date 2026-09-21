# K1 Pro OpenDeck Suite

Forked to Translate and modify to support a K1 Pro Variant Sold by Kogan Australia with VID:6603 and PID:1015
Full Attribution to [leabergero](https://github.com/leabergero)

![K1 Pro OpenDeck Suite](docs/banner-es.png)

[OpenDeck](https://github.com/nekename/OpenDeck) plugin suite (the alternative
free and cross-platform to the Elgato Stream Deck software) created to use the
**HOTSPOTEK / Mirabox Stream Dock K1 Pro** — a stream-controller type command with **6 keys
LCD**, **3 knobs/encoders** and a **ring RGB**, USB `6603:1015` — on Linux complete
and stable.

## The problem this project solves

The K1 Pro only has official closed software for Windows/macOS. On Linux, without a driver, the
device gets stuck in its "standalone" mode (internal firmware menus) and cannot be used as a
programmable controller. This project:

1. It implements the device's own USB/HID protocol (reverse engineering of the
   protocol (see `CREDITS.md`) as an OpenDeck plugin — **the actual driver**
   (`opendeck-k1pro-plugin`).
2. It adds four generic plugins that address OpenDeck limitations on Wayland/Linux that
   are not specific to the K1 Pro, but were built to enhance the everyday
   user experience of this controller: animating GIFs on a key, navigating profiles with the knobs,
   reliably assigning keyboard shortcuts in Wayland sessions, and triggering
   TradingView shortcuts.

## Hardware objective

- **Required for the driver**: HOTSPOTEK / Mirabox Stream Dock K1 Pro (USB
- 6603:1015, firmware protocol v3, 2x3 LCD layout + 3 knobs).
- **The other 4 plugins are generic**: they work on any OpenDeck device
  (they don't depend on the K1 Pro protocol), but they are intended to enhance its functionality.
- **Operating system**: Linux (tested on Ubuntu 24.04, Wayland). The K1 Pro driver is currently
  Linux-only; the other 4 also declare support for Windows/macOS in the manifest, but are only validated on Linux.

## Plugins included

| Plugin | Qué hace | Depende del K1 Pro |
|---|---|---|
| [`opendeck-k1pro-plugin`](opendeck-k1pro-plugin/) | Driver: detecta el dispositivo, manda imágenes a las 6 LCD, controla el anillo RGB, reenvía knobs | Sí (es el driver) |
| [`opendeck-gif-player`](opendeck-gif-player/) | Anima un `.gif` en loop en cualquier tecla con LCD, + acción opcional al pulsar | No (genérico) |
| [`opendeck-menu-navigator`](opendeck-menu-navigator/) | Navega los Profiles de OpenDeck girando los knobs, en vez de tocar la pantalla | No (genérico) |
| [`opendeck-key-macro`](opendeck-key-macro/) | Asigna una tecla/combinación (`ctrl+del`, `ctrl+v`, etc.) escribiéndola directamente, con ícono autogenerado | No (genérico) |
| [`opendeck-tradingview`](opendeck-tradingview/) | 54 atajos oficiales de TradingView (dibujo, gráfico, trading, alertas, watchlist) con ícono cada uno | No (genérico) |

Cada plugin tiene su propio `README.md` con la descripción completa, requisitos e
instrucciones de instalación específicas. Esto es el resumen.

### `opendeck-k1pro-plugin` — el driver

Implementa el protocolo "CRT" del dispositivo: handshake/keepalive, envío de imágenes JPEG
64×64 a cada una de las 6 teclas LCD, control del anillo RGB (color, efecto, brillo,
velocidad), lectura de los 3 knobs (giro + pulsación) como encoders de OpenDeck, y un gesto
(triple-tap del knob1) para alternar entre modo software y los menús nativos del firmware
sin necesidad de desenchufar el dispositivo.

### `opendeck-gif-player`

OpenDeck no anima un `.gif` asignado como ícono estático (manda un solo frame). Este plugin
decodifica el GIF y hace su propio loop de `setImage` a la velocidad nativa de cada frame.
Opcionalmente, al pulsar la tecla puede abrir una URL, ejecutar un comando/programa, o
simular una combinación de teclas.

### `opendeck-menu-navigator`

Usa los Profiles nativos de OpenDeck (no un sistema de menús propio) y los cicla con los
knobs: uno cicla "grupos" (definidos por un prefijo en el nombre del Profile, antes de
`" - "`), el otro cicla "submenús" dentro de ese grupo. El tercer knob queda fijo como
control de volumen general. Los tres se sincronizan siempre con lo configurado en el
Profile "Default", y la navegación tiene debounce para que un gesto de giro (aunque
dispare varios eventos del encoder) avance siempre 1 solo paso de menú. Pensado para no
depender de tocar una pantalla para cambiar de set de acciones.

### `opendeck-key-macro`

La acción nativa "Simulated Input" de OpenDeck usa la crate `enigo`, que en Linux por
defecto simula teclas vía X11/XTest — esto no llega a ventanas Wayland nativas (solo a
XWayland), y muchos compositores Wayland bloquean esos eventos por seguridad. Este plugin
usa `dotool` (inyección a nivel kernel vía `/dev/uinput`), que funciona igual en X11 o
Wayland, y agrega un alias-mapper para que se pueda escribir `ctrl+del`, `pgup`, `pgdn`,
etc. en texto plano. El ícono de la tecla se genera automáticamente con el nombre del combo,
con fondo personalizable (imagen propia o negro liso), tamaño de letra, negrita y cursiva.
Mantener la tecla apretada repite el combo automáticamente, como un teclado físico.

### `opendeck-tradingview`

54 acciones, una por cada atajo de teclado que TradingView trae de fábrica (no permite
asignar atajos personalizados) en las secciones Gráfico, Indicadores y dibujos, Trading,
Alertas y Watchlist/Analizador de su [página oficial de atajos](https://es.tradingview.com/support/shortcuts/).
Cada acción manda su combo vía `dotool` (mismo mecanismo que `opendeck-key-macro`,
repetición incluida). Los
íconos se extrajeron en vivo del DOM real de la app (vía Chrome DevTools Protocol, ver el
README del plugin) — no están empaquetados localmente por TradingView, así que no había
otra forma de conseguir el ícono oficial real de cada herramienta.

## Requisitos generales

- **OpenDeck** instalado y corriendo ([instrucciones oficiales](https://github.com/nekename/OpenDeck)).
- **Rust** (edición 2024, toolchain estable reciente) + target `x86_64-unknown-linux-gnu`
  para compilar cualquiera de los plugins.
- [`just`](https://just.systems) y `zip` para empaquetar.
- Para la acción opcional de hotkey de `opendeck-gif-player`, `opendeck-key-macro` y
  `opendeck-tradingview`: `dotool` instalado y con acceso a `/dev/uinput` (instrucciones
  en el README de `opendeck-key-macro`).

## Instalación rápida (los 5 plugins)

Cada plugin se compila y empaqueta igual:

```bash
cd <carpeta-del-plugin>
just package
```

Esto genera `build/com.community.<plugin>.sdPlugin/` y un `.zip` instalable. En OpenDeck:
**Plugins → Install from file** y elegís ese `.zip`. El driver `opendeck-k1pro-plugin`
necesita además las reglas udev — ver su README para el paso a paso completo.

## Créditos y fuentes

Ver [`CREDITS.md`](CREDITS.md) para la atribución completa: de dónde viene el protocolo del
K1 Pro, qué librerías/crates se usaron, y la licencia de cada componente.

## Licencia

GPLv3 — ver [`LICENSE`](LICENSE). El driver `opendeck-k1pro-plugin` incluye una
dependencia vendoreada (`vendor-mirajazz`) bajo licencia MPL-2.0, compatible con GPLv3.
