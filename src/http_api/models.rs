// This file contains modifications generated with assistance from Qwen AI
// SPDX-License-Identifier: GPL-3.0-or-later

//! Serde request/response models for the REST API.
//!
//! These wire types are deliberately separate from internal domain types
//! so the HTTP contract can evolve without breaking YAML compatibility.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::config::{
    DecoderPreference, DisplaySettings, FeedConfig, PanelConfig, ScreenBootMode, ViewportConfig,
};
use crate::feed::FeedState;

/// `POST /api/fullscreen` body.
#[derive(Debug, Clone, Deserialize)]
pub struct FullscreenRequest {
    pub camera: String,
    #[serde(default)]
    pub duration_seconds: Option<u64>,
}

/// Camera resource (GET/POST/PUT `/api/cameras`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CameraDto {
    /// Immutable camera ID. Empty only for legacy clients creating a camera.
    #[serde(default)]
    pub id: String,
    /// User-facing camera name.
    pub name: String,
    /// Request-only flag: ask the server to generate a new immutable ID.
    #[serde(default, skip_serializing)]
    pub generate_id: bool,
    /// Optional saved credential profile applied server-side; never returned to clients.
    #[serde(default, skip_serializing)]
    pub credential_profile_id: Option<String>,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fullscreen_url: Option<String>,
    /// Whether this camera is enabled; missing in legacy clients means true.
    #[serde(default = "default_camera_enabled")]
    pub enabled: bool,
    /// Requested decoder path for this camera.
    #[serde(default)]
    pub decoder: DecoderPreference,
    /// Number of panels currently referencing this camera.
    #[serde(default)]
    pub ref_count: usize,
    /// Whether a decoder is running for this camera.
    #[serde(default)]
    pub running: bool,
}

/// Query parameters that commonly carry credentials or bearer secrets.
fn sensitive_rtsp_query_key(key: &str) -> bool {
    matches!(
        key.trim().to_ascii_lowercase().as_str(),
        "user"
            | "username"
            | "password"
            | "passwd"
            | "pwd"
            | "pass"
            | "token"
            | "access_token"
            | "auth"
            | "authorization"
            | "api_key"
            | "apikey"
            | "secret"
            | "credential"
            | "credentials"
    )
}

