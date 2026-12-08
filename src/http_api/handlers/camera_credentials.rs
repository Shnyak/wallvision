// SPDX-License-Identifier: GPL-3.0-or-later
//! Encrypted reusable camera/NVR credential profiles.
use axum::{
    extract::{Path, State},
    http::{header, HeaderValue, StatusCode},
    response::IntoResponse,
    Json,
};
use serde::{Deserialize, Serialize};

use crate::{
    config::{CameraCredentialProfile, Config},
    http_api::{auth::authorize, errors::ApiError, state::AppState},
};

#[derive(Debug, Deserialize)]
pub struct CredentialProfileInput {
    pub name: String,
    #[serde(default)]
    pub username: String,
    pub password: String,
}

#[derive(Debug, Serialize)]
pub struct CredentialProfileSummary {
    pub id: String,
    pub name: String,
    pub username: String,
    pub has_password: bool,
}

fn summaries(config: &Config) -> Vec<CredentialProfileSummary> {
    let mut profiles = config
        .credential_profiles
        .iter()
        .map(|(id, profile)| CredentialProfileSummary {
            id: id.clone(),
            name: profile.name.clone(),
            username: profile.username.clone(),
            has_password: !profile.password.is_empty(),
        })
        .collect::<Vec<_>>();
    profiles.sort_by(|left, right| left.name.to_lowercase().cmp(&right.name.to_lowercase()));
    profiles
}

fn validate_input(input: &CredentialProfileInput) -> Result<(), ApiError> {
    if input.name.trim().is_empty() || input.name.len() > 64 {
        return Err(ApiError::bad_request(
            "profile name must contain 1-64 characters",
        ));
    }
    if input.username.len() > 256 || input.password.is_empty() || input.password.len() > 1024 {
        return Err(ApiError::bad_request(
            "username must be at most 256 characters and password must contain 1-1024 characters",
        ));
    }
    Ok(())
}

pub async fn list(
    headers: axum::http::HeaderMap,
    State(state): State<AppState>,
) -> Result<Json<Vec<CredentialProfileSummary>>, ApiError> {
    // Profile summaries contain no password. The API middleware still
    // enforces same-origin requests for browser mutations.
    let _ = headers;
    let config = state.config.read().await;
    Ok(Json(summaries(&config)))
}

pub async fn create(
    headers: axum::http::HeaderMap,
    State(state): State<AppState>,
    Json(input): Json<CredentialProfileInput>,
) -> Result<(StatusCode, Json<CredentialProfileSummary>), ApiError> {
    authorize(&headers)?;
    validate_input(&input)?;
    let _guard = state.config_update_lock.lock().await;
    let mut candidate = state.config.read().await.clone();
    if candidate
        .credential_profiles
        .values()
        .any(|profile| profile.name.eq_ignore_ascii_case(input.name.trim()))
    {
        return Err(ApiError::conflict(
            "a credential profile with this name already exists",
        ));
    }
    let id = uuid::Uuid::new_v4().simple().to_string();
    candidate.credential_profiles.insert(
        id.clone(),
        CameraCredentialProfile {
            name: input.name.trim().to_string(),
            username: input.username,
            password: input.password,
        },
    );
    candidate.validate()?;
    state.persist_config(&candidate)?;
    state.publish_config(candidate.clone()).await;
    let profile = candidate
        .credential_profiles
        .get(&id)
        .expect("profile inserted");
    Ok((
        StatusCode::CREATED,
        Json(CredentialProfileSummary {
            id,
            name: profile.name.clone(),
            username: profile.username.clone(),
            has_password: true,
        }),
    ))
}

pub async fn get(
    headers: axum::http::HeaderMap,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<axum::response::Response, ApiError> {
    authorize(&headers)?;
    let config = state.config.read().await;
    let profile = config
        .credential_profiles
        .get(&id)
        .ok_or_else(|| ApiError::not_found("credential profile not found"))?;
    let mut response = Json(serde_json::json!({
        "id": id,
        "name": profile.name,
        "username": profile.username,
        "password": profile.password
    }))
    .into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, private"),
    );
    Ok(response)
}

pub async fn update(
    headers: axum::http::HeaderMap,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<CredentialProfileInput>,
) -> Result<Json<CredentialProfileSummary>, ApiError> {
    authorize(&headers)?;
    validate_input(&input)?;
    let _guard = state.config_update_lock.lock().await;
    let mut candidate = state.config.read().await.clone();
    if candidate
        .credential_profiles
        .iter()
        .any(|(other_id, profile)| {
            other_id != &id && profile.name.eq_ignore_ascii_case(input.name.trim())
        })
    {
        return Err(ApiError::conflict(
            "a credential profile with this name already exists",
        ));
    }
    let profile = candidate
        .credential_profiles
        .get_mut(&id)
        .ok_or_else(|| ApiError::not_found("credential profile not found"))?;
    profile.name = input.name.trim().to_string();
    profile.username = input.username;
    profile.password = input.password;
    candidate.validate()?;
    state.persist_config(&candidate)?;
    state.publish_config(candidate.clone()).await;
    let profile = candidate
        .credential_profiles
        .get(&id)
        .expect("profile updated");
    Ok(Json(CredentialProfileSummary {
        id,
        name: profile.name.clone(),
        username: profile.username.clone(),
        has_password: true,
    }))
}

pub async fn delete(
    headers: axum::http::HeaderMap,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authorize(&headers)?;
    let _guard = state.config_update_lock.lock().await;
    let mut candidate = state.config.read().await.clone();
    if candidate.credential_profiles.remove(&id).is_none() {
        return Err(ApiError::not_found("credential profile not found"));
    }
    candidate.validate()?;
    state.persist_config(&candidate)?;
    state.publish_config(candidate).await;
    Ok(Json(serde_json::json!({ "ok": true })))
}
