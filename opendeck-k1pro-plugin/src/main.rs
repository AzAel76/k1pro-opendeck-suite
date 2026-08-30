use device::{flush_pending, handle_error, handle_set_image_no_flush};
use mirajazz::device::Device;
use openaction::*;
use std::time::Duration;
use std::{collections::HashMap, process::exit, sync::LazyLock};
use tokio::sync::{Mutex, RwLock};
use tokio_util::{sync::CancellationToken, task::TaskTracker};
use watcher::watcher_task;

#[cfg(not(target_os = "windows"))]
use tokio::signal::unix::{SignalKind, signal};

mod anim;
mod device;
mod inputs;
mod mappings;
mod watcher;

pub static DEVICES: LazyLock<RwLock<HashMap<String, Device>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));
pub static TOKENS: LazyLock<RwLock<HashMap<String, CancellationToken>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));
/// Mode per device: true = STANDALONE (native keyboard menus), false = SOFTWARE (OpenDeck).
/// Used by keepalive_task (to not send CONNECT in standalone) and device_events_task
/// (for knob gesture toggle and to skip image drawing in standalone).
pub static STANDALONE: LazyLock<RwLock<HashMap<String, bool>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));
pub static TRACKER: LazyLock<Mutex<TaskTracker>> = LazyLock::new(|| Mutex::new(TaskTracker::new()));
/// Serialization of image sending. The problem that caused glitches: OpenDeck sends
/// set_image multiple times for the same key (re-render when dragging actions, etc.), and if
/// each one triggers its own flush (BAT+STP), images are sent in an overlapped burst and
/// firmware loses sync. "Single-flight" solution: only one flush per device can run at a time;
/// while it runs, new set_images only update the cache and mark FLUSH_DIRTY. When done, if
/// still dirty, it sends again (the latest version). This way each key is sent complete, one
/// at a time, never overlapped.
pub static FLUSH_RUNNING: LazyLock<RwLock<HashMap<String, bool>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));
pub static FLUSH_DIRTY: LazyLock<RwLock<HashMap<String, bool>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));
/// Timestamp of the last set_image queued per device. The flush waits until FLUSH_DEBOUNCE_MS
/// passes WITHOUT new images (quiet window), so it groups the ENTIRE burst even if encoding takes time.
/// Without this, with a slow encoder the burst lasts longer than the debounce and flush goes in
/// partial batches (only the last keys were seen). 
pub static LAST_QUEUED: LazyLock<RwLock<HashMap<String, std::time::Instant>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));
/// Quiet window, BUT with a ceiling (see the spawn in `set_image`): flush goes at most
/// FLUSH_DEBOUNCE_MS after starting to wait, even if images keep arriving without pause. Before it was
/// "pure" debounce (wait indefinitely for quiet), and with an animated GIF OpenDeck sends frames constantly —
/// there's never quiet — so the plugin would wait forever and the animation wouldn't show (stayed on
/// last static frame). With the ceiling, each window sends what's available.
const FLUSH_DEBOUNCE_MS: u64 = 40;

/// Cycle index (color/effect/brightness/speed) per "device:action", so each
/// press (or each knob twist "tick") advances/rewinds to the next value without
/// needing to open the property inspector. i64 because a knob twist to the
/// left must be able to REWIND the index (negative ticks).
pub static CYCLE_IDX: LazyLock<RwLock<HashMap<String, i64>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

/// Token of the current software animation (one at a time per device). Starting another
/// animation — or any manual RGB action — cancels the previous one with this token.
pub static ANIM_TOKEN: LazyLock<Mutex<Option<CancellationToken>>> =
    LazyLock::new(|| Mutex::new(None));

/// Cancels the current software animation (if any).
async fn stop_anim() {
    if let Some(tok) = ANIM_TOKEN.lock().await.take() {
        tok.cancel();
    }
}

