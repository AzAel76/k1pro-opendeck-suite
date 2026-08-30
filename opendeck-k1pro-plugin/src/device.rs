use data_url::DataUrl;
use image::load_from_memory_with_format;
use mirajazz::{device::Device, error::MirajazzError, state::DeviceStateUpdate};
use openaction::{OUTBOUND_EVENT_MANAGER, SetImageEvent};
use std::collections::HashMap;
use std::sync::LazyLock;
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

use crate::{
    DEVICES, STANDALONE, TOKENS,
    inputs::opendeck_to_device,
    mappings::{
        COL_COUNT, CandidateDevice, DEVICE_TYPE, ENCODER_COUNT, KEY_COUNT, Kind, ROW_COUNT,
        get_image_format_for_key,
    },
};

/// Last raw JPEG pending by (device, button). `set_image` only saves here (cheap);
/// the expensive decode+resize+reencode is done ONCE in `flush_pending`. This way, with GIFs sending
/// dozens of frames per second, only the frame that will actually be displayed is encoded —
/// the rest is discarded when overwritten. This prevents CPU/device saturation (cause of crash).
pub static PENDING_JPEG: LazyLock<RwLock<HashMap<String, HashMap<u8, Vec<u8>>>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

/// Processes only the last pending frame of each button and does a single flush.
pub async fn flush_pending(device: &Device, device_id: &str) -> Result<(), MirajazzError> {
    let pending: Vec<(u8, Vec<u8>)> = {
        let mut map = PENDING_JPEG.write().await;
        match map.get_mut(device_id) {
            Some(m) => m.drain().collect(),
            None => Vec::new(),
        }
    };
    if !pending.is_empty() {
        let kind = match Kind::from_vid_pid(device.vid, device.pid) {
            Some(k) => k,
            None => return Ok(()),
        };
        for (position, body) in pending {
            let image = match load_from_memory_with_format(&body, image::ImageFormat::Jpeg) {
                Ok(i) => i,
                Err(e) => {
                    log::warn!("unreadable frame at pos {}: {}", position, e);
                    continue;
                }
            };
            device
                .set_button_image(
                    opendeck_to_device(position),
                    get_image_format_for_key(&kind, position),
                    image,
                )
                .await?;
        }
    }
    device.flush().await
}

/// Sends the complete CRT handshake that the K1 Pro V3 firmware needs to exit
/// standalone and hand control to the software. mirajazz only sends DIS+LIG in its
/// initialize(), which is NOT enough for this firmware; we replicate here the sequence that
/// we confirmed via USB capture (wake/DIS/LIG/.../WEB 01/.../CONNECT).
async fn crt_full_handshake(device: &Device, brightness: u8) -> Result<(), MirajazzError> {
    // helper: builds CRT payload with report-id 0x00 + "CRT" 00 00 + opcode + params
    async fn crt(device: &Device, op: &[u8], params: &[u8]) -> Result<(), MirajazzError> {
        let mut buf: Vec<u8> = vec![0x04, 0x43, 0x52, 0x54, 0x00, 0x00];
        buf.extend_from_slice(op);
        buf.extend_from_slice(params);
        device.write_extended_data(&mut buf).await
    }
    async fn empty(device: &Device) -> Result<(), MirajazzError> {
        let mut buf: Vec<u8> = vec![0x04];
        device.write_extended_data(&mut buf).await
    }

    let b = brightness.min(100);

    crt(device, b"wake", &[]).await?;
    crt(device, b"DIS", &[]).await?;
    crt(device, b"LIG", &[0x00, 0x00, b]).await?;
    crt(device, b"QUCMD", &[0x1f, 0x11, 0x00, 0x11, 0x00, 0x11]).await?;
    crt(device, b"CPOS", &[0x00, 0x57]).await?;
    crt(device, b"LIG", &[0x00, 0x00, b]).await?;
    crt(device, b"STP", &[]).await?;
    crt(device, b"INFO", &[]).await?;
    crt(device, b"STP", &[]).await?;
    crt(device, b"wake", &[]).await?;
    crt(device, b"STP", &[]).await?;
    crt(device, b"WEB", &[0x00, 0x00, 0x01]).await?;
    crt(device, b"LAYER", &[]).await?; empty(device).await?;
    crt(device, b"TEST", &[]).await?;
    crt(device, b"GCRC", &[]).await?;
    crt(device, b"QLDMP", &[]).await?;
    crt(device, b"INFO", &[]).await?;
    crt(device, b"RGBS", &[]).await?; empty(device).await?;
    crt(device, b"COLOR", &[0x01, 0xff, 0xff, 0x00, 0x00, 0x3c, 0xff, 0xff]).await?;
    crt(device, b"RGBS", &[]).await?; empty(device).await?;
    crt(device, b"CONNECT", &[]).await?;               // takes control of keys
    crt(device, b"RGBS", &[]).await?; empty(device).await?;
    crt(device, b"RGBS", &[]).await?; empty(device).await?;
    crt(device, b"wake", &[]).await?;
    crt(device, b"WEB", &[0x00, 0x00, 0x00]).await?;
    crt(device, b"CLE", &[0x00, 0x00, 0x00, 0xff]).await?;
    crt(device, b"STP", &[]).await?;

    Ok(())
}

