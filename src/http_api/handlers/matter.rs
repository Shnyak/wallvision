// SPDX-License-Identifier: GPL-3.0-or-later
//! Matter Bridge settings and runtime status endpoints.

use axum::extract::State;
use axum::Json;
use serde::Serialize;

use crate::config::MatterSettings;
use crate::http_api::errors::ApiError;
use crate::http_api::state::AppState;

#[derive(Debug, Serialize)]
pub struct MatterSettingsUpdateResponse {
    pub settings: MatterSettings,
    pub restart_required: bool,
    pub restart_available: bool,
}

#[derive(Debug, Serialize)]
pub struct MatterStatusResponse {
    pub available: bool,
    pub enabled: bool,
    pub development_credentials: bool,
    pub network_interface: Option<String>,
    pub runtime: String,
    pub restart_required: bool,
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
