pub mod security;

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeMode {
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AccentPreset {
    MegaBasterd,
    Coral,
    Cobalt,
    Teal,
    Amber,
    Plum,
    Custom,
}

impl AccentPreset {
    pub fn label(self) -> &'static str {
        match self {
            Self::MegaBasterd => "MegaBasterd",
            Self::Coral => "Coral",
            Self::Cobalt => "Cobalt",
            Self::Teal => "Teal",
            Self::Amber => "Amber",
            Self::Plum => "Plum",
            Self::Custom => "Custom",
        }
    }

    pub const PRESETS: [AccentPreset; 6] = [
        AccentPreset::MegaBasterd,
        AccentPreset::Coral,
        AccentPreset::Cobalt,
        AccentPreset::Teal,
        AccentPreset::Amber,
        AccentPreset::Plum,
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DensityMode {
    Compact,
    Standard,
    Comfortable,
}

impl DensityMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Compact => "Compact",
            Self::Standard => "Standard",
            Self::Comfortable => "Comfortable",
        }
    }

    pub fn row_padding(self) -> f32 {
        match self {
            Self::Compact => 8.0,
            Self::Standard => 12.0,
            Self::Comfortable => 16.0,
        }
    }

    pub fn item_spacing(self) -> f32 {
        match self {
            Self::Compact => 6.0,
            Self::Standard => 10.0,
            Self::Comfortable => 14.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CornerStyle {
    Sharp,
    Standard,
    Soft,
}

impl CornerStyle {
    pub fn label(self) -> &'static str {
        match self {
            Self::Sharp => "Sharp",
            Self::Standard => "Standard",
            Self::Soft => "Soft",
        }
    }

    pub fn card_radius(self) -> f32 {
        match self {
            Self::Sharp => 6.0,
            Self::Standard => 14.0,
            Self::Soft => 20.0,
        }
    }

    pub fn control_radius(self) -> f32 {
        match self {
            Self::Sharp => 4.0,
            Self::Standard => 10.0,
            Self::Soft => 16.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiCustomization {
    pub theme_mode: ThemeMode,
    pub accent_preset: AccentPreset,
    pub custom_accent_rgb: [u8; 3],
    pub density: DensityMode,
    pub corner_style: CornerStyle,
    pub show_speed_graph: bool,
    pub font_scale: f32,
}

impl Default for UiCustomization {
    fn default() -> Self {
        Self {
            theme_mode: ThemeMode::Dark,
            accent_preset: AccentPreset::MegaBasterd,
            custom_accent_rgb: [190, 49, 39],
            density: DensityMode::Standard,
            corner_style: CornerStyle::Standard,
            show_speed_graph: true,
            font_scale: 1.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ProxyProtocolHint {
    #[default]
    Auto,
    Http,
    Socks4,
    Socks5,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteProxySource {
    pub url: String,
    #[serde(default)]
    pub protocol: ProxyProtocolHint,
    #[serde(default)]
    pub last_loaded_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SmartProxyConfig {
    pub enabled: bool,
    pub force_smart_proxy: bool,
    pub auto_rotate_on_509: bool,
    pub timeout_seconds: u64,
    pub ban_time_seconds: u64,
    pub refresh_interval_minutes: u64,
    pub remote_list_url: String,
    pub remote_sources: Vec<RemoteProxySource>,
    pub manual_proxies: Vec<String>,
}

impl Default for SmartProxyConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            force_smart_proxy: false,
            auto_rotate_on_509: true,
            timeout_seconds: 5,
            ban_time_seconds: 300,
            refresh_interval_minutes: 0,
            remote_list_url: String::new(),
            remote_sources: Vec::new(),
            manual_proxies: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomProxyConfig {
    pub enabled: bool,
    pub proxy_url: String,
}

impl Default for CustomProxyConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            proxy_url: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MegaAccountConfig {
    pub email: String,
    pub session_id: Option<String>,
    pub master_key_b64: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub download_dir: PathBuf,
    pub max_concurrent_downloads: usize,
    pub slots_per_download: usize,
    pub max_concurrent_uploads: usize,
    pub download_speed_limit_kbps: u64,
    pub upload_speed_limit_kbps: u64,
    pub stream_port: u16,
    pub verify_file_mac: bool,
    pub clipboard_monitor: bool,
    pub auto_start_clipboard_links: bool,
    pub persist_queue: bool,
    pub enable_log_file: bool,
    pub master_password_hash: Option<String>,
    pub ui: UiCustomization,
    pub smart_proxy: SmartProxyConfig,
    pub custom_proxy: CustomProxyConfig,
    pub accounts: Vec<MegaAccountConfig>,
}

impl Default for AppConfig {
    fn default() -> Self {
        let download_dir = directories::UserDirs::new()
            .and_then(|u| u.download_dir().map(|p| p.to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("."));

        Self {
            download_dir,
            max_concurrent_downloads: 3,
            slots_per_download: 6,
            max_concurrent_uploads: 2,
            download_speed_limit_kbps: 0,
            upload_speed_limit_kbps: 0,
            stream_port: 13370,
            verify_file_mac: true,
            clipboard_monitor: false,
            auto_start_clipboard_links: false,
            persist_queue: true,
            enable_log_file: false,
            master_password_hash: None,
            ui: UiCustomization::default(),
            smart_proxy: SmartProxyConfig::default(),
            custom_proxy: CustomProxyConfig::default(),
            accounts: Vec::new(),
        }
    }
}

impl AppConfig {
    pub fn data_dir() -> PathBuf {
        if let Some(proj) = directories::ProjectDirs::from("io", "megariver", "MegaRiver") {
            proj.config_dir().to_path_buf()
        } else {
            PathBuf::from(".")
        }
    }

    pub fn config_path() -> PathBuf {
        Self::data_dir().join("config.json")
    }

    pub fn queue_path() -> PathBuf {
        Self::data_dir().join("queue.json")
    }

    pub fn log_path() -> PathBuf {
        Self::data_dir().join("megariver.log")
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        if let Ok(raw) = std::fs::read_to_string(&path) {
            if let Ok(parsed) = serde_json::from_str::<Self>(&raw) {
                return parsed;
            }
        }
        Self::default()
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let body = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(&path, body).map_err(|e| e.to_string())
    }
}