/// Parses a hex color "rrggbb" (or "#rrggbb") to (r,g,b).
fn parse_hex_rgb(s: &str) -> Option<(u8, u8, u8)> {
    let s = s.trim().trim_start_matches('#');
    if s.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&s[0..2], 16).ok()?;
    let g = u8::from_str_radix(&s[2..4], 16).ok()?;
    let b = u8::from_str_radix(&s[4..6], 16).ok()?;
    Some((r, g, b))
}

/// Applies ring RGB configuration from environment variables (only those that are set).
/// Intended for setting RGB at startup/handshake without recompiling:
///   K1PRO_RGB_BRIGHT=0..100   K1PRO_RGB_COLOR=rrggbb   K1PRO_RGB_EFFECT=0..15
///   K1PRO_RGB_SPEED=N         K1PRO_RGB_BASE=rrggbb
/// These same commands are available as Device methods to hook OpenDeck actions
/// later on (set_ring_color/effect/speed/brightness/base).
async fn apply_rgb_config(device: &Device) {
    if let Ok(v) = std::env::var("K1PRO_RGB_BRIGHT") {
        if let Ok(b) = v.trim().parse::<u8>() {
            if let Err(e) = device.set_ring_brightness(b).await {
                log::warn!("RGB brightness failed: {e}");
            }
        }
    }
    if let Ok(v) = std::env::var("K1PRO_RGB_EFFECT") {
        if let Ok(m) = v.trim().parse::<u8>() {
            if let Err(e) = device.set_ring_effect(m).await {
                log::warn!("RGB effect failed: {e}");
            }
        }
    }
    if let Ok(v) = std::env::var("K1PRO_RGB_SPEED") {
        if let Ok(s) = v.trim().parse::<u8>() {
            if let Err(e) = device.set_ring_speed(s).await {
                log::warn!("RGB speed failed: {e}");
            }
        }
    }
    if let Ok(v) = std::env::var("K1PRO_RGB_COLOR") {
        if let Some((r, g, b)) = parse_hex_rgb(&v) {
            if let Err(e) = device.set_ring_color(r, g, b).await {
                log::warn!("RGB color failed: {e}");
            }
        } else {
            log::warn!("K1PRO_RGB_COLOR invalid (expected rrggbb): {v}");
        }
    }
    if let Ok(v) = std::env::var("K1PRO_RGB_BASE") {
        if let Some((r, g, b)) = parse_hex_rgb(&v) {
            if let Err(e) = device.set_ring_base(r, g, b).await {
                log::warn!("RGB background color failed: {e}");
            }
        } else {
            log::warn!("K1PRO_RGB_BASE invalid (expected rrggbb): {v}");
        }
    }
}

