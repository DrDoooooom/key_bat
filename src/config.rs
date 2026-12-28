use std::fs;
use std::path::PathBuf;
use std::sync::OnceLock;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileEntry {
    pub idx: u8,
    pub name: String,
    pub rgb: (u8, u8, u8),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppConfig {
    pub launcher: Option<String>,
    pub profiles: Vec<ProfileEntry>,
}

const DEFAULT_PROFILES: [(u8, &str, (u8, u8, u8)); 4] = [
    (0, "Profile 1", (0x98, 0x4D, 0xFF)), // #984DFF
    (1, "Profile 2", (0xF5, 0x42, 0x42)), // #F54242
    (2, "Profile 3", (0xFF, 0xD1, 0x2E)), // #FFD12E
    (3, "Profile 4", (0x0D, 0x99, 0xFF)), // #0D99FF
];

pub fn config_ini_path() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(base).join("KeyBatMonitor").join("config.ini"))
}

fn parse_hex_rgb(s: &str) -> Option<(u8, u8, u8)> {
    let hex = s.trim().trim_start_matches('#');
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some((r, g, b))
}

fn default_profile(idx: u8) -> (String, (u8, u8, u8)) {
    for (i, name, rgb) in DEFAULT_PROFILES {
        if i == idx {
            return (name.to_string(), rgb);
        }
    }
    (format!("Profile {}", idx.saturating_add(1)), (0xD0, 0xD0, 0xD0))
}

pub fn parse_config(text: &str) -> AppConfig {
    let mut cfg = AppConfig {
        launcher: None,
        profiles: DEFAULT_PROFILES
            .iter()
            .map(|&(idx, name, rgb)| ProfileEntry {
                idx,
                name: name.to_string(),
                rgb,
            })
            .collect(),
    };

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') || line.starts_with('[') {
            continue;
        }
        let Some((k_raw, v_raw)) = line.split_once('=') else {
            continue;
        };
        let key = k_raw.trim().to_ascii_lowercase();
        let val = v_raw.trim();
        if val.is_empty() {
            continue;
        }

        if key == "launcher" {
            cfg.launcher = Some(val.to_string());
            continue;
        }

        if let Some(idx_str) = key.strip_prefix("profile_") {
            let Ok(idx) = idx_str.parse::<u8>() else {
                continue;
            };
            let (def_name, def_rgb) = default_profile(idx);
            let (name, rgb) = if let Some((n_raw, c_raw)) = val.split_once('|') {
                let n = n_raw.trim();
                let name = if n.is_empty() { def_name } else { n.to_string() };
                let rgb = parse_hex_rgb(c_raw).unwrap_or(def_rgb);
                (name, rgb)
            } else if let Some(rgb) = parse_hex_rgb(val) {
                (def_name, rgb)
            } else {
                (val.to_string(), def_rgb)
            };

            if let Some(slot) = cfg.profiles.iter_mut().find(|p| p.idx == idx) {
                slot.name = name;
                slot.rgb = rgb;
            } else {
                cfg.profiles.push(ProfileEntry { idx, name, rgb });
            }
        }
    }

    cfg
}

fn load_config() -> AppConfig {
    if let Some(path) = config_ini_path() {
        if let Ok(text) = fs::read_to_string(path) {
            return parse_config(&text);
        }
    }
    parse_config("")
}

pub fn get() -> &'static AppConfig {
    static CFG: OnceLock<AppConfig> = OnceLock::new();
    CFG.get_or_init(load_config)
}

pub fn launcher_override() -> Option<&'static str> {
    get().launcher.as_deref()
}

pub fn profile_name(idx: u8) -> String {
    if let Some(p) = get().profiles.iter().find(|p| p.idx == idx) {
        return p.name.clone();
    }
    default_profile(idx).0
}

pub fn profile_color(idx: u8) -> (u8, u8, u8) {
    if let Some(p) = get().profiles.iter().find(|p| p.idx == idx) {
        return p.rgb;
    }
    default_profile(idx).1
}

pub fn profile_color_by_name(name: &str) -> Option<(u8, u8, u8)> {
    let target = name.trim().to_ascii_lowercase();
    if target.is_empty() {
        return None;
    }
    get()
        .profiles
        .iter()
        .find(|p| p.name.to_ascii_lowercase() == target)
        .map(|p| p.rgb)
}

/// Ordered legend entries for the G6 HE history card (indices 0..=3).
pub fn profile_legend() -> Vec<(String, (u8, u8, u8))> {
    let cfg = get();
    let mut out = Vec::new();
    for idx in 0u8..4 {
        if let Some(p) = cfg.profiles.iter().find(|p| p.idx == idx) {
            out.push((p.name.clone(), p.rgb));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_defaults_and_overrides() {
        let def = parse_config("");
        assert_eq!(def.launcher, None);
        assert_eq!(def.profiles.len(), 4);
        assert_eq!(def.profiles[0].name, "Profile 1");
        assert_eq!(def.profiles[0].rgb, (0x98, 0x4D, 0xFF));

        let custom = parse_config(
            r#"
            # comment
            ; semicolon comment
            [key_bat]
            launcher = https://launcher.keychron.com/
            profile_0 = Work|#112233
            profile_1 = #AABBCC
            profile_2 = FPS
            profile_3 = Souls|invalid
            profile_4 = Extra|#00FF88
            "#,
        );
        assert_eq!(custom.launcher.as_deref(), Some("https://launcher.keychron.com/"));
        assert_eq!(custom.profiles.iter().find(|p| p.idx == 0).unwrap().name, "Work");
        assert_eq!(custom.profiles.iter().find(|p| p.idx == 0).unwrap().rgb, (0x11, 0x22, 0x33));
        assert_eq!(custom.profiles.iter().find(|p| p.idx == 1).unwrap().name, "Profile 2");
        assert_eq!(custom.profiles.iter().find(|p| p.idx == 1).unwrap().rgb, (0xAA, 0xBB, 0xCC));
        assert_eq!(custom.profiles.iter().find(|p| p.idx == 2).unwrap().name, "FPS");
        assert_eq!(custom.profiles.iter().find(|p| p.idx == 2).unwrap().rgb, (0xFF, 0xD1, 0x2E));
        assert_eq!(custom.profiles.iter().find(|p| p.idx == 3).unwrap().name, "Souls");
        assert_eq!(custom.profiles.iter().find(|p| p.idx == 3).unwrap().rgb, (0x0D, 0x99, 0xFF));
        assert_eq!(custom.profiles.iter().find(|p| p.idx == 4).unwrap().name, "Extra");
        assert_eq!(custom.profiles.iter().find(|p| p.idx == 4).unwrap().rgb, (0x00, 0xFF, 0x88));
    }
}
