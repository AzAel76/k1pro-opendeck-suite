use openaction::*;
use std::collections::HashMap;
use std::process::{Stdio, exit};
use std::sync::LazyLock;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::process::{Child, Command};
use tokio::sync::{Mutex, RwLock};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

#[cfg(not(target_os = "windows"))]
use tokio::signal::unix::{SignalKind, signal};

/// Official factory shortcuts from TradingView, confirmed by reading the full
/// https://www.tradingview.com/support/shortcuts/ page (via CDP, since WebFetch doesn't render
/// that page). Only real fixed combos are included — mouse alternatives (click/drag/wheel)
/// and single-modifier gestures are excluded, since those can't be automated via keyboard.
/// TradingView doesn't allow assigning custom shortcuts: this list is the real limit
/// of what can be automated. Some actions from different sections (Watchlist,
/// Screener, Alerts) share the same physical combo depending on which panel is focused in the
/// app — they're deduped here because they send exactly the same key.
fn shortcut_combo(action: &str) -> Option<&'static str> {
    match action {
        // Drawing tools and indicators
        "trendline" => Some("alt+t"),
        "horizontal" => Some("alt+h"),
        "horizontalray" => Some("alt+j"),
        "vertical" => Some("alt+v"),
        "cross" => Some("alt+c"),
        "fib" => Some("alt+f"),
        "rectangle" => Some("shift+alt+r"),
        // Chart
        "busqueda_rapida" => Some("ctrl+k"),
        "abrir_indicadores" => Some("/"),
        "abrir_ventana_de_datos" => Some("alt+d"),
        "guardar_diseno_de_grafico" => Some("ctrl+s"),
        "cambiar_entre_sesiones" => Some("alt+shift+e"),
        "mover_grafico_1_barra_a_la_izquierda" => Some("Left"),
        "mover_grafico_1_barra_a_la_derecha" => Some("Right"),
        "aumentar" => Some("ctrl+Up"),
        "alejar" => Some("ctrl+Down"),
        "reproducir_reproduccion_pausa" => Some("shift+Down"),
        "reproducir_avance" => Some("shift+Right"),
        "mover_mas_a_la_izquierda" => Some("ctrl+Left"),
        "mover_mas_a_la_derecha" => Some("ctrl+Right"),
        "mover_el_grafico_a_la_primera_barra" => Some("alt+shift+Left"),
        "mover_el_grafico_a_la_ultima_barra" => Some("alt+shift+Right"),
        "deshacer" => Some("ctrl+z"),
        "repetir" => Some("ctrl+y"),
        "cambiar_entre_graficos_en_disenos_de_gra" => Some("Tab"),
        "alternar_maximizacion_del_grafico" => Some("alt+Return"),
        "anadir_alerta" => Some("alt+a"),
        "ir_a_la_fecha" => Some("alt+g"),
        "anadir_nota_de_texto_para_el_simbolo" => Some("alt+n"),
        "guardar_la_imagen_del_grafico" => Some("alt+ctrl+s"),
        "copiar_la_imagen_del_grafico" => Some("shift+ctrl+s"),
        "copiar_el_enlace_a_la_imagen_del_grafico" => Some("alt+s"),
        "restablecer_visualizacion_del_grafico" => Some("alt+r"),
        "escala_de_serie_invertida" => Some("alt+i"),
        "habilitar_deshabilitar_la_escala_de_la_s" => Some("alt+l"),
        "habilitar_deshabilitar_la_escala_de_seri" => Some("alt+p"),
        "anadir_simbolo_a_la_lista_de_seguimiento" => Some("alt+w"),
        "anadir_simbolo_a_lista_de_seguimiento" => Some("ctrl+alt+w"),
        "modo_pantalla_completa" => Some("shift+f"),
        // Trading
        "abrir_cerrar_el_ticket_de_ordenes" => Some("shift+t"),
        "cursar_orden_de_compra" => Some("shift+b"),
        "cursar_orden_de_venta" => Some("shift+s"),
        "cursar_orden_limitada_de_compra" => Some("shift+alt+b"),
        "cursar_orden_limitada_de_venta" => Some("shift+alt+s"),
        "abrir_cerrar_dom" => Some("shift+d"),
        // Alerts
        "guardar_cambios_en_el_cuadro_de_dialogo_" => Some("ctrl+Return"),
        "alerta_evento_anterior" => Some("Up"),
        "seleccionar_todas_las_alertas_eventos" => Some("ctrl+a"),
        "seleccionar_alerta_evento_anterior" => Some("shift+Up"),
        "eliminar_alerta_sin_confirmacion" => Some("shift+Backspace"),
        // Watchlist / Screener
        "cambiar_la_lista_de_seguimiento" => Some("shift+w"),
        "crear_un_nuevo_analisis" => Some("shift+n"),
        "anadir_nueva_columna" => Some("shift+c"),
        "maximizar_analizador" => Some("shift+m"),
        _ => None,
    }
}

