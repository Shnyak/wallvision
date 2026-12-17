// This file contains modifications generated with assistance from Qwen AI
// SPDX-License-Identifier: GPL-3.0-or-later

//! YAML configuration for WallVision camera panels and display settings.
//!
//! The configuration format defines WallVision feeds, panels and display settings:
//!
//! ```yaml
//! display:
//!   spacing: 1
//!   background: "#000000"
//!   pause_off_screen: true
//!   fullscreen_timeout: 600
//!   hardware_decoder_limit: 16
//!
//! feeds:
//!   corridor:
//!     url: rtsp://10.0.0.5/corridor_sub
//!     fullscreen_url: rtsp://10.0.0.5/corridor_main
//!
//! panels:
//!   outside:
//!     name: "Улица"
//!     spacing: 2
//!     layout: |
//!       yard yard gate pool
//!       yard yard street .
//!     viewports:
//!       - slot: yard
//!         feeds: [yard]
//!
//! defaults:
//!   panel: outside
//!   rotation_interval: 20
//! ```

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::secret_store;

/// Errors produced while loading or validating configuration.
#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("failed to read config file {path}: {source}")]
    Io {
        path: String,
        source: std::io::Error,
    },
    #[error("failed to parse YAML config: {0}")]
    Yaml(#[from] serde_yaml::Error),
    #[error("validation failed: {0}")]
    Validation(String),
}

/// Requested decoder policy for one camera.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DecoderPreference {
    Hardware,
    Software,
    #[default]
    Auto,
}

/// A single RTSP feed (camera) definition.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedConfig {
    /// Whether this camera is enabled. Missing in legacy configs means enabled.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// User-facing camera name. The YAML map key remains the immutable camera ID.
    #[serde(default)]
    pub name: String,
    /// Sub-stream URL used in grid view (low resolution).
    pub url: String,
    /// Main-stream URL used in fullscreen view (high resolution).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fullscreen_url: Option<String>,
    /// Preferred decode path. Auto fills unused hardware slots after explicit preferences.
    #[serde(default)]
    pub decoder: DecoderPreference,
}

fn default_true() -> bool {
    true
}

impl std::fmt::Debug for FeedConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let fullscreen_url = self.fullscreen_url.as_ref().map(|_| "[REDACTED]");
        formatter
            .debug_struct("FeedConfig")
            .field("url", &"[REDACTED]")
            .field("fullscreen_url", &fullscreen_url)
            .field("decoder", &self.decoder)
            .finish()
    }
}

/// Screen state policy applied after WallVision startup and physical display reconnect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ScreenBootMode {
    AlwaysOn,
    AlwaysOff,
    #[default]
    Restore,
}

impl ScreenBootMode {
    /// Resolve the requested display state using the last manually selected state.
    pub fn resolve(self, last_screen_on: bool) -> bool {
        match self {
            Self::AlwaysOn => true,
            Self::AlwaysOff => false,
            Self::Restore => last_screen_on,
        }
    }
}

/// Display-wide settings that can be changed at runtime via the HTTP API.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DisplaySettings {
    /// HDMI output brightness applied through the KMS CRTC gamma ramp (0-100%).
    pub hdmi_brightness_percent: u8,
    /// Grid separator thickness in pixels (0-20).
    pub spacing: u32,
    /// Maximum simultaneous hardware-decoded grid streams (0-16).
    pub hardware_decoder_limit: u32,
    /// Automatically pause decoding when the screen is switched off (CEC/KMS).
    pub pause_off_screen: bool,
    /// Render readable per-stream diagnostics over the camera wall.
    pub debug_overlay: bool,
    /// Panel to activate on startup; None keeps the legacy defaults.panel behavior.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub startup_panel: Option<String>,
    /// Screen state to apply after startup and physical display reconnect.
    pub screen_boot_mode: ScreenBootMode,
    /// Last manually selected screen state; persisted on every pause/resume.
    pub last_screen_on: bool,
    /// Background color, `#RRGGBB`.
    pub background: String,
    /// Seconds between fullscreen rotations inside a viewport.
    pub rotation_interval: u64,
    /// Seconds after which fullscreen automatically returns to grid.
    pub fullscreen_timeout: u64,
    /// Seconds of touchscreen inactivity before blanking the optional SPI display; 0 disables it.
    pub monitor_idle_timeout_seconds: u64,
}

impl Default for DisplaySettings {
    fn default() -> Self {
        Self {
            hdmi_brightness_percent: 100,
            spacing: 1,
            hardware_decoder_limit: 16,
            pause_off_screen: true,
            debug_overlay: false,
            startup_panel: None,
            screen_boot_mode: ScreenBootMode::Restore,
            last_screen_on: true,
            background: "#000000".to_string(),
            rotation_interval: 20,
            fullscreen_timeout: 600,
            monitor_idle_timeout_seconds: 300,
        }
    }
}

