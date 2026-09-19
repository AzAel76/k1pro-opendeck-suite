//! Software RGB animations for the K1 Pro ring.
//!
//! The firmware effects (LMOD) are run by the keyboard itself; here are the effects that
//! require animating the global color/brightness over time from the host (soft rainbow, fire,
//! siren, etc.). Each one is a loop that sends CRT commands and is stopped with a CancellationToken.
//! Ported from `k1pro_fx.py`.

use std::time::Duration;
use tokio_util::sync::CancellationToken;

use crate::DEVICES;

// ---------------------------------------------------------------------------
// Color helpers / device
// ---------------------------------------------------------------------------
fn hsv2rgb(h: f32, s: f32, v: f32) -> (u8, u8, u8) {
    let h = ((h % 360.0) + 360.0) % 360.0;
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = v - c;
    let (r, g, b) = match (h / 60.0) as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    (
        ((r + m) * 255.0) as u8,
        ((g + m) * 255.0) as u8,
        ((b + m) * 255.0) as u8,
    )
}

fn lerp(c1: (u8, u8, u8), c2: (u8, u8, u8), t: f32) -> (u8, u8, u8) {
    let f = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t) as u8;
    (f(c1.0, c2.0), f(c1.1, c2.1), f(c1.2, c2.2))
}

/// Send a custom color (monochrome) to the ring, taking the DEVICES lock for a moment.
async fn color(id: &str, r: u8, g: u8, b: u8) {
    if let Some(dev) = DEVICES.read().await.get(id) {
        let _ = dev.set_ring_color(r, g, b).await;
    }
}

async fn bright(id: &str, b: u8) {
    if let Some(dev) = DEVICES.read().await.get(id) {
        let _ = dev.set_ring_brightness(b).await;
    }
}

async fn mode(id: &str, m: u8) {
    if let Some(dev) = DEVICES.read().await.get(id) {
        let _ = dev.set_ring_effect(m).await;
    }
}

/// Sleep `ms` or terminate early if canceled. Returns true if termination is necessary.
async fn nap(token: &CancellationToken, ms: u64) -> bool {
    tokio::select! {
        _ = tokio::time::sleep(Duration::from_millis(ms)) => false,
        _ = token.cancelled() => true,
    }
}

/// Browse a list of colors with smooth transitions (for neon/miami).
async fn cycle_smooth(id: &str, colors: &[(u8, u8, u8)], seg_ms: u64, token: &CancellationToken) {
    let step_ms = 50u64;
    let steps = (seg_ms / step_ms).max(1);
    let n = colors.len();
    let mut i = 0usize;
    loop {
        let (c1, c2) = (colors[i % n], colors[(i + 1) % n]);
        for s in 0..steps {
            let (r, g, b) = lerp(c1, c2, s as f32 / steps as f32);
            color(id, r, g, b).await;
            if nap(token, step_ms).await {
                return;
            }
        }
        i += 1;
    }
}