/// Persistent `dotool` child process. `dotool` reads one command per line from stdin, so a
/// single long-lived process handles every keypress -- unlike `ydotool`, which required
/// spawning (and, in the previous version of this code, never reaping) a brand new process
/// per press. That constant fork+exec+socket-connect cycle was the actual source of the
/// flakiness under fast/repeated presses, not just `ydotool` itself.
static DOTOOL: LazyLock<Mutex<Option<Child>>> = LazyLock::new(|| Mutex::new(None));

/// Ensures the `dotool` child is running (spawning it on first use, or respawning it if it
/// died), returning its stdin so the caller can write the next command line.
async fn ensure_dotool(guard: &mut Option<Child>) -> std::io::Result<&mut tokio::process::ChildStdin> {
    let dead = match guard.as_mut() {
        Some(child) => child.try_wait()?.is_some(),
        None => true,
    };
    if dead {
        *guard = Some(
            Command::new("dotool")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?,
        );
    }
    Ok(guard.as_mut().unwrap().stdin.as_mut().expect("dotool spawned with piped stdin"))
}

/// Simulates the shortcut via the persistent dotool process.
/// NOTE: `dotool --help` confirms the action verb itself -- "key CHORD..." read from stdin,
/// one action per line -- matching what's sent here. What's NOT yet confirmed against real
/// `dotool` output is the exact chord/key-name spelling used in `shortcut_combo` above (e.g.
/// `ctrl+k`, `alt+shift+Left`): run `dotool --list-keys` to check if a shortcut does nothing.
async fn send_shortcut(combo: &str) {
    let line = format!("key {combo}\n");

    let mut guard = DOTOOL.lock().await;
    for attempt in 0..2 {
        let stdin = match ensure_dotool(&mut guard).await {
            Ok(stdin) => stdin,
            Err(e) => {
                log::warn!("Couldn't start dotool: is it installed? Error: {e}");
                return;
            }
        };
        match stdin.write_all(line.as_bytes()).await {
            Ok(()) => {
                let _ = stdin.flush().await;
                return;
            }
            Err(e) => {
                log::warn!("dotool stdin write failed (attempt {attempt}): {e}; respawning");
                *guard = None;
            }
        }
    }
    log::warn!("Couldn't simulate shortcut '{combo}' via dotool after retry");
}

/// Closes dotool's stdin and reaps the child on plugin shutdown, so it doesn't linger as a
/// zombie (or keep running at all) after this process exits.
async fn shutdown_dotool() {
    if let Some(mut child) = DOTOOL.lock().await.take() {
        drop(child.stdin.take());
        let _ = child.wait().await;
    }
}

/// How long a key must be held before it starts auto-repeating, and how often it repeats
/// after that -- roughly matching a physical keyboard's typical repeat delay/rate.
const REPEAT_INITIAL_DELAY_MS: u64 = 500;
const REPEAT_INTERVAL_MS: u64 = 40;

/// Repeat loop per action context (a key holds at most one). OpenDeck/the K1 Pro driver
/// report genuine press/release events (key_down/key_up), so a context reliably gets a
/// matching key_up when released -- this is what makes a cancellable per-context loop safe
/// instead of a global one.
static REPEAT_TOKENS: LazyLock<RwLock<HashMap<String, CancellationToken>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));
static TRACKER: LazyLock<Mutex<TaskTracker>> = LazyLock::new(|| Mutex::new(TaskTracker::new()));

