// SPDX-License-Identifier: GPL-3.0-or-later
//! Portable encrypted configuration backup endpoints.

use axum::{
    body::Bytes,
    extract::{Json, State},
    http::HeaderMap,
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
};
use openssl::base64::decode_block;
use serde::Deserialize;

use crate::{
    config::Config,
    http_api::{auth::authorize, errors::ApiError, state::AppState},
};

#[derive(Deserialize)]
pub struct BackupPassphrase {
    passphrase: String,
}

#[derive(Deserialize)]
pub struct BackupRestoreRequest {
    passphrase: String,
    backup_base64: String,
}

fn prevent_backup_caching(response: &mut Response) {
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, private"),
    );
    response
        .headers_mut()
        .insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
}

pub async fn export_backup(
    headers: HeaderMap,
    State(state): State<AppState>,
    Json(input): Json<BackupPassphrase>,
) -> Result<Response, ApiError> {
    authorize(&headers)?;
    if !(12..=1024).contains(&input.passphrase.len()) {
        return Err(ApiError::bad_request(
            "backup passphrase must contain 12-1024 bytes",
        ));
    }
    let _config_guard = state.config_update_lock.lock().await;
    let path = state.config_path.as_str().to_string();
    let passphrase = input.passphrase;
    let backup =
        tokio::task::spawn_blocking(move || Config::create_encrypted_backup(&path, &passphrase))
            .await
            .map_err(|error| ApiError::Internal(error.to_string()))??;

    let mut response = (StatusCode::OK, Bytes::from(backup)).into_response();
    prevent_backup_caching(&mut response);
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    response.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment; filename=wallvision-backup.wvb"),
    );
    Ok(response)
}

pub async fn restore_backup(
    headers: HeaderMap,
    State(state): State<AppState>,
    Json(input): Json<BackupRestoreRequest>,
) -> Result<Response, ApiError> {
    authorize(&headers)?;
    if !(12..=1024).contains(&input.passphrase.len()) {
        return Err(ApiError::bad_request(
            "backup passphrase must contain 12-1024 bytes",
        ));
    }
    if input.backup_base64.len() > 23 * 1024 * 1024 {
        return Err(ApiError::bad_request("backup file is too large"));
    }
    let backup = decode_block(&input.backup_base64)
        .map_err(|_| ApiError::bad_request("backup file is not valid base64"))?;
    let _config_guard = state.config_update_lock.lock().await;
    let path = state.config_path.as_str().to_string();
    let passphrase = input.passphrase;
    tokio::task::spawn_blocking(move || {
        Config::restore_encrypted_backup(&path, &backup, &passphrase)
    })
    .await
    .map_err(|error| ApiError::Internal(error.to_string()))??;

    let mut response =
        Json(serde_json::json!({"ok": true, "restart_required": true})).into_response();
    prevent_backup_caching(&mut response);
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_responses_are_never_cacheable() {
        let mut response = StatusCode::OK.into_response();
        prevent_backup_caching(&mut response);
        assert_eq!(
            response.headers()[header::CACHE_CONTROL],
            "no-store, private"
        );
        assert_eq!(response.headers()[header::PRAGMA], "no-cache");
    }
}