/// List for the "cycle" mode of the RGB Animation action: all firmware and then
/// software, in the same order as the property inspector selector (pi/anim.html).
const ANIM_CYCLE: [&str; 28] = [
    "fw:1", "fw:2", "fw:3", "fw:4", "fw:5", "fw:6", "fw:7", "fw:8", "fw:9", "fw:10", "fw:11",
    "fw:12", "fw:13", "fw:14", "fw:15", "sw:1", "sw:2", "sw:3", "sw:4", "sw:5", "sw:6", "sw:7",
    "sw:8", "sw:9", "sw:10", "sw:11", "sw:12", "sw:13",
];

/// Resolves the device (from the event or the only one connected) and starts the animation according to
/// property inspector config: `anim` = "fw:<lmod>" | "sw:<id>" | "cycle" (each press goes to the next in ANIM_CYCLE;
/// `step` allows advancing/rewinding by several with knob twist). Colors, firmware effects only: `colormode` = "rainbow" (default) |
/// "custom" + `fxcolor` (COLOR sw=1). NO separate background/letter color: BASECO is
/// inert in this firmware (validated on hardware 2026-07-19, k1pro_letras_test2).
async fn handle_anim(device_key: &str, settings: &openaction::SettingsValue, step: i64) {
    let device_id = {
        let devices = DEVICES.read().await;
        if devices.contains_key(device_key) {
            device_key.to_string()
        } else {
            match devices.keys().next() {
                Some(k) => k.clone(),
                None => {
                    log::warn!("RGB animation with no device connected");
                    return;
                }
            }
        }
    };

    // Diagnostic log: exactly what settings arrive on each press (if "cycle"/colors that the PI shows
    // don't appear here, the problem is PI saving, not this).
    log::info!("rgbanim settings: {}", settings);

    let mut spec = settings
        .get("anim")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if spec == "cycle" {
        let mut map = CYCLE_IDX.write().await;
        let idx = map.entry(format!("{device_id}:animcycle")).or_insert(0);
        spec = ANIM_CYCLE[wrap_idx(*idx, ANIM_CYCLE.len())].to_string();
        *idx += step;
        log::info!("Animation cycle → {}", spec);
    }

    // Cancel the previous animation and register the new one UNDER THE SAME LOCK. Before we did
    // stop_anim() loose and then saved the new token: if two presses came in quick succession
    // (cycling fast), the second could overwrite the first's token WITHOUT canceling it → orphan
    // loop running forever (real symptom: fireworks "turns light blue/white" at 1.5s, was the old
    // flag redrawing the COLOR).
    let mut anim_guard = ANIM_TOKEN.lock().await;
    if let Some(tok) = anim_guard.take() {
        tok.cancel();
    }
    if let Some(lmod) = spec.strip_prefix("fw:").and_then(|s| s.parse::<u8>().ok()) {
        let fx = match settings.get("colormode").and_then(|v| v.as_str()) {
            Some("custom") => settings
                .get("fxcolor")
                .and_then(|v| v.as_str())
                .and_then(parse_hex_rgb),
            _ => None, // firmware multicolor rainbow
        };
        log::info!("Anim firmware lmod={} fx={:?}", lmod, fx);
        anim::apply_firmware(&device_id, lmod, fx).await;
    } else if let Some(sid) = spec.strip_prefix("sw:").and_then(|s| s.parse::<u32>().ok()) {
        log::info!("Anim software sw:{} (PI colors don't apply to these)", sid);
        let token = CancellationToken::new();
        *anim_guard = Some(token.clone());
        let tracker = TRACKER.lock().await.clone();
        tracker.spawn(anim::run_soft(sid, device_id, token));
    } else if spec == "custom" {
        // Custom: chosen firmware effect + 2 colors that alternate every 1.5s.
        // (No "letters": firmware has no separate background layer, BASECO inert.)
        let lmod = settings
            .get("customfx")
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse::<u8>().ok())
            .unwrap_or(8); // diagonal band by default
        let ca = settings
            .get("custa")
            .and_then(|v| v.as_str())
            .and_then(parse_hex_rgb)
            .unwrap_or((0x75, 0xAA, 0xDB));
        let cb = settings
            .get("custb")
            .and_then(|v| v.as_str())
            .and_then(parse_hex_rgb)
            .unwrap_or((255, 255, 255));
        log::info!("Anim custom lmod={} effectA={:?} effectB={:?}", lmod, ca, cb);
        let token = CancellationToken::new();
        *anim_guard = Some(token.clone());
        let tracker = TRACKER.lock().await.clone();
        tracker.spawn(anim::run_two_color(lmod, ca, cb, device_id, token));
    }
}

