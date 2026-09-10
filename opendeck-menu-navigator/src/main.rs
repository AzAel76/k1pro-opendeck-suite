use openaction::*;
use serde::Serialize;
use std::path::PathBuf;
use std::process::exit;

#[cfg(not(target_os = "windows"))]
use tokio::signal::unix::{SignalKind, signal};

/// Path to OpenDeck's profile index file for a device: stores which profile is
/// currently active (`{"selected_profile": "..."}`). Linux only for now (same
/// scope as the rest of the project).
fn profiles_index_path(device_id: &str) -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_default();
    PathBuf::from(home)
        .join(".config/opendeck/profiles")
        .join(format!("{device_id}.json"))
}

/// Folder with one .json file per Profile created for that device. The file name
/// (without extension) IS the Profile name exactly as the user sees it in OpenDeck.
fn profiles_dir_path(device_id: &str) -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_default();
    PathBuf::from(home)
        .join(".config/opendeck/profiles")
        .join(device_id)
}

/// Reads which Profile is currently active for this device, according to the file
/// that the OpenDeck daemon persists.
fn read_current_profile(device_id: &str) -> Option<String> {
    let content = std::fs::read_to_string(profiles_index_path(device_id)).ok()?;
    let v: serde_json::Value = serde_json::from_str(&content).ok()?;
    v.get("selected_profile")?.as_str().map(|s| s.to_string())
}

/// Last Profile the plugin itself set per device, updated optimistically in
/// `switch_profile` (before the daemon, an external process, finishes persisting
/// it to disk via `--process-message`).
static CURRENT_PROFILE: std::sync::LazyLock<tokio::sync::Mutex<std::collections::HashMap<String, String>>> =
    std::sync::LazyLock::new(|| tokio::sync::Mutex::new(std::collections::HashMap::new()));

/// Profile the plugin considers active RIGHT NOW for this device. Prioritizes the
/// last value the plugin itself set over re-reading OpenDeck's file: turning the
/// knobs in quick succession fires several `dial_rotate` events before the daemon
/// (a separate process) manages to write the new `selected_profile` to disk, and
/// reading it at that moment returned a stale value — that was what made knob2
/// "jump" to knob1's group sometimes. It only falls back to the on-disk file the
/// first time (right after the plugin starts, with no change of its own yet, or if
/// the user changed Profile manually from the OpenDeck UI instead of using the
/// knobs).
async fn current_profile(device_id: &str) -> Option<String> {
    if let Some(p) = CURRENT_PROFILE.lock().await.get(device_id) {
        return Some(p.clone());
    }
    read_current_profile(device_id)
}

/// Lists all Profiles that exist for this device, sorted alphabetically. This is
/// what makes the cycle dynamic: creating or deleting a Profile in OpenDeck's
/// normal UI adds/removes it automatically, without touching any configuration.
fn list_profiles(device_id: &str) -> Vec<String> {
    let dir = profiles_dir_path(device_id);
    let mut names = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().map(|e| e == "json").unwrap_or(false) {
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    names.push(stem.to_string());
                }
            }
        }
    }
    names.sort();
    names
}

/// Creates the file for a new, empty Profile (6 keys with no action, no knobs
/// configured) — exactly the same minimal structure OpenDeck uses for a Profile
/// just created from its UI. Returns `Ok(true)` if it created it, `Ok(false)` if it
/// already existed (it does not overwrite it, so as not to lose configuration).
fn create_profile_file(device_id: &str, name: &str) -> Result<bool, String> {
    let dir = profiles_dir_path(device_id);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;

    let path = dir.join(format!("{name}.json"));
    if path.exists() {
        return Ok(false);
    }

    let empty = serde_json::json!({
        "keys": [null, null, null, null, null, null],
        "sliders": []
    });
    std::fs::write(
        &path,
        serde_json::to_string_pretty(&empty).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;

    Ok(true)
}

/// The "group" (main menu) of a Profile is the part before " - ". A Profile without
/// " - " in its name is its own single-element group (no submenus).
/// E.g.: "Excel - Formulas" and "Excel - Formatting" share the group "Excel".
fn group_of(profile: &str) -> &str {
    profile.split(" - ").next().unwrap_or(profile).trim()
}

/// Mathematical modulo (always gives [0, len)), unlike Rust's `%` with negative
/// numbers. Needed for backward rotation (negative step).
fn wrap_idx(idx: i64, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    let len = len as i64;
    (((idx % len) + len) % len) as usize
}

#[derive(Serialize)]
struct SwitchProfileEvent<'a> {
    event: &'static str,
    device: &'a str,
    profile: &'a str,
}

