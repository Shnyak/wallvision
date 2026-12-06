// SPDX-License-Identifier: GPL-3.0-or-later
//! Matter Bridge settings and runtime status endpoints.

use axum::extract::State;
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
        let closed = control
            .close_commissioning_window()
            .await
            .map_err(ApiError::Unavailable)?;
        return Ok(Json(CommissioningWindowResponse {
            active: !closed,
            timeout_secs: 0,
            manual_code: None,
            qr_payload: None,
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