/// Replace RTSP user-info and credential-like query values with a non-secret
/// marker before returning a URL over the HTTP API. The marker is deliberately
/// not a valid credential and is restored server-side on an unchanged edit.
fn mask_rtsp_credentials(url: &str) -> String {
    const MASK: &str = "••••••";
    let (without_fragment, fragment) = url
        .split_once('#')
        .map_or((url, None), |(base, fragment)| (base, Some(fragment)));
    let (base, query) = without_fragment
        .split_once('?')
        .map_or((without_fragment, None), |(base, query)| {
            (base, Some(query))
        });

    let masked_base = if let Some((scheme, rest)) = base.split_once("://") {
        let authority_end = rest.find('/').unwrap_or(rest.len());
        let authority = &rest[..authority_end];
        if let Some((_, host)) = authority.rsplit_once('@') {
            format!("{scheme}://{MASK}@{}{}", host, &rest[authority_end..])
        } else {
            base.to_string()
        }
    } else {
        base.to_string()
    };

    let masked_query = query.map(|query| {
        query
            .split('&')
            .map(|pair| {
                let Some((key, _value)) = pair.split_once('=') else {
                    return pair.to_string();
                };
                if sensitive_rtsp_query_key(key) {
                    format!("{key}={MASK}")
                } else {
                    pair.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join("&")
    });

    let mut result = masked_base;
    if let Some(query) = masked_query {
        result.push('?');
        result.push_str(&query);
    }
    if let Some(fragment) = fragment {
        result.push('#');
        result.push_str(fragment);
    }
    result
}

fn default_camera_enabled() -> bool {
    true
}

impl CameraDto {
    pub fn from_state(s: &FeedState) -> Self {
        Self {
            id: s.name.clone(),
            name: s.config.name.clone(),
            generate_id: false,
            credential_profile_id: None,
            // Never serialize RTSP credentials to the browser. The masked marker is
            // understood by update_camera so an unchanged password is preserved.
            url: mask_rtsp_credentials(&s.config.url),
            fullscreen_url: s
                .config
                .fullscreen_url
                .as_deref()
                .map(mask_rtsp_credentials),
            decoder: s.config.decoder,
            enabled: s.config.enabled,
            ref_count: s.ref_count,
            running: s.running,
        }
    }

    pub fn to_feed_config(&self) -> FeedConfig {
        FeedConfig {
            name: self.name.clone(),
            url: self.url.clone(),
            fullscreen_url: self.fullscreen_url.clone(),
            decoder: self.decoder,
            enabled: self.enabled,
        }
    }
}

/// Response from `POST /api/cameras`.
#[derive(Debug, Clone, Serialize)]
pub struct CameraCreatedResponse {
    pub id: String,
}

/// Atomic multi-camera import request used by network discovery.
#[derive(Debug, Clone, Deserialize)]
pub struct CameraBulkCreateRequest {
    pub cameras: Vec<CameraDto>,
}

/// IDs created by one atomic bulk import.
#[derive(Debug, Clone, Serialize)]
pub struct CameraBulkCreatedResponse {
    pub ids: Vec<String>,
}

/// Panel summary item (`GET /api/panels`).
#[derive(Debug, Clone, Serialize)]
pub struct PanelSummary {
    pub id: String,
    pub name: String,
    pub camera_count: usize,
}

/// `PUT /api/panels/order` request.
#[derive(Debug, Clone, Deserialize)]
pub struct PanelOrderRequest {
    pub order: Vec<String>,
}

/// `GET /api/panels` response.
#[derive(Debug, Clone, Serialize)]
pub struct PanelListResponse {
    pub panels: Vec<PanelSummary>,
    pub active: String,
}

/// `GET /api/panels/active` response.
#[derive(Debug, Clone, Serialize)]
pub struct ActivePanelResponse {
    pub id: String,
    pub name: String,
}

/// Panel over the wire: YAML shape plus an optional `id` used by
/// `POST /api/panels` (the id is otherwise the map key in the config file).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PanelDto {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(flatten)]
    pub panel: PanelConfig,
}

impl PanelDto {
    /// Strip the transport-level id and return the domain config.
    pub fn into_config(self) -> PanelConfig {
        self.panel
    }
}

impl From<PanelConfig> for PanelDto {
    fn from(p: PanelConfig) -> Self {
        Self { id: None, panel: p }
    }
}

/// Wire viewport == config viewport.
pub type ViewportDto = ViewportConfig;

/// Partial settings update (`PUT /api/settings`): every field optional.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct SettingsPatch {
    pub hdmi_brightness_percent: Option<u8>,
    pub spacing: Option<u32>,
    pub hardware_decoder_limit: Option<u32>,
    pub pause_off_screen: Option<bool>,
    pub debug_overlay: Option<bool>,
    pub startup_panel: Option<String>,
    pub screen_boot_mode: Option<ScreenBootMode>,
    pub background: Option<String>,
    pub rotation_interval: Option<u64>,
    pub fullscreen_timeout: Option<u64>,
    pub monitor_idle_timeout_seconds: Option<u64>,
}

impl SettingsPatch {
    /// Apply the patch on top of `base`, producing the candidate settings.
    pub fn merge(&self, base: &DisplaySettings) -> DisplaySettings {
        DisplaySettings {
            hdmi_brightness_percent: self
                .hdmi_brightness_percent
                .unwrap_or(base.hdmi_brightness_percent),
            spacing: self.spacing.unwrap_or(base.spacing),
            hardware_decoder_limit: self
                .hardware_decoder_limit
                .unwrap_or(base.hardware_decoder_limit),
            pause_off_screen: self.pause_off_screen.unwrap_or(base.pause_off_screen),
            debug_overlay: self.debug_overlay.unwrap_or(base.debug_overlay),
            startup_panel: self
                .startup_panel
                .clone()
                .or_else(|| base.startup_panel.clone()),
            screen_boot_mode: self.screen_boot_mode.unwrap_or(base.screen_boot_mode),
            last_screen_on: base.last_screen_on,
            background: self
                .background
                .clone()
                .unwrap_or_else(|| base.background.clone()),
            rotation_interval: self.rotation_interval.unwrap_or(base.rotation_interval),
            fullscreen_timeout: self.fullscreen_timeout.unwrap_or(base.fullscreen_timeout),
            monitor_idle_timeout_seconds: self
                .monitor_idle_timeout_seconds
                .unwrap_or(base.monitor_idle_timeout_seconds),
        }
    }
}

/// `GET /api/status` response — full runtime snapshot.
#[derive(Debug, Clone, Serialize)]
pub struct StatusResponse {
    /// Version of the WallVision package used to build this running binary.
    pub software_version: &'static str,
    /// ISO 8601 timestamp of the source commit used for this build.
    pub software_build_date: String,
    pub paused: bool,
    pub pause_off_screen: bool,
    pub screen_off: bool,
    pub active_panel: String,
    pub active_panel_name: String,
    pub fullscreen_camera: Option<String>,
    pub cameras: Vec<String>,
    pub layout: String,
    pub spacing: u32,
    pub uptime_seconds: i64,
    /// Human-readable uptime, suitable for dashboards.
    pub uptime: String,
    pub cpu_temp_c: Option<f64>,
    pub cpu_load_percent: Option<f64>,
    pub load_average_1m: Option<f64>,
    /// Physical memory totals from Linux /proc/meminfo.
    pub memory_total_bytes: Option<u64>,
    pub memory_available_bytes: Option<u64>,
    /// Capacity and unprivileged free space on the root filesystem.
    pub root_storage_total_bytes: Option<u64>,
    pub root_storage_available_bytes: Option<u64>,
    pub restart_available: bool,
    pub active_streams: usize,
    pub panels_count: usize,
    /// Actual per-camera decoder path reported by the native renderer.
    #[serde(default)]
    pub decoder_status: Vec<serde_json::Value>,
}

/// Generic success envelope.
#[derive(Debug, Clone, Serialize)]
pub struct OkResponse {
    pub ok: bool,
}

impl OkResponse {
    pub fn ok() -> Self {
        Self { ok: true }
    }
}

/// `POST /api/cameras/{name}/test` response.
#[derive(Debug, Clone, Serialize)]
pub struct CameraTestResponse {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Map of slot → feeds helper used by tooling.
pub type SlotMap = HashMap<String, Vec<String>>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_patch_merge_partial() {
        let base = DisplaySettings::default();
        let patch: SettingsPatch = serde_json::from_str(r#"{"spacing": 5}"#).unwrap();
        let merged = patch.merge(&base);
        assert_eq!(merged.spacing, 5);
        assert_eq!(merged.hardware_decoder_limit, 16);
        assert_eq!(merged.background, base.background);
        assert_eq!(merged.pause_off_screen, base.pause_off_screen);
    }

    #[test]
    fn settings_patch_merge_full() {
        let base = DisplaySettings::default();
        let patch: SettingsPatch = serde_json::from_str(
            r##"{"spacing":2,"hardware_decoder_limit":4,"pause_off_screen":false,"background":"#ff0000","rotation_interval":30,"fullscreen_timeout":90,"hdmi_brightness_percent":42}"##,
        )
        .unwrap();
        let merged = patch.merge(&base);
        assert_eq!(merged.spacing, 2);
        assert_eq!(merged.hardware_decoder_limit, 4);
        assert!(!merged.pause_off_screen);
        assert_eq!(merged.background, "#ff0000");
        assert_eq!(merged.rotation_interval, 30);
        assert_eq!(merged.fullscreen_timeout, 90);
        assert_eq!(merged.hdmi_brightness_percent, 42);
    }

    #[test]
    fn rtsp_credentials_are_masked_in_api_urls() {
        assert_eq!(
            mask_rtsp_credentials("rtsp://operator:secret@10.0.0.5:554/stream"),
            "rtsp://••••••@10.0.0.5:554/stream"
        );
        assert_eq!(
            mask_rtsp_credentials("rtsp://10.0.0.5/stream"),
            "rtsp://10.0.0.5/stream"
        );
        assert_eq!(
            mask_rtsp_credentials(
                "rtsp://10.0.0.5/stream?username=viewer&password=secret&channel=1&token=abc#main"
            ),
            "rtsp://10.0.0.5/stream?username=••••••&password=••••••&channel=1&token=••••••#main"
        );
    }

    #[test]
    fn camera_dto_roundtrip() {
        let dto = CameraDto {
            id: "yard".into(),
            generate_id: false,
            credential_profile_id: None,
            name: "yard".into(),
            url: "rtsp://x/y".into(),
            fullscreen_url: Some("rtsp://x/ym".into()),
            decoder: DecoderPreference::Auto,
            enabled: true,
            ref_count: 2,
            running: true,
        };
        let json = serde_json::to_string(&dto).unwrap();
        let back: CameraDto = serde_json::from_str(&json).unwrap();
        assert_eq!(back.name, "yard");
        assert_eq!(back.decoder, DecoderPreference::Auto);
        assert_eq!(back.ref_count, 2);
    }

    #[test]
    fn fullscreen_request_defaults() {
        let req: FullscreenRequest = serde_json::from_str(r#"{"camera":"pool"}"#).unwrap();
        assert_eq!(req.duration_seconds, None);
    }

    #[test]
    fn panel_dto_deserializes_yaml_shape() {
        let p: PanelDto = serde_json::from_value(serde_json::json!({
            "name": "Outside",
            "layout": "a a b\na a b\nb b b\n",
            "viewports": [{"slot":"a","feeds":["cam_a"]},{"slot":"b","feeds":["cam_b"]}]
        }))
        .unwrap();
        assert_eq!(p.panel.camera_count(), 2);
        assert_eq!(p.id, None);
        let with_id: PanelDto = serde_json::from_value(serde_json::json!({
            "id": "outside",
            "name": "Outside",
            "layout": "a a b\na a b\nb b b\n",
            "viewports": [{"slot":"a","feeds":["cam_a"]},{"slot":"b","feeds":["cam_b"]}]
        }))
        .unwrap();
        assert_eq!(with_id.id.as_deref(), Some("outside"));
    }

    #[test]
    fn status_response_includes_build_package_version() {
        let status = StatusResponse {
            software_version: env!("CARGO_PKG_VERSION"),
            software_build_date: env!("WALLVISION_BUILD_DATE").to_string(),
            paused: false,
            pause_off_screen: true,
            screen_off: false,
            active_panel: "main".into(),
            active_panel_name: "Main".into(),
            fullscreen_camera: None,
            cameras: vec![],
            layout: String::new(),
            spacing: 2,
            uptime_seconds: 1,
            uptime: "менее минуты".into(),
            cpu_temp_c: None,
            cpu_load_percent: None,
            load_average_1m: None,
            memory_total_bytes: None,
            memory_available_bytes: None,
            root_storage_total_bytes: None,
            root_storage_available_bytes: None,
            restart_available: false,
            active_streams: 0,
            panels_count: 1,
            decoder_status: vec![],
        };
        let json = serde_json::to_value(status).unwrap();
        assert_eq!(json["software_version"], env!("CARGO_PKG_VERSION"));
        assert!(json["software_build_date"].as_str().is_some());
        assert_eq!(json["uptime"], "менее минуты");
    }
}