/// "Mathematical" modulo (always returns result in [0, len)), unlike `%` in Rust which
/// can return negative. Needed for knob twist backwards (negative step).
fn wrap_idx(idx: i64, len: usize) -> usize {
    let len = len as i64;
    (((idx % len) + len) % len) as usize
}

/// 16 solid predefined colors for the "K1 Pro: RGB Color" cycle.
const COLOR_PALETTE: [(u8, u8, u8); 16] = [
    (255, 0, 0),     // Red
    (255, 80, 0),    // Orange
    (255, 170, 0),   // Amber
    (255, 255, 0),   // Yellow
    (170, 255, 0),   // Lime green
    (0, 255, 0),     // Green
    (0, 255, 140),   // Sea green
    (0, 255, 255),   // Cyan
    (0, 140, 255),   // Light blue
    (0, 0, 255),     // Blue
    (140, 0, 255),   // Violet
    (255, 0, 255),   // Magenta
    (255, 0, 140),   // Pink
    (255, 255, 255), // White
    (255, 60, 60),   // Warm red
    (60, 255, 200),  // Green-cyan mix
];

/// Brightness levels for the cycle (0-100).
const BRIGHT_LEVELS: [u8; 5] = [20, 40, 60, 80, 100];

/// Number of effects in the "RGB Effect" cycle (0=static … 6=colorful fountain). Firmware
/// supports 0..15; see the actual table in set_ring_effect. The "RGB Animation" action gives all 15.
const EFFECT_COUNT: usize = 7;

/// Speed levels for the cycle (1=slow … 10=fast).
const SPEED_LEVELS: [u8; 5] = [1, 3, 5, 7, 10];

struct GlobalEventHandler {}
impl openaction::GlobalEventHandler for GlobalEventHandler {
    async fn plugin_ready(
        &self,
        _outbound: &mut openaction::OutboundEventManager,
    ) -> EventHandlerResult {
        let tracker = TRACKER.lock().await.clone();

        let token = CancellationToken::new();
        tracker.spawn(watcher_task(token.clone()));

        TOKENS
            .write()
            .await
            .insert("_watcher_task".to_string(), token);

        log::info!("Plugin initialized");

        Ok(())
    }