/// Fixed slider (knob) contexts for this device: 0=knob1 (menu), 1=knob2
/// (submenu), 2=knob3 (volume). All three are always synced from the "Default"
/// Profile, so volume never gets accidentally overwritten while editing an
/// individual Profile and always behaves the same regardless of the active
/// menu/submenu.
const SYNCED_KNOB_CONTEXTS: [&str; 3] = ["Encoder.0.0", "Encoder.1.0", "Encoder.2.0"];

/// Overwrites `target_profile`'s sliders on disk so knob1/knob2/knob3 are an exact
/// copy of what the "Default" Profile has RIGHT NOW — this way they never get out
/// of sync and never need to be reassigned by hand on every new Profile: just set
/// them up once in Default and they propagate on their own on every menu/submenu
/// change. `target`'s `keys` are left completely untouched.
fn sync_menu_knobs(device_id: &str, target_profile: &str) {
    if target_profile == "Default" {
        return;
    }

    let is_menu_knob = |s: &serde_json::Value| {
        matches!(
            s.get("context").and_then(|c| c.as_str()),
            Some(ctx) if SYNCED_KNOB_CONTEXTS.contains(&ctx)
        )
    };

    let default_path = profiles_dir_path(device_id).join("Default.json");
    let Some(default_json) = std::fs::read_to_string(&default_path)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
    else {
        return;
    };
    let synced: Vec<serde_json::Value> = default_json
        .get("sliders")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter(|s| is_menu_knob(s)).cloned().collect())
        .unwrap_or_default();
    if synced.is_empty() {
        return;
    }

    let target_path = profiles_dir_path(device_id).join(format!("{target_profile}.json"));
    let Some(mut target_json) = std::fs::read_to_string(&target_path)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
    else {
        return;
    };

    let mut sliders: Vec<serde_json::Value> = target_json
        .get("sliders")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    sliders.retain(|s| !is_menu_knob(s));
    sliders.extend(synced);
    target_json["sliders"] = serde_json::Value::Array(sliders);

    if let Ok(pretty) = serde_json::to_string_pretty(&target_json) {
        if let Err(e) = std::fs::write(&target_path, pretty) {
            log::warn!("Failed to sync knob1/knob2 on '{target_profile}': {e}");
        }
    }
}

/// Asks OpenDeck to switch Profile. The "switchProfile" protocol event (over
/// WebSocket, what the `openaction` SDK uses) has a hardcoded whitelist in the
/// daemon (`src-tauri/src/events/inbound/mod.rs` of nekename/OpenDeck) that only
/// allows the UUIDs "com.amansprojects.starterpack.sdPlugin" and
/// "opendeck_alternative_elgato_implementation" — any other plugin (like this one)
/// gets silently dropped, with nothing logged. That's why the `--process-message`
/// CLI flag is used instead: since OpenDeck is a single-instance Tauri app,
/// launching `opendeck --process-message '<json>'` forwards that argv to the
/// already-running process, which processes it with `skip_auth=true` (the same
/// code path used by `streamdeck://` deep links), bypassing that whitelist
/// entirely.
async fn switch_profile(device_id: &str, profile: String) {
    CURRENT_PROFILE
        .lock()
        .await
        .insert(device_id.to_string(), profile.clone());
    sync_menu_knobs(device_id, &profile);
    log::info!("Switching to profile '{profile}' on device {device_id}");
    let ev = SwitchProfileEvent {
        event: "switchProfile",
        device: device_id,
        profile: &profile,
    };
    let Ok(json) = serde_json::to_string(&ev) else {
        return;
    };
    if !forward_via_dbus(&json).await {
        // Fallback: if DBus isn't available (a different session, gdbus missing),
        // the binary path still works even if it's slow. Slow beats not switching
        // Profile at all.
        if let Err(e) = tokio::process::Command::new("opendeck")
            .arg("--process-message")
            .arg(&json)
            .status()
            .await
        {
            log::warn!("switchProfile (--process-message) failed: {e}");
        }
    }
}