impl DisplaySettings {
    /// Validate value ranges; returns the first error found.
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.hdmi_brightness_percent > 100 {
            return Err(ConfigError::Validation(
                "hdmi_brightness_percent must be between 0 and 100".into(),
            ));
        }
        if self.hardware_decoder_limit > 16 {
            return Err(ConfigError::Validation(
                "hardware_decoder_limit must be between 0 and 16".into(),
            ));
        }
        if self.spacing > 20 {
            return Err(ConfigError::Validation(
                "spacing must be between 0 and 20".into(),
            ));
        }
        if self.rotation_interval < 5 || self.rotation_interval > 3600 {
            return Err(ConfigError::Validation(
                "rotation_interval must be between 5 and 3600 seconds".into(),
            ));
        }
        if self.fullscreen_timeout < 10 || self.fullscreen_timeout > 3600 {
            return Err(ConfigError::Validation(
                "fullscreen_timeout must be between 10 and 3600 seconds".into(),
            ));
        }
        if self.monitor_idle_timeout_seconds > 86400 {
            return Err(ConfigError::Validation(
                "monitor_idle_timeout_seconds must be between 0 and 86400 seconds".into(),
            ));
        }
        check_hex_color(&self.background)?;
        Ok(())
    }
}

fn check_hex_color(c: &str) -> Result<(), ConfigError> {
    let ok = c.len() == 7 && c.starts_with('#') && c[1..].chars().all(|ch| ch.is_ascii_hexdigit());
    if ok {
        Ok(())
    } else {
        Err(ConfigError::Validation(format!(
            "background must be a #RRGGBB hex color, got {c:?}"
        )))
    }
}

/// One viewport (cell region) of a panel, bound to one or more feeds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewportConfig {
    /// Layout slot identifier (a token appearing in `layout`).
    pub slot: String,
    /// Feeds shown in this viewport (rotated by `rotation_interval`).
    pub feeds: Vec<String>,
}

/// A panel (scene): a named camera wall layout.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelConfig {
    /// Human readable name.
    #[serde(default)]
    pub name: String,
    /// Optional per-panel spacing override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spacing: Option<u32>,
    /// Text grid: whitespace-separated slot tokens, `.` marks empty cells.
    #[serde(default)]
    pub layout: String,
    /// Viewports referenced by the layout.
    #[serde(default)]
    pub viewports: Vec<ViewportConfig>,
}

impl PanelConfig {
    /// Parse `layout` into rows of tokens.
    pub fn grid(&self) -> Vec<Vec<String>> {
        self.layout
            .lines()
            .map(|line| line.split_whitespace().map(|s| s.to_string()).collect())
            .filter(|row: &Vec<String>| !row.is_empty())
            .collect()
    }

    /// All distinct feed names used by this panel.
    pub fn feed_names(&self) -> Vec<String> {
        let mut seen: Vec<String> = Vec::new();
        for vp in &self.viewports {
            for f in &vp.feeds {
                if !seen.contains(f) {
                    seen.push(f.clone());
                }
            }
        }
        seen.sort();
        seen
    }

    /// Number of cameras (feeds) in the panel.
    pub fn camera_count(&self) -> usize {
        self.feed_names().len()
    }

    /// Returns true if the given camera is used by this panel.
    pub fn has_camera(&self, camera: &str) -> bool {
        self.feed_names().iter().any(|f| f == camera)
    }

    /// Validate the panel: grid 1x1..16x16, all slots defined,
    /// every viewport slot referenced in the layout.
    /// Unique panel id when embedded in a JSON request body (YAML uses the map key).
    pub fn id_hint(&self) -> Option<&str> {
        None
    }

    pub fn validate(&self, known_feeds: &[String]) -> Result<(), ConfigError> {
        let grid = self.grid();
        let rows = grid.len();
        if !(1..=16).contains(&rows) {
            return Err(ConfigError::Validation(format!(
                "panel layout must have 1-16 rows, got {rows}"
            )));
        }
        let cols = grid[0].len();
        for row in &grid {
            if row.len() != cols {
                return Err(ConfigError::Validation(
                    "panel layout rows must all have the same width".into(),
                ));
            }
        }
        if !(1..=16).contains(&cols) {
            return Err(ConfigError::Validation(format!(
                "panel layout must have 1-16 columns, got {cols}"
            )));
        }
        let mut slots: HashMap<&str, &ViewportConfig> = HashMap::new();
        for vp in &self.viewports {
            if slots.insert(vp.slot.as_str(), vp).is_some() {
                return Err(ConfigError::Validation(format!(
                    "duplicate viewport slot {:?}",
                    vp.slot
                )));
            }
        }
        // Every non-empty token in the layout must reference a defined slot.
        for row in &grid {
            for tok in row {
                if tok == "." {
                    continue;
                }
                if !slots.contains_key(tok.as_str()) {
                    return Err(ConfigError::Validation(format!(
                        "layout slot {tok:?} has no viewport definition"
                    )));
                }
            }
        }
        // Every defined slot should appear in the layout.
        for vp in &self.viewports {
            let present = grid.iter().flatten().any(|t| *t == vp.slot);
            if !present {
                return Err(ConfigError::Validation(format!(
                    "viewport slot {:?} does not appear in layout",
                    vp.slot
                )));
            }
        }
        // All feeds must exist.
        for vp in &self.viewports {
            if vp.feeds.is_empty() {
                return Err(ConfigError::Validation(format!(
                    "viewport {:?} has no feeds",
                    vp.slot
                )));
            }
            for f in &vp.feeds {
                if !known_feeds.contains(f) {
                    return Err(ConfigError::Validation(format!(
                        "viewport {:?} references unknown feed {f:?}",
                        vp.slot
                    )));
                }
            }
        }
        Ok(())
    }
}

