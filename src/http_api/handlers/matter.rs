// SPDX-License-Identifier: GPL-3.0-or-later
//! Matter Bridge settings and runtime status endpoints.

use axum::extract::{Path, State};
use axum::Json;
use serde::{Deserialize, Serialize};

use crate::config::MatterSettings;
use crate::http_api::errors::ApiError;
use crate::http_api::state::AppState;

#[derive(Debug, Serialize)]
pub struct MatterSettingsUpdateResponse {
    pub settings: MatterSettings,
    pub restart_required: bool,
}

#[derive(Debug, Serialize)]
pub struct MatterStatusResponse {
    pub available: bool,
    pub enabled: bool,
    pub development_credentials: bool,
    pub network_interface: Option<String>,
    pub runtime: String,
    pub restart_required: bool,
    pub restart_available: bool,
}

pub async fn get_settings(State(state): State<AppState>) -> Json<MatterSettings> {
    Json(state.config.read().await.matter.clone())
}

pub async fn update_settings(
    State(state): State<AppState>,
    Json(settings): Json<MatterSettings>,
) -> Result<Json<MatterSettingsUpdateResponse>, ApiError> {
    if settings.enabled && !settings.development_credentials {
        return Err(ApiError::InvalidSettings(
            "Matter production attestation is not configured yet. For lab testing, explicitly enable development credentials.".into(),
        ));
    }

    settings.validate()?;
    let _guard = state.config_update_lock.lock().await;
    let mut candidate = state.config.read().await.clone();
    let changed = candidate.matter != settings;
    if changed {
        candidate.matter = settings.clone();
        candidate.validate()?;
        state.persist_config(&candidate)?;
        state.publish_config(candidate).await;

        let runtime = if cfg!(feature = "matter") {
            "restart_required"
        } else {
            "unavailable"
        };
        *state.matter_status.write().await = runtime.to_string();
    }

    let restart_required = state.matter_status.read().await.as_str() == "restart_required";
    Ok(Json(MatterSettingsUpdateResponse {
        settings,
        restart_required,
    }))
}

pub async fn get_status(State(state): State<AppState>) -> Json<MatterStatusResponse> {
    let config = state.config.read().await;
    let runtime = state.matter_status.read().await.clone();
    Json(MatterStatusResponse {
        available: cfg!(feature = "matter"),
        enabled: config.matter.enabled,
        development_credentials: config.matter.development_credentials,
        network_interface: config.matter.network_interface.clone(),
        restart_required: runtime == "restart_required",
        restart_available: crate::http_api::handlers::restart::restart_available(),
        runtime,
    })
}

#[derive(Debug, Deserialize)]
pub struct CommissioningWindowRequest {
    pub timeout_secs: Option<u16>,
}

#[derive(Debug, Serialize)]
pub struct CommissioningWindowResponse {
    pub active: bool,
    pub timeout_secs: u16,
    pub manual_code: Option<String>,
    pub qr_payload: Option<String>,
    pub qr_svg: Option<String>,
}

#[cfg(feature = "matter")]
fn render_commissioning_qr(payload: &str) -> Result<String, ApiError> {
    use qrcodegen_no_heap::{QrCode, QrCodeEcc, Version};

    let mut temporary = vec![0_u8; Version::MAX.buffer_len()];
    let mut output = vec![0_u8; Version::MAX.buffer_len()];
    let qr = QrCode::encode_text(
        payload,
        &mut temporary,
        &mut output,
        QrCodeEcc::Quartile,
        Version::MIN,
        Version::MAX,
        None,
        true,
    )
    .map_err(|_| ApiError::Unavailable("Matter QR payload is too large to encode".into()))?;

    let size = qr.size();
    let quiet_zone = 4;
    let view_size = size + quiet_zone * 2;
    let mut path = String::new();
    for y in 0..size {
        for x in 0..size {
            if qr.get_module(x, y) {
                use std::fmt::Write as _;
                let _ = write!(path, "M{} {}h1v1h-1z", x + quiet_zone, y + quiet_zone);
            }
        }
    }

    Ok(format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {view_size} {view_size}\" role=\"img\" aria-label=\"Matter commissioning QR code\"><rect width=\"100%\" height=\"100%\" fill=\"white\"/><path d=\"{path}\" fill=\"black\"/></svg>"
    ))
}