/// Forwarding via `--process-message` works because OpenDeck is a single-instance
/// Tauri app, but paying for it by launching the binary is very expensive: it spins
/// up an entire GTK/WebKit stack just to pass the message and only then exits.
/// Measured on this machine: **4.2-4.6 s per Profile change**, which was the whole
/// delay felt when turning the knob.
///
/// Tauri v2's single-instance plugin exposes that SAME forwarding on the session
/// bus (`ExecuteCallback(argv, cwd)`), so the argv is sent directly to the process
/// that's already running, without starting anything: **25 ms measured**, the exact
/// same effect. `gdbus` (glib, already installed) is used instead of adding a DBus
/// dependency to the plugin.
async fn forward_via_dbus(json: &str) -> bool {
    // GVariant escapes strings the same way JSON does, so serializing the JSON as a
    // JSON string yields a valid GVariant literal — that's what puts in the
    // escaped inner quotes.
    let Ok(quoted) = serde_json::to_string(json) else {
        return false;
    };
    let argv = format!("[\"opendeck\", \"--process-message\", {quoted}]");

    match tokio::process::Command::new("/usr/bin/gdbus")
        .args([
            "call",
            "--session",
            "--dest",
            "me.amankhanna.opendeck.SingleInstance",
            "--object-path",
            "/me/amankhanna/opendeck/SingleInstance",
            "--method",
            "org.SingleInstance.DBus.ExecuteCallback",
            &argv,
            "/",
        ])
        .stdout(std::process::Stdio::null())
        .status()
        .await
    {
        Ok(s) if s.success() => true,
        other => {
            log::warn!("switchProfile via DBus failed ({other:?}), falling back to the binary");
            false
        }
    }
}

/// State of an in-progress rotation gesture for a navigation knob: how much has
/// accumulated so far and a generation number identifying this gesture.
struct RotateState {
    accumulated: i64,
    generation: u64,
}

/// In-progress rotation gesture per navigation knob (menu/submenu), keyed by
/// `context` — `context` is unique per action instance, so it distinguishes knob1
/// from knob2 unambiguously.
static ROTATE_STATE: std::sync::LazyLock<tokio::sync::Mutex<std::collections::HashMap<String, RotateState>>> =
    std::sync::LazyLock::new(|| tokio::sync::Mutex::new(std::collections::HashMap::new()));

/// Quiet period that must pass, with no new tick from the same knob, before
/// executing the navigation. The physical encoder fires one `dial_rotate` event per
/// detent it passes, so a single rotation gesture (even half a turn) triggers many
/// ticks in a row; without this, each one would jump one menu, and "half a turn"
/// would jump 5, 6 or more positions in one pass instead of advancing a single
/// position. Doesn't apply to knob3 (volume), which must respond to every tick
/// immediately.
const ROTATE_QUIET_PERIOD: std::time::Duration = std::time::Duration::from_millis(250);

/// Accumulates `step` into this knob's in-progress rotation gesture and
/// (re)schedules its resolution: if no new tick arrives from this same knob within
/// `ROTATE_QUIET_PERIOD`, it executes `navigate_group`/`navigate_submenu` with A
/// SINGLE step (the sign of everything accumulated during the gesture), regardless
/// of how many detents were passed. If a new tick arrives before the quiet period
/// elapses, this `generation` becomes stale and the pending task does nothing when
/// it wakes up — the new tick already scheduled its own.
async fn debounce_rotate(context: String, device: String, action: &'static str, step: i64) {
    let generation = {
        let mut state = ROTATE_STATE.lock().await;
        let entry = state.entry(context.clone()).or_insert(RotateState {
            accumulated: 0,
            generation: 0,
        });
        entry.accumulated += step;
        entry.generation = entry.generation.wrapping_add(1);
        entry.generation
    };

    tokio::spawn(async move {
        tokio::time::sleep(ROTATE_QUIET_PERIOD).await;
        let total = {
            let mut state = ROTATE_STATE.lock().await;
            match state.get(&context) {
                Some(entry) if entry.generation == generation => {
                    let total = entry.accumulated;
                    state.remove(&context);
                    Some(total)
                }
                _ => None,
            }
        };
        let Some(total) = total else { return };
        let step = total.signum();
        if step == 0 {
            return;
        }
        match action {
            "menu" => navigate_group(&device, step).await,
            "submenu" => navigate_submenu(&device, step).await,
            _ => {}
        }
    });
}

