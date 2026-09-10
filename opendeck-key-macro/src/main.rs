use ab_glyph::{FontRef, PxScale};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use image::{DynamicImage, Rgb, RgbImage, codecs::jpeg::JpegEncoder};
use imageproc::drawing::{draw_text_mut, text_size};
use openaction::*;
use std::process::exit;

#[cfg(not(target_os = "windows"))]
use tokio::signal::unix::{SignalKind, signal};

const CANVAS_SIZE: u32 = 256;
const MARGIN: i32 = 16;
const DEFAULT_FONT_SIZE: f32 = 42.0;

static FONT_REGULAR: &[u8] = include_bytes!("../assets/fonts/Regular.ttf");
static FONT_BOLD: &[u8] = include_bytes!("../assets/fonts/Bold.ttf");
static FONT_ITALIC: &[u8] = include_bytes!("../assets/fonts/Italic.ttf");
static FONT_BOLD_ITALIC: &[u8] = include_bytes!("../assets/fonts/BoldItalic.ttf");

/// Short aliases the user can type -> the key name `ydotool` actually resolves
/// (these are the `KEY_*` names from linux/input-event-codes.h without the prefix). Without
/// this translation, aliases like "del" or "pgdw" don't break the command (ydotool doesn't
/// validate key names and always returns exit 0) but they don't do anything either: you
/// have to send the exact name the binary recognizes.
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

/// Short forms to display on the key icon (they don't have to be valid `ydotool`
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

/// Converts what the user typed (e.g. "ctrl+pgdw") into what `ydotool key` needs to
/// receive to actually send that key (e.g. "ctrl+PageDown"). Tokens that aren't in
/// the alias dictionary are passed through as-is: they're already valid ydotool names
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

async fn send_combo(combo: &str) {
    if combo.trim().is_empty() {
        return;
    }
    let translated = translate_combo(combo);
    if let Err(e) = std::process::Command::new("ydotool").arg("key").arg(&translated).spawn() {
        log::warn!("Couldn't simulate '{combo}' (translated: '{translated}'): is ydotool installed? Error: {e}");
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

/// Draws `label` centered on the canvas, in white with a simple black outline (8
/// offset copies) so it reads over any background image, not just black.
fn draw_centered_text(canvas: &mut RgbImage, label: &str, font: &FontRef<'static>, font_size: f32) {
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

        let outline = Rgb([0u8, 0, 0]);
        for (dx, dy) in [(-2, -2), (-2, 0), (-2, 2), (0, -2), (0, 2), (2, -2), (2, 0), (2, 2)] {
            draw_text_mut(canvas, outline, x + dx, ty + dy, scale, font, line);
        }
        draw_text_mut(canvas, Rgb([255u8, 255, 255]), x, ty, scale, font, line);
        y += line_height;
    }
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
    draw_centered_text(&mut canvas, &label, &font, clamped_size);

    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, 90)
        .encode_image(&DynamicImage::ImageRgb8(canvas))
        .ok()?;
    Some(format!("data:image/jpeg;base64,{}", BASE64.encode(&jpeg)))
}

async fn update_icon(context: &str, settings: &serde_json::Value, outbound: &mut OutboundEventManager) {
    let combo = settings.get("combo").and_then(|v| v.as_str()).unwrap_or("");
    let icon_b64 = settings.get("iconData").and_then(|v| v.as_str());
    let font_size = settings
        .get("fontSize")
        .and_then(|v| v.as_f64())
        .unwrap_or(DEFAULT_FONT_SIZE as f64) as f32;
    let bold = settings.get("bold").and_then(|v| v.as_bool()).unwrap_or(true);
    let italic = settings.get("italic").and_then(|v| v.as_bool()).unwrap_or(false);

    // Old versions (1.0.0) used setTitle to show the name; that title stays saved
    // in the device profile and, if not cleared, keeps getting drawn on top of the
    // image (which already has the text baked in), overlapping the word once large and
    // once small. We always clear it, regardless of which version left it there.
    if let Err(e) = outbound.set_title(context.to_string(), None, None).await {
        log::warn!("set_title (cleanup) failed for {context}: {e}");
    }

    if let Some(data_url) = render_icon(combo, icon_b64, font_size, bold, italic) {
        if let Err(e) = outbound.set_image(context.to_string(), Some(data_url), None).await {
            log::warn!("set_image failed for {context}: {e}");
        }
    }
}

struct GlobalEventHandler {}
impl openaction::GlobalEventHandler for GlobalEventHandler {}

struct ActionEventHandler {}
impl openaction::ActionEventHandler for ActionEventHandler {
    /// On key press: translates the combo the user typed and sends it with ydotool.
    async fn key_down(&self, event: KeyEvent, _outbound: &mut OutboundEventManager) -> EventHandlerResult {
        let combo = event.payload.settings.get("combo").and_then(|v| v.as_str()).unwrap_or("");
        send_combo(combo).await;
        Ok(())
    }

    /// The key appears (the action is assigned, the profile is loaded): renders the icon
    /// with the current settings.
    async fn will_appear(&self, event: AppearEvent, outbound: &mut OutboundEventManager) -> EventHandlerResult {
        update_icon(&event.context, &event.payload.settings, outbound).await;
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
    Ok(())
}
