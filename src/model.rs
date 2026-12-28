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
}

/// G6 HE profile indices verified live on 3434:D05A / 3434:D09D.
/// Display names & hex colors are customizable via %LOCALAPPDATA%\KeyBatMonitor\config.ini.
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

    pub fn raw_index(self) -> u8 {
        match self {
            MouseProfile::Ddm => 0x00,
            MouseProfile::Hero => 0x01,
            MouseProfile::Tac => 0x02,
            MouseProfile::Melee => 0x03,
            MouseProfile::Other(n) => n,
        }
    }

    pub fn name(self) -> String {
        crate::config::profile_name(self.raw_index())
    }

    pub fn color_rgb(self) -> (u8, u8, u8) {
        crate::config::profile_color(self.raw_index())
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