/// knob1: advances/goes back `step` positions among the existing GROUPS (main
/// menus), always landing on the first (alphabetical) Profile of that group.
async fn navigate_group(device_id: &str, step: i64) {
    let profiles = list_profiles(device_id);
    if profiles.is_empty() {
        log::warn!("No profiles created for device {device_id}");
        return;
    }

    let current = current_profile(device_id)
        .await
        .unwrap_or_else(|| profiles[0].clone());
    let current_group = group_of(&current).to_string();

    let mut groups: Vec<String> = Vec::new();
    for p in &profiles {
        let g = group_of(p).to_string();
        if !groups.contains(&g) {
            groups.push(g);
        }
    }

    let idx = groups
        .iter()
        .position(|g| g == &current_group)
        .unwrap_or(0);
    let new_idx = wrap_idx(idx as i64 + step, groups.len());
    let new_group = &groups[new_idx];

    if let Some(target) = profiles.iter().find(|p| group_of(p) == new_group) {
        switch_profile(device_id, target.clone()).await;
    }
}

/// knob2: advances/goes back `step` positions WITHIN the Profiles that share the
/// currently active Profile's group. If the group has only one Profile (no
/// submenus), does nothing.
async fn navigate_submenu(device_id: &str, step: i64) {
    let profiles = list_profiles(device_id);
    if profiles.is_empty() {
        return;
    }

    let current = current_profile(device_id)
        .await
        .unwrap_or_else(|| profiles[0].clone());
    let current_group = group_of(&current).to_string();

    let siblings: Vec<&String> = profiles
        .iter()
        .filter(|p| group_of(p) == current_group)
        .collect();
    if siblings.len() <= 1 {
        return;
    }

    let idx = siblings.iter().position(|p| **p == current).unwrap_or(0);
    let new_idx = wrap_idx(idx as i64 + step, siblings.len());
    switch_profile(device_id, siblings[new_idx].clone()).await;
}

/// knob1 press: instead of advancing, always returns to the "Default" Profile (if it exists).
async fn go_to_default(device_id: &str) {
    let profiles = list_profiles(device_id);
    if profiles.iter().any(|p| p == "Default") {
        switch_profile(device_id, "Default".to_string()).await;
    } else {
        log::warn!("No 'Default' Profile exists for device {device_id}");
    }
}

/// In-progress tap-counting state for a knob2 press: how many presses are in this
/// burst so far and a generation number to discard stale resolutions (same pattern
/// as `RotateState`/`ROTATE_STATE`, but for the push instead of the rotation).
struct TapState {
    count: u32,
    generation: u64,
}

static TAP_STATE: std::sync::LazyLock<tokio::sync::Mutex<std::collections::HashMap<String, TapState>>> =
    std::sync::LazyLock::new(|| tokio::sync::Mutex::new(std::collections::HashMap::new()));

/// Quiet period to group successive knob2 presses into 1/2/3+ taps, analogous to
/// `ROTATE_QUIET_PERIOD` but for the push: nothing executes until this much time
/// passes without a new press, so one extra tap always has time to "latch onto" the
/// burst instead of the 1-tap action firing prematurely. 600ms (longer than the
/// ~450ms of a mouse double-click) because a physical knob's push is slower to
/// repeat than a click.
const TAP_QUIET_PERIOD: std::time::Duration = std::time::Duration::from_millis(600);