/// Sends only "CRT DIS": the firmware cuts software control and returns to standalone.
async fn send_dis(device: &Device) -> Result<(), MirajazzError> {
    let mut buf: Vec<u8> = vec![0x04, 0x43, 0x52, 0x54, 0x00, 0x00, b'D', b'I', b'S'];
    device.write_extended_data(&mut buf).await
}

/// Initializes a device and listens for events
pub async fn device_task(candidate: CandidateDevice, token: CancellationToken) {
    log::info!("Running device task for {:?}", candidate);

    // Wrap in a closure so we can use `?` operator
    let device = async || -> Result<Device, MirajazzError> {
        let device = connect(&candidate).await?;

        // First trigger mirajazz's internal initialize() (sends its DIS+LIG and marks
        // the device as initialized), so it won't inject those commands again in the middle
        // of our sequence. set_brightness forces that initialize().
        device.set_brightness(80).await?;

        // V3 firmware (CRT) needs the complete handshake to exit standalone.
        crt_full_handshake(&device, 80).await?;
        // Breathing room: if the first image arrives right after the handshake, the firmware isn't
        // ready yet and it gets lost (stays black). A short pause prevents this.
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;

        // Ring RGB from env (K1PRO_RGB_*), if configured.
        apply_rgb_config(&device).await;

        device.clear_all_button_images().await?;
        device.flush().await?;

        Ok(device)
    }()
    .await;

    let device: Device = match device {
        Ok(device) => device,
        Err(err) => {
            handle_error(&candidate.id, err).await;

            log::error!(
                "Had error during device init, finishing device task: {:?}",
                candidate
            );

            return;
        }
    };

    log::info!("Registering device {}", candidate.id);
    if let Some(outbound) = OUTBOUND_EVENT_MANAGER.lock().await.as_mut() {
        if let Err(e) = outbound
            .register_device(
                candidate.id.clone(),
                candidate.kind.human_name(),
                ROW_COUNT as u8,
                COL_COUNT as u8,
                ENCODER_COUNT as u8,
                DEVICE_TYPE,
            )
            .await
        {
            log::error!("Could not register {} in OpenDeck: {:?}", candidate.id, e);
            return;
        }
    }

    DEVICES.write().await.insert(candidate.id.clone(), device);
    STANDALONE.write().await.insert(candidate.id.clone(), false);

    tokio::select! {
        _ = device_events_task(&candidate) => {},
        _ = keepalive_task(&candidate.id) => {},
        _ = token.cancelled() => {}
    };

    log::info!("Shutting down device {:?}", candidate);

    if let Some(device) = DEVICES.read().await.get(&candidate.id) {
        device.shutdown().await.ok();
    }

    log::info!("Device task finished for {:?}", candidate);
}

/// Handles errors, returning true if should continue, returning false if an error is fatal
pub async fn handle_error(id: &String, err: MirajazzError) -> bool {
    log::error!("Device {} error: {}", id, err);

    // Some errors are not critical and can be ignored without sending disconnected event
    if matches!(err, MirajazzError::ImageError(_) | MirajazzError::BadData) {
        return true;
    }

    log::info!("Deregistering device {}", id);
    if let Some(outbound) = OUTBOUND_EVENT_MANAGER.lock().await.as_mut() {
        if let Err(e) = outbound.deregister_device(id.clone()).await {
            log::warn!("Could not deregister {} (OpenDeck channel): {:?}", id, e);
        }
    }

    log::info!("Cancelling tasks for device {}", id);
    if let Some(token) = TOKENS.read().await.get(id) {
        token.cancel();
    }

    log::info!("Removing device {} from the list", id);
    DEVICES.write().await.remove(id);
    STANDALONE.write().await.remove(id);

    log::info!("Finished clean-up for {}", id);

    false
}

