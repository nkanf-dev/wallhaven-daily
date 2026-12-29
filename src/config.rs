use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HotkeyConfig {
    pub modifiers: u32, // MOD_* flags
    pub vk: u32,        // virtual key code
}

impl Default for HotkeyConfig {
    fn default() -> Self {
        // MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, VK_W
        Self { modifiers: 0x0002 | 0x0001 | 0x4000, vk: 0x57 }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Config {
    pub data_dir: PathBuf,
    pub hotkey: HotkeyConfig,
    pub daily_time: String,          // "HH:MM"
    pub auto_start: bool,            // launch tray on user logon
    pub pool_target: usize,          // target cached wallpapers per style
    pub seed: u32,                   // reserved
}

impl Default for Config {
    fn default() -> Self {
        let data_dir = std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Users\Public"))
            .join("Pictures")
            .join("Wallhaven-Daily");
        Self {
            data_dir,
            hotkey: HotkeyConfig::default(),
            daily_time: "00:05".to_string(),
            auto_start: true,
            pool_target: 20,
            seed: 0,
        }
    }
}

pub fn config_dir() -> PathBuf {
    if let Ok(appdata) = std::env::var("APPDATA") {
        PathBuf::from(appdata).join("wallhaven-daily")
    } else {
        Config::default().data_dir
    }
}

pub fn config_path() -> PathBuf {
    config_dir().join("config.json")
}

pub fn load() -> Config {
    let p = config_path();
    if let Ok(raw) = std::fs::read_to_string(&p) {
        if let Ok(cfg) = serde_json::from_str::<Config>(&raw) {
            return cfg;
        }
    }
    Config::default()
}

pub fn save(cfg: &Config) -> Result<()> {
    let dir = config_dir();
    std::fs::create_dir_all(&dir).context("create config dir")?;
    let p = config_path();
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(cfg)?)?;
    std::fs::rename(&tmp, &p)?;
    Ok(())
}
