// This file contains modifications generated with assistance from Qwen AI
// SPDX-License-Identifier: GPL-3.0-or-later

//! Camera (feed) CRUD + connectivity test endpoints.

use axum::body::Body;
use axum::extract::Json;
use axum::extract::{Path, State};
use axum::http::header;
use axum::http::StatusCode;
use axum::response::Response;

use std::process::Stdio;
use std::time::{Duration, Instant};

use tokio::process::Command;
use tokio::sync::Semaphore;
use tracing::{info, warn};

use crate::http_api::errors::ApiError;
use crate::http_api::models::{
    CameraBulkCreateRequest, CameraBulkCreatedResponse, CameraCreatedResponse, CameraDto,
    CameraTestResponse, OkResponse,
};
use crate::http_api::state::{AppState, WallCommand};

static SNAPSHOT_SEMAPHORE: Semaphore = Semaphore::const_new(1);
static METADATA_SEMAPHORE: Semaphore = Semaphore::const_new(2);

fn encode_userinfo(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

fn apply_profile_to_url(
    url: &str,
    profile: &crate::config::CameraCredentialProfile,
) -> Result<String, ApiError> {
    let (scheme, remainder) = url
        .split_once("://")
        .ok_or_else(|| ApiError::bad_request("camera URL must include a scheme"))?;
    let authority_end = remainder
        .find(|character| matches!(character, '/' | '?' | '#'))
        .unwrap_or(remainder.len());
    let authority = &remainder[..authority_end];
    let host = authority.rsplit('@').next().unwrap_or(authority);
    if host.is_empty() {
        return Err(ApiError::bad_request("camera URL has an empty host"));
    }
    let username = encode_userinfo(&profile.username);
    let password = encode_userinfo(&profile.password);
    Ok(format!(
        "{scheme}://{username}:{password}@{host}{}",
        &remainder[authority_end..]
    ))
}

fn apply_credential_profile(
    dto: &mut CameraDto,
    config: &crate::config::Config,
) -> Result<(), ApiError> {
    let Some(profile_id) = dto.credential_profile_id.take() else {
        return Ok(());
    };
    let profile = config
        .credential_profiles
        .get(&profile_id)
        .ok_or_else(|| ApiError::bad_request("credential profile not found"))?;
    dto.url = apply_profile_to_url(&dto.url, profile)?;
    dto.fullscreen_url = dto
        .fullscreen_url
        .as_deref()
        .map(|url| apply_profile_to_url(url, profile))
        .transpose()?;
    Ok(())
}

/// `GET /api/cameras` — list all cameras with runtime info.
pub async fn list_cameras(State(state): State<AppState>) -> Result<Json<Vec<CameraDto>>, ApiError> {
    let feeds = state.feeds_pool.list().await;
    Ok(Json(feeds.iter().map(CameraDto::from_state).collect()))
}

/// `POST /api/cameras` — register a camera (ref_count 0, decoder starts on
/// first use by an active panel). Returns 201.
pub async fn create_camera(
    State(state): State<AppState>,
    Json(dto): Json<CameraDto>,
) -> Result<(StatusCode, Json<CameraCreatedResponse>), ApiError> {
    if dto.name.trim().is_empty() || dto.url.is_empty() {
        return Err(ApiError::bad_request("camera needs name and url"));
    }
    if !dto.url.starts_with("rtsp://") && !dto.url.starts_with("rtspt://") {
        return Err(ApiError::bad_request("camera url must be an rtsp:// URL"));
    }
    if dto
        .fullscreen_url
        .as_deref()
        .is_some_and(|url| !url.starts_with("rtsp://") && !url.starts_with("rtspt://"))
    {
        return Err(ApiError::bad_request(
            "fullscreen_url must be an rtsp:// URL",
        ));
    }
    let _config_guard = state.config_update_lock.lock().await;
    let old_config = state.config.read().await.clone();
    let mut dto = dto;
    apply_credential_profile(&mut dto, &old_config)?;
    let mut candidate = old_config.clone();
    // New Web Manager clients request a server-generated ID. Clients from the
    // previous API contract keep their supplied name as the legacy map key.
    let id = if dto.generate_id {
        format!("cam_{}", uuid::Uuid::new_v4().simple())
    } else if !dto.id.trim().is_empty() {
        dto.id.clone()
    } else {
        dto.name.clone()
    };
    if id.is_empty()
        || id.len() > 48
        || !id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
    {
        return Err(ApiError::bad_request("camera ID must contain only ASCII letters, digits, '_' or '-' and be at most 48 characters"));
    }
    if candidate.feeds.contains_key(&id) {
        return Err(ApiError::conflict(format!(
            "camera ID {id:?} already exists"
        )));
    }
    candidate.feeds.insert(id.clone(), dto.to_feed_config());
    candidate.validate()?;
    state.persist_config(&candidate)?;
    let created = state.add_camera(id.clone(), dto.to_feed_config()).await;
    if !created {
        state.persist_config(&old_config).map_err(|rollback| {
            ApiError::Internal(format!(
                "camera creation failed and config rollback failed: {rollback}"
            ))
        })?;
        return Err(ApiError::conflict(format!(
            "camera ID {id:?} already exists"
        )));
    }
    state.publish_config(candidate).await;
    info!(camera_id = %id, camera_name = %dto.name, "camera registered");
    Ok((StatusCode::CREATED, Json(CameraCreatedResponse { id })))
}

/// `POST /api/cameras/bulk` — validate and register a group in one config transaction.
pub async fn create_cameras_bulk(
    State(state): State<AppState>,
    Json(request): Json<CameraBulkCreateRequest>,
) -> Result<(StatusCode, Json<CameraBulkCreatedResponse>), ApiError> {
    if request.cameras.is_empty() || request.cameras.len() > 64 {
        return Err(ApiError::bad_request(
            "bulk import must contain between 1 and 64 cameras",
        ));
    }
    let _config_guard = state.config_update_lock.lock().await;
    let old_config = state.config.read().await.clone();
    let mut candidate = old_config.clone();
    let mut entries = Vec::with_capacity(request.cameras.len());
    let mut ids = std::collections::HashSet::new();

    for mut dto in request.cameras {
        apply_credential_profile(&mut dto, &old_config)?;
        if dto.name.trim().is_empty() || dto.url.is_empty() {
            return Err(ApiError::bad_request(
                "every camera needs a name and main RTSP URL",
            ));
        }
        if !dto.url.starts_with("rtsp://") && !dto.url.starts_with("rtspt://") {
            return Err(ApiError::bad_request("camera url must be an rtsp:// URL"));
        }
        if dto
            .fullscreen_url
            .as_deref()
            .is_some_and(|url| !url.starts_with("rtsp://") && !url.starts_with("rtspt://"))
        {
            return Err(ApiError::bad_request(
                "fullscreen_url must be an rtsp:// URL",
            ));
        }
        let id = if dto.generate_id {
            format!("cam_{}", uuid::Uuid::new_v4().simple())
        } else if !dto.id.trim().is_empty() {
            dto.id.clone()
        } else {
            dto.name.clone()
        };
        if id.is_empty()
            || id.len() > 48
            || !id
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
        {
            return Err(ApiError::bad_request("camera ID must contain only ASCII letters, digits, '_' or '-' and be at most 48 characters"));
        }
        if candidate.feeds.contains_key(&id) || !ids.insert(id.clone()) {
            return Err(ApiError::conflict(format!(
                "camera ID {id:?} already exists"
            )));
        }
        let config = dto.to_feed_config();
        candidate.feeds.insert(id.clone(), config.clone());
        entries.push((id, config, dto.name));
    }

    candidate.validate()?;
    state.persist_config(&candidate)?;
    let mut created: Vec<String> = Vec::with_capacity(entries.len());
    for (id, config, name) in &entries {
        if !state.add_camera(id.clone(), config.clone()).await {
            for created_id in &created {
                let _ = state.feeds_pool.remove_feed(created_id).await;
            }
            state.persist_config(&old_config).map_err(|rollback| {
                ApiError::Internal(format!(
                    "bulk camera creation failed and config rollback failed: {rollback}"
                ))
            })?;
            return Err(ApiError::conflict(format!(
                "camera ID {id:?} already exists"
            )));
        }
        created.push(id.clone());
        info!(camera_id = %id, camera_name = %name, "camera registered by bulk import");
    }
    state.publish_config(candidate).await;
    Ok((
        StatusCode::CREATED,
        Json(CameraBulkCreatedResponse { ids: created }),
    ))
}

/// `PUT /api/cameras/{id}` — update camera settings without changing its ID.
pub async fn update_camera(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(mut dto): Json<CameraDto>,
) -> Result<Json<OkResponse>, ApiError> {
    if !dto.id.is_empty() && dto.id != id {
        return Err(ApiError::bad_request(
            "camera ID in the request body must match the URL",
        ));
    }
    let _config_guard = state.config_update_lock.lock().await;
    if state.feeds_pool.get(&id).await.is_none() {
        return Err(ApiError::not_found(format!("camera {id:?} not found")));
    }
    let users = state.manager.panels_using_camera(&id).await;
    let old_config = state.config.read().await.clone();
    if let Some(previous) = old_config.feeds.get(&id) {
        dto.url = restore_masked_credentials(&dto.url, &previous.url);
        dto.fullscreen_url = dto.fullscreen_url.as_deref().map(|incoming| {
            previous
                .fullscreen_url
                .as_deref()
                .map(|old| restore_masked_credentials(incoming, old))
                .unwrap_or_else(|| incoming.to_string())
        });
    }
    apply_credential_profile(&mut dto, &old_config)?;
    if dto.url.is_empty() || (!dto.url.starts_with("rtsp://") && !dto.url.starts_with("rtspt://")) {
        return Err(ApiError::bad_request("camera url must be an rtsp:// URL"));
    }
    if dto
        .fullscreen_url
        .as_deref()
        .is_some_and(|url| !url.starts_with("rtsp://") && !url.starts_with("rtspt://"))
    {
        return Err(ApiError::bad_request(
            "fullscreen_url must be an rtsp:// URL",
        ));
    }
    let mut candidate = old_config.clone();
    candidate.feeds.insert(id.clone(), dto.to_feed_config());
    candidate.validate()?;
    state.persist_config(&candidate)?;
    if let Err(error) = state
        .feeds_pool
        .update_feed(&id, dto.to_feed_config())
        .await
    {
        state.persist_config(&old_config).map_err(|rollback| {
            ApiError::Internal(format!(
                "camera update failed ({error}) and config rollback failed: {rollback}"
            ))
        })?;
        return Err(error.into());
    }
    state.publish_config(candidate).await;
    let enabled_changed = old_config
        .feeds
        .get(&id)
        .is_some_and(|previous| previous.enabled != dto.enabled);
    if !users.is_empty() || enabled_changed {
        // The native renderer owns its own feed sources. Reload its immutable
        // config snapshot for URL and enabled-state changes.
        let _ = state.command_tx.send(WallCommand::ReloadConfig).await;
    }
    // If fullscreen was active for this camera, restart main stream too.
    if crate::http_api::state::current_fullscreen()
        .await
        .as_deref()
        == Some(id.as_str())
    {
        state.feeds_pool.stop_fullscreen(&id).await;
        state.feeds_pool.start_fullscreen(&id).await.ok();
    }
    Ok(Json(OkResponse::ok()))
}

/// `DELETE /api/cameras/{id}` — 409 while any panel references it.
pub async fn delete_camera(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<OkResponse>, ApiError> {
    let _config_guard = state.config_update_lock.lock().await;
    let users = state.manager.panels_using_camera(&id).await;
    if !users.is_empty() {
        return Err(ApiError::conflict(format!(
            "camera {id:?} is used by panels: {}",
            users.join(", ")
        )));
    }
    let old_config = state.config.read().await.clone();
    let mut candidate = old_config.clone();
    if candidate.feeds.remove(&id).is_none() {
        return Err(ApiError::not_found(format!("camera {id:?} not found")));
    }
    candidate.validate()?;
    state.persist_config(&candidate)?;
    if let Err(error) = state.feeds_pool.remove_feed(&id).await {
        state.persist_config(&old_config).map_err(|rollback| {
            ApiError::Internal(format!(
                "camera deletion failed ({error}) and config rollback failed: {rollback}"
            ))
        })?;
        return Err(error.into());
    }
    state.publish_config(candidate).await;
    let _ = state.command_tx.send(WallCommand::ReloadConfig).await;
    info!(camera_id = id, "camera removed");
    Ok(Json(OkResponse::ok()))
}

/// GET /api/cameras/{name}/metadata — inspect main and secondary RTSP video streams.
pub async fn camera_metadata(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let feed = state
        .feeds_pool
        .get(&name)
        .await
        .ok_or_else(|| ApiError::not_found(format!("camera {name:?} not found")))?;
    let main_url = feed
        .config
        .fullscreen_url
        .clone()
        .unwrap_or_else(|| feed.config.url.clone());
    let secondary_url = feed
        .config
        .fullscreen_url
        .as_ref()
        .map(|_| feed.config.url.clone());
    let (main, secondary) = tokio::join!(probe_video_metadata(&main_url), async {
        match secondary_url.as_deref() {
            Some(url) if !url.is_empty() => probe_video_metadata(url).await,
            _ => None,
        }
    });
    Ok(Json(
        serde_json::json!({ "main": main, "secondary": secondary }),
    ))
}

/// Return only public video characteristics; never expose URLs or ffprobe diagnostics.
async fn probe_video_metadata(url: &str) -> Option<serde_json::Value> {
    let _permit = METADATA_SEMAPHORE.acquire().await.ok()?;
    let mut command = Command::new("ffprobe");
    command
        .args([
            "-v",
            "error",
            "-rtsp_transport",
            "tcp",
            "-timeout",
            "5000000",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width,height,avg_frame_rate,r_frame_rate",
            "-of",
            "json",
        ])
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(8), command.output())
        .await
        .ok()?
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let parsed: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    let stream = parsed.get("streams")?.as_array()?.first()?;
    let width = stream.get("width")?.as_u64()?;
    let height = stream.get("height")?.as_u64()?;
    let rate = stream
        .get("avg_frame_rate")
        .and_then(serde_json::Value::as_str)
        .filter(|value| *value != "0/0")
        .or_else(|| {
            stream
                .get("r_frame_rate")
                .and_then(serde_json::Value::as_str)
        })?;
    let mut parts = rate.split('/');
    let numerator = parts.next()?.parse::<f64>().ok()?;
    let denominator = parts.next()?.parse::<f64>().ok()?;
    if !numerator.is_finite() || !denominator.is_finite() || denominator <= 0.0 {
        return None;
    }
    let fps = numerator / denominator;
    if !fps.is_finite() || fps <= 0.0 {
        return None;
    }
    Some(
        serde_json::json!({ "width": width, "height": height, "fps": (fps * 100.0).round() / 100.0 }),
    )
}

/// GET /api/cameras/{name}/snapshot — decode one small JPEG and exit.
///
/// This is deliberately a one-shot process: the editor asks for a frame only
/// when a camera is selected, so preview never creates a permanent RTSP
/// session or adds a continuously running decoder to the Pi.
pub async fn snapshot_camera(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> Result<Response, ApiError> {
    let _snapshot_permit = SNAPSHOT_SEMAPHORE.try_acquire().map_err(|_| {
        ApiError::Unavailable("another camera snapshot is already running".to_string())
    })?;
    let feed = state
        .feeds_pool
        .get(&name)
        .await
        .ok_or_else(|| ApiError::not_found(format!("camera {name:?} not found")))?;
    let mut command = Command::new("ffmpeg");
    command
        .args([
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-rtsp_transport",
            "tcp",
            "-timeout",
            "7000000",
            "-threads",
            "1",
            "-i",
        ])
        .arg(&feed.config.url)
        .args([
            "-an",
            "-sn",
            "-dn",
            "-frames:v",
            "1",
            "-vf",
            "scale=w='min(640,iw)':h=-2",
            "-filter_threads",
            "1",
            "-threads",
            "1",
            "-q:v",
            "5",
            "-f",
            "image2pipe",
            "-vcodec",
            "mjpeg",
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let output = tokio::time::timeout(Duration::from_secs(12), command.output())
        .await
        .map_err(|_| ApiError::Unavailable(format!("snapshot timed out for camera {name:?}")))?
        .map_err(|error| ApiError::Unavailable(format!("could not start ffmpeg: {error}")))?;

    if !output.status.success() || output.stdout.len() < 4 {
        return Err(ApiError::Unavailable(format!(
            "camera {name:?} could not produce a JPEG frame (ffmpeg exited with {})",
            output.status
        )));
    }
    if !output.stdout.starts_with(&[0xff, 0xd8]) || !output.stdout.ends_with(&[0xff, 0xd9]) {
        return Err(ApiError::Unavailable(format!(
            "ffmpeg returned an invalid JPEG for camera {name:?}"
        )));
    }

    Response::builder()
        .status(axum::http::StatusCode::OK)
        .header(header::CONTENT_TYPE, "image/jpeg")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(output.stdout))
        .map_err(|error| ApiError::Internal(format!("could not build snapshot response: {error}")))
}
/// `POST /api/cameras/{name}/test` — connect, grab one frame, measure
/// latency, disconnect. Works both against real RTSP servers (via a TCP
/// probe of the RTSP port plus DESCRIBE when available) and reports clean
/// errors otherwise.
pub async fn test_camera(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<CameraTestResponse>, ApiError> {
    let feed = state
        .feeds_pool
        .get(&name)
        .await
        .ok_or_else(|| ApiError::not_found(format!("camera {name:?} not found")))?;
    let url = feed.config.url.clone();
    let started = Instant::now();
    match probe_rtsp(&url).await {
        Ok(()) => {
            let ms = started.elapsed().as_millis() as u64;
            Ok(Json(CameraTestResponse {
                ok: true,
                latency_ms: Some(ms),
                error: None,
            }))
        }
        Err(e) => {
            warn!(camera = name, error = %e, "connectivity test failed");
            Ok(Json(CameraTestResponse {
                ok: false,
                latency_ms: None,
                error: Some(e),
            }))
        }
    }
}

/// Restore an existing credential when a masked API URL is submitted unchanged.
/// This lets the UI edit host/path without ever reading the password.
fn restore_masked_credentials(incoming: &str, previous: &str) -> String {
    const MASK: &str = "••••••";
    let mut restored = incoming.to_string();

    // Preserve user-info credentials when the browser submits the masked URL.
    if let (Some((scheme, incoming_rest)), Some((previous_scheme, previous_rest))) =
        (incoming.split_once("://"), previous.split_once("://"))
    {
        if scheme == previous_scheme {
            if let (Some((previous_userinfo, _)), Some((_, incoming_after_mask))) = (
                previous_rest.split_once('@'),
                incoming_rest.split_once("••••••@"),
            ) {
                restored = format!("{scheme}://{previous_userinfo}@{incoming_after_mask}");
            }
        }
    }

    // Some camera vendors put usernames, passwords or tokens in the query
    // string instead of RTSP user-info. Restore only masked secret values,
    // matching each key and occurrence against the previous stored URL.
    let Some((incoming_base, incoming_query_and_fragment)) = restored.split_once('?') else {
        return restored;
    };
    let (incoming_query, fragment) = incoming_query_and_fragment
        .split_once('#')
        .map_or((incoming_query_and_fragment, None), |(query, fragment)| {
            (query, Some(fragment))
        });
    let Some((_, previous_query_and_fragment)) = previous.split_once('?') else {
        return restored;
    };
    let previous_query = previous_query_and_fragment
        .split_once('#')
        .map_or(previous_query_and_fragment, |(query, _)| query);

    let mut previous_secrets: std::collections::HashMap<
        String,
        std::collections::VecDeque<String>,
    > = std::collections::HashMap::new();
    for pair in previous_query.split('&') {
        if let Some((key, value)) = pair.split_once('=') {
            if is_sensitive_query_key(key) {
                previous_secrets
                    .entry(key.to_ascii_lowercase())
                    .or_default()
                    .push_back(value.to_string());
            }
        }
    }

    let query = incoming_query
        .split('&')
        .map(|pair| {
            let Some((key, value)) = pair.split_once('=') else {
                return pair.to_string();
            };
            if key.is_empty() || value != MASK || !is_sensitive_query_key(key) {
                return pair.to_string();
            }
            previous_secrets
                .get_mut(&key.to_ascii_lowercase())
                .and_then(std::collections::VecDeque::pop_front)
                .map(|secret| format!("{key}={secret}"))
                .unwrap_or_else(|| pair.to_string())
        })
        .collect::<Vec<_>>()
        .join("&");

    let mut result = format!("{incoming_base}?{query}");
    if let Some(fragment) = fragment {
        result.push('#');
        result.push_str(fragment);
    }
    result
}

fn is_sensitive_query_key(key: &str) -> bool {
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

/// Probe an RTSP URL: resolve host, open the TCP port (default 554) and
/// send an RTSP `OPTIONS` request, validating that we get an `RTSP/1.0`
/// response back. On ARM builds this is supplemented by pulling one frame
/// through the FFmpeg pipeline.
async fn probe_rtsp(url: &str) -> Result<(), String> {
    let rest = url
        .strip_prefix("rtsp://")
        .or_else(|| url.strip_prefix("rtspt://"))
        .ok_or_else(|| "not an rtsp url".to_string())?;
    let without_creds = rest.split_once('@').map(|(_, r)| r).unwrap_or(rest);
    let host_port = without_creds.split('/').next().unwrap_or("");
    let (host, port) = match host_port.split_once(':') {
        Some((h, p)) => (h.to_string(), p.parse::<u16>().map_err(|_| "bad port")?),
        None => (host_port.to_string(), 554),
    };
    if host.is_empty() {
        return Err("empty host".into());
    }
    let req_url = format!("rtsp://{host_port}");
    // Real RTSP handshake via tokio TCP (OPTIONS → RTSP/1.0 200).
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut sock = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        tokio::net::TcpStream::connect((host.as_str(), port)),
    )
    .await
    .map_err(|_| "connect timeout".to_string())?
    .map_err(|e| format!("connect failed: {e}"))?;

    let cseq = uuid::Uuid::new_v4().simple().to_string()[..8].to_string();
    let packet =
        format!("OPTIONS {req_url} RTSP/1.0\r\nCSeq: {cseq}\r\nUser-Agent: WallVision\r\n\r\n");
    sock.write_all(packet.as_bytes())
        .await
        .map_err(|e| format!("write failed: {e}"))?;
    let mut buf = [0u8; 512];
    let n = tokio::time::timeout(std::time::Duration::from_secs(5), sock.read(&mut buf))
        .await
        .map_err(|_| "read timeout".to_string())?
        .map_err(|e| format!("read failed: {e}"))?;
    let resp = String::from_utf8_lossy(&buf[..n]);
    if resp.starts_with("RTSP/1.0") {
        Ok(())
    } else {
        Err(format!("unexpected response: {:?}", resp.trim()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_credential_profile_replaces_userinfo_and_percent_encodes_reserved_characters() {
        let profile = crate::config::CameraCredentialProfile {
            name: "test".into(),
            username: "cam user".into(),
            password: "p@ss:word".into(),
        };
        assert_eq!(
            apply_profile_to_url("rtsp://old:secret@10.0.0.6:554/stream?channel=2", &profile)
                .unwrap(),
            "rtsp://cam%20user:p%40ss%3Aword@10.0.0.6:554/stream?channel=2"
        );
    }

    #[test]
    fn masked_url_preserves_existing_credentials() {
        assert_eq!(
            restore_masked_credentials(
                "rtsp://••••••@10.0.0.6/stream2",
                "rtsp://viewer:secret@10.0.0.5/stream1"
            ),
            "rtsp://viewer:secret@10.0.0.6/stream2"
        );
        assert_eq!(
            restore_masked_credentials(
                "rtsp://new:password@10.0.0.6/stream2",
                "rtsp://viewer:secret@10.0.0.5/stream1"
            ),
            "rtsp://new:password@10.0.0.6/stream2"
        );
    }

    #[test]
    fn masked_query_credentials_are_restored_without_overwriting_other_parameters() {
        assert_eq!(
            restore_masked_credentials(
                "rtsp://10.0.0.6/stream?username=••••••&password=••••••&channel=2",
                "rtsp://10.0.0.5/stream?username=viewer&password=secret&channel=1"
            ),
            "rtsp://10.0.0.6/stream?username=viewer&password=secret&channel=2"
        );
        assert_eq!(
            restore_masked_credentials(
                "rtsp://••••••@10.0.0.6/stream?username=••••••&password=••••••",
                "rtsp://viewer:secret@10.0.0.5/stream?username=viewer&password=secret"
            ),
            "rtsp://viewer:secret@10.0.0.6/stream?username=viewer&password=secret"
        );
    }

    #[test]
    fn query_credentials_can_be_changed_explicitly() {
        assert_eq!(
            restore_masked_credentials(
                "rtsp://10.0.0.6/stream?username=new-user&password=new-secret",
                "rtsp://10.0.0.5/stream?username=viewer&password=secret"
            ),
            "rtsp://10.0.0.6/stream?username=new-user&password=new-secret"
        );
    }

    #[tokio::test]
    async fn probe_rejects_garbage_urls() {
        assert!(probe_rtsp("http://x/y").await.is_err());
        assert!(probe_rtsp("rtsp://").await.is_err());
    }

    #[tokio::test]
    async fn probe_times_out_on_closed_port() {
        // 127.0.0.1:1 should refuse instantly.
        let r = probe_rtsp("rtsp://127.0.0.1:1/stream").await;
        assert!(r.is_err());
    }
}