pub async fn connect(candidate: &CandidateDevice) -> Result<Device, MirajazzError> {
    let result = Device::connect(
        &candidate.dev,
        candidate.kind.protocol_version(),
        KEY_COUNT,
        ENCODER_COUNT,
    )
    .await;

    match result {
        Ok(device) => Ok(device),
        Err(e) => {
            log::error!("Error while connecting to device: {e}");

            Err(e)
        }
    }
}

/// Keeps the connection alive by sending CONNECT periodically (V3 firmware requires it;
/// otherwise, it returns to standalone menu after a few seconds).
async fn keepalive_task(id: &String) {
    let mut interval = tokio::time::interval(std::time::Duration::from_secs(2));
    interval.tick().await; // first tick is immediate, discard it
    loop {
        interval.tick().await;

        // In standalone we don't send CONNECT (would hand control to firmware),
        // but the task stays alive to resume when returning to software.
        if STANDALONE.read().await.get(id).copied().unwrap_or(false) {
            continue;
        }

        let devices = DEVICES.read().await;
        match devices.get(id) {
            Some(device) => {
                if let Err(e) = device.keep_alive().await {
                    log::warn!("keepalive failed for {}: {}", id, e);
                    return;
                }
            }
            None => return,
        }
    }
}

/// Puts the device in STANDALONE mode: sets the flag and sends DIS. Keepalive stops
/// sending CONNECT (checks the flag), so the firmware stays in its menus.
async fn go_standalone(id: &str) {
    STANDALONE.write().await.insert(id.to_string(), true);
    if let Some(device) = DEVICES.read().await.get(id) {
        if let Err(e) = send_dis(device).await {
            log::warn!("Could not send DIS to {}: {}", id, e);
        }
    }
    log::info!("Device {} → STANDALONE", id);
}

/// Returns the device to SOFTWARE mode: redoes the CRT handshake, clears, reactivates keepalive
/// and forces OpenDeck to resend images (deregister + register).
async fn go_software(candidate: &CandidateDevice) {
    // 1) Redo handshake while still marked as standalone (so keepalive
    //    doesn't interfere in the middle of the sequence).
    if let Some(device) = DEVICES.read().await.get(&candidate.id) {
        if let Err(e) = crt_full_handshake(device, 80).await {
            log::warn!("Handshake returning to software failed: {}", e);
        }
        // Breathing room after handshake (same as initial connect): prevents the first
        // redraw from being lost because firmware isn't ready.
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        apply_rgb_config(device).await;
        device.clear_all_button_images().await.ok();
        device.flush().await.ok();
    }

    // 2) Mark as software -> keepalive resumes sending CONNECT and set_image stops skipping.
    STANDALONE.write().await.insert(candidate.id.clone(), false);

    // 3) Force redraw: deregister + register makes OpenDeck resend profile images.
    if let Some(outbound) = OUTBOUND_EVENT_MANAGER.lock().await.as_mut() {
        outbound.deregister_device(candidate.id.clone()).await.ok();
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
        outbound
            .register_device(
                candidate.id.clone(),
                candidate.kind.human_name(),
                ROW_COUNT as u8,
                COL_COUNT as u8,
                ENCODER_COUNT as u8,
                DEVICE_TYPE,
            )
            .await
            .ok();
    }

    log::info!("Device {} → SOFTWARE", candidate.id);
}

