use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use image::{AnimationDecoder, codecs::gif::GifDecoder, codecs::jpeg::JpegEncoder};
use openaction::*;
use std::collections::HashMap;
use std::io::Cursor;
use std::process::exit;
use std::sync::LazyLock;
use std::time::Duration;
use tokio::sync::{Mutex, RwLock};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

#[cfg(not(target_os = "windows"))]
use tokio::signal::unix::{SignalKind, signal};

/// Cancellation token per action context (a key can have a GIF assigned to it).
/// Lets us stop the previous animation loop when a new GIF is assigned or the key
/// disappears (will_disappear), without leaving orphaned tasks running.
static ANIM_TOKENS: LazyLock<RwLock<HashMap<String, CancellationToken>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));
static TRACKER: LazyLock<Mutex<TaskTracker>> = LazyLock::new(|| Mutex::new(TaskTracker::new()));

/// Floor on the delay between frames. Besides the "GIF declares delay=0" case (which
/// browsers treat as ~20ms by convention), this floor mitigates a confirmed bug in the
/// OpenDeck CORE (not ours): actions that call `setImage` too frequently make the
/// `opendeck` process enter a memory-allocation loop (memfd_create/mmap/munmap) that
/// never settles down and ends up saturating the CPU until the whole app freezes — see
/// https://github.com/nekename/OpenDeck/issues/408 (related:
/// https://github.com/nekename/OpenDeck/issues/249). Confirmed on hardware: with GIFs at
/// their native delay (previous minimum 20ms = up to 50 fps, and several GIFs at once on
/// the same profile add up to even more `setImage`/sec) the core would freeze within 1-5
/// min; with this higher floor, 9+ min with no signs of hanging. This doesn't fix the
/// OpenDeck bug, it just avoids triggering it — remove this floor (or lower it) if
/// upstream fixes it.
const MIN_FRAME_DELAY_MS: u64 = 150;

struct DecodedFrame {
    data_url: String,
    delay_ms: u64,
}

/// Decodes a complete GIF (raw bytes) into a list of frames already encoded as JPEG data
/// URLs, ready for `set_image`. The GIF decoder from the `image` crate already delivers
/// each Frame COMPLETE (not a delta) — the disposal-method/palette compositing is already
/// done. The only thing we do here is flatten the alpha channel onto BLACK: the same
/// method validated in the K1 Pro driver (without this, GIFs with transparency show a
/// color glitch, because the background would end up white instead of black when the
/// alpha is discarded).
fn decode_gif(bytes: &[u8]) -> Result<Vec<DecodedFrame>, String> {
    let decoder = GifDecoder::new(Cursor::new(bytes)).map_err(|e| e.to_string())?;
    let frames = decoder.into_frames();

    let mut out = Vec::new();
    for frame in frames {
        let frame = frame.map_err(|e| e.to_string())?;
        let (numer, denom) = frame.delay().numer_denom_ms();
        let delay_ms = (numer as u64 / (denom as u64).max(1)).max(MIN_FRAME_DELAY_MS);

        let rgba = frame.into_buffer();
        let (w, h) = rgba.dimensions();
        let mut rgb = image::RgbImage::new(w, h);
        for (x, y, p) in rgba.enumerate_pixels() {
            let a = p[3] as f32 / 255.0;
            rgb.put_pixel(
                x,
                y,
                image::Rgb([
                    (p[0] as f32 * a) as u8,
                    (p[1] as f32 * a) as u8,
                    (p[2] as f32 * a) as u8,
                ]),
            );
        }

        let mut jpeg = Vec::new();
        JpegEncoder::new_with_quality(&mut jpeg, 90)
            .encode_image(&image::DynamicImage::ImageRgb8(rgb))
            .map_err(|e| e.to_string())?;

        out.push(DecodedFrame {
            data_url: format!("data:image/jpeg;base64,{}", BASE64.encode(&jpeg)),
            delay_ms,
        });
    }

    if out.is_empty() {
        return Err("GIF has no frames".to_string());
    }

    Ok(out)
}

/// Stops the currently running animation (if any) for this action context.
async fn stop_animation(context: &str) {
    if let Some(token) = ANIM_TOKENS.write().await.remove(context) {
        token.cancel();
    }
}