// ---------------------------------------------------------------------------
// Apply a FIRMWARE effect:
// - `fx`: effect color (COLOR). None = rainbow multicolor palette (sw=0);
// Some(rgb) = native color (sw=1).
// NOTE: There is NO separate background/letter layer on this keyboard: BASECO is INERT in
// firmware 5548:1025 (k1pro_letras_test2 2026-07-19 scan: never painted anything; the
// "blue background" of the fire was the effect's native background). A single global color layer.
//
// TODO (future reverse-engineering lead): LMOD effects like "Pixel (matrix)", "Wave", "Halo",
// "Torrent", "Grid", "Ripple", and "On touch (reactive)" clearly draw spatial patterns across
// individual LEDs, so the ring hardware itself is almost certainly individually addressable —
// the firmware just never exposed a host command for it. Every command implemented here
// (LMOD/COLOR/LLUM/LSPD/BASECO) came from the official Mirabox VSD configurator's source maps
// (lightEffect.vue, stores/device.js) plus hardware sweep tests; no "set LED N to color X"
// command has been found there. If the configurator has a per-LED/"DIY" custom editor mode, its
// wire command would need to be found the same way (source maps) or by USB-sniffing traffic
// (Wireshark/usbmon) while using that editor against real hardware — neither has been done yet.
// ---------------------------------------------------------------------------
pub async fn apply_firmware(device_id: &str, lmod: u8, fx: Option<(u8, u8, u8)>) {
    // ORDER VALIDATED IN HARDWARE (test k1pro_baseco_test 2026-07-19):
    // - COLOR only applies when the effect IS ALREADY running; send it before the LMOD or in a burst.
    // It will be lost (C1=NO of the test). LMOD first, pause, color after.
    // - The original color persists when changing effects (B1=YES).
    if let Some(dev) = DEVICES.read().await.get(device_id) {
        let _ = dev.set_ring_brightness(100).await;
        let _ = dev.set_ring_speed(3).await;
        let _ = dev.set_ring_effect(lmod).await;
    }
    tokio::time::sleep(Duration::from_millis(250)).await;
    if let Some(dev) = DEVICES.read().await.get(device_id) {
        match fx {
            Some((r, g, b)) => {
                let _ = dev.set_ring_color_sw(0x01, r, g, b).await; // sw=1 -> own color
            }
            None => {
                let _ = dev.set_ring_color_sw(0x00, 255, 0, 0).await; // sw=0 -> rainbow palette
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Firmware effect with COLOR alternating between two colors via software
// (COLOR sw=1, every 1.5 s). There is no background layer: BASECO is inert in this firmware.
// ---------------------------------------------------------------------------
pub async fn run_two_color(
    lmod: u8,
    ca: (u8, u8, u8),
    cb: (u8, u8, u8),
    device_id: String,
    token: CancellationToken,
) {
    let id = device_id.as_str();
    // If we were canceled before starting (next key press already entered), don't touch anything.
    if token.is_cancelled() {
        return;
    }
    log::info!("two_color START lmod={} A={:?} B={:?}", lmod, ca, cb);
    // Order validated in hardware: LMOD first and the color with the effect running (if it
    // comes before or in a burst, the firmware loses it). See apply_firmware.
    bright(id, 100).await;
    if let Some(dev) = DEVICES.read().await.get(id) {
        let _ = dev.set_ring_speed(3).await;
    }
    mode(id, lmod).await;
    if nap(&token, 300).await {
        return;
    }
    color(id, ca.0, ca.1, ca.2).await; // sw=1 (own color)

    let mut use_b = false;
    loop {
        if nap(&token, 1500).await {
            log::info!("two_color END lmod={}", lmod);
            return;
        }
        use_b = !use_b;
        let c = if use_b { cb } else { ca };
        color(id, c.0, c.1, c.2).await;
    }
}

// ---------------------------------------------------------------------------
// Software effects (loops). id according to pi/anim-v5.html.
// ---------------------------------------------------------------------------
pub async fn run_soft(soft_id: u32, device_id: String, token: CancellationToken) {
    // If we were canceled before starting (next key press already entered), don't touch anything.
    if token.is_cancelled() {
        return;
    }
    log::info!("run_soft {} START", soft_id);
    run_soft_inner(soft_id, device_id, token).await;
    log::info!("run_soft {} END", soft_id);
}

async fn run_soft_inner(soft_id: u32, device_id: String, token: CancellationToken) {
    let id = device_id.as_str();
    // Base: static mode + full brightness, so the global color shows evenly.
    mode(id, 0).await;
    bright(id, 100).await;

    match soft_id {
        1 => {
            // Soft rainbow: sweeps the spectrum.
            let mut h = 0f32;
            loop {
                let (r, g, b) = hsv2rgb(h, 1.0, 1.0);
                color(id, r, g, b).await;
                if nap(&token, 50).await {
                    return;
                }
                h = (h + 4.0) % 360.0;
            }
        }
        2 => {
            // Argentine flag: pulses light blue <-> white.
            let seq = [(0x75u8, 0xAAu8, 0xDBu8), (255, 255, 255)];
            let mut i = 0usize;
            loop {
                color(id, seq[i % 2].0, seq[i % 2].1, seq[i % 2].2).await;
                if nap(&token, 900).await {
                    return;
                }
                i += 1;
            }
        }
        3 => {
            // Heartbeat: red pulse with brightness rising/falling.
            color(id, 255, 0, 40).await;
            loop {
                for b in (10..100).step_by(6).chain((10..100).step_by(6).rev()) {
                    bright(id, b).await;
                    if nap(&token, 30).await {
                        return;
                    }
                }
                if nap(&token, 250).await {
                    return;
                }
            }
        }
        4 => {
            // Fire: warm flickering.
            let pal = [
                (255u8, 40u8, 0u8),
                (255, 90, 0),
                (255, 140, 0),
                (200, 20, 0),
                (255, 180, 20),
            ];
            let mut seed = 0x1234u32;
            loop {
                seed = seed.wrapping_mul(1103515245).wrapping_add(12345);
                let c = pal[(seed >> 16) as usize % pal.len()];
                color(id, c.0, c.1, c.2).await;
                if nap(&token, 90).await {
                    return;
                }
            }
        }
        5 => {
            // Police siren: blue/red alternating with brief black.
            let seq = [
                (0u8, 0u8, 255u8),
                (0, 0, 255),
                (0, 0, 255),
                (0, 0, 0),
                (255, 0, 0),
                (255, 0, 0),
                (255, 0, 0),
                (0, 0, 0),
            ];
            let mut i = 0usize;
            loop {
                let c = seq[i % seq.len()];
                color(id, c.0, c.1, c.2).await;
                if nap(&token, 35).await {
                    return;
                }
                i += 1;
            }
        }
        6 => {
            // Ocean: cyan <-> blue waving.
            let mut t = 0f32;
            loop {
                let h = 180.0 + 40.0 * t.sin();
                let (r, g, b) = hsv2rgb(h, 0.9, 0.9);
                color(id, r, g, b).await;
                if nap(&token, 60).await {
                    return;
                }
                t += 0.15;
            }
        }
        7 => {
            // Strobe: white flickering (alternates brightness 100/0).
            color(id, 255, 255, 255).await;
            let mut on = true;
            loop {
                bright(id, if on { 100 } else { 0 }).await;
                if nap(&token, 12).await {
                    return;
                }
                on = !on;
            }
        }
        8 => {
            // Storm: night blue background with random white lightning.
            let mut seed = 0xBEEFu32;
            loop {
                seed = seed.wrapping_mul(1103515245).wrapping_add(12345);
                if (seed >> 20) % 100 < 22 {
                    bright(id, 100).await;
                    color(id, 255, 255, 255).await;
                    if nap(&token, 28).await {
                        return;
                    }
                    color(id, 210, 210, 255).await;
                    if nap(&token, 22).await {
                        return;
                    }
                } else {
                    bright(id, 35).await;
                    color(id, 8, 8, 60).await;
                    if nap(&token, 55).await {
                        return;
                    }
                }
            }
        }
        9 => {
            // Disco party: random saturated color.
            let mut seed = 0x0D15C0u32;
            loop {
                seed = seed.wrapping_mul(1103515245).wrapping_add(12345);
                let (r, g, b) = hsv2rgb((seed >> 16) as f32 % 360.0, 1.0, 1.0);
                color(id, r, g, b).await;
                if nap(&token, 120).await {
                    return;
                }
            }
        }
        10 => {
            // Sunrise/sunset: night blue <-> day orange.
            let mut t = 0f32;
            loop {
                let phase = (t.sin() + 1.0) / 2.0;
                let h = 240.0 - phase * 210.0;
                let (r, g, b) = hsv2rgb(h, 0.85, 0.4 + phase * 0.6);
                color(id, r, g, b).await;
                if nap(&token, 60).await {
                    return;
                }
                t += 0.03;
            }
        }
        11 => {
            // Neon cyberpunk: magenta <-> cyan smooth.
            cycle_smooth(id, &[(255, 0, 150), (0, 255, 255)], 1600, &token).await;
        }
        12 => {
            // Miami: aqua, pastel green, yellow, soft magenta.
            cycle_smooth(
                id,
                &[(0, 190, 200), (150, 235, 175), (255, 215, 0), (255, 0, 180)],
                1300,
                &token,
            )
            .await;
        }
        13 => {
            // Flag diagonal band: band sweeping (LMOD 8) alternating light blue/white.
            // (Without letters of another color: the firmware has no background layer — BASECO inert.)
            run_two_color(
                8,
                (0x75, 0xAA, 0xDB),
                (255, 255, 255),
                device_id.clone(),
                token,
            )
            .await;
        }
        14 => {
            // Twinkle / sparkle: dim warm base with quick random bright warm-white flashes.
            let mut seed = 0x7A11u32;
            loop {
                seed = seed.wrapping_mul(1103515245).wrapping_add(12345);
                if (seed >> 20) % 100 < 18 {
                    bright(id, 100).await;
                    color(id, 255, 235, 190).await;
                    if nap(&token, 45).await {
                        return;
                    }
                } else {
                    bright(id, 28).await;
                    color(id, 60, 50, 30).await;
                    if nap(&token, 70).await {
                        return;
                    }
                }
            }
        }
        15 => {
            // Aurora borealis: slow smooth drift through green/teal/purple.
            cycle_smooth(
                id,
                &[(0, 255, 140), (0, 200, 200), (120, 0, 200)],
                3000,
                &token,
            )
            .await;
        }
        16 => {
            // Breathing rainbow: hue rotates while brightness breathes via a sine wave.
            let mut h = 0f32;
            let mut t = 0f32;
            loop {
                let (r, g, b) = hsv2rgb(h, 1.0, 1.0);
                color(id, r, g, b).await;
                let breath = (t.sin() + 1.0) / 2.0;
                bright(id, (20.0 + breath * 80.0) as u8).await;
                if nap(&token, 40).await {
                    return;
                }
                h = (h + 1.5) % 360.0;
                t += 0.05;
            }
        }
        17 => {
            // Notification pulse: a few sharp red flashes, then a pause, repeating.
            loop {
                for _ in 0..3 {
                    bright(id, 100).await;
                    color(id, 255, 0, 0).await;
                    if nap(&token, 120).await {
                        return;
                    }
                    bright(id, 15).await;
                    if nap(&token, 120).await {
                        return;
                    }
                }
                if nap(&token, 900).await {
                    return;
                }
            }
        }
        _ => {}
    }
}