pub async fn open_commissioning_window(
    State(state): State<AppState>,
    Json(request): Json<CommissioningWindowRequest>,
) -> Result<Json<CommissioningWindowResponse>, ApiError> {
    let timeout_secs = request.timeout_secs.unwrap_or(300);
    if !(60..=900).contains(&timeout_secs) {
        return Err(ApiError::BadRequest(
            "Commissioning window timeout must be between 60 and 900 seconds".into(),
        ));
    }

    #[cfg(feature = "matter")]
    {
        let control = state
            .matter_control
            .read()
            .await
            .clone()
            .ok_or_else(|| ApiError::Unavailable("Matter runtime is not running".into()))?;
        let data = control
            .open_commissioning_window(timeout_secs)
            .await
            .map_err(ApiError::Unavailable)?;
        return Ok(Json(CommissioningWindowResponse {
            active: true,
            timeout_secs,
            manual_code: Some(data.manual_code),
            qr_svg: Some(render_commissioning_qr(&data.qr_payload)?),
            qr_payload: Some(data.qr_payload),
        }));
    }

    #[cfg(not(feature = "matter"))]
    {
        let _ = state;
        Err(ApiError::Unavailable(
            "This build does not include Matter support".into(),
        ))
    }
}

pub async fn close_commissioning_window(
    State(state): State<AppState>,
) -> Result<Json<CommissioningWindowResponse>, ApiError> {
    #[cfg(feature = "matter")]
    {
        let control = state
            .matter_control
            .read()
            .await
            .clone()
            .ok_or_else(|| ApiError::Unavailable("Matter runtime is not running".into()))?;
        control
            .close_commissioning_window()
            .await
            .map_err(ApiError::Unavailable)?;
        return Ok(Json(CommissioningWindowResponse {
            active: false,
            timeout_secs: 0,
            manual_code: None,
            qr_payload: None,
            qr_svg: None,
        }));
    }

    #[cfg(not(feature = "matter"))]
    {
        let _ = state;
        Err(ApiError::Unavailable(
            "This build does not include Matter support".into(),
        ))
    }
}

#[derive(Debug, Serialize)]
pub struct MatterAdminStatusResponse {
    pub ready: bool,
    pub status: String,
    pub node_id: Option<u64>,
    pub window_status: Option<String>,
    pub admin_fabric_index: Option<u8>,
    pub admin_vendor_id: Option<u16>,
}
#[derive(Debug, Serialize)]
pub struct MatterFabricSummaryResponse {
    pub fabric_index: u8,
    pub fabric_id: u64,
    pub node_id: u64,
    pub vendor_id: u16,
    pub label: String,
    pub is_local_admin: bool,
}
#[derive(Debug, Serialize)]
pub struct MatterFabricsResponse {
    pub fabrics: Vec<MatterFabricSummaryResponse>,
}

pub async fn get_admin_status(
    State(state): State<AppState>,
) -> Result<Json<MatterAdminStatusResponse>, ApiError> {
    let status_text = state.matter_admin_status.read().await.clone();
    #[cfg(feature = "matter")]
    if let Some(admin) = state.matter_admin.read().await.clone() {
        let window = admin.window_status().await.map_err(ApiError::Unavailable)?;
        return Ok(Json(MatterAdminStatusResponse {
            ready: true,
            status: status_text,
            node_id: Some(admin.node_id().await),
            window_status: Some(window.status),
            admin_fabric_index: window.admin_fabric_index,
            admin_vendor_id: window.admin_vendor_id,
        }));
    }
    Ok(Json(MatterAdminStatusResponse {
        ready: false,
        status: status_text,
        node_id: None,
        window_status: None,
        admin_fabric_index: None,
        admin_vendor_id: None,
    }))
}

pub async fn get_admin_fabrics(
    State(state): State<AppState>,
) -> Result<Json<MatterFabricsResponse>, ApiError> {
    #[cfg(not(feature = "matter"))]
    let _ = &state;
    #[cfg(feature = "matter")]
    if let Some(admin) = state.matter_admin.read().await.clone() {
        let fabrics = admin
            .list_fabrics()
            .await
            .map_err(ApiError::Unavailable)?
            .into_iter()
            .map(|f| MatterFabricSummaryResponse {
                fabric_index: f.fabric_index,
                fabric_id: f.fabric_id,
                node_id: f.node_id,
                vendor_id: f.vendor_id,
                label: f.label,
                is_local_admin: f.is_local_admin,
            })
            .collect();
        return Ok(Json(MatterFabricsResponse { fabrics }));
    }
    Err(ApiError::Unavailable(
        "Persistent Matter administrator is not ready".into(),
    ))
}

