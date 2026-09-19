use std::sync::LazyLock;

use mirajazz::{
    device::DeviceQuery,
    types::{HidDeviceInfo, ImageFormat, ImageMirroring, ImageMode, ImageRotation},
};

// Unique 2-character namespace, must match `DeviceNamespace` in manifest.json
pub const DEVICE_NAMESPACE: &str = "K1";

// Physical layout of the Stream Dock K1 Pro: 2 rows x 3 columns = 6 LCD keys + 3 knobs
pub const ROW_COUNT: usize = 2;
pub const COL_COUNT: usize = 3;
pub const KEY_COUNT: usize = ROW_COUNT * COL_COUNT; // 6
pub const ENCODER_COUNT: usize = 3;

/// Device type declared to OpenDeck in `register_device`. The protocol
/// (inherited from Elgato's SDK) uses 7 = Stream Deck Plus, which is the model with knobs/dials
/// that support PRESSING as well as twisting. With type 0 (regular Stream Deck, no dials)
/// OpenDeck doesn't offer the option to assign an action to knob press in its UI,
/// even though the plugin resends the press event anyway. Confirmed against the
/// opendeck-akp05 plugin (another Mirabox device with knobs), which already uses this same value.
pub const DEVICE_TYPE: u8 = 7;

#[derive(Debug, Clone)]
pub enum Kind {
    K1Pro,
}

/// Known (VID, PID) pairs for the K1 Pro and its reseller rebrands. This device has
/// shipped under different vendor/reseller USB ids while (as far as confirmed so far)
/// speaking the same "CRT" v3 protocol. To support another rebrand, add its pair here
/// and a matching line pair in `40-opendeck-k1pro.rules` -- nothing else needs to change
/// unless that variant's protocol genuinely differs (in which case it needs its own
/// `Kind` variant instead of reusing `Kind::K1Pro`).
pub const K1PRO_VID_PID_PAIRS: &[(u16, u16)] = &[
    (0x6603, 0x1015), // Kogan Australia rebrand (this fork's original target)
    (0x5548, 0x1025), // Original HOTSPOTEK / Mirabox Stream Dock K1 Pro
];

// usage page 65440 (0xFFA0) and usage id 1 -- shared by all known K1 Pro rebrands
pub static QUERIES: LazyLock<Vec<DeviceQuery>> = LazyLock::new(|| {
    K1PRO_VID_PID_PAIRS
        .iter()
        .map(|&(vid, pid)| DeviceQuery::new(65440, 1, vid, pid))
        .collect()
});

/// Image format for K1 Pro: JPEG 64x64. The display showed everything rotated 180°
/// from correct with Rot270, so we use Rot90 (= Rot270 + 180°).
pub fn get_image_format_for_key(_kind: &Kind, _key: u8) -> ImageFormat {
    ImageFormat {
        mode: ImageMode::JPEG,
        size: (64, 64),
        rotation: ImageRotation::Rot90,
        mirror: ImageMirroring::None,
    }
}

impl Kind {
    pub fn from_vid_pid(vid: u16, pid: u16) -> Option<Self> {
        K1PRO_VID_PID_PAIRS
            .contains(&(vid, pid))
            .then_some(Kind::K1Pro)
    }

    /// V3 firmware uses the "CRT" protocol (protocol 3 in mirajazz)
    pub fn protocol_version(&self) -> usize {
        match self {
            Self::K1Pro => 3,
        }
    }

    pub fn human_name(&self) -> String {
        match &self {
            Self::K1Pro => "Stream Dock K1 Pro",
        }
        .to_string()
    }

    pub fn id_suffix(&self) -> String {
        match &self {
            Self::K1Pro => unreachable!(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct CandidateDevice {
    pub id: String,
    pub dev: HidDeviceInfo,
    pub kind: Kind,
}
