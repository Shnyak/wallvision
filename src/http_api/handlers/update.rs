// SPDX-License-Identifier: GPL-3.0-or-later
//! GitHub release discovery and narrowly-scoped package installation.
use axum::http::HeaderMap;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    time::{timeout, Duration},
};

use crate::http_api::auth::authorize;
use crate::http_api::errors::ApiError;

const RELEASE_API: &str = "https://api.github.com/repos/Shnyak/wallvision/releases/latest";
const RELEASES_API: &str = "https://api.github.com/repos/Shnyak/wallvision/releases?per_page=20";
const UPDATE_SOCKET: &str = "/run/wallvision-update.sock";

fn package_architecture() -> &'static str {
    #[cfg(target_arch = "arm")]
    {
        "armhf"
    }
    #[cfg(target_arch = "aarch64")]
    {
        "arm64"
    }
    #[cfg(not(any(target_arch = "arm", target_arch = "aarch64")))]
    {
        "unsupported"
    }
}

/// Return the installed release and up to six recent stable releases.
pub async fn releases() -> Result<Json<Value>, ApiError> {
    let response = reqwest::Client::builder()
        .user_agent("WallVision-Web-Manager")
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|err| ApiError::Unavailable(err.to_string()))?
        .get(RELEASES_API)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|err| ApiError::Unavailable(format!("GitHub release check failed: {err}")))?;
    if !response.status().is_success() {
        return Err(ApiError::Unavailable(format!(
            "GitHub release list returned HTTP {}",
            response.status()
        )));
    }
    let raw: Value = response
        .json()
        .await
        .map_err(|err| ApiError::Unavailable(format!("Invalid GitHub release response: {err}")))?;
    let arch = package_architecture();
    let codename = std::fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|contents| {
            contents.lines().find_map(|line| {
                line.strip_prefix("VERSION_CODENAME=")
                    .map(|value| value.trim_matches('"').to_string())
            })
        })
        .unwrap_or_else(|| "unknown".to_string());
    let installed = env!("CARGO_PKG_VERSION");
    let mut releases = Vec::new();
    let installed_date = raw
        .as_array()
        .and_then(|items| {
            items.iter().find(|release| {
                release
                    .get("tag_name")
                    .and_then(Value::as_str)
                    .map(|tag| tag.strip_prefix('v').unwrap_or(tag) == installed)
                    .unwrap_or(false)
            })
        })
        .and_then(|release| release.get("published_at"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if let Some(items) = raw.as_array() {
        for release in items {
            if release
                .get("draft")
                .and_then(Value::as_bool)
                .unwrap_or(true)
                || release
                    .get("prerelease")
                    .and_then(Value::as_bool)
                    .unwrap_or(true)
            {
                continue;
            }
            let tag = release
                .get("tag_name")
                .and_then(Value::as_str)
                .unwrap_or("");
            let version = tag.strip_prefix('v').unwrap_or(tag);
            if version.is_empty()
                || !version
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
            {
                continue;
            }
            let prefix = format!("wallvision_{version}-");
            let suffix = format!("_{codename}_{arch}.deb");
            let legacy_suffix = format!("_{arch}.deb");
            let asset = release
                .get("assets")
                .and_then(Value::as_array)
                .and_then(|assets| {
                    assets.iter().find(|asset| {
                        let name = asset.get("name").and_then(Value::as_str).unwrap_or("");
                        name.starts_with(&prefix)
                            && (name.ends_with(&suffix)
                                || (codename == "bookworm"
                                    && name.ends_with(&legacy_suffix)
                                    && !name.contains("_trixie_")
                                    && !name.contains("_bookworm_")))
                    })
                });
            let checksum_available = asset
                .and_then(|item| item.get("digest"))
                .and_then(Value::as_str)
                .is_some_and(|digest| {
                    digest.strip_prefix("sha256:").is_some_and(|hex| {
                        hex.len() == 64 && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
                    })
                });
            releases.push(json!({
                "version": version,
                "tag": tag,
                "published_at": release.get("published_at").and_then(Value::as_str).unwrap_or(""),
                "html_url": release.get("html_url").and_then(Value::as_str).unwrap_or(""),
                "body": release.get("body").and_then(Value::as_str).unwrap_or(""),
                "package_available": asset.is_some(),
                "checksum_available": checksum_available,
                "can_install": asset.is_some() && checksum_available
            }));
        }
    }
    if !releases
        .iter()
        .any(|item| item["version"].as_str() == Some(installed))
    {
        releases.truncate(5);
        if let Some(items) = raw.as_array() {
            if let Some(current) = items.iter().find(|release| {
                release
                    .get("tag_name")
                    .and_then(Value::as_str)
                    .map(|tag| tag.strip_prefix('v').unwrap_or(tag) == installed)
                    .unwrap_or(false)
            }) {
                let tag = current
                    .get("tag_name")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let version = tag.strip_prefix('v').unwrap_or(tag);
                let prefix = format!("wallvision_{version}-");
                let suffix = format!("_{codename}_{arch}.deb");
                let asset = current
                    .get("assets")
                    .and_then(Value::as_array)
                    .and_then(|assets| {
                        assets.iter().find(|asset| {
                            asset
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .starts_with(&prefix)
                                && asset
                                    .get("name")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .ends_with(&suffix)
                        })
                    });
                let checksum_available = asset
                    .and_then(|item| item.get("digest"))
                    .and_then(Value::as_str)
                    .is_some_and(|digest| {
                        digest.strip_prefix("sha256:").is_some_and(|hex| {
                            hex.len() == 64 && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
                        })
                    });
                releases.push(json!({
                    "version": version, "tag": tag,
                    "published_at": current.get("published_at").and_then(Value::as_str).unwrap_or(""),
                    "html_url": current.get("html_url").and_then(Value::as_str).unwrap_or(""),
                    "body": current.get("body").and_then(Value::as_str).unwrap_or(""),
                    "package_available": asset.is_some(), "checksum_available": checksum_available,
                    "can_install": asset.is_some() && checksum_available
                }));
            }
        }
        releases.sort_by(|left, right| {
            right["published_at"]
                .as_str()
                .cmp(&left["published_at"].as_str())
        });
    }
    releases.truncate(6);
    Ok(Json(json!({
        "installed_version": installed,
        "installed_date": installed_date,
        "architecture": arch,
        "os_codename": codename,
        "releases": releases
    })))
}

/// Keep the legacy latest-release endpoint for older clients.
pub async fn check() -> Result<Json<Value>, ApiError> {
    let Json(data) = releases().await?;
    let latest = data["releases"].as_array().and_then(|items| items.first());
    Ok(Json(json!({
        "installed_version": data["installed_version"],
        "latest_version": latest.and_then(|item| item["version"].as_str()).unwrap_or(""),
        "update_available": latest.and_then(|item| item["version"].as_str()) != data["installed_version"].as_str(),
        "architecture": data["architecture"],
        "package_available": latest.map(|item| item["package_available"].as_bool().unwrap_or(false)).unwrap_or(false),
        "checksum_available": latest.map(|item| item["checksum_available"].as_bool().unwrap_or(false)).unwrap_or(false),
        "can_install": latest.map(|item| item["can_install"].as_bool().unwrap_or(false)).unwrap_or(false),
        "release_url": latest.and_then(|item| item["html_url"].as_str()).unwrap_or(""),
        "release_notes": latest.and_then(|item| item["body"].as_str()).unwrap_or("")
    })))
}

/// Return the persisted updater state and the latest bounded journal lines.
pub async fn update_status() -> Result<Json<Value>, ApiError> {
    const STATUS_PATH: &str = "/var/lib/wallvision-update/update-status.json";
    const LOG_PATH: &str = "/var/lib/wallvision-update/update.log";
    let mut status: Value = match tokio::fs::read_to_string(STATUS_PATH).await {
        Ok(raw) => serde_json::from_str(&raw)
            .unwrap_or_else(|_| json!({"status":"unknown","phase":"unknown","message":"Invalid updater status file"})),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            json!({"status":"idle","phase":"idle","message":"Обновление ещё не запускалось"})
        }
        Err(error) => return Err(ApiError::Unavailable(format!("Could not read updater status: {error}"))),
    };
    let log = match tokio::fs::read_to_string(LOG_PATH).await {
        Ok(raw) => raw
            .lines()
            .rev()
            .take(500)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join("\n"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => {
            return Err(ApiError::Unavailable(format!(
                "Could not read updater journal: {error}"
            )))
        }
    };
    if let Some(object) = status.as_object_mut() {
        object.insert("log".into(), Value::String(log));
    }
    Ok(Json(status))
}

#[derive(Debug, Deserialize)]
pub struct UpdateInstallRequest {
    pub version: String,
    #[serde(default)]
    pub interface: Option<String>,
}

/// Ask the root-owned socket-activated helper to install the latest verified
/// package. The helper independently resolves the release and validates its
/// SHA-256 digest; the HTTP client cannot supply an arbitrary URL or package.
pub async fn install(
    headers: HeaderMap,
    Json(request): Json<UpdateInstallRequest>,
) -> Result<Json<Value>, ApiError> {
    authorize(&headers)?;
    if request.version.is_empty()
        || request.version.len() > 64
        || !request
            .version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
    {
        return Err(ApiError::bad_request("invalid release version"));
    }
    let interface = request.interface.unwrap_or_default();
    if !interface.is_empty()
        && (interface.len() > 15
            || !interface
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | ':' | '-')))
    {
        return Err(ApiError::bad_request("invalid network interface name"));
    }
    let mut socket = timeout(Duration::from_secs(3), UnixStream::connect(UPDATE_SOCKET))
        .await
        .map_err(|_| ApiError::Unavailable("update helper connection timed out".into()))?
        .map_err(|err| {
            ApiError::Unavailable(format!("update helper is not installed or active: {err}"))
        })?;

    let command = format!(
        "INSTALL {} {}\n",
        request.version,
        if interface.is_empty() {
            "auto"
        } else {
            &interface
        }
    );
    timeout(Duration::from_secs(2), socket.write_all(command.as_bytes()))
        .await
        .map_err(|_| ApiError::Unavailable("could not send update request".into()))?
        .map_err(|err| ApiError::Unavailable(format!("could not send update request: {err}")))?;

    let mut acknowledgement = [0_u8; 1];
    timeout(
        Duration::from_secs(3),
        socket.read_exact(&mut acknowledgement),
    )
    .await
    .map_err(|_| ApiError::Unavailable("update helper did not acknowledge the request".into()))?
    .map_err(|err| ApiError::Unavailable(format!("update helper acknowledgement failed: {err}")))?;
    if acknowledgement[0] != b'1' {
        return Err(ApiError::Unavailable(
            "update helper rejected the request".into(),
        ));
    }

    Ok(Json(json!({
        "ok": true,
        "status": "started",
        "message": "Verified WallVision update has been started"
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_asset_digest_must_be_sha256() {
        let valid = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        assert!(valid.strip_prefix("sha256:").is_some_and(|hex| {
            hex.len() == 64 && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
        }));
        assert!(!"sha1:abc".starts_with("sha256:"));
    }
}
