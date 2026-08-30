use mirajazz::{error::MirajazzError, types::DeviceInput};

use crate::mappings::{ENCODER_COUNT, KEY_COUNT};

// --- Mapping grid OpenDeck <-> key numbering of device ---
// The K1 Pro does NOT number keys in grid order (row by row); it numbers them by
// columns and mirrored. Deduced from hardware (screen shots + button test):
//   physical key (= desired OpenDeck pos)  ->  device code/key
//     top-left(0)=5  top-center(1)=3  top-right(2)=1
//     bot-left(3)=6  bot-center(4)=4  bot-right(5)=2
// From this come the two mappings (indices 0..5):
//   OpenDeck pos -> device index   (to place the image on the correct key)
const OPENDECK_TO_DEVICE: [u8; 6] = [4, 2, 0, 5, 3, 1];
//   device index -> OpenDeck pos   (so pressing triggers the correct action)
const DEVICE_TO_OPENDECK: [usize; 6] = [2, 5, 1, 4, 0, 3];

// --- Knob codes (confirmed by K1 Pro capture/--debug) ---
// knob1: left 0x50 / right 0x51 / press 0x25
// knob2: left 0x60 / right 0x61 / press 0x30
// knob3: left 0x90 / right 0x91 / press 0x31
const K1_CCW: u8 = 0x50;
const K1_CW: u8 = 0x51;
const K1_PUSH: u8 = 0x25;
const K2_CCW: u8 = 0x60;
const K2_CW: u8 = 0x61;
const K2_PUSH: u8 = 0x30;
const K3_CCW: u8 = 0x90;
const K3_CW: u8 = 0x91;
const K3_PUSH: u8 = 0x31;

/// Processes a raw event from the device.
/// `input` = data[9] (key 1-6 or knob code), `state` = data[10] (1=down, 0=up).
pub fn process_input(input: u8, state: u8) -> Result<DeviceInput, MirajazzError> {
    log::info!("Processing input: {:#04x}, {}", input, state);

    // Physical keys: 1..=KEY_COUNT
    if input >= 1 && (input as usize) <= KEY_COUNT {
        return read_button_press(input, state);
    }

    // Knobs: press (state change) or twist
    match input {
        K1_PUSH => Ok(encoder_press(0, state)),
        K2_PUSH => Ok(encoder_press(1, state)),
        K3_PUSH => Ok(encoder_press(2, state)),

        K1_CW => Ok(encoder_twist(0, 1)),
        K1_CCW => Ok(encoder_twist(0, -1)),
        K2_CW => Ok(encoder_twist(1, 1)),
        K2_CCW => Ok(encoder_twist(1, -1)),
        K3_CW => Ok(encoder_twist(2, 1)),
        K3_CCW => Ok(encoder_twist(2, -1)),

        // Anything else (status frames, etc.) is silently ignored
        _ => Err(MirajazzError::BadData),
    }
}

/// State of the 6 keys as a vector of bool (true = pressed)
fn read_button_states(pressed_index: usize, state: u8) -> Vec<bool> {
    let mut bools = vec![false; KEY_COUNT];
    if pressed_index < KEY_COUNT {
        bools[pressed_index] = state != 0;
    }
    bools
}

fn read_button_press(input: u8, state: u8) -> Result<DeviceInput, MirajazzError> {
    // input = device code (1..6). We convert it to device index (0..5) and then
    // to OpenDeck position, so pressing a key triggers the correct action.
    let device_index = (input - 1) as usize;
    let od_pos = DEVICE_TO_OPENDECK[device_index];
    Ok(DeviceInput::ButtonStateChange(read_button_states(od_pos, state)))
}

/// Encoder press: vector of bool per encoder
fn encoder_press(index: usize, state: u8) -> DeviceInput {
    let mut bools = vec![false; ENCODER_COUNT];
    if index < ENCODER_COUNT {
        bools[index] = state != 0;
    }
    DeviceInput::EncoderStateChange(bools)
}

/// Encoder twist: vector i8 per encoder with the delta (+1 right / -1 left)
fn encoder_twist(index: usize, delta: i8) -> DeviceInput {
    let mut twist = vec![0i8; ENCODER_COUNT];
    if index < ENCODER_COUNT {
        twist[index] = delta;
    }
    DeviceInput::EncoderTwist(twist)
}

/// Mapping of OpenDeck index -> device key index, for placing images.
/// (The device numbers by columns and mirrored; see OPENDECK_TO_DEVICE above.)
pub fn opendeck_to_device(key: u8) -> u8 {
    OPENDECK_TO_DEVICE[key as usize]
}