/// Defaults section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct DefaultsConfig {
    /// Panel activated on startup / resume (legacy YAML setting).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panel: Option<String>,
    /// User-defined panel order, from first to last.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub panel_order: Vec<String>,
    /// Override for display.rotation_interval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotation_interval: Option<u64>,
}

/// Matter Bridge settings. The development credential option is for test
/// commissioners only; production attestation is not yet configured.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MatterSettings {
    /// Start the Matter Bridge when WallVision starts.
    pub enabled: bool,
    /// Explicitly allow the built-in rs-matter test DAC/commissioning credentials.
    pub development_credentials: bool,
    /// Interface used for Matter transport and mDNS; None follows the default route.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_interface: Option<String>,
}

impl Default for MatterSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            development_credentials: false,
            network_interface: None,
        }
    }
}

impl MatterSettings {
    pub fn validate(&self) -> Result<(), ConfigError> {
        if let Some(interface) = self.network_interface.as_deref() {
            if interface.is_empty()
                || interface.len() > 15
                || !interface
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.'))
            {
                return Err(ConfigError::Validation(
                    "matter.network_interface must be a Linux interface name (1-15 ASCII letters, digits, _, - or .)".into(),
                ));
            }
        }
        Ok(())
    }
}

/// A reusable set of camera/NVR credentials. Passwords are encrypted at rest.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CameraCredentialProfile {
    pub name: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
}

impl std::fmt::Debug for CameraCredentialProfile {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CameraCredentialProfile")
            .field("name", &self.name)
            .field("username", &self.username)
            .field("password", &"[REDACTED]")
            .finish()
    }
}

/// Top-level configuration document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Config {
    #[serde(default)]
    pub display: DisplaySettings,
    #[serde(default)]
    pub feeds: HashMap<String, FeedConfig>,
    #[serde(default)]
    pub panels: HashMap<String, PanelConfig>,
    #[serde(default)]
    pub defaults: DefaultsConfig,
    #[serde(default)]
    pub matter: MatterSettings,
    /// Named reusable camera/NVR credentials, encrypted in the persisted YAML.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub credential_profiles: HashMap<String, CameraCredentialProfile>,
}

impl Config {
    /// Load and validate configuration from a YAML string.
    pub fn from_yaml(src: &str) -> Result<Self, ConfigError> {
        let mut cfg: Config = serde_yaml::from_str(src)?;
        // Older configurations used the feed map key as the visible camera name.
        for (id, feed) in &mut cfg.feeds {
            if feed.name.trim().is_empty() {
                feed.name = id.clone();
            }
        }
        // defaults.rotation_interval overrides display.rotation_interval.
        if let Some(ri) = cfg.defaults.rotation_interval {
            cfg.display.rotation_interval = ri;
        }
        if cfg.display.startup_panel.is_none() {
            cfg.display.startup_panel = cfg.defaults.panel.clone();
        }
        cfg.validate()?;
        if cfg.display.startup_panel.is_none() && !cfg.panels.is_empty() {
            cfg.display.startup_panel = Some(cfg.initial_panel());
        }
        Ok(cfg)
    }

    /// Load configuration from a file path, decrypting the device-bound credential vault.
    /// Legacy plaintext URLs are migrated atomically on the first successful load.
    pub fn load(path: &str) -> Result<Self, ConfigError> {
        let src = std::fs::read_to_string(path).map_err(|e| ConfigError::Io {
            path: path.to_string(),
            source: e,
        })?;
        let mut raw: Config = serde_yaml::from_str(&src)?;
        let mut migrated = false;
        if !raw.feeds.is_empty() || !raw.credential_profiles.is_empty() {
            let key = secret_store::load_or_create_key(path).map_err(|error| {
                ConfigError::Validation(format!("credential vault is unavailable: {error}"))
            })?;
            for feed in raw.feeds.values_mut() {
                let (url, was_plaintext) =
                    secret_store::decrypt_url(&feed.url, &key).map_err(|_| {
                        ConfigError::Validation("credential vault authentication failed".into())
                    })?;
                feed.url = url;
                migrated |= was_plaintext;
                if let Some(fullscreen) = feed.fullscreen_url.as_mut() {
                    let (url, was_plaintext) = secret_store::decrypt_url(fullscreen, &key)
                        .map_err(|_| {
                            ConfigError::Validation("credential vault authentication failed".into())
                        })?;
                    *fullscreen = url;
                    migrated |= was_plaintext;
                }
            }
            for profile in raw.credential_profiles.values_mut() {
                if profile.password.starts_with("wv1:") {
                    let (secret, _) =
                        secret_store::decrypt_url(&profile.password, &key).map_err(|_| {
                            ConfigError::Validation("credential vault authentication failed".into())
                        })?;
                    let (username, password): (String, String) = serde_json::from_str(&secret)
                        .map_err(|_| {
                            ConfigError::Validation("camera credential profile is invalid".into())
                        })?;
                    profile.username = username;
                    profile.password = password;
                } else {
                    // Migrate any early/plaintext profile representation to encrypted storage.
                    migrated = true;
                }
            }
        }
        let normalized = Self::from_yaml(&serde_yaml::to_string(&raw)?)?;
        if migrated {
            normalized.save_atomic(path)?;
        }
        Ok(normalized)
    }