/// Stops the repeat loop (if any) for this key context.
async fn stop_repeat(context: &str) {
    if let Some(token) = REPEAT_TOKENS.write().await.remove(context) {
        token.cancel();
    }
}

/// Starts a cancellable loop that resends `combo` every `REPEAT_INTERVAL_MS` once the key
/// has been held for `REPEAT_INITIAL_DELAY_MS`. A quick tap never reaches the first repeat,
/// since `stop_repeat` (called from `key_up`) cancels the token before the initial delay
/// elapses. `send_shortcut` is called once already on the initial `key_down` -- this only
/// covers repeats while the key stays held.
async fn start_repeat(context: String, combo: &'static str) {
    stop_repeat(&context).await;

    let token = CancellationToken::new();
    REPEAT_TOKENS.write().await.insert(context.clone(), token.clone());

    let tracker = TRACKER.lock().await.clone();
    tracker.spawn(async move {
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(REPEAT_INITIAL_DELAY_MS)) => {}
            _ = token.cancelled() => return,
        }
        loop {
            send_shortcut(combo).await;
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(REPEAT_INTERVAL_MS)) => {}
                _ = token.cancelled() => return,
            }
        }
    });
}

/// Cancels any repeat loops still running (e.g. if a key_up was missed) on plugin shutdown.
async fn shutdown_repeat() {
    let mut tokens = REPEAT_TOKENS.write().await;
    for (_, token) in tokens.drain() {
        token.cancel();
    }
}

struct GlobalEventHandler {}
impl openaction::GlobalEventHandler for GlobalEventHandler {}

struct ActionEventHandler {}
impl openaction::ActionEventHandler for ActionEventHandler {
    /// Sends the shortcut once immediately, then arms a repeat loop in case the key stays held.
    async fn key_down(&self, event: KeyEvent, _outbound: &mut OutboundEventManager) -> EventHandlerResult {
        let action = event.action.rsplit('.').next().unwrap_or("");
        if let Some(combo) = shortcut_combo(action) {
            send_shortcut(combo).await;
            start_repeat(event.context.clone(), combo).await;
        }
        Ok(())
    }

    /// On key release: stops this key's repeat loop, if it had started one.
    async fn key_up(&self, event: KeyEvent, _outbound: &mut OutboundEventManager) -> EventHandlerResult {
        stop_repeat(&event.context).await;
        Ok(())
    }

    /// The key disappears (profile switched away while still held, etc.): stops any repeat
    /// loop so it doesn't keep resending forever with no key_up ever coming.
    async fn will_disappear(&self, event: AppearEvent, _outbound: &mut OutboundEventManager) -> EventHandlerResult {
        stop_repeat(&event.context).await;
        Ok(())
    }
}

async fn connect() {
    if let Err(error) = init_plugin(GlobalEventHandler {}, ActionEventHandler {}).await {
        log::error!("Failed to initialize plugin: {}", error);
        exit(1);
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
async fn sigterm() -> Result<(), Box<dyn std::error::Error>> {
    let mut sig = signal(SignalKind::terminate())?;
    sig.recv().await;
    Ok(())
}

#[cfg(target_os = "windows")]
async fn sigterm() -> Result<(), Box<dyn std::error::Error>> {
    std::future::pending::<()>().await;
    Ok(())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    simplelog::TermLogger::init(
        simplelog::LevelFilter::Info,
        simplelog::Config::default(),
        simplelog::TerminalMode::Stdout,
        simplelog::ColorChoice::Never,
    )
    .unwrap();

    tokio::select! {
        _ = connect() => {},
        _ = sigterm() => {},
    }

    log::info!("Shutting down");
    shutdown_repeat().await;

    let tracker = TRACKER.lock().await.clone();
    tracker.close();
    tracker.wait().await;

    shutdown_dotool().await;
    Ok(())
}