pub async fn open_enhanced_commissioning_window(
    State(state): State<AppState>,
    Json(request): Json<CommissioningWindowRequest>,
) -> Result<Json<CommissioningWindowResponse>, ApiError> {
    #[cfg(not(feature = "matter"))]
    let _ = &state;
    let timeout_secs = request.timeout_secs.unwrap_or(300);
    if !(60..=900).contains(&timeout_secs) {
        return Err(ApiError::BadRequest(
            "Enhanced Commissioning timeout must be between 60 and 900 seconds".into(),
        ));
    }
    #[cfg(feature = "matter")]
    if let Some(admin) = state.matter_admin.read().await.clone() {
        let data = admin
            .open_enhanced_commissioning_window(timeout_secs)
            .await
            .map_err(ApiError::Unavailable)?;
        let qr_svg = if data.qr_payload.is_empty() {
            None
        } else {
            Some(render_commissioning_qr(&data.qr_payload)?)
        };
        return Ok(Json(CommissioningWindowResponse {
            active: true,
            timeout_secs,
            manual_code: Some(data.manual_code),
            qr_payload: if data.qr_payload.is_empty() {
                None
            } else {
                Some(data.qr_payload)
            },
            qr_svg,
        }));
    }
    Err(ApiError::Unavailable(
        "Persistent Matter administrator is not ready".into(),
    ))
}

pub async fn revoke_enhanced_commissioning(
    State(state): State<AppState>,
) -> Result<Json<CommissioningWindowResponse>, ApiError> {
    #[cfg(not(feature = "matter"))]
    let _ = &state;
    #[cfg(feature = "matter")]
    if let Some(admin) = state.matter_admin.read().await.clone() {
        admin
            .revoke_commissioning()
            .await
            .map_err(ApiError::Unavailable)?;
        return Ok(Json(CommissioningWindowResponse {
            active: false,
            timeout_secs: 0,
            manual_code: None,
            qr_payload: None,
            qr_svg: None,
        }));
    }
    Err(ApiError::Unavailable(
        "Persistent Matter administrator is not ready".into(),
    ))
}

pub async fn remove_fabric(
    State(state): State<AppState>,
    Path(fabric_index): Path<u8>,
) -> Result<Json<MatterFabricsResponse>, ApiError> {
    #[cfg(not(feature = "matter"))]
    let _ = (&state, fabric_index);
    #[cfg(feature = "matter")]
    if let Some(admin) = state.matter_admin.read().await.clone() {
        admin
            .remove_fabric(fabric_index)
            .await
            .map_err(ApiError::Unavailable)?;
        let fabrics = admin
            .list_fabrics()
            .await
            .map_err(ApiError::Unavailable)?
            .into_iter()
            .map(|f| MatterFabricSummaryResponse {
                fabric_index: f.fabric_index,
                fabric_id: f.fabric_id,
                node_id: f.node_id,
                vendor_id: f.vendor_id,
                label: f.label,
                is_local_admin: f.is_local_admin,
            })
            .collect();
        return Ok(Json(MatterFabricsResponse { fabrics }));
    }
    Err(ApiError::Unavailable(
        "Persistent Matter administrator is not ready".into(),
    ))
}

fn valid_fabric_reset_confirmation(value: &str) -> bool {
    value == "RESET_ALL_FABRICS"
}

#[derive(Debug, Deserialize)]
pub struct MatterFabricResetRequest {
    pub confirmation: String,
}

pub async fn reset_all_fabrics(
    State(state): State<AppState>,
    Json(request): Json<MatterFabricResetRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    #[cfg(not(feature = "matter"))]
    let _ = &state;
    if !valid_fabric_reset_confirmation(&request.confirmation) {
        return Err(ApiError::BadRequest(
            "Explicit confirmation RESET_ALL_FABRICS is required".into(),
        ));
    }
    #[cfg(feature = "matter")]
    if let Some(admin) = state.matter_admin.read().await.clone() {
        admin
            .reset_all_fabrics()
            .await
            .map_err(ApiError::Unavailable)?;
        return Ok(Json(
            serde_json::json!({"success": true, "message": "All external Matter Fabrics were removed; WallVision was recommissioned as the local administrator."}),
        ));
    }
    Err(ApiError::Unavailable(
        "Persistent Matter administrator is not ready".into(),
    ))
}

#[cfg(test)]
mod reset_confirmation_tests {
    use super::valid_fabric_reset_confirmation;

    #[test]
    fn reset_requires_the_exact_confirmation_phrase() {
        assert!(valid_fabric_reset_confirmation("RESET_ALL_FABRICS"));
        assert!(!valid_fabric_reset_confirmation("reset_all_fabrics"));
        assert!(!valid_fabric_reset_confirmation("RESET_ALL_FABRICS "));
        assert!(!valid_fabric_reset_confirmation("yes"));
    }
}

#[cfg(all(test, feature = "matter"))]
mod tests {
    use super::render_commissioning_qr;

    #[test]
    fn commissioning_qr_is_a_standalone_svg() {
        let svg = render_commissioning_qr("MT:TEST-MATTER-ONBOARDING")
            .expect("test payload should fit in a QR code");
        assert!(svg.starts_with("<svg "));
        assert!(svg.contains("viewBox="));
        assert!(svg.contains("<path "));
        assert!(svg.contains("fill=\"white\""));
        assert!(svg.contains("fill=\"black\""));
    }
}