/// Handles events from device to OpenDeck
async fn device_events_task(candidate: &CandidateDevice) -> Result<(), MirajazzError> {
    log::info!("Connecting to {} for incoming events", candidate.id);

    let devices_lock = DEVICES.read().await;
    let reader = match devices_lock.get(&candidate.id) {
        Some(device) => device.get_reader(crate::inputs::process_input),
        None => return Ok(()),
    };
    drop(devices_lock);

    log::info!("Connected to {} for incoming events", candidate.id);

    log::info!("Reader is ready for {}", candidate.id);

    // --- State for gesture toggle ---
    // GO to standalone: knob1-push (EncoderDown(0)) x3 in software.
    //   knob1-push is distinguishable (encoder 0), so knob2/knob3 don't interfere here.
    // RETURN to software: burst of DEVCFG in standalone.
    //   In standalone knob1 and knob2 are INDISTINGUISHABLE (same DEVCFG) and there's a heartbeat
    //   (~1/sec), so returning requires a FAST and deliberate burst (sharp twist):
    //   many DEVCFG in a very short window, which normal submenu navigation doesn't reach.
    use std::time::{Duration, Instant};
    const PUSH_TAPS: usize = 3; // knob1 presses to toggle standalone/software
    const PUSH_WINDOW: Duration = Duration::from_millis(900);
    // ↓↓↓ ADJUST THESE TWO IF NEEDED ↓↓↓
    // - If the sharp twist DOESN'T return you: lower DEVCFG_TAPS (e.g. 4) or raise DEVCFG_WINDOW (e.g. 600).
    // - If navigating submenus accidentally exits: raise DEVCFG_TAPS (e.g. 7) or lower DEVCFG_WINDOW (e.g. 350).
    const DEVCFG_TAPS: usize = 5; // DEVCFG in burst to return to software
    const DEVCFG_WINDOW: Duration = Duration::from_millis(500);
    // The firmware sends each knob push duplicated 1-3 times in a burst (confirmed on
    // hardware 2026-07-18 and again 2026-08-10: variable quantity, no release in between).
    // Without this filter, a SINGLE press already counts as "triple tap" and triggers the
    // knob1 gesture, or as multiple taps in knob2 counting (menu-navigator).
    // ponytail: 150ms was too aggressive and ate real fast taps of the knob2
    // double/triple tap gesture (confirmed on hardware 2026-08-10: a burst of 2-3
    // deliberate taps lost 1 out of every 2-3 to the filter). With no explicit release from
    // firmware, there's no 100% reliable way to distinguish "echo" from "real tap" by
    // time alone — 80ms is the sweet spot: still absorbs typical echo (successive reports
    // from the same burst, measured <50ms apart) without eating a second deliberate tap.
    // If knob1 only toggles standalone with 1 press, raise this; if knob2 keeps losing
    // real taps, lower it further.
    const PUSH_DEDUP_GAP: Duration = Duration::from_millis(80);
    // After returning to software, the queue of twists from the sharp twist keeps arriving as normal twists and
    // spams OpenDeck (seen: 18 dial_rotate in a row → double profile change).
    const TWIST_MUTE: Duration = Duration::from_millis(1500);
    let mut push_taps: Vec<Instant> = Vec::new();
    let mut devcfg_taps: Vec<Instant> = Vec::new();
    let mut last_push: [Option<Instant>; ENCODER_COUNT] = [None; ENCODER_COUNT];
    let mut drop_next_up: [bool; ENCODER_COUNT] = [false; ENCODER_COUNT];
    let mut twist_mute_until: Option<Instant> = None;

    loop {
        log::trace!("Reading updates...");

        let updates = match reader.read(None).await {
            Ok(updates) => updates,
            Err(e) => {
                if !handle_error(&candidate.id, e).await {
                    break;
                }

                continue;
            }
        };

        let standalone = STANDALONE
            .read()
            .await
            .get(&candidate.id)
            .copied()
            .unwrap_or(false);

        for update in updates {
            log::trace!("New update: {:#?}", update);

            let id = candidate.id.clone();

            // ---- Anti-triplication filter for knob push ----
            // Identical reports <PUSH_DEDUP_GAP collapse into one: they don't count for the
            // gesture nor are they resent. The synthetic EncoderUp from the duplicate is also dropped.
            if let DeviceStateUpdate::EncoderDown(i) = update {
                let i = i as usize;
                if i < ENCODER_COUNT {
                    let now = Instant::now();
                    if last_push[i].map_or(false, |t| now.duration_since(t) < PUSH_DEDUP_GAP) {
                        drop_next_up[i] = true;
                        continue;
                    }
                    last_push[i] = Some(now);
                }
            }
            if let DeviceStateUpdate::EncoderUp(i) = update {
                let i = i as usize;
                if i < ENCODER_COUNT && drop_next_up[i] {
                    drop_next_up[i] = false;
                    continue;
                }
            }

            // ---- Gesture: knob1-push x3 fast => toggle standalone/software ----
            // In software, pushes that don't complete the gesture ARE resent (knob1 usable);
            // only the one that completes the triple-tap is retained.
            // In standalone it's the ESCAPE from limbo: if the firmware received DIS but didn't enter
            // its menus (seen on hardware: black screens and knobs sending software codes instead
            // of DEVCFG), the sharp twist never generates DEVCFG and this gesture is the only
            // way back without unplugging the keyboard.
            if let DeviceStateUpdate::EncoderDown(0) = update {
                let now = Instant::now();
                push_taps.retain(|t| now.duration_since(*t) <= PUSH_WINDOW);
                push_taps.push(now);
                if push_taps.len() >= PUSH_TAPS {
                    push_taps.clear();
                    if standalone {
                        log::info!("Gesture knob1 x{} → SOFTWARE", PUSH_TAPS);
                        go_software(candidate).await;
                        twist_mute_until = Some(now + TWIST_MUTE);
                    } else {
                        log::info!("Gesture knob1 x{} → STANDALONE", PUSH_TAPS);
                        go_standalone(&candidate.id).await;
                    }
                    continue; // the tap that completes the gesture goes to toggle, not resent
                }
                // no complete gesture: in software it falls through to normal resend; in standalone
                // the `continue` below drops it like the rest.
            }

            // ---- Gesture: burst of DEVCFG (sharp twist in standalone) => return to software ----
            if let DeviceStateUpdate::DevCfg = update {
                if standalone {
                    let now = Instant::now();
                    devcfg_taps.retain(|t| now.duration_since(*t) <= DEVCFG_WINDOW);
                    devcfg_taps.push(now);
                    if devcfg_taps.len() >= DEVCFG_TAPS {
                        log::info!(
                            "Burst DEVCFG x{} in {:?} → SOFTWARE",
                            devcfg_taps.len(),
                            DEVCFG_WINDOW
                        );
                        devcfg_taps.clear();
                        go_software(candidate).await;
                        twist_mute_until = Some(Instant::now() + TWIST_MUTE);
                    }
                }
                continue; // DEVCFG is never resent to OpenDeck
            }

            // In standalone we don't resend any other events (firmware handles everything)
            if standalone {
                continue;
            }

            // Post-return silence: the queue of twists from the sharp twist doesn't reach OpenDeck
            // (otherwise menu-navigator receives the burst and changes profile by itself).
            if let DeviceStateUpdate::EncoderTwist(_, _) = update {
                if twist_mute_until.map_or(false, |t| Instant::now() < t) {
                    continue;
                }
            }

            if let Some(outbound) = OUTBOUND_EVENT_MANAGER.lock().await.as_mut() {
                // A failure of the channel to OpenDeck MUST NOT bring down the plugin: we log and continue.
                let res = match update {
                    DeviceStateUpdate::ButtonDown(key) => outbound.key_down(id, key).await,
                    DeviceStateUpdate::ButtonUp(key) => outbound.key_up(id, key).await,
                    DeviceStateUpdate::EncoderDown(encoder) => {
                        outbound.encoder_down(id, encoder).await
                    }
                    DeviceStateUpdate::EncoderUp(encoder) => outbound.encoder_up(id, encoder).await,
                    DeviceStateUpdate::EncoderTwist(encoder, val) => {
                        outbound.encoder_change(id, encoder, val as i16).await
                    }
                    DeviceStateUpdate::DevCfg => Ok(()), // already handled above
                };
                if let Err(e) = res {
                    log::warn!("Failed to send event to OpenDeck: {:?}", e);
                }
            }
        }
    }

    Ok(())
}

