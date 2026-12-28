use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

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
#[serde(default)]
pub struct UiCustomization {
    pub theme_mode: ThemeMode,
    pub accent_preset: AccentPreset,
    pub custom_accent_rgb: [u8; 3],
    pub density: DensityMode,
    pub corner_style: CornerStyle,
    pub show_speed_graph: bool,
    /// Size of all text, 1.0 being the normal size.
    pub text_scale: f32,
    /// Text scale up to 0.3.0, which left most labels as they were. See `migrate`.
    #[serde(skip_serializing)]
    pub font_scale: Option<f32>,
    pub zoom: f32,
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
            text_scale: 1.0,
            font_scale: None,
            zoom: 1.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ProxyProtocolHint {
    #[default]
    Auto,
    Http,
    Https,
    Socks4,
    Socks4a,
    Socks5,
}

impl ProxyProtocolHint {
    pub const ALL: [Self; 6] = [
        Self::Auto,
        Self::Http,
        Self::Https,
        Self::Socks5,
        Self::Socks4,
        Self::Socks4a,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Http => "HTTP",
            Self::Https => "HTTPS",
            Self::Socks5 => "SOCKS5",
            Self::Socks4 => "SOCKS4",
            Self::Socks4a => "SOCKS4a",
        }
    }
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
    /// Reload the saved lists when MegaRiver starts.
    pub refresh_on_start: bool,
    /// Pick at random among equally ranked proxies instead of in list order.
    pub random_order: bool,
    /// Prefer a different proxy after every finished block.
    pub rotate_after_success: bool,
    pub parallel_tests: usize,
    pub test_blocked: bool,
    pub block_failed_tests: bool,
    /// How long a job stays off the direct connection after its quota ran out.
    pub direct_hold_minutes: u64,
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
            timeout_seconds: 15,
            ban_time_seconds: 300,
            refresh_interval_minutes: 60,
            refresh_on_start: true,
            random_order: false,
            rotate_after_success: false,
            parallel_tests: 20,
            test_blocked: false,
            block_failed_tests: true,
            direct_hold_minutes: 60,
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

/// An account entry from MegaRiver 0.2, read once to carry its address over to the vault.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MegaAccountConfig {
    pub email: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProxyProfile {
    pub name: String,
    pub url: String,
}

/// Parts of the app that can use the general proxy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyScope {
    Downloads,
    Uploads,
    Accounts,
    Streaming,
    /// Update checks, Mail.tm, webhooks, DLC keys and proxy lists.
    Misc,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GeneralProxy {
    pub profiles: Vec<ProxyProfile>,
    /// Name of the profile in use. Empty means a direct connection.
    pub selected: String,
    pub all: bool,
    pub downloads: bool,
    pub uploads: bool,
    pub accounts: bool,
    pub streaming: bool,
    pub misc: bool,
}

impl GeneralProxy {
    pub fn url_for(&self, scope: ProxyScope) -> Option<String> {
        let on = self.all
            || match scope {
                ProxyScope::Downloads => self.downloads,
                ProxyScope::Uploads => self.uploads,
                ProxyScope::Accounts => self.accounts,
                ProxyScope::Streaming => self.streaming,
                ProxyScope::Misc => self.misc,
            };
        let profile = self.profiles.iter().find(|p| p.name == self.selected)?;
        on.then(|| crate::proxy::normalize_proxy_url_with_scheme(&profile.url, "http"))
            .flatten()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DownloadConfig {
    /// Folder for unfinished downloads. `None` keeps them next to the destination.
    pub temp_dir: Option<PathBuf>,
    pub freeze: bool,
    pub reconnect_stalled: bool,
    pub stall_minutes: u64,
    pub keep_blocks_on_cancel: bool,
    pub keep_finished: bool,
    pub auto_join: bool,
    pub auto_join_delete: bool,
    /// Queue whole folders without opening the picker.
    pub add_folders_directly: bool,
    pub always_reload_folders: bool,
    pub allow_group_access: bool,
    /// Email of the account used for public links. `None` downloads anonymously.
    pub account: Option<String>,
    /// MegaCrypter hosts that may receive the account's session id.
    pub megacrypter_hosts: Vec<String>,
    pub watch_folder: Option<PathBuf>,
    pub watch_enabled: bool,
    pub watch_seconds: u64,
}

impl Default for DownloadConfig {
    fn default() -> Self {
        Self {
            temp_dir: None,
            freeze: false,
            reconnect_stalled: true,
            stall_minutes: 10,
            keep_blocks_on_cancel: true,
            keep_finished: true,
            auto_join: true,
            auto_join_delete: true,
            add_folders_directly: false,
            always_reload_folders: false,
            allow_group_access: false,
            account: None,
            megacrypter_hosts: Vec::new(),
            watch_folder: None,
            watch_enabled: false,
            watch_seconds: 30,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UploadConfig {
    pub freeze: bool,
    pub keep_finished: bool,
    pub slots: usize,
    pub public_links: bool,
    pub previews: bool,
    pub metadata_txt: bool,
    pub split_size_mb: u64,
    pub sha1_with_first_part: bool,
    pub reconnect_slow: bool,
    pub slow_kbps: u64,
    /// Accounts automatic allocation never picks.
    pub excluded_accounts: Vec<String>,
}

impl Default for UploadConfig {
    fn default() -> Self {
        Self {
            freeze: false,
            keep_finished: true,
            slots: 4,
            public_links: false,
            previews: true,
            metadata_txt: false,
            split_size_mb: 20_450,
            sha1_with_first_part: false,
            reconnect_slow: false,
            slow_kbps: 64,
            excluded_accounts: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DesktopConfig {
    pub tray_icon: bool,
    pub minimize_to_tray: bool,
    pub close_to_tray: bool,
    pub notifications: bool,
    pub copy_feedback: bool,
    pub check_updates: bool,
    pub exit_when_done: bool,
}

impl Default for DesktopConfig {
    fn default() -> Self {
        Self {
            tray_icon: true,
            minimize_to_tray: false,
            close_to_tray: false,
            notifications: true,
            copy_feedback: true,
            check_updates: false,
            exit_when_done: false,
        }
    }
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
    pub stream_buffer_mb: u64,
    pub stream_smart_proxy: bool,
    pub verify_file_mac: bool,
    pub clipboard_monitor: bool,
    pub auto_start_clipboard_links: bool,
    pub persist_queue: bool,
    pub record_debug_log: bool,
    pub enable_log_file: bool,
    pub ui: UiCustomization,
    pub smart_proxy: SmartProxyConfig,
    pub general_proxy: GeneralProxy,
    pub downloads: DownloadConfig,
    pub uploads: UploadConfig,
    pub desktop: DesktopConfig,
    /// Replaced by `general_proxy`; read once so 0.2 settings carry over.
    #[serde(skip_serializing)]
    pub custom_proxy: CustomProxyConfig,
    #[serde(skip_serializing)]
    pub accounts: Vec<MegaAccountConfig>,
}

impl Default for AppConfig {
    fn default() -> Self {
        let download_dir = directories::UserDirs::new()
            .map(|u| {
                u.download_dir()
                    .map_or_else(|| u.home_dir().join("Downloads"), |p| p.to_path_buf())
            })
            .unwrap_or_else(|| PathBuf::from("."));

        Self {
            download_dir,
            max_concurrent_downloads: 3,
            slots_per_download: 6,
            max_concurrent_uploads: 3,
            download_speed_limit_kbps: 0,
            upload_speed_limit_kbps: 0,
            stream_port: 8181,
            stream_buffer_mb: 64,
            stream_smart_proxy: false,
            verify_file_mac: true,
            clipboard_monitor: false,
            auto_start_clipboard_links: false,
            persist_queue: true,
            record_debug_log: false,
            enable_log_file: false,
            ui: UiCustomization::default(),
            smart_proxy: SmartProxyConfig::default(),
            general_proxy: GeneralProxy::default(),
            downloads: DownloadConfig::default(),
            uploads: UploadConfig::default(),
            desktop: DesktopConfig::default(),
            custom_proxy: CustomProxyConfig::default(),
            accounts: Vec::new(),
        }
    }
}

/// Writes a file only this user can read, replacing the old one in a single step.
pub fn write_private(path: &Path, data: &[u8]) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let dir = path.parent().ok_or("Invalid path")?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".{}.tmp", std::process::id()));
    let write = || -> std::io::Result<()> {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    };
    write().map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("Could not save {}: {e}", path.display())
    })
}

impl AppConfig {
    /// `$MEGARIVER_HOME` overrides the profile folder, for a second profile or for tests.
    pub fn data_dir() -> PathBuf {
        #[cfg(test)]
        {
            static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
            DIR.get_or_init(|| {
                std::env::temp_dir().join(format!("megariver-test-{}", std::process::id()))
            })
            .clone()
        }
        #[cfg(not(test))]
        {
            if let Some(dir) = std::env::var_os("MEGARIVER_HOME").filter(|d| !d.is_empty()) {
                return PathBuf::from(dir);
            }
            directories::ProjectDirs::from("io", "megariver", "MegaRiver")
                .map(|p| p.config_dir().to_path_buf())
                .unwrap_or_else(|| PathBuf::from("."))
        }
    }

    pub fn config_path() -> PathBuf {
        Self::data_dir().join("config.json")
    }

    pub fn log_path() -> PathBuf {
        Self::data_dir().join("megariver.log")
    }

    /// Loads the settings. A damaged file is set aside so it is never overwritten.
    pub fn load() -> Self {
        let path = Self::config_path();
        let Ok(raw) = std::fs::read_to_string(&path) else {
            return Self::default();
        };
        match serde_json::from_str::<Self>(&raw) {
            Ok(mut cfg) => {
                cfg.migrate();
                cfg
            }
            Err(e) => {
                tracing::warn!("Settings could not be read ({e}); starting with defaults");
                let _ = std::fs::rename(&path, path.with_extension("json.damaged"));
                Self::default()
            }
        }
    }

    fn migrate(&mut self) {
        let old = std::mem::take(&mut self.custom_proxy);
        let url = old.proxy_url.trim();
        if !url.is_empty() && self.general_proxy.profiles.is_empty() {
            let name = "Custom proxy".to_string();
            self.general_proxy = GeneralProxy {
                profiles: vec![ProxyProfile {
                    name: name.clone(),
                    url: url.to_string(),
                }],
                selected: if old.enabled { name } else { String::new() },
                all: true,
                ..Default::default()
            };
        }
        // The old scale only reached some of the text, so a smaller value would now shrink
        // labels it never touched. Larger ones are kept.
        if let Some(old) = self.ui.font_scale.take() {
            self.ui.text_scale = old.max(1.0);
        }
        let legacy = std::mem::take(&mut self.smart_proxy.remote_list_url);
        let legacy = legacy.trim();
        let sources = &mut self.smart_proxy.remote_sources;
        if !legacy.is_empty() && sources.iter().all(|s| s.url != legacy) {
            sources.push(RemoteProxySource {
                url: legacy.to_string(),
                protocol: ProxyProtocolHint::Auto,
                last_loaded_count: 0,
            });
        }
    }

    pub fn save(&self) -> Result<(), String> {
        let body = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        write_private(&Self::config_path(), body.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_from_0_2_carry_over() {
        let raw = r#"{
            "download_dir": "/tmp/x", "stream_port": 13370,
            "smart_proxy": { "enabled": true, "timeout_seconds": 5, "remote_list_url": "https://a.example/l.txt" },
            "custom_proxy": { "enabled": true, "proxy_url": "socks5://127.0.0.1:9050" },
            "accounts": [{ "email": "me@example.com", "session_id": "x", "master_key_b64": null }]
        }"#;
        let mut cfg: AppConfig = serde_json::from_str(raw).unwrap();
        cfg.migrate();
        assert_eq!(cfg.stream_port, 13370);
        assert_eq!(cfg.smart_proxy.timeout_seconds, 5);
        assert_eq!(cfg.smart_proxy.remote_sources.len(), 1);
        assert_eq!(
            cfg.general_proxy.url_for(ProxyScope::Misc).as_deref(),
            Some("socks5h://127.0.0.1:9050")
        );
        assert_eq!(cfg.accounts[0].email, "me@example.com");
        let saved = serde_json::to_string(&cfg).unwrap();
        assert!(!saved.contains("custom_proxy") && !saved.contains("me@example.com"));
    }

    #[test]
    fn only_an_enlarged_text_scale_carries_over() {
        for (old, new) in [(0.85, 1.0), (1.2, 1.2)] {
            let raw = format!(r#"{{ "ui": {{ "font_scale": {old} }} }}"#);
            let mut cfg: AppConfig = serde_json::from_str(&raw).unwrap();
            cfg.migrate();
            assert_eq!(cfg.ui.text_scale, new);
            // The next start must not touch a smaller scale chosen since.
            cfg.ui.text_scale = 0.9;
            let saved = serde_json::to_string(&cfg).unwrap();
            let mut cfg: AppConfig = serde_json::from_str(&saved).unwrap();
            cfg.migrate();
            assert_eq!(cfg.ui.text_scale, 0.9);
        }
    }

    #[test]
    fn proxy_scopes_apply_separately() {
        let mut p = GeneralProxy {
            profiles: vec![ProxyProfile {
                name: "home".into(),
                url: "10.0.0.1:3128".into(),
            }],
            selected: "home".into(),
            uploads: true,
            ..Default::default()
        };
        assert!(p.url_for(ProxyScope::Uploads).is_some());
        assert!(p.url_for(ProxyScope::Downloads).is_none());
        p.all = true;
        assert!(p.url_for(ProxyScope::Downloads).is_some());
        p.selected.clear();
        assert!(p.url_for(ProxyScope::Uploads).is_none());
    }
}