    async fn set_image(
        &self,
        event: SetImageEvent,
        _outbound: &mut OutboundEventManager,
    ) -> EventHandlerResult {
        log::debug!("Asked to set image: {:#?}", event);

        // Skip knobs images
        if event.controller == Some("Encoder".to_string()) {
            log::debug!("Looks like a knob, no need to set image");
            return Ok(());
        }

        // In standalone we don't write to device (firmware manages its own menus)
        if STANDALONE.read().await.get(&event.device).copied().unwrap_or(false) {
            log::debug!("Device in standalone, skipping set_image");
            return Ok(());
        }

        let id = event.device.clone();

        if let Some(device) = DEVICES.read().await.get(&event.device) {
            // Accumulate the image in device cache WITHOUT flushing yet.
            handle_set_image_no_flush(device, &id, event)
                .await
                .map_err(async |err| handle_error(&id, err).await)
                .ok();
        } else {
            log::error!("Received event for unknown device: {}", event.device);
            return Ok(());
        }

        // Mark that there's something to send and record the time (for the quiet window).
        *FLUSH_DIRTY.write().await.entry(id.clone()).or_insert(true) = true;
        LAST_QUEUED
            .write()
            .await
            .insert(id.clone(), std::time::Instant::now());

        // Single-flight: if there's already a flush running for this device, DON'T spawn another.
        // The one running will see the dirty flag when done and resend the latest version.
        // This way two sends never overlap (cause of glitch from burst).
        {
            let running = FLUSH_RUNNING.read().await;
            if running.get(&id).copied().unwrap_or(false) {
                return Ok(());
            }
        }
        FLUSH_RUNNING.write().await.insert(id.clone(), true);

        let flush_id = id.clone();
        let tracker = TRACKER.lock().await.clone();
        tracker.spawn(async move {
            loop {
                // Quiet window WITH CEILING: we wait until FLUSH_DEBOUNCE_MS passes
                // since the last image queued (groups short bursts, e.g. loading a
                // profile with 6 keys), but NEVER more than FLUSH_DEBOUNCE_MS since we
                // started waiting in this iteration. Without the ceiling, a GIF animation
                // (sending frames non-stop) never gets quiet and flush never goes out.
                let wait_start = std::time::Instant::now();
                loop {
                    let elapsed_since_last = LAST_QUEUED
                        .read()
                        .await
                        .get(&flush_id)
                        .map(|t| t.elapsed().as_millis() as u64)
                        .unwrap_or(FLUSH_DEBOUNCE_MS);
                    let elapsed_total = wait_start.elapsed().as_millis() as u64;
                    if elapsed_since_last >= FLUSH_DEBOUNCE_MS || elapsed_total >= FLUSH_DEBOUNCE_MS {
                        break;
                    }
                    let remaining = (FLUSH_DEBOUNCE_MS - elapsed_since_last)
                        .min(FLUSH_DEBOUNCE_MS - elapsed_total)
                        .max(1);
                    tokio::time::sleep(Duration::from_millis(remaining)).await;
                }
                // Take the work: clear dirty before sending.
                *FLUSH_DIRTY.write().await.entry(flush_id.clone()).or_insert(false) = false;

                if !STANDALONE.read().await.get(&flush_id).copied().unwrap_or(false) {
                    if let Some(device) = DEVICES.read().await.get(&flush_id) {
                        // Process the latest pending frame of each button and flush (once only).
                        if let Err(e) = flush_pending(device, &flush_id).await {
                            handle_error(&flush_id, e).await;
                        }
                    }
                }

                // Did something new arrive while we were sending? If yes, loop again; if no, done.
                if FLUSH_DIRTY.read().await.get(&flush_id).copied().unwrap_or(false) {
                    continue;
                }
                FLUSH_RUNNING.write().await.insert(flush_id.clone(), false);
                break;
            }
        });

        Ok(())
    }

    async fn set_brightness(
        &self,
        event: SetBrightnessEvent,
        _outbound: &mut OutboundEventManager,
    ) -> EventHandlerResult {
        log::debug!("Asked to set brightness: {:#?}", event);

        // In standalone we don't touch the device
        if STANDALONE.read().await.get(&event.device).copied().unwrap_or(false) {
            return Ok(());
        }

        let id = event.device.clone();

        if let Some(device) = DEVICES.read().await.get(&event.device) {
            device
                .set_brightness(event.brightness)
                .await
                .map_err(async |err| handle_error(&id, err).await)
                .ok();
        } else {
            log::error!("Received event for unknown device: {}", event.device);
        }

        Ok(())
    }
}

/// Parses "#rrggbb" or "rrggbb" to (r,g,b).
fn parse_hex_rgb(s: &str) -> Option<(u8, u8, u8)> {
    let s = s.trim().trim_start_matches('#');
    if s.len() != 6 {
        return None;
    }
    Some((
        u8::from_str_radix(&s[0..2], 16).ok()?,
        u8::from_str_radix(&s[2..4], 16).ok()?,
        u8::from_str_radix(&s[4..6], 16).ok()?,
    ))
}