/// Handles different combinations of "set image" event, including clearing specific buttons and whole device
/// Accumulates the image of a button in the device cache WITHOUT flushing.
/// The flush (with a single STP for all buttons) is triggered by the debounce in main.rs.
pub async fn handle_set_image_no_flush(
    device: &Device,
    device_id: &str,
    evt: SetImageEvent,
) -> Result<(), MirajazzError> {
    match (evt.position, evt.image) {
        (Some(position), Some(image)) => {
            // We only save the raw JPEG (coalescing by button). The expensive decode+resize+reencode
            // is done by flush_pending ONCE, not for every GIF frame: this prevents saturation.
            let url = match DataUrl::process(image.as_str()) {
                Ok(u) => u,
                Err(e) => {
                    log::warn!("invalid data url at pos {}: {:?}", position, e);
                    return Ok(());
                }
            };
            if url.mime_type().subtype != "jpeg" {
                log::error!("Incorrect mime type: {}", url.mime_type());
                return Ok(());
            }
            let (body, _fragment) = match url.decode_to_vec() {
                Ok(b) => b,
                Err(e) => {
                    log::warn!("invalid base64 at pos {}: {:?}", position, e);
                    return Ok(());
                }
            };
            PENDING_JPEG
                .write()
                .await
                .entry(device_id.to_string())
                .or_default()
                .insert(position, body);
            // NOT processed or flushed here: flush_pending does that (debounce).
        }
        (Some(position), None) => {
            if let Some(m) = PENDING_JPEG.write().await.get_mut(device_id) {
                m.remove(&position);
            }
            device
                .clear_button_image(opendeck_to_device(position))
                .await?;
            // Clearing a single button needs to show immediately; a point flush is fine.
            device.flush().await?;
        }
        (None, None) => {
            if let Some(m) = PENDING_JPEG.write().await.get_mut(device_id) {
                m.clear();
            }
            device.clear_all_button_images().await?;
            device.flush().await?;
        }
        _ => {}
    }

    Ok(())
}