const DEFAULT_TAP2_ACTION: &str = "monitors_off";
const DEFAULT_TAP3_ACTION: &str = "shutdown";

/// Counts knob2 presses (action "submenu") and, after `TAP_QUIET_PERIOD` with no
/// new one, resolves the whole burst:
/// - 1 tap  -> knob2's ORIGINAL function (go to the active group's first submenu)
/// - 2 taps -> action chosen in the PI for "tap2Action" (default: turn off monitors)
/// - 3+ taps -> action chosen in the PI for "tap3Action" (default: shut down the PC)
async fn handle_submenu_press(context: String, device: String, settings: serde_json::Value) {
    let generation = {
        let mut state = TAP_STATE.lock().await;
        let entry = state.entry(context.clone()).or_insert(TapState { count: 0, generation: 0 });
        entry.count += 1;
        entry.generation = entry.generation.wrapping_add(1);
        entry.generation
    };

    tokio::spawn(async move {
        tokio::time::sleep(TAP_QUIET_PERIOD).await;
        let count = {
            let mut state = TAP_STATE.lock().await;
            match state.get(&context) {
                Some(entry) if entry.generation == generation => {
                    let count = entry.count;
                    state.remove(&context);
                    Some(count)
                }
                _ => None,
            }
        };
        let Some(count) = count else { return };
        match count {
            1 => go_to_group_first(&device).await,
            2 => run_tap_action(setting_str(&settings, "tap2Action", DEFAULT_TAP2_ACTION)).await,
            _ => run_tap_action(setting_str(&settings, "tap3Action", DEFAULT_TAP3_ACTION)).await,
        }
    });
}

fn setting_str<'a>(settings: &'a serde_json::Value, key: &str, default: &'a str) -> &'a str {
    settings.get(key).and_then(|v| v.as_str()).unwrap_or(default)
}

/// Runs the function chosen in the property inspector's dropdown for 2 or 3+ knob2
/// taps. All of them are launched in the background and don't block event handling.
async fn run_tap_action(name: &str) {
    log::info!("knob2: running tap action '{name}'");
    let result = match name {
        "monitors_off" => set_monitors_power(false).await,
        "lock" => tokio::process::Command::new("xdg-screensaver").arg("lock").status().await.map(|_| ()),
        "suspend" => tokio::process::Command::new("systemctl").arg("suspend").status().await.map(|_| ()),
        "reboot" => tokio::process::Command::new("systemctl").arg("reboot").status().await.map(|_| ()),
        "shutdown" => tokio::process::Command::new("systemctl").arg("poweroff").status().await.map(|_| ()),
        _ => Ok(()), // "none" or an unknown value: do nothing
    };
    if let Err(e) = result {
        log::warn!("knob2: tap action '{name}' failed: {e}");
    }
}

/// Turns off the monitors without touching the GNOME session: on Wayland/Mutter the
/// direct method is the `PowerSaveMode` DBus property of
/// `org.gnome.Mutter.DisplayConfig` (3=off, 0=on). The session keeps running
/// entirely. Replaces the `apagar` alias from .bashrc (`xdg-screensaver lock`,
/// which locks the session but doesn't turn off the screen immediately) — that one
/// is still available in the dropdown as the "lock" option.
///
/// Mutter should turn them back on by itself on any real mouse/key input, but
/// measured on this machine that automatic wake-up takes noticeably long (several
/// seconds) — that's not on our code, it's Mutter's own idle-wake handling. That's
/// why `set_monitors_power(true)` is also called on the spot from ANY interaction
/// with the K1 Pro's knobs (`wake_on_input`, below): any turn or push wakes them
/// instantly without waiting for the mouse/keyboard to notice.
async fn set_monitors_power(on: bool) -> std::io::Result<()> {
    let value = if on { "0" } else { "3" };
    tokio::process::Command::new("gdbus")
        .args([
            "call", "--session",
            "--dest", "org.gnome.Mutter.DisplayConfig",
            "--object-path", "/org/gnome/Mutter/DisplayConfig",
            "--method", "org.freedesktop.DBus.Properties.Set",
            "org.gnome.Mutter.DisplayConfig", "PowerSaveMode", &format!("<int32 {value}>"),
        ])
        .status()
        .await
        .map(|_| ())
}

