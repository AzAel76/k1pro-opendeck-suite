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

pub const MIRABOX_VID: u16 = 0x6603;
pub const K1PRO_PID: u16 = 0x1015;

// usage page 65440 (0xFFA0) and usage id 1
pub const K1PRO_QUERY: DeviceQuery = DeviceQuery::new(65440, 1, MIRABOX_VID, K1PRO_PID);

pub const QUERIES: [DeviceQuery; 1] = [K1PRO_QUERY];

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
        match (vid, pid) {
            (MIRABOX_VID, K1PRO_PID) => Some(Kind::K1Pro),
            _ => None,
        }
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