/// Applies the cycle of an RGB action (color/effect/brightness/speed), advancing `step`
/// positions from the current index stored in CYCLE_IDX (key "device:action").
/// `step` = 1 for a press (key or knob), or the knob twist `ticks` (can be negative to rewind).
/// This logic is shared by `key_down` and `dial_down`/`dial_rotate`, so pressing or twisting
/// the knob assigned to an RGB action has the same effect as pressing the corresponding key.
async fn apply_rgb_cycle(
    action: &str,
    cycle_key: String,
    device: &Device,
    step: i64,
) -> Option<Result<(), mirajazz::error::MirajazzError>> {
    match action {
        "rgbcolor" => {
            let mut map = CYCLE_IDX.write().await;
            let idx = map.entry(cycle_key).or_insert(0);
            let (r, g, b) = COLOR_PALETTE[wrap_idx(*idx, COLOR_PALETTE.len())];
            *idx += step;
            Some(device.set_ring_color(r, g, b).await)
        }
        "rgbeffect" => {
            let mut map = CYCLE_IDX.write().await;
            let idx = map.entry(cycle_key).or_insert(0);
            let effect = wrap_idx(*idx, EFFECT_COUNT) as u8;
            *idx += step;
            Some(device.set_ring_effect(effect).await)
        }
        "rgbbright" => {
            let mut map = CYCLE_IDX.write().await;
            let idx = map.entry(cycle_key).or_insert(0);
            let bright = BRIGHT_LEVELS[wrap_idx(*idx, BRIGHT_LEVELS.len())];
            *idx += step;
            Some(device.set_ring_brightness(bright).await)
        }
        "rgbspeed" => {
            let mut map = CYCLE_IDX.write().await;
            let idx = map.entry(cycle_key).or_insert(0);
            let speed = SPEED_LEVELS[wrap_idx(*idx, SPEED_LEVELS.len())];
            *idx += step;
            Some(device.set_ring_speed(speed).await)
        }
        _ => None,
    }
}

struct ActionEventHandler {}
impl openaction::ActionEventHandler for ActionEventHandler {
    /// When pressing a key with an RGB action from the K1 Pro, applies the command to the ring.
    /// Actions read their config from the property inspector (event.payload.settings).
    async fn key_down(
        &self,
        event: KeyEvent,
        _outbound: &mut OutboundEventManager,
    ) -> EventHandlerResult {
        // Only interested in our rgb* actions.
        let action = event.action.rsplit('.').next().unwrap_or("");
        if !action.starts_with("rgb") {
            return Ok(());
        }

        // Animation action: fixed effect chosen in PI, or "cycle" mode (each press goes to next animation in the list).
        if action == "rgbanim" {
            handle_anim(&event.device, &event.payload.settings, 1).await;
            return Ok(());
        }
        // Any other manual RGB action stops the current animation.
        stop_anim().await;

        let devices = DEVICES.read().await;
        // The device from the event, or the only one connected if OpenDeck doesn't specify.
        let device = devices
            .get(&event.device)
            .or_else(|| devices.values().next());
        let Some(device) = device else {
            log::warn!("RGB action with no device connected");
            return Ok(());
        };

        // Each press advances to the next value in the cycle (no need to open PI).
        let cycle_key = format!("{}:{}", event.device, action);
        let res = match apply_rgb_cycle(action, cycle_key, device, 1).await {
            Some(r) => r,
            None if action == "rgbbase" => {
                let hex = event.payload.settings.get("color").and_then(|v| v.as_str()).unwrap_or("#0000ff");
                match parse_hex_rgb(hex) {
                    Some((r, g, b)) => device.set_ring_base(r, g, b).await,
                    None => Ok(()),
                }
            }
            None => Ok(()),
        };
        if let Err(e) = res {
            log::warn!("RGB action {action} failed: {e}");
        }
        Ok(())
    }

