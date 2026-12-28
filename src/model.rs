#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transport {
    None,
    Usb,
    Wireless24g,
    Bluetooth,
}

impl Transport {
    pub fn label(self) -> &'static str {
        match self {
            Transport::None => "Offline",
            Transport::Usb => "USB",
            Transport::Wireless24g => "2.4 GHz",
            Transport::Bluetooth => "Bluetooth",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChargingState {
    NotCharging,
    Charging,
    Full,
}

impl ChargingState {
    pub fn is_powered(self) -> bool {
        matches!(self, ChargingState::Charging | ChargingState::Full)
    }

    pub fn label(self) -> &'static str {
        match self {
            ChargingState::NotCharging => "",
            ChargingState::Charging => " (Charging)",
            ChargingState::Full => " (Full)",
        }
    }
}

/// G6 HE profile IDs verified live on 3434:D05A / 3434:D09D:
/// 0x00 = DDM (#984DFF), 0x02 = Tac Shooters (#FFD12E), 0x01 = Hero Shooters (#F54242).
/// Melee/Souls Like (#0D99FF) has no puck button assigned yet; kept distinct when seen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseProfile {
    Ddm,
    Tac,
    Hero,
    Melee,
    Other(u8),
}

impl MouseProfile {
    pub fn from_raw(idx: u8) -> Self {
        match idx {
            0x00 => MouseProfile::Ddm,
            0x02 => MouseProfile::Tac,
            0x01 => MouseProfile::Hero,
            0x03 => MouseProfile::Melee,
            other => MouseProfile::Other(other),
        }
    }

    pub fn name(self) -> String {
        match self {
            MouseProfile::Ddm => "DDM".to_string(),
            MouseProfile::Tac => "Tac Shooters".to_string(),
            MouseProfile::Hero => "Hero Shooters".to_string(),
            MouseProfile::Melee => "Melee/Souls Like".to_string(),
            MouseProfile::Other(n) => format!("Profile {}", n + 1),
        }
    }

    pub fn color_rgb(self) -> (u8, u8, u8) {
        match self {
            MouseProfile::Ddm => (0x98, 0x4D, 0xFF),   // #984DFF
            MouseProfile::Tac => (0xFF, 0xD1, 0x2E),   // #FFD12E
            MouseProfile::Hero => (0xF5, 0x42, 0x42),  // #F54242
            MouseProfile::Melee => (0x0D, 0x99, 0xFF), // #0D99FF
            MouseProfile::Other(_) => (0xD0, 0xD0, 0xD0),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceGlyph {
    Keyboard,
    Mouse,
    Headphones,
    Earbuds,
    Gamepad,
    GenericBt,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MouseState {
    pub connected: bool,
    pub transport: Transport,
    pub battery: Option<u8>,
    pub charging: ChargingState,
    pub profile: Option<MouseProfile>,
}

impl Default for MouseState {
    fn default() -> Self {
        Self {
            connected: false,
            transport: Transport::None,
            battery: None,
            charging: ChargingState::NotCharging,
            profile: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyboardState {
    pub connected: bool,
    pub transport: Transport,
    pub battery: Option<u8>,
    pub voltage_mv: Option<u16>,
    pub charging: ChargingState,
    pub unpatched_hid: bool,
}

impl Default for KeyboardState {
    fn default() -> Self {
        Self {
            connected: false,
            transport: Transport::None,
            battery: None,
            voltage_mv: None,
            charging: ChargingState::NotCharging,
            unpatched_hid: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BtDeviceState {
    pub key: String,
    pub name: String,
    pub battery: Option<u8>,
    pub glyph: DeviceGlyph,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub mouse: MouseState,
    pub keyboard: KeyboardState,
    pub bt_others: Vec<BtDeviceState>,
}