/// Turns the monitors back on in the background without waiting for the result.
/// Called at the start of every `dial_down`/`dial_rotate` of the 3 knobs: if they
/// were off, any K1 Pro tap or turn wakes them up instantly, without relying on
/// Mutter noticing a real mouse/keyboard event (which takes much longer). If they
/// were already on, the call is harmless (setting PowerSaveMode to 0 when it's
/// already 0 has no visible effect).
fn wake_monitors() {
    tokio::spawn(async {
        if let Err(e) = set_monitors_power(true).await {
            log::warn!("Failed to wake the monitors: {e}");
        }
    });
}

/// knob2 press: instead of advancing, always returns to the currently active
/// group's first (alphabetical) submenu.
async fn go_to_group_first(device_id: &str) {
    let profiles = list_profiles(device_id);
    if profiles.is_empty() {
        return;
    }
    let current = current_profile(device_id)
        .await
        .unwrap_or_else(|| profiles[0].clone());
    let current_group = group_of(&current).to_string();
    if let Some(first) = profiles.iter().find(|p| group_of(p) == current_group) {
        switch_profile(device_id, first.clone()).await;
    }
}

/// knob3: raises/lowers overall volume by `step.abs() * 2`% (via PipeWire/wpctl,
/// already present on the system — doesn't depend on pactl/PulseAudio).
async fn adjust_volume(step: i64) {
    let pct = step.unsigned_abs() * 2;
    let arg = if step > 0 {
        format!("{pct}%+")
    } else {
        format!("{pct}%-")
    };
    run_wpctl(["set-volume", "@DEFAULT_AUDIO_SINK@", &arg]).await;
}

/// knob3 press: mutes/unmutes audio.
async fn toggle_mute() {
    run_wpctl(["set-mute", "@DEFAULT_AUDIO_SINK@", "toggle"]).await;
}