    /// When PRESSING a knob with an RGB action assigned: same effect as pressing the key
    /// (advances one step in the color/effect/brightness/speed cycle).
    async fn dial_down(
        &self,
        event: DialPressEvent,
        _outbound: &mut OutboundEventManager,
    ) -> EventHandlerResult {
        let action = event.action.rsplit('.').next().unwrap_or("");
        if !action.starts_with("rgb") {
            return Ok(());
        }

        if action == "rgbanim" {
            handle_anim(&event.device, &event.payload.settings, 1).await;
            return Ok(());
        }
        stop_anim().await;

        let devices = DEVICES.read().await;
        let device = devices
            .get(&event.device)
            .or_else(|| devices.values().next());
        let Some(device) = device else {
            log::warn!("RGB action (dial) with no device connected");
            return Ok(());
        };

        let cycle_key = format!("{}:{}", event.device, action);
        if let Some(Err(e)) = apply_rgb_cycle(action, cycle_key, device, 1).await {
            log::warn!("RGB action (dial) {action} failed: {e}");
        }
        Ok(())
    }

    /// When TWISTING a knob with an RGB action assigned: advance/rewind in the cycle based on
    /// the sign of `ticks` (right = next, left = previous). Lets you change color,
    /// effect, brightness or speed directly by twisting the knob, without pressing anything.
    async fn dial_rotate(
        &self,
        event: DialRotateEvent,
        _outbound: &mut OutboundEventManager,
    ) -> EventHandlerResult {
        let action = event.action.rsplit('.').next().unwrap_or("");
        if !action.starts_with("rgb") || event.payload.ticks == 0 {
            return Ok(());
        }
        // Twisting a knob with rgbanim: in "cycle" mode advances/rewinds animations based on twist;
        // with a fixed chosen effect it does nothing (restarting it per tick would be annoying).
        if action == "rgbanim" {
            let is_cycle =
                event.payload.settings.get("anim").and_then(|v| v.as_str()) == Some("cycle");
            if is_cycle {
                handle_anim(
                    &event.device,
                    &event.payload.settings,
                    event.payload.ticks as i64,
                )
                .await;
            }
            return Ok(());
        }
        stop_anim().await;

        let devices = DEVICES.read().await;
        let device = devices
            .get(&event.device)
            .or_else(|| devices.values().next());
        let Some(device) = device else {
            log::warn!("RGB action (dial) with no device connected");
            return Ok(());
        };

        let cycle_key = format!("{}:{}", event.device, action);
        let step = event.payload.ticks as i64;
        if let Some(Err(e)) = apply_rgb_cycle(action, cycle_key, device, step).await {
            log::warn!("RGB action (dial rotate) {action} failed: {e}");
        }
        Ok(())
    }
}

async fn shutdown() {
    // Stop the current software animation: its loop runs in the TRACKER and if it stays alive,
    // tracker.wait() won't finish and the process becomes ZOMBIE after OpenDeck closes
    // (seen on hardware: 4 processes from old versions painting the ring at once,
    // sabotaging all color tests).
    stop_anim().await;

    let tokens = TOKENS.write().await;

    for (_, token) in tokens.iter() {
        token.cancel();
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
    // Future that would never resolve, so select only acts on OpenDeck connection loss
    // TODO: Proper windows termination handling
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

    shutdown().await;

    let tracker = TRACKER.lock().await.clone();

    log::info!("Waiting for tasks to finish");

    tracker.close();
    // Anti-zombie safety net: if any task hangs (e.g. blocking write to hidraw), exit anyway
    // instead of living forever.
    if tokio::time::timeout(Duration::from_secs(5), tracker.wait())
        .await
        .is_err()
    {
        log::warn!("Tasks hung after 5s of shutdown; forced exit");
        exit(0);
    }

    log::info!("Tasks are finished, exiting now");

    Ok(())
}