    /// Create a portable backup. Camera URLs are decrypted only in memory and
    /// the complete YAML payload is protected by a separate backup passphrase.
    pub(crate) fn create_encrypted_backup(
        path: &str,
        passphrase: &str,
    ) -> Result<Vec<u8>, ConfigError> {
        let config = Self::load(path)?;
        let yaml = serde_yaml::to_string(&config)?;
        secret_store::encrypt_backup(yaml.as_bytes(), passphrase)
            .map_err(|_| ConfigError::Validation("backup encryption failed".into()))
    }

    /// Restore a portable backup. Authentication and full config validation happen
    /// before the destination is touched; save_atomic then re-encrypts camera URLs
    /// using the destination device's own vault key.
    pub(crate) fn restore_encrypted_backup(
        path: &str,
        backup: &[u8],
        passphrase: &str,
    ) -> Result<(), ConfigError> {
        let plaintext = secret_store::decrypt_backup(backup, passphrase)
            .map_err(|_| ConfigError::Validation("backup authentication failed".into()))?;
        let yaml = String::from_utf8(plaintext)
            .map_err(|_| ConfigError::Validation("backup payload is invalid".into()))?;
        let config = Self::from_yaml(&yaml)?;
        config.save_atomic(path)
    }

    /// Persist this validated configuration without exposing a partially written YAML file.
    ///
    /// The temporary file is created beside the destination so rename is atomic
    /// on the same filesystem. It is private because feed URLs may contain credentials.
    pub fn save_atomic(&self, path: &str) -> Result<(), ConfigError> {
        self.validate()?;
        let mut persisted = self.clone();
        if !persisted.feeds.is_empty() || !persisted.credential_profiles.is_empty() {
            let key = secret_store::load_or_create_key(path).map_err(|error| {
                ConfigError::Validation(format!("credential vault is unavailable: {error}"))
            })?;
            for feed in persisted.feeds.values_mut() {
                feed.url = secret_store::encrypt_url(&feed.url, &key).map_err(|_| {
                    ConfigError::Validation("credential vault encryption failed".into())
                })?;
                if let Some(fullscreen) = feed.fullscreen_url.as_mut() {
                    *fullscreen = secret_store::encrypt_url(fullscreen, &key).map_err(|_| {
                        ConfigError::Validation("credential vault encryption failed".into())
                    })?;
                }
            }
            for profile in persisted.credential_profiles.values_mut() {
                let secret =
                    serde_json::to_string(&(profile.username.clone(), profile.password.clone()))
                        .map_err(|error| {
                            ConfigError::Validation(format!(
                                "camera credential serialization failed: {error}"
                            ))
                        })?;
                profile.username.clear();
                profile.password = secret_store::encrypt_url(&secret, &key).map_err(|_| {
                    ConfigError::Validation("credential vault encryption failed".into())
                })?;
            }
        }
        let yaml = serde_yaml::to_string(&persisted)?;
        let destination = Path::new(path);
        let parent = destination
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let file_name = destination
            .file_name()
            .ok_or_else(|| ConfigError::Validation(format!("invalid config path: {path}")))?
            .to_string_lossy();
        static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
        let sequence = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let temporary: PathBuf = parent.join(format!(
            ".{file_name}.{}.{}.tmp",
            std::process::id(),
            sequence
        ));

        let write_result = (|| -> std::io::Result<()> {
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options.open(&temporary)?;
            file.write_all(yaml.as_bytes())?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temporary, destination)?;
            // Persist the directory entry as well as the file contents.
            let dir = fs::File::open(parent)?;
            dir.sync_all()?;
            Ok(())
        })();

