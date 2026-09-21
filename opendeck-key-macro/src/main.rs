use ab_glyph::{FontRef, PxScale};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use image::{DynamicImage, Rgb, RgbImage, codecs::jpeg::JpegEncoder};
use imageproc::drawing::{draw_filled_circle_mut, draw_filled_rect_mut, draw_text_mut, text_size};
use imageproc::rect::Rect;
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

const CANVAS_SIZE: u32 = 256;
const MARGIN: i32 = 16;
const DEFAULT_FONT_SIZE: f32 = 42.0;

static FONT_REGULAR: &[u8] = include_bytes!("../assets/fonts/Regular.ttf");
static FONT_BOLD: &[u8] = include_bytes!("../assets/fonts/Bold.ttf");
static FONT_ITALIC: &[u8] = include_bytes!("../assets/fonts/Italic.ttf");
static FONT_BOLD_ITALIC: &[u8] = include_bytes!("../assets/fonts/BoldItalic.ttf");

/// Short aliases the user can type -> the key name `dotool` actually resolves
/// (these are the `KEY_*` names from linux/input-event-codes.h without the prefix, the same
/// convention `ydotool` used before this plugin switched to `dotool` -- verify against
/// `dotool`'s own docs if a combo silently does nothing). Without this translation, aliases
/// like "del" or "pgdw" don't break the command but don't do anything either: you have to
/// send the exact name the binary recognizes.
const KEY_ALIASES: &[(&str, &str)] = &[
    ("del", "Delete"),
    ("delete", "Delete"),
    ("ins", "Insert"),
    ("insert", "Insert"),
    ("pgup", "PageUp"),
    ("pageup", "PageUp"),
    ("pgdn", "PageDown"),
    ("pgdw", "PageDown"),
    ("pagedown", "PageDown"),
    ("home", "Home"),
    ("end", "End"),
    ("esc", "Escape"),
    ("escape", "Escape"),
    ("enter", "Return"),
    ("return", "Return"),
    ("space", "Space"),
    ("tab", "Tab"),
    ("backspace", "Backspace"),
    ("win", "Super"),
    ("meta", "Super"),
    ("cmd", "Super"),
    ("windows", "Super"),
];

/// Short forms to display on the key icon (they don't have to be valid `dotool`
/// names, just readable).
const LABEL_ALIASES: &[(&str, &str)] = &[
    ("del", "Del"),
    ("delete", "Del"),
    ("ins", "Ins"),
    ("insert", "Ins"),
    ("pgup", "PgUp"),
    ("pageup", "PgUp"),
    ("pgdn", "PgDn"),
    ("pgdw", "PgDn"),
    ("pagedown", "PgDn"),
    ("home", "Home"),
    ("end", "End"),
    ("ctrl", "Ctrl"),
    ("control", "Ctrl"),
    ("alt", "Alt"),
    ("shift", "Shift"),
    ("win", "Win"),
    ("meta", "Win"),
    ("cmd", "Win"),
    ("super", "Win"),
    ("windows", "Win"),
    ("esc", "Esc"),
    ("escape", "Esc"),
    ("enter", "Enter"),
    ("return", "Enter"),
    ("space", "Space"),
    ("tab", "Tab"),
    ("backspace", "Bksp"),
];

fn lookup<'a>(table: &'a [(&str, &str)], token: &str) -> Option<&'a str> {
    let lower = token.to_lowercase();
    table.iter().find(|(k, _)| *k == lower).map(|(_, v)| *v)
}

/// Converts what the user typed (e.g. "ctrl+pgdw") into what `dotool key` needs to
/// receive to actually send that key (e.g. "ctrl+PageDown"). Tokens that aren't in
/// the alias dictionary are passed through as-is: they're already valid key names
/// (letters, numbers, single symbols, F1..F24, or full names like "Delete").
fn translate_combo(combo: &str) -> String {
    combo
        .split('+')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(|t| lookup(KEY_ALIASES, t).map(str::to_string).unwrap_or_else(|| t.to_string()))
        .collect::<Vec<_>>()
        .join("+")
}