#[allow(dead_code)]
pub async fn handle_set_image(device: &Device, evt: SetImageEvent) -> Result<(), MirajazzError> {
    match (evt.position, evt.image) {
        (Some(position), Some(image)) => {
            log::info!("Setting image for button {}", position);

            // OpenDeck sends image as a data url, so parse it using a library
            let url = DataUrl::process(image.as_str()).unwrap(); // Isn't expected to fail, so unwrap it is
            let (body, _fragment) = url.decode_to_vec().unwrap(); // Same here

            // Allow only image/jpeg mime for now
            if url.mime_type().subtype != "jpeg" {
                log::error!("Incorrect mime type: {}", url.mime_type());

                return Ok(()); // Not a fatal error, enough to just log it
            }

            let image = load_from_memory_with_format(body.as_slice(), image::ImageFormat::Jpeg)?;

            let kind = Kind::from_vid_pid(device.vid, device.pid).unwrap(); // Safe to unwrap here, because device is already filtered

            device
                .set_button_image(
                    opendeck_to_device(position),
                    get_image_format_for_key(&kind, position),
                    image,
                )
                .await?;
            device.flush().await?;
        }
        (Some(position), None) => {
            device
                .clear_button_image(opendeck_to_device(position))
                .await?;
            device.flush().await?;
        }
        (None, None) => {
            device.clear_all_button_images().await?;
            device.flush().await?;
        }
        _ => {}
    }

    Ok(())
}