        if let Err(source) = write_result {
            let _ = fs::remove_file(&temporary);
            return Err(ConfigError::Io {
                path: path.to_string(),
                source,
            });
        }
        Ok(())
    }

    /// Validate cross-references between panels and feeds.
    pub fn validate(&self) -> Result<(), ConfigError> {
        let explicit_hardware: Vec<&str> = self
            .feeds
            .iter()
            .filter(|(name, feed)| {
                feed.decoder == DecoderPreference::Hardware
                    && self.panels.values().any(|panel| panel.has_camera(name))
            })
            .map(|(name, _)| name.as_str())
            .collect();
        if explicit_hardware.len() > self.display.hardware_decoder_limit as usize {
            return Err(ConfigError::Validation(format!(
                "{} cameras explicitly request hardware decoding ({}), but hardware_decoder_limit is {}; increase the limit or mark some cameras software/auto",
                explicit_hardware.len(),
                explicit_hardware.join(", "),
                self.display.hardware_decoder_limit
            )));
        }
        self.display.validate()?;
        let feed_names: Vec<String> = self.feeds.keys().cloned().collect();
        for p in self.panels.values() {
            p.validate(&feed_names)
                .map_err(|e| ConfigError::Validation(format!("panel: {e}")))?;
        }
        if let Some(def) = &self.display.startup_panel {
            if !self.panels.contains_key(def) {
                return Err(ConfigError::Validation(format!(
                    "display.startup_panel {def:?} does not exist"
                )));
            }
        }
        if let Some(def) = &self.defaults.panel {
            if !self.panels.contains_key(def) {
                return Err(ConfigError::Validation(format!(
                    "defaults.panel {def:?} does not exist"
                )));
            }
        }
        let mut ordered = std::collections::HashSet::new();
        for id in &self.defaults.panel_order {
            if !self.panels.contains_key(id) {
                return Err(ConfigError::Validation(format!(
                    "defaults.panel_order references unknown panel {id:?}"
                )));
            }
            if !ordered.insert(id.clone()) {
                return Err(ConfigError::Validation(format!(
                    "defaults.panel_order contains duplicate panel {id:?}"
                )));
            }
        }
        for (id, profile) in &self.credential_profiles {
            if id.is_empty()
                || id.len() > 64
                || !id
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-'))
                || profile.name.trim().is_empty()
                || profile.name.len() > 64
                || profile.username.len() > 256
                || profile.password.len() > 1024
            {
                return Err(ConfigError::Validation(format!(
                    "invalid camera credential profile {id:?}"
                )));
            }
        }
        self.matter.validate()?;
        Ok(())
    }

    /// Return panel ids in configured order, appending any legacy/unlisted ids.
    pub fn ordered_panel_ids(&self) -> Vec<String> {
        let mut ids = Vec::with_capacity(self.panels.len());
        for id in &self.defaults.panel_order {
            if self.panels.contains_key(id) && !ids.contains(id) {
                ids.push(id.clone());
            }
        }
        let mut remaining: Vec<String> = self
            .panels
            .keys()
            .filter(|id| !ids.contains(id))
            .cloned()
            .collect();
        remaining.sort();
        ids.extend(remaining);
        ids
    }

    /// Determine the initially active panel.
    pub fn initial_panel(&self) -> String {
        if let Some(p) = &self.display.startup_panel {
            if self.panels.contains_key(p) {
                return p.clone();
            }
        }
        if let Some(p) = &self.defaults.panel {
            if self.panels.contains_key(p) {
                return p.clone();
            }
        }
        self.ordered_panel_ids()
            .into_iter()
            .next()
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
display:
  spacing: 1
  pause_off_screen: true
  fullscreen_timeout: 600

feeds:
  yard:
    url: rtsp://10.0.0.5/yard_sub
    fullscreen_url: rtsp://10.0.0.5/yard_main
  gate:
    url: rtsp://10.0.0.5/gate_sub
  pool:
    url: rtsp://10.0.0.5/pool_sub
    fullscreen_url: rtsp://10.0.0.5/pool_main

panels:
  outside:
    name: "Улица"
    spacing: 2
    layout: |
      yard yard gate pool
      yard yard gate pool
      . . . .
      . . . .
    viewports:
      - slot: yard
        feeds: [yard]
      - slot: gate
        feeds: [gate]
      - slot: pool
        feeds: [pool]

defaults:
  panel: outside
  rotation_interval: 20
"#;

    #[test]
    fn feed_config_debug_redacts_rtsp_credentials() {
        let feed = FeedConfig {
            name: "Front door".into(),
            url: "rtsp://operator:secret@camera/live".into(),
            fullscreen_url: Some("rtsp://operator:secret@camera/main".into()),
            decoder: DecoderPreference::Auto,
            enabled: true,
        };
        let debug = format!("{feed:?}");
        assert!(!debug.contains("operator"));
        assert!(!debug.contains("secret"));
        assert!(debug.contains("[REDACTED]"));
    }

    #[test]
    fn accepts_empty_first_run_configuration_without_inventing_a_panel() {
        let cfg = Config::from_yaml("matter:\n  enabled: false\n").unwrap();
        assert!(cfg.feeds.is_empty());
        assert!(cfg.panels.is_empty());
        assert!(cfg.display.startup_panel.is_none());
        assert!(cfg.initial_panel().is_empty());
    }

    #[test]
    fn parses_sample_config() {
        let cfg = Config::from_yaml(SAMPLE).expect("valid sample");
        assert_eq!(cfg.display.spacing, 1);
        assert_eq!(cfg.display.background, "#000000");
        assert_eq!(cfg.feeds.len(), 3);
        assert_eq!(
            cfg.feeds["yard"].name, "yard",
            "legacy feed keys remain visible names"
        );
        assert!(
            cfg.feeds.values().all(|feed| feed.enabled),
            "legacy feeds default to enabled"
        );
        assert_eq!(cfg.panels.len(), 1);
        let p = &cfg.panels["outside"];
        assert_eq!(p.name, "Улица");
        assert_eq!(p.camera_count(), 3);
        assert!(p.has_camera("yard"));
        assert!(!p.has_camera("gate2"));
        assert_eq!(cfg.initial_panel(), "outside");
    }

    #[test]
    fn explicit_camera_name_is_preserved_separately_from_legacy_feed_id() {
        let named = SAMPLE.replace(
            "  yard:\n    url:",
            "  yard:\n    name: \"Входная дверь\"\n    url:",
        );
        let cfg = Config::from_yaml(&named).unwrap();
        assert_eq!(cfg.feeds["yard"].name, "Входная дверь");
    }

    #[test]
    fn rejects_unknown_feed() {
        let bad = SAMPLE.replace("[pool]", "[nonexistent]");
        let err = Config::from_yaml(&bad).unwrap_err();
        assert!(matches!(err, ConfigError::Validation(_)));
    }

    #[test]
    fn rejects_missing_slot_viewport() {
        let bad = SAMPLE.replace("- slot: pool\n        feeds: [pool]\n", "");
        let err = Config::from_yaml(&bad);
        assert!(err.is_err());
    }

    #[test]
    fn accepts_single_cell_grid() {
        let yaml = r#"
feeds:
  a: { url: "rtsp://x/a" }
panels:
  p:
    layout: |
      a
    viewports:
      - { slot: a, feeds: [a] }
"#;
        assert!(Config::from_yaml(yaml).is_ok());
    }

    #[test]
    fn accepts_two_by_two_grid() {
        let yaml = r#"
feeds:
  a: { url: "rtsp://x/a" }
panels:
  p:
    layout: |
      a b
      c d
    viewports:
      - { slot: a, feeds: [a] }
      - { slot: b, feeds: [a] }
      - { slot: c, feeds: [a] }
      - { slot: d, feeds: [a] }
"#;
        assert!(Config::from_yaml(yaml).is_ok());
    }

    #[test]
    fn accepts_rectangular_grid() {
        let yaml = r#"
feeds:
  a: { url: "rtsp://x/a" }
panels:
  p:
    layout: |
      a a a
      a a a
    viewports:
      - { slot: a, feeds: [a] }
"#;
        assert!(Config::from_yaml(yaml).is_ok());
    }

    #[test]
    fn accepts_grid_16_by_16() {
        let make_yaml = |size: usize| {
            let row = vec!["a"; size].join(" ");
            let layout = std::iter::repeat(row)
                .take(size)
                .collect::<Vec<_>>()
                .join("\n      ");
            format!(
                "feeds:\n  a: {{ url: \"rtsp://x/a\" }}\npanels:\n  p:\n    layout: |\n      {layout}\n    viewports:\n      - {{ slot: a, feeds: [a] }}\n"
            )
        };
        assert!(Config::from_yaml(&make_yaml(16)).is_ok());
    }

    #[test]
    fn rejects_grid_larger_than_sixteen() {
        let make_yaml = |size: usize| {
            let row = vec!["a"; size].join(" ");
            let layout = std::iter::repeat(row)
                .take(size)
                .collect::<Vec<_>>()
                .join("\n      ");
            format!(
                "feeds:\n  a: {{ url: \"rtsp://x/a\" }}\npanels:\n  p:\n    layout: |\n      {layout}\n    viewports:\n      - {{ slot: a, feeds: [a] }}\n"
            )
        };
        assert!(Config::from_yaml(&make_yaml(17)).is_err());
    }

    #[test]
    fn decoder_preferences_default_to_auto_and_hardware_budget_defaults_to_six() {
        let yaml = r#"
feeds:
  a: {url: "rtsp://x/a"}
panels:
  p:
    layout: |
      a
    viewports:
      - {slot: a, feeds: [a]}
"#;
        let cfg = Config::from_yaml(yaml).unwrap();
        assert_eq!(cfg.display.hardware_decoder_limit, 16);
        assert_eq!(cfg.feeds["a"].decoder, DecoderPreference::Auto);
    }

    #[test]
    fn explicit_hardware_preferences_cannot_exceed_budget() {
        let yaml = r#"
display:
  hardware_decoder_limit: 1
feeds:
  a: {url: "rtsp://x/a", decoder: hardware}
  b: {url: "rtsp://x/b", decoder: hardware}
panels:
  p:
    layout: |
      a b
    viewports:
      - {slot: a, feeds: [a]}
      - {slot: b, feeds: [b]}
"#;
        let error = Config::from_yaml(yaml).unwrap_err().to_string();
        assert!(error.contains("2 cameras explicitly request hardware decoding"));
    }

    #[test]
    fn unused_hardware_camera_does_not_consume_budget() {
        let yaml = r#"
display:
  hardware_decoder_limit: 0
feeds:
  a: {url: "rtsp://x/a"}
  spare: {url: "rtsp://x/spare", decoder: hardware}
panels:
  p:
    layout: |
      a
    viewports:
      - {slot: a, feeds: [a]}
"#;
        assert!(Config::from_yaml(yaml).is_ok());
    }

    #[test]
    fn settings_validation() {
        let mut s = DisplaySettings::default();
        assert!(s.validate().is_ok());
        s.spacing = 21;
        assert!(s.validate().is_err());
        s.spacing = 5;
        s.background = "black".into();
        assert!(s.validate().is_err());
        s.background = "#ff00aa".into();
        s.fullscreen_timeout = 1;
        assert!(s.validate().is_err());
    }

    #[test]
    fn defaults_fallback_when_no_display_section() {
        let minimal = r#"
feeds:
  a: { url: "rtsp://x/a" }
panels:
  p:
    layout: |
      a a a
      a a a
      a a a
    viewports:
      - { slot: a, feeds: [a] }
"#;
        let cfg = Config::from_yaml(minimal).unwrap();
        let mut expected = DisplaySettings::default();
        expected.startup_panel = Some("p".to_string());
        assert_eq!(cfg.display, expected);
        assert_eq!(cfg.initial_panel(), "p");
    }

    #[test]
    fn atomic_save_round_trips_and_keeps_credentials_private() {
        let cfg = Config::from_yaml(SAMPLE).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wallvision.yaml");
        cfg.save_atomic(path.to_str().unwrap()).unwrap();

        let loaded = Config::load(path.to_str().unwrap()).unwrap();
        assert_eq!(loaded, cfg);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn credential_vault_encrypts_yaml_and_round_trips_runtime_urls() {
        let secret = "operator:top-secret";
        let yaml = SAMPLE.replace(
            "rtsp://10.0.0.5/yard_sub",
            &format!("rtsp://{secret}@10.0.0.5/yard_sub"),
        );
        let cfg = Config::from_yaml(&yaml).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wallvision.yaml");
        cfg.save_atomic(path.to_str().unwrap()).unwrap();

        let stored = std::fs::read_to_string(&path).unwrap();
        assert!(!stored.contains(secret));
        assert!(stored.contains("wv1:"));
        let loaded = Config::load(path.to_str().unwrap()).unwrap();
        assert_eq!(
            loaded.feeds["yard"].url,
            format!("rtsp://{secret}@10.0.0.5/yard_sub")
        );
    }

    #[test]
    fn encrypted_backup_restores_credentials_with_destination_vault_key() {
        let secret = "operator:backup-secret";
        let yaml = SAMPLE.replace(
            "rtsp://10.0.0.5/yard_sub",
            &format!("rtsp://{secret}@10.0.0.5/yard_sub"),
        );
        let source = tempfile::tempdir().unwrap();
        let source_path = source.path().join("wallvision.yaml");
        let source_config = Config::from_yaml(&yaml).unwrap();
        source_config
            .save_atomic(source_path.to_str().unwrap())
            .unwrap();

        let source_key = secret_store::load_or_create_key(source_path.to_str().unwrap()).unwrap();
        let backup = Config::create_encrypted_backup(
            source_path.to_str().unwrap(),
            "a-long-backup-passphrase",
        )
        .unwrap();
        assert!(!String::from_utf8_lossy(&backup).contains(secret));

        let destination = tempfile::tempdir().unwrap();
        let destination_path = destination.path().join("wallvision.yaml");
        Config::restore_encrypted_backup(
            destination_path.to_str().unwrap(),
            &backup,
            "a-long-backup-passphrase",
        )
        .unwrap();

        let destination_key =
            secret_store::load_or_create_key(destination_path.to_str().unwrap()).unwrap();
        assert_ne!(source_key, destination_key);
        let restored = Config::load(destination_path.to_str().unwrap()).unwrap();
        assert_eq!(
            restored.feeds["yard"].url,
            format!("rtsp://{secret}@10.0.0.5/yard_sub")
        );
        let stored = std::fs::read_to_string(destination_path).unwrap();
        assert!(!stored.contains(secret));
        assert!(stored.contains("wv1:"));
    }

    #[test]
    fn encrypted_backup_restore_rejects_wrong_passphrase_without_touching_destination() {
        let source = tempfile::tempdir().unwrap();
        let source_path = source.path().join("wallvision.yaml");
        Config::from_yaml(SAMPLE)
            .unwrap()
            .save_atomic(source_path.to_str().unwrap())
            .unwrap();
        let backup = Config::create_encrypted_backup(
            source_path.to_str().unwrap(),
            "a-long-backup-passphrase",
        )
        .unwrap();

        let destination = tempfile::tempdir().unwrap();
        let destination_path = destination.path().join("wallvision.yaml");
        std::fs::write(&destination_path, "keep existing config").unwrap();
        assert!(Config::restore_encrypted_backup(
            destination_path.to_str().unwrap(),
            &backup,
            "another-long-passphrase",
        )
        .is_err());
        assert_eq!(
            std::fs::read_to_string(destination_path).unwrap(),
            "keep existing config"
        );
    }

    #[test]
    fn reusable_camera_credentials_are_encrypted_and_included_in_backup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wallvision.yaml");
        let mut config = Config::from_yaml(SAMPLE).unwrap();
        config.credential_profiles.insert(
            "hikvision".into(),
            CameraCredentialProfile {
                name: "Hikvision".into(),
                username: "operator".into(),
                password: "camera-secret".into(),
            },
        );
        config.save_atomic(path.to_str().unwrap()).unwrap();

        let persisted = std::fs::read_to_string(&path).unwrap();
        assert!(!persisted.contains("operator"));
        assert!(!persisted.contains("camera-secret"));
        assert!(persisted.contains("wv1:"));

        let loaded = Config::load(path.to_str().unwrap()).unwrap();
        assert_eq!(loaded.credential_profiles["hikvision"].username, "operator");
        assert_eq!(
            loaded.credential_profiles["hikvision"].password,
            "camera-secret"
        );

        let backup =
            Config::create_encrypted_backup(path.to_str().unwrap(), "a-long-backup-passphrase")
                .unwrap();
        let restored_dir = tempfile::tempdir().unwrap();
        let restored_path = restored_dir.path().join("wallvision.yaml");
        Config::restore_encrypted_backup(
            restored_path.to_str().unwrap(),
            &backup,
            "a-long-backup-passphrase",
        )
        .unwrap();
        let restored = Config::load(restored_path.to_str().unwrap()).unwrap();
        assert_eq!(restored.credential_profiles, loaded.credential_profiles);
    }

    #[test]
    fn legacy_plaintext_credentials_are_migrated_on_first_load() {
        let secret = "legacy-user:legacy-password";
        let yaml = SAMPLE.replace(
            "rtsp://10.0.0.5/yard_sub",
            &format!("rtsp://{secret}@10.0.0.5/yard_sub"),
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wallvision.yaml");
        std::fs::write(&path, &yaml).unwrap();

        let loaded = Config::load(path.to_str().unwrap()).unwrap();
        assert_eq!(
            loaded.feeds["yard"].url,
            format!("rtsp://{secret}@10.0.0.5/yard_sub")
        );
        let migrated = std::fs::read_to_string(&path).unwrap();
        assert!(!migrated.contains(secret));
        assert!(migrated.contains("wv1:"));
        assert_eq!(Config::load(path.to_str().unwrap()).unwrap(), loaded);
    }

    #[test]
    fn atomic_save_rejects_invalid_config_without_replacing_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wallvision.yaml");
        std::fs::write(&path, "keep this file").unwrap();

        let mut cfg = Config::from_yaml(SAMPLE).unwrap();
        cfg.panels.clear();
        assert!(cfg.save_atomic(path.to_str().unwrap()).is_err());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "keep this file");
    }

    #[test]
    fn atomic_save_does_not_leave_temporary_file_on_failure() {
        let dir = tempfile::tempdir().unwrap();
        let missing_parent = dir.path().join("missing").join("wallvision.yaml");
        let cfg = Config::from_yaml(SAMPLE).unwrap();
        assert!(cfg.save_atomic(missing_parent.to_str().unwrap()).is_err());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn panel_order_is_persisted_and_unknown_or_duplicate_ids_are_rejected() {
        let yaml = r#"
feeds:
  a: { url: "rtsp://x/a" }
panels:
  zeta:
    name: Zeta
    layout: |
      a
    viewports:
      - { slot: a, feeds: [a] }
  alpha:
    name: Alpha
    layout: |
      a
    viewports:
      - { slot: a, feeds: [a] }
defaults:
  panel_order: [zeta, alpha]
"#;
        let cfg = Config::from_yaml(yaml).unwrap();
        assert_eq!(cfg.ordered_panel_ids(), ["zeta", "alpha"]);
        let unknown = yaml.replace("[zeta, alpha]", "[zeta, missing]");
        assert!(Config::from_yaml(&unknown).is_err());
        let duplicate = yaml.replace("[zeta, alpha]", "[zeta, zeta]");
        assert!(Config::from_yaml(&duplicate).is_err());
    }

    #[test]
    fn startup_panel_overrides_legacy_default_panel() {
        let yaml = r#"
feeds:
  a: { url: "rtsp://x/a" }
panels:
  first:
    layout: |
      a
    viewports:
      - { slot: a, feeds: [a] }
  second:
    layout: |
      a
    viewports:
      - { slot: a, feeds: [a] }
display:
  startup_panel: second
defaults:
  panel: first
"#;
        let cfg = Config::from_yaml(yaml).unwrap();
        assert_eq!(cfg.initial_panel(), "second");
    }

    #[test]
    fn screen_boot_modes_resolve_all_three_policies() {
        assert!(ScreenBootMode::AlwaysOn.resolve(false));
        assert!(!ScreenBootMode::AlwaysOff.resolve(true));
        assert!(ScreenBootMode::Restore.resolve(true));
        assert!(!ScreenBootMode::Restore.resolve(false));
    }

    #[test]
    fn matter_settings_default_to_disabled_and_validate_interface_names() {
        let cfg = Config::from_yaml(SAMPLE).unwrap();
        assert_eq!(cfg.matter, MatterSettings::default());

        let valid = SAMPLE.replace("display:", "matter:\n  enabled: true\n  development_credentials: true\n  network_interface: wlan0\ndisplay:");
        let cfg = Config::from_yaml(&valid).unwrap();
        assert!(cfg.matter.enabled);
        assert_eq!(cfg.matter.network_interface.as_deref(), Some("wlan0"));

        let invalid = valid.replace(
            "network_interface: wlan0",
            "network_interface: interface-name-too-long",
        );
        assert!(Config::from_yaml(&invalid).is_err());
    }

    #[test]
    fn screen_boot_policy_defaults_to_restoring_last_state() {
        let yaml = r#"
feeds:
  a: { url: "rtsp://x/a" }
panels:
  p:
    layout: |
      a
    viewports:
      - { slot: a, feeds: [a] }
"#;
        let cfg = Config::from_yaml(yaml).unwrap();
        assert_eq!(cfg.display.screen_boot_mode, ScreenBootMode::Restore);
        assert!(cfg.display.last_screen_on);

        let off = yaml.replace(
            "panels:",
            "display:\n  screen_boot_mode: always_off\n  last_screen_on: false\npanels:",
        );
        let cfg = Config::from_yaml(&off).unwrap();
        assert_eq!(cfg.display.screen_boot_mode, ScreenBootMode::AlwaysOff);
        assert!(!cfg.display.last_screen_on);
    }
}