/// Runs `wpctl` and logs stdout/stderr/exit code for any result that isn't a
/// silent success, so environment failures (XDG_RUNTIME_DIR, PATH, etc.) can be
/// diagnosed without having to reproduce the bug by hand.
async fn run_wpctl<const N: usize>(args: [&str; N]) {
    match tokio::process::Command::new("wpctl").args(args).output().await {
        Ok(out) if out.status.success() => {
            log::info!("wpctl {args:?} OK: {}", String::from_utf8_lossy(&out.stdout).trim());
        }
        Ok(out) => {
            log::warn!(
                "wpctl {args:?} exited with {}: stdout={:?} stderr={:?}",
                out.status,
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
        }
        Err(e) => {
            log::warn!("wpctl {args:?} could not be executed: {e}");
        }
    }
}

struct GlobalEventHandler {}
impl openaction::GlobalEventHandler for GlobalEventHandler {}

struct ActionEventHandler {}
impl openaction::ActionEventHandler for ActionEventHandler {
    /// Knob press: knob1 and knob3 act directly; knob2 (submenu) goes through tap
    /// counting (`handle_submenu_press`) to distinguish 1/2/3+ presses.
    async fn dial_down(
        &self,
        event: DialPressEvent,
        _outbound: &mut OutboundEventManager,
    ) -> EventHandlerResult {
        log::info!("dial_down received: action={} device={}", event.action, event.device);
        wake_monitors();
        let action = event.action.rsplit('.').next().unwrap_or("");
        match action {
            "menu" => go_to_default(&event.device).await,
            "submenu" => {
                handle_submenu_press(event.context.clone(), event.device.clone(), event.payload.settings.clone())
                    .await
            }
            "volume" => toggle_mute().await,
            _ => {}
        }
        Ok(())
    }

    /// Turn the knob: advances (right) or goes back (left) depending on the sign
    /// of ticks. knob1/knob2 go through `debounce_rotate`, which folds the whole
    /// rotation gesture (e.g. a full half turn) into a single menu step instead of
    /// one per detent. knob3 (volume) isn't debounced: every tick must add/subtract
    /// immediately so turning it fast raises/lowers the volume fast, as expected.
    async fn dial_rotate(
        &self,
        event: DialRotateEvent,
        _outbound: &mut OutboundEventManager,
    ) -> EventHandlerResult {
        log::info!(
            "dial_rotate received: action={} device={} ticks={}",
            event.action,
            event.device,
            event.payload.ticks
        );
        wake_monitors();
        let action = event.action.rsplit('.').next().unwrap_or("");
        let step = event.payload.ticks as i64;
        if step == 0 {
            return Ok(());
        }
        match action {
            "menu" => debounce_rotate(event.context.clone(), event.device.clone(), "menu", step).await,
            "submenu" => {
                debounce_rotate(event.context.clone(), event.device.clone(), "submenu", step).await
            }
            "volume" => adjust_volume(step).await,
            _ => {}
        }
        Ok(())
    }

    /// When the property inspector opens: sends diagnostics (current profile, and
    /// the list of groups or submenus depending on which action it is) so the user
    /// can see what the plugin currently detects, without having to guess.
    async fn property_inspector_did_appear(
        &self,
        event: PropertyInspectorAppearEvent,
        outbound: &mut OutboundEventManager,
    ) -> EventHandlerResult {
        let action = event.action.rsplit('.').next().unwrap_or("");
        let profiles = list_profiles(&event.device);
        let current = current_profile(&event.device).await.unwrap_or_default();
        let current_group = group_of(&current).to_string();

        let list: Vec<String> = match action {
            "menu" => {
                let mut groups = Vec::new();
                for p in &profiles {
                    let g = group_of(p).to_string();
                    if !groups.contains(&g) {
                        groups.push(g);
                    }
                }
                groups
            }
            "submenu" => profiles
                .iter()
                .filter(|p| group_of(p) == current_group)
                .cloned()
                .collect(),
            _ => vec![],
        };

        let payload = serde_json::json!({
            "event": "diagnostics",
            "currentProfile": current,
            "currentGroup": current_group,
            "list": list,
        });
        let _ = outbound
            .send_to_property_inspector(event.context, payload)
            .await;
        Ok(())
    }

    /// The property inspector called setSettings. If it carries `createRequest`
    /// (the user typed a name and tapped "Create"), creates the new Profile's file
    /// (if it doesn't already exist) and switches to it immediately, so the user
    /// can start configuring their keys right there without having to go to the
    /// OpenDeck UI.
    async fn did_receive_settings(
        &self,
        event: DidReceiveSettingsEvent,
        outbound: &mut OutboundEventManager,
    ) -> EventHandlerResult {
        let Some(typed_name) = event
            .payload
            .settings
            .get("createRequest")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        else {
            return Ok(());
        };

        // Consume the request immediately: if we don't clear createRequest from
        // this action's persistent settings, OpenDeck sends it again on every
        // Profile/plugin load and we'd retry creating/switching indefinitely.
        let _ = outbound
            .set_settings(event.context.clone(), serde_json::json!({}))
            .await;

        // If created from knob2's PI (submenu) and the user typed only the
        // submenu's name without the "Group - " prefix, we prepend it ourselves
        // with the currently active group. Without this, a name with no hyphen
        // ends up as its own single-element group, and shows up in knob1's cycle
        // instead of nested inside the group the user meant it for.
        let action = event.action.rsplit('.').next().unwrap_or("");
        let name = if action == "submenu" && !typed_name.contains(" - ") {
            let current = current_profile(&event.device).await.unwrap_or_default();
            let group = group_of(&current);
            if group.is_empty() {
                typed_name
            } else {
                format!("{group} - {typed_name}")
            }
        } else {
            typed_name
        };

        match create_profile_file(&event.device, &name) {
            Ok(true) => log::info!("Profile '{name}' created for device {}", event.device),
            Ok(false) => log::info!("Profile '{name}' already existed, switching to it anyway"),
            Err(e) => {
                log::warn!("Failed to create profile '{name}': {e}");
                return Ok(());
            }
        }
        switch_profile(&event.device, name).await;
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
    Ok(())
}
