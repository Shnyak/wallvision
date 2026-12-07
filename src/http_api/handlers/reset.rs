// SPDX-License-Identifier: GPL-3.0-or-later
//! Deliberate factory reset for a forgotten Web Manager password.
use axum::{
    extract::{Json, State},
    http::HeaderMap,
};
use serde::Deserialize;

use crate::{
    config::Config,
    http_api::{
        auth,
        errors::ApiError,
        state::{AppState, WallCommand, WallState},
    },
};

const RESET_CONFIRMATION: &str = "СБРОСИТЬ WALLVISION";

#[derive(Debug, Deserialize)]
pub struct ResetRequest {
    confirmation: String,
}

fn validate_confirmation(value: &str) -> Result<(), ApiError> {
    if value == RESET_CONFIRMATION {
        Ok(())
    } else {
        Err(ApiError::bad_request(
            "type the exact confirmation phrase to reset WallVision",
        ))
    }
}

/// Reset WallVision-owned application data without changing NetworkManager,
/// DHCP, interface addresses, routes, or other Raspberry Pi OS networking.
pub async fn reset_configuration(
    _headers: HeaderMap,
    State(state): State<AppState>,
    Json(input): Json<ResetRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    validate_confirmation(&input.confirmation)?;

    let _config_guard = state.config_update_lock.lock().await;
    let empty = Config::default();

    // Remove the password first. If persisting the empty configuration then
    // fails, a reload still allows first-run setup without losing the old YAML.
    auth::clear_master_password().map_err(ApiError::Internal)?;
    state.persist_config(&empty)?;

    // Stop decoders and clear the live camera/panel registries before
    // publishing the empty configuration. OS-level network settings are
    // deliberately outside the WallVision configuration and remain intact.
    state.manager.reset_to_empty().await;
    state.feeds_pool.clear_all().await;
    state.panels.write().await.clear();
    *state.active_panel.write().await = String::new();
    *state.settings.write().await = empty.display.clone();
    *state.wall_state.write().await = WallState::default();
    state.publish_config(empty).await;

    let _ = state.command_tx.send(WallCommand::ReloadConfig).await;

    Ok(Json(serde_json::json!({
        "ok": true,
        "first_run": true,
        "network_settings_preserved": true
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn factory_reset_requires_exact_typed_confirmation() {
        assert!(validate_confirmation(RESET_CONFIRMATION).is_ok());
        assert!(validate_confirmation("reset wallvision").is_err());
        assert!(validate_confirmation("СБРОСИТЬ WALLVISION ").is_err());
        assert!(validate_confirmation("").is_err());
    }
}