/// Short text to display on the key icon (e.g. "ctrl+pgdw" -> "Ctrl+PgDn").
fn pretty_label(combo: &str) -> String {
    combo
        .split('+')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(|t| {
            if let Some(label) = lookup(LABEL_ALIASES, t) {
                return label.to_string();
            }
            if t.len() <= 2 && t.to_lowercase().starts_with('f') && t[1..].chars().all(|c| c.is_ascii_digit()) {
                return t.to_uppercase();
            }
            let mut chars = t.chars();
            match chars.next() {
                Some(first) if first.is_alphabetic() => {
                    if t.chars().count() == 1 {
                        first.to_uppercase().collect::<String>()
                    } else {
                        first.to_uppercase().collect::<String>() + &chars.as_str().to_lowercase()
                    }
                }
                _ => t.to_string(),
            }
        })
        .collect::<Vec<_>>()
        .join("+")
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

/// NOTE: `dotool --help` confirms the action verb itself -- "key CHORD..." read from stdin,
/// one action per line -- matching what's sent here. What's NOT yet confirmed against real
/// `dotool` output is the exact chord/key-name spelling (e.g. whether it wants `ctrl` or
/// `leftctrl`, `Delete` or `delete`): `KEY_ALIASES` below was carried over unchanged from the
/// `ydotool`-based version. Run `dotool --list-keys` to check if a combo silently does nothing.
async fn send_combo(combo: &str) {
    if combo.trim().is_empty() {
        return;
    }
    let translated = translate_combo(combo);
    let line = format!("key {translated}\n");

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
    log::warn!("Couldn't simulate '{combo}' (translated: '{translated}') via dotool after retry");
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
/// elapses. `send_combo` is called once already on the initial `key_down` -- this only
/// covers repeats while the key stays held.
async fn start_repeat(context: String, combo: String) {
    stop_repeat(&context).await;
    if combo.trim().is_empty() {
        return;
    }

    let token = CancellationToken::new();
    REPEAT_TOKENS.write().await.insert(context.clone(), token.clone());

    let tracker = TRACKER.lock().await.clone();
    tracker.spawn(async move {
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(REPEAT_INITIAL_DELAY_MS)) => {}
            _ = token.cancelled() => return,
        }
        loop {
            send_combo(&combo).await;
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

fn pick_font(bold: bool, italic: bool) -> FontRef<'static> {
    let bytes = match (bold, italic) {
        (true, true) => FONT_BOLD_ITALIC,
        (true, false) => FONT_BOLD,
        (false, true) => FONT_ITALIC,
        (false, false) => FONT_REGULAR,
    };
    FontRef::try_from_slice(bytes).expect("invalid embedded font")
}

/// Scales the image to cover a `size`x`size` square and crops the excess
/// centered (same behavior as `background-size: cover`).
fn cover_square(img: DynamicImage, size: u32) -> RgbImage {
    let (w, h) = (img.width().max(1), img.height().max(1));
    let scale = (size as f32 / w as f32).max(size as f32 / h as f32);
    let new_w = ((w as f32 * scale).round() as u32).max(size);
    let new_h = ((h as f32 * scale).round() as u32).max(size);
    let resized = img.resize_exact(new_w, new_h, image::imageops::FilterType::Lanczos3);
    let x = (new_w - size) / 2;
    let y = (new_h - size) / 2;
    resized.crop_imm(x, y, size, size).to_rgb8()
}

fn black_square(size: u32) -> RgbImage {
    RgbImage::from_pixel(size, size, Rgb([0, 0, 0]))
}

/// Splits `label` into lines that fit within `max_width`, breaking at the combo's
/// natural separators ('+'). If a single word still doesn't fit, it's left as-is (it
/// gets visually clipped rather than dropped).
fn wrap_label(label: &str, font: &FontRef<'static>, scale: PxScale, max_width: i32) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    for word in label.split('+') {
        let candidate = if current.is_empty() { word.to_string() } else { format!("{current}+{word}") };
        let (w, _): (u32, u32) = text_size(scale, font, &candidate);
        if current.is_empty() || w as i32 <= max_width {
            current = candidate;
        } else {
            lines.push(current);
            current = word.to_string();
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

/// Draws `label` centered on the canvas, in `fill` with a simple `outline` (8 offset
/// copies) so it reads over any background, not just black.
fn draw_centered_text(canvas: &mut RgbImage, label: &str, font: &FontRef<'static>, font_size: f32, fill: Rgb<u8>, outline: Rgb<u8>) {
    if label.is_empty() {
        return;
    }
    let scale = PxScale::from(font_size);
    let max_width = canvas.width() as i32 - MARGIN * 2;
    let lines = wrap_label(label, font, scale, max_width);

    let line_height = font_size * 1.2;
    let total_height = line_height * lines.len() as f32;
    let mut y = (canvas.height() as f32 - total_height) / 2.0;

    for line in &lines {
        let (w, _): (u32, u32) = text_size(scale, font, line);
        let x = ((canvas.width() as i32 - w as i32) / 2).max(0);
        let ty = y as i32;

        for (dx, dy) in [(-2, -2), (-2, 0), (-2, 2), (0, -2), (0, 2), (2, -2), (2, 0), (2, 2)] {
            draw_text_mut(canvas, outline, x + dx, ty + dy, scale, font, line);
        }
        draw_text_mut(canvas, fill, x, ty, scale, font, line);
        y += line_height;
    }
}

/// Multiplies each channel by `factor` (e.g. 0.7 to darken, 1.25 to lighten -- channels
/// clamp at 255, so "lightening" saturates instead of wrapping).
fn scale_color(c: Rgb<u8>, factor: f32) -> Rgb<u8> {
    let ch = |v: u8| ((v as f32 * factor).round().clamp(0.0, 255.0)) as u8;
    Rgb([ch(c[0]), ch(c[1]), ch(c[2])])
}

/// Perceptual luminance (ITU-R BT.601), used to pick readable text color against a base color.
fn luminance(c: Rgb<u8>) -> f32 {
    0.299 * c[0] as f32 + 0.587 * c[1] as f32 + 0.114 * c[2] as f32
}

/// Parses a "#rrggbb" (or bare "rrggbb") string into an RGB triplet, `None` for anything else
/// so callers can fall back to a default color.
fn parse_hex_rgb(hex: &str) -> Option<Rgb<u8>> {
    let hex = hex.trim().trim_start_matches('#');
    if hex.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some(Rgb([r, g, b]))
}

/// Fills a rounded rectangle by compositing two overlapping rects (a "plus" shape) plus four
/// corner circles -- imageproc has no rounded-rect primitive of its own.
fn draw_rounded_rect_mut(canvas: &mut RgbImage, x: i32, y: i32, w: u32, h: u32, radius: i32, color: Rgb<u8>) {
    if w == 0 || h == 0 {
        return;
    }
    let r = radius.max(0).min((w.min(h) / 2) as i32);
    if r == 0 {
        draw_filled_rect_mut(canvas, Rect::at(x, y).of_size(w, h), color);
        return;
    }
    // `Rect::of_size` panics on a zero dimension (not just negative), which the "middle
    // strip" rects below can hit exactly when `r` is close to half of `w` or `h` (e.g. a
    // rect not much taller than its own radius) -- skip a strip rather than panic when that
    // happens; the corner circles still cover that span either way.
    let mid_w = w.saturating_sub(2 * r as u32);
    let mid_h = h.saturating_sub(2 * r as u32);
    if mid_w > 0 {
        draw_filled_rect_mut(canvas, Rect::at(x + r, y).of_size(mid_w, h), color);
    }
    if mid_h > 0 {
        draw_filled_rect_mut(canvas, Rect::at(x, y + r).of_size(w, mid_h), color);
    }
    for (cx, cy) in [
        (x + r, y + r),
        (x + w as i32 - r - 1, y + r),
        (x + r, y + h as i32 - r - 1),
        (x + w as i32 - r - 1, y + h as i32 - r - 1),
    ] {
        draw_filled_circle_mut(canvas, (cx, cy), r, color);
    }
}

/// Adds a soft colored glow using additive ("lighten") blending -- appropriate for simulating
/// a light source, since it can only brighten what's underneath, never darken it.
fn add_glow(canvas: &mut RgbImage, glow: &RgbImage) {
    for (p, g) in canvas.pixels_mut().zip(glow.pixels()) {
        for c in 0..3 {
            p.0[c] = p.0[c].saturating_add(g.0[c]);
        }
    }
}

/// Draws `shape` (anything drawn via `draw`, in `glow_color`, on an otherwise black layer)
/// blurred and added onto `canvas`, simulating an RGB-backlit keyboard key: light escaping
/// around a keycap's edges, or shining up through its legend. Call this for the *edge* glow
/// BEFORE drawing the cap's own opaque shape on top (so only the outward bleed into the
/// housing survives, not a wash over the whole face), and for the *legend* glow AFTER the
/// opaque cap (and before the final crisp text), so the halo sits behind the letters.
fn add_backlight_glow(canvas: &mut RgbImage, sigma: f32, draw: impl FnOnce(&mut RgbImage)) {
    let mut layer = RgbImage::from_pixel(CANVAS_SIZE, CANVAS_SIZE, Rgb([0, 0, 0]));
    draw(&mut layer);
    add_glow(canvas, &image::imageops::blur(&layer, sigma));
}

/// A vivid brightened tint of `glow_base` to glow with -- real RGB-backlit keyboards let you
/// pick the glow color independently of the keycap's own plastic color, which is what
/// `glow_base` (the `backlightColor` setting, separate from `keycapColor`) models.
fn glow_color(glow_base: Rgb<u8>) -> Rgb<u8> {
    scale_color(glow_base, 2.4)
}

/// Renders a procedural "keycap" icon in `base_color`, no uploaded image needed. `pressed`
/// switches between a raised look (bigger face, full-brightness color, a lighter "sheen"
/// band near the top to suggest light hitting the raised cap) and a held-down look (smaller
/// face inset further into the darker "housing" background, darkened color, no sheen).
/// Text/outline color is picked for contrast against `base_color`. `backlit` adds a soft
/// glow, in `glow_base` (independent of the plastic color `base_color`, matching a real
/// RGB-backlit key where you pick the light color separately from the keycap itself),
/// bleeding out around the cap's edges and behind its legend.
fn render_keycap(combo: &str, base_color: Rgb<u8>, glow_base: Rgb<u8>, pressed: bool, font_size: f32, bold: bool, italic: bool, backlit: bool) -> Option<String> {
    // A generous margin (~10-13% of the canvas) so the housing border still reads clearly
    // once OpenDeck downscales this to an actual key-sized icon (well under 100px) -- a
    // thin margin looks fine at this file's native 256px but nearly disappears at real size,
    // making the face/sheen look like they bleed edge-to-edge with no visible bezel.
    let mut canvas = RgbImage::from_pixel(CANVAS_SIZE, CANVAS_SIZE, scale_color(base_color, 0.45));

    let (inset, face_color) = if pressed {
        (34i32, scale_color(base_color, 0.8))
    } else {
        (26i32, base_color)
    };
    let size = (CANVAS_SIZE as i32 - inset * 2) as u32;

    if backlit {
        let glow = glow_color(glow_base);
        add_backlight_glow(&mut canvas, 18.0, |layer| {
            draw_rounded_rect_mut(layer, inset, inset, size, size, 24, glow);
        });
    }

    draw_rounded_rect_mut(&mut canvas, inset, inset, size, size, 24, face_color);

    if !pressed {
        let sheen_h = (size / 5).max(1);
        draw_rounded_rect_mut(&mut canvas, inset + 14, inset + 14, size - 28, sheen_h, 16, scale_color(base_color, 1.25));
    }

    let label = pretty_label(combo);
    let font = pick_font(bold, italic);
    let clamped_size = font_size.clamp(12.0, 96.0);

    if backlit {
        let glow = glow_color(glow_base);
        add_backlight_glow(&mut canvas, 9.0, |layer| {
            draw_centered_text(layer, &label, &font, clamped_size, glow, glow);
        });
    }

    let (fill, outline) = if luminance(face_color) > 150.0 {
        (Rgb([20u8, 20, 20]), Rgb([255u8, 255, 255]))
    } else {
        (Rgb([255u8, 255, 255]), Rgb([0u8, 0, 0]))
    };
    draw_centered_text(&mut canvas, &label, &font, clamped_size, fill, outline);

    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, 90)
        .encode_image(&DynamicImage::ImageRgb8(canvas))
        .ok()?;
    Some(format!("data:image/jpeg;base64,{}", BASE64.encode(&jpeg)))
}

/// Renders a "3D keycap" icon that fills most of the frame, like a close-up photo of a
/// single key. The top face stays axis-aligned (parallel to the image's own x/y axes) --
/// a first version tilted/skewed the whole face into an isometric diamond to suggest a
/// below-left viewing angle, but at real icon size that read as "wrong perspective," not
/// "3D": a real close-up photo of one small keycap keeps the top face looking like its
/// true shape. The below-left viewpoint (and most of the 3D read) instead comes from how
/// a real Stream Deck key works: the LCD sits recessed a few mm below the button's outer
/// surface, so viewed from below-left the screen appears pushed toward the top-right of
/// the button frame -- a thick bezel stays visible at the near (bottom-left) side, almost
/// none at the far (top-right) side. A second, darker copy of the screen (the "wall"),
/// offset slightly further down-left, peeks out along the screen's own near edges for an
/// inner-bevel/shadow accent on top of that. `pressed` shrinks the wall's offset and
/// darkens the screen, mirroring `render_keycap`'s raised/pushed-in distinction. `backlit`
/// adds the same edge/legend glow as `render_keycap`, in `glow_base` -- the thick near
/// (bottom-left) bezel this style already has leaves far more room for that glow to spread
/// into than the wall's own small offset uses, so the edge glow's source shape reaches
/// deeper into that margin than the opaque wall does.
fn render_keycap_3d(combo: &str, base_color: Rgb<u8>, glow_base: Rgb<u8>, pressed: bool, font_size: f32, bold: bool, italic: bool, backlit: bool) -> Option<String> {
    let housing = scale_color(base_color, 0.45);
    let mut canvas = RgbImage::from_pixel(CANVAS_SIZE, CANVAS_SIZE, housing);

    // Asymmetric bezel: thick at the near (bottom-left) side, thin at the far (top-right)
    // side -- this is what actually sells "recessed screen viewed from below-left", far
    // more than the wall accent below does on its own. The screen itself stays square
    // (real Stream Deck LCDs are square), just positioned off-center within the canvas.
    let (near, far) = (52i32, 10i32);
    let screen_w = (CANVAS_SIZE as i32 - near - far) as u32;
    let screen_h = screen_w; // square, matches screen_w's own margin math (near+far on both axes)
    let (x, y) = (near, far);

    // The wall previously sat much too close in brightness to the housing behind it
    // (0.55x vs 0.45x base) -- the two blended together, making the "3D" cue nearly
    // invisible. Giving it its own clearly distinct step between housing and top-face
    // brightness makes it read clearly instead.
    let wall = if pressed { 4i32 } else { 10i32 };
    let top_color = if pressed { scale_color(base_color, 0.8) } else { base_color };
    let wall_color = scale_color(base_color, 0.75);

    if backlit {
        let glow = glow_color(glow_base);
        // Bleed the glow's source shape most of the way into the near bezel (not just the
        // wall's own small `wall`-px offset) and blur it more, so it actually fills that
        // now-larger margin instead of clipping tight against the wall.
        let bleed = near * 3 / 5;
        add_backlight_glow(&mut canvas, 26.0, |layer| {
            draw_rounded_rect_mut(layer, x - bleed, y + bleed, screen_w, screen_h, 22, glow);
        });
    }

    draw_rounded_rect_mut(&mut canvas, x - wall, y + wall, screen_w, screen_h, 22, wall_color);
    draw_rounded_rect_mut(&mut canvas, x, y, screen_w, screen_h, 22, top_color);

    if !pressed {
        let sheen_h = (screen_h / 5).max(1);
        draw_rounded_rect_mut(&mut canvas, x + 10, y + 10, screen_w - 20, sheen_h, 16, scale_color(base_color, 1.25));
    }

    let label = pretty_label(combo);
    let font = pick_font(bold, italic);
    let clamped_size = font_size.clamp(12.0, 96.0);

    if backlit {
        let glow = glow_color(glow_base);
        add_backlight_glow(&mut canvas, 9.0, |layer| {
            draw_centered_text(layer, &label, &font, clamped_size, glow, glow);
        });
    }

    let (fill, outline) = if luminance(top_color) > 150.0 {
        (Rgb([20u8, 20, 20]), Rgb([255u8, 255, 255]))
    } else {
        (Rgb([255u8, 255, 255]), Rgb([0u8, 0, 0]))
    };
    draw_centered_text(&mut canvas, &label, &font, clamped_size, fill, outline);

    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, 90)
        .encode_image(&DynamicImage::ImageRgb8(canvas))
        .ok()?;
    Some(format!("data:image/jpeg;base64,{}", BASE64.encode(&jpeg)))
}

/// Generates the complete key icon: background image (the one the user uploaded, or
/// plain black) + the combo name on top, in the chosen size/style. Returns a JPEG
/// data URL ready for `set_image`.
fn render_icon(combo: &str, icon_b64: Option<&str>, font_size: f32, bold: bool, italic: bool) -> Option<String> {
    let mut canvas = icon_b64
        .and_then(|b64| BASE64.decode(b64).ok())
        .and_then(|bytes| image::load_from_memory(&bytes).ok())
        .map(|img| cover_square(img, CANVAS_SIZE))
        .unwrap_or_else(|| black_square(CANVAS_SIZE));

    let label = pretty_label(combo);
    let font = pick_font(bold, italic);
    let clamped_size = font_size.clamp(12.0, 96.0);
    draw_centered_text(&mut canvas, &label, &font, clamped_size, Rgb([255u8, 255, 255]), Rgb([0u8, 0, 0]));

    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, 90)
        .encode_image(&DynamicImage::ImageRgb8(canvas))
        .ok()?;
    Some(format!("data:image/jpeg;base64,{}", BASE64.encode(&jpeg)))
}

const DEFAULT_KEYCAP_COLOR: Rgb<u8> = Rgb([0x3a, 0x3a, 0x3a]);

/// Pre-rendered (unpressed, pressed) icon pair per action context, so `key_down`/`key_up`
/// only need a cheap `set_image` swap instead of re-rendering (JPEG encode, etc.) on every
/// press. Populated by `update_icon`, cleared on `will_disappear`.
static ICON_CACHE: LazyLock<RwLock<HashMap<String, (String, String)>>> = LazyLock::new(|| RwLock::new(HashMap::new()));

/// Renders both the unpressed and pressed icon for the current settings, applies the
/// unpressed one immediately, and caches both for `key_down`/`key_up` to swap between.
/// `iconStyle` picks between the procedural "keycap" look (default -- customizable color,
/// no upload needed) and the older "image" look (a user-uploaded background, unaffected by
/// press state, same as before this feature existed).
async fn update_icon(context: &str, settings: &serde_json::Value, outbound: &mut OutboundEventManager) {
    let combo = settings.get("combo").and_then(|v| v.as_str()).unwrap_or("");
    let font_size = settings
        .get("fontSize")
        .and_then(|v| v.as_f64())
        .unwrap_or(DEFAULT_FONT_SIZE as f64) as f32;
    let bold = settings.get("bold").and_then(|v| v.as_bool()).unwrap_or(true);
    let italic = settings.get("italic").and_then(|v| v.as_bool()).unwrap_or(false);
    let backlit = settings.get("backlit").and_then(|v| v.as_bool()).unwrap_or(false);
    let style = settings.get("iconStyle").and_then(|v| v.as_str()).unwrap_or("keycap");

    // Old versions (1.0.0) used setTitle to show the name; that title stays saved
    // in the device profile and, if not cleared, keeps getting drawn on top of the
    // image (which already has the text baked in), overlapping the word once large and
    // once small. We always clear it, regardless of which version left it there.
    if let Err(e) = outbound.set_title(context.to_string(), None, None).await {
        log::warn!("set_title (cleanup) failed for {context}: {e}");
    }

    let (unpressed, pressed) = match style {
        "image" => {
            let icon_b64 = settings.get("iconData").and_then(|v| v.as_str());
            let icon = render_icon(combo, icon_b64, font_size, bold, italic);
            (icon.clone(), icon)
        }
        "keycap3d" => {
            let base_color = settings
                .get("keycapColor")
                .and_then(|v| v.as_str())
                .and_then(parse_hex_rgb)
                .unwrap_or(DEFAULT_KEYCAP_COLOR);
            // Falls back to the keycap's own color when unset, so existing configs (saved
            // before this setting existed) keep looking exactly as before.
            let glow_base = settings
                .get("backlightColor")
                .and_then(|v| v.as_str())
                .and_then(parse_hex_rgb)
                .unwrap_or(base_color);
            (
                render_keycap_3d(combo, base_color, glow_base, false, font_size, bold, italic, backlit),
                render_keycap_3d(combo, base_color, glow_base, true, font_size, bold, italic, backlit),
            )
        }
        _ => {
            let base_color = settings
                .get("keycapColor")
                .and_then(|v| v.as_str())
                .and_then(parse_hex_rgb)
                .unwrap_or(DEFAULT_KEYCAP_COLOR);
            let glow_base = settings
                .get("backlightColor")
                .and_then(|v| v.as_str())
                .and_then(parse_hex_rgb)
                .unwrap_or(base_color);
            (
                render_keycap(combo, base_color, glow_base, false, font_size, bold, italic, backlit),
                render_keycap(combo, base_color, glow_base, true, font_size, bold, italic, backlit),
            )
        }
    };

    if let (Some(unpressed), Some(pressed)) = (unpressed, pressed) {
        if let Err(e) = outbound.set_image(context.to_string(), Some(unpressed.clone()), None).await {
            log::warn!("set_image failed for {context}: {e}");
        }
        ICON_CACHE.write().await.insert(context.to_string(), (unpressed, pressed));
    }
}

struct GlobalEventHandler {}
impl openaction::GlobalEventHandler for GlobalEventHandler {}

struct ActionEventHandler {}
impl openaction::ActionEventHandler for ActionEventHandler {
    /// On key press: translates the combo the user typed and sends it via the persistent
    /// dotool process once immediately, arms a repeat loop in case the key stays held, and
    /// swaps to the cached "pressed" icon.
    async fn key_down(&self, event: KeyEvent, outbound: &mut OutboundEventManager) -> EventHandlerResult {
        let combo = event.payload.settings.get("combo").and_then(|v| v.as_str()).unwrap_or("").to_string();
        send_combo(&combo).await;
        start_repeat(event.context.clone(), combo).await;

        let pressed = ICON_CACHE.read().await.get(&event.context).map(|(_, pressed)| pressed.clone());
        if let Some(pressed) = pressed {
            if let Err(e) = outbound.set_image(event.context.clone(), Some(pressed), None).await {
                log::warn!("set_image (pressed) failed for {}: {e}", event.context);
            }
        }
        Ok(())
    }

    /// On key release: stops this key's repeat loop, if it had started one, and swaps back
    /// to the cached "unpressed" icon.
    async fn key_up(&self, event: KeyEvent, outbound: &mut OutboundEventManager) -> EventHandlerResult {
        stop_repeat(&event.context).await;

        let unpressed = ICON_CACHE.read().await.get(&event.context).map(|(unpressed, _)| unpressed.clone());
        if let Some(unpressed) = unpressed {
            if let Err(e) = outbound.set_image(event.context.clone(), Some(unpressed), None).await {
                log::warn!("set_image (unpressed) failed for {}: {e}", event.context);
            }
        }
        Ok(())
    }

    /// The key appears (the action is assigned, the profile is loaded): renders the icon
    /// with the current settings.
    async fn will_appear(&self, event: AppearEvent, outbound: &mut OutboundEventManager) -> EventHandlerResult {
        update_icon(&event.context, &event.payload.settings, outbound).await;
        Ok(())
    }

    /// The key disappears (profile switched away while still held, etc.): stops any repeat
    /// loop so it doesn't keep resending forever with no key_up ever coming, and drops its
    /// cached icons.
    async fn will_disappear(&self, event: AppearEvent, _outbound: &mut OutboundEventManager) -> EventHandlerResult {
        stop_repeat(&event.context).await;
        ICON_CACHE.write().await.remove(&event.context);
        Ok(())
    }

    /// The property inspector saved settings (combo, custom icon, size, bold/italic):
    /// re-renders the icon live, without waiting for the key to be reopened.
    async fn did_receive_settings(
        &self,
        event: DidReceiveSettingsEvent,
        outbound: &mut OutboundEventManager,
    ) -> EventHandlerResult {
        update_icon(&event.context, &event.payload.settings, outbound).await;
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