/// Starts (replacing any previous animation) the loop for this context: sends each frame
/// with `set_image` and waits its native delay, indefinitely, until it is cancelled
/// (will_disappear, or a new GIF replaces the current one via did_receive_settings).
async fn start_animation(context: String, gif_b64: String) {
    stop_animation(&context).await;

    let bytes = match BASE64.decode(gif_b64.as_bytes()) {
        Ok(b) => b,
        Err(e) => {
            log::error!("Invalid base64 GIF for {context}: {e}");
            return;
        }
    };

    let frames = match decode_gif(&bytes) {
        Ok(f) => f,
        Err(e) => {
            log::error!("Could not decode the GIF for {context}: {e}");
            return;
        }
    };

    log::info!("Animation started for {context}: {} frames", frames.len());

    let token = CancellationToken::new();
    ANIM_TOKENS
        .write()
        .await
        .insert(context.clone(), token.clone());

    let tracker = TRACKER.lock().await.clone();
    tracker.spawn(async move {
        loop {
            for frame in &frames {
                if token.is_cancelled() {
                    return;
                }
                if let Some(outbound) = OUTBOUND_EVENT_MANAGER.lock().await.as_mut() {
                    if let Err(e) = outbound
                        .set_image(context.clone(), Some(frame.data_url.clone()), None)
                        .await
                    {
                        log::warn!("set_image failed for {context}: {e}");
                    }
                }
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_millis(frame.delay_ms)) => {},
                    _ = token.cancelled() => return,
                }
            }
        }
    });
}

/// Runs the action configured for the key press (independent of the GIF animation, which
/// keeps running its own loop): open a URL, run a shell command, or simulate a key
/// combination.
async fn run_key_action(action_type: &str, action_value: &str) {
    if action_value.trim().is_empty() {
        return;
    }

    match action_type {
        "url" => {
            if let Err(e) = open::that(action_value) {
                log::warn!("Could not open the URL '{action_value}': {e}");
            }
        }
        "command" => {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            let result = std::process::Command::new("sh")
                .arg("-c")
                .arg(action_value)
                .spawn();
            #[cfg(target_os = "windows")]
            let result = std::process::Command::new("cmd")
                .arg("/C")
                .arg(action_value)
                .spawn();
            if let Err(e) = result {
                log::warn!("Could not run the command '{action_value}': {e}");
            }
        }
        // Uses `ydotool key <combo>` (e.g. "ctrl+alt+t", "Alt+F4") exactly as the user
        // typed it — ydotool already accepts that symbolic syntax directly, so we don't
        // need to map names to key codes ourselves. Requires ydotool installed and the
        // user in the group with access to /dev/uinput (does not require ydotoold to be
        // running). On Wayland (not X11), it's the only viable route: xdotool doesn't
        // work there.
        "hotkey" => {
            if let Err(e) = std::process::Command::new("ydotool")
                .arg("key")
                .arg(action_value)
                .spawn()
            {
                log::warn!(
                    "Could not simulate the combination '{action_value}' (is ydotool installed?): {e}"
                );
            }
        }
        _ => {}
    }
}

struct GlobalEventHandler {}
impl openaction::GlobalEventHandler for GlobalEventHandler {}

struct ActionEventHandler {}
impl openaction::ActionEventHandler for ActionEventHandler {
    /// On key press: runs the configured action (URL/command/hotkey), if there is one.
    /// The GIF animation keeps running in its own loop, unaffected.
    async fn key_down(
        &self,
        event: KeyEvent,
        _outbound: &mut OutboundEventManager,
    ) -> EventHandlerResult {
        let settings = &event.payload.settings;
        let action_type = settings
            .get("actionType")
            .and_then(|v| v.as_str())
            .unwrap_or("none");
        let action_value = settings
            .get("actionValue")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        run_key_action(action_type, action_value).await;
        Ok(())
    }

    /// The key appears (the action is assigned, the profile loads, etc.): if it already
    /// has a GIF saved in settings, starts the animation.
    async fn will_appear(
        &self,
        event: AppearEvent,
        _outbound: &mut OutboundEventManager,
    ) -> EventHandlerResult {
        if let Some(gif_b64) = event
            .payload
            .settings
            .get("gifData")
            .and_then(|v| v.as_str())
        {
            start_animation(event.context.clone(), gif_b64.to_string()).await;
        }
        Ok(())
    }

    /// The key disappears (the action is removed, the profile changes): stops the
    /// animation so the loop isn't left running into the void.
    async fn will_disappear(
        &self,
        event: AppearEvent,
        _outbound: &mut OutboundEventManager,
    ) -> EventHandlerResult {
        stop_animation(&event.context).await;
        Ok(())
    }

    /// The property inspector called setSettings (the user chose a new .gif, or removed
    /// it): replaces the running animation with the new one, or stops it if there is no
    /// GIF.
    async fn did_receive_settings(
        &self,
        event: DidReceiveSettingsEvent,
        _outbound: &mut OutboundEventManager,
    ) -> EventHandlerResult {
        match event
            .payload
            .settings
            .get("gifData")
            .and_then(|v| v.as_str())
        {
            Some(gif_b64) => start_animation(event.context.clone(), gif_b64.to_string()).await,
            None => stop_animation(&event.context).await,
        }
        Ok(())
    }
}

async fn shutdown() {
    let mut tokens = ANIM_TOKENS.write().await;
    for (_, token) in tokens.drain() {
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
    tracker.close();
    tracker.wait().await;

    Ok(())
}
