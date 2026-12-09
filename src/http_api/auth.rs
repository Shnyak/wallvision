// SPDX-License-Identifier: GPL-3.0-or-later
//! Web Manager password login, PBKDF2 verification, sliding HttpOnly sessions,
//! and optional service-bearer access for trusted automation.
use std::{
    collections::HashMap,
    fs::{self, OpenOptions},
    io::Write,
    path::PathBuf,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

use axum::{
    body::Body,
    extract::Json,
    http::{
        header::{AUTHORIZATION, COOKIE, HOST, ORIGIN, SET_COOKIE},
        HeaderMap, Method, Request, StatusCode,
    },
    middleware::Next,
    response::{IntoResponse, Response},
};
use openssl::{hash::MessageDigest, pkcs5, rand::rand_bytes};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex as AsyncMutex;

use crate::http_api::errors::ApiError;

pub const TOKEN_ENV: &str = "WALLVISION_RESTART_TOKEN";
const SESSION_COOKIE: &str = "wallvision_session";
const PASSWORD_ITERATIONS: usize = 600_000;
const SESSION_TTL: Duration = Duration::from_secs(60 * 60);

static SESSIONS: LazyLock<Mutex<HashMap<String, Instant>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static LOGIN_ATTEMPTS: LazyLock<Mutex<Vec<Instant>>> = LazyLock::new(|| Mutex::new(Vec::new()));
static SETUP_LOCK: LazyLock<AsyncMutex<()>> = LazyLock::new(|| AsyncMutex::new(()));

#[derive(Debug, Serialize, Deserialize)]
struct PasswordRecord {
    version: u8,
    iterations: usize,
    salt: String,
    hash: String,
}

#[derive(Debug, Deserialize)]
pub struct PasswordRequest {
    pub password: String,
}

#[derive(Debug, Deserialize)]
pub struct PasswordChangeRequest {
    pub current_password: String,
    pub new_password: String,
}

#[derive(Debug, Serialize)]
pub struct AuthStatus {
    pub configured: bool,
    pub session_valid: bool,
}

fn auth_file() -> PathBuf {
    std::env::var_os("WALLVISION_AUTH_FILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/etc/wallvision/auth.json"))
}

fn restart_token() -> Option<String> {
    std::env::var(TOKEN_ENV).ok()
}

pub fn token_configured() -> bool {
    restart_token().is_some_and(|value| !value.trim().is_empty())
}

fn read_password_record() -> Result<Option<PasswordRecord>, String> {
    let path = auth_file();
    match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|error| format!("invalid master-password file: {error}")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("cannot read master-password file: {error}")),
    }
}

fn derive_password_hash(password: &str, salt: &[u8], iterations: usize) -> Result<Vec<u8>, String> {
    let mut output = vec![0u8; 32];
    pkcs5::pbkdf2_hmac(
        password.as_bytes(),
        salt,
        iterations,
        MessageDigest::sha256(),
        &mut output,
    )
    .map_err(|error| format!("password KDF failed: {error}"))?;
    Ok(output)
}

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn hex_decode(value: &str) -> Result<Vec<u8>, String> {
    if value.len() % 2 != 0 {
        return Err("invalid hex value".into());
    }
    (0..value.len())
        .step_by(2)
        .map(|index| {
            u8::from_str_radix(&value[index..index + 2], 16).map_err(|_| "invalid hex value".into())
        })
        .collect()
}

fn write_password_record(record: &PasswordRecord) -> Result<(), String> {
    let path = auth_file();
    let parent = path
        .parent()
        .unwrap_or_else(|| std::path::Path::new("/etc/wallvision"));
    fs::create_dir_all(parent).map_err(|error| format!("cannot create auth directory: {error}"))?;
    let temporary = parent.join(format!(".auth.{}.tmp", uuid::Uuid::new_v4()));
    let bytes = serde_json::to_vec(record).map_err(|error| error.to_string())?;
    let result = (|| -> std::io::Result<()> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temporary)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, &path)?;
        Ok(())
    })();
    if let Err(error) = result {
        let _ = fs::remove_file(&temporary);
        return Err(format!("cannot save master-password file: {error}"));
    }
    Ok(())
}

fn make_session() -> String {
    let token =
        uuid::Uuid::new_v4().simple().to_string() + &uuid::Uuid::new_v4().simple().to_string();
    let mut sessions = SESSIONS.lock().expect("session mutex poisoned");
    sessions.retain(|_, expiry| *expiry > Instant::now());
    sessions.insert(token.clone(), Instant::now() + SESSION_TTL);
    token
}

fn session_from_headers(headers: &HeaderMap) -> Option<String> {
    let cookies = headers.get(COOKIE)?.to_str().ok()?;
    cookies.split(';').find_map(|cookie| {
        let (name, value) = cookie.trim().split_once('=')?;
        (name == SESSION_COOKIE && !value.is_empty()).then(|| value.to_string())
    })
}

fn touch_session(headers: &HeaderMap) -> Option<String> {
    let token = session_from_headers(headers)?;
    let now = Instant::now();
    let mut sessions = SESSIONS.lock().expect("session mutex poisoned");
    sessions.retain(|_, expiry| *expiry > now);
    let expiry = sessions.get_mut(&token)?;
    *expiry = now + SESSION_TTL;
    Some(token)
}

fn valid_session(headers: &HeaderMap) -> bool {
    touch_session(headers).is_some()
}

fn configured_public_scheme() -> Option<String> {
    match std::env::var("WALLVISION_PUBLIC_SCHEME") {
        Ok(value) if value == "http" || value == "https" => Some(value),
        Ok(_) => None,
        Err(std::env::VarError::NotPresent) => Some("http".into()),
        Err(std::env::VarError::NotUnicode(_)) => None,
    }
}

fn cookie_header(token: &str, _headers: &HeaderMap) -> String {
    let secure = configured_public_scheme().as_deref() == Some("https");
    format!(
        "{SESSION_COOKIE}={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age={}{}",
        SESSION_TTL.as_secs(),
        if secure { "; Secure" } else { "" }
    )
}

fn clear_session(headers: &HeaderMap) {
    if let Some(token) = session_from_headers(headers) {
        SESSIONS
            .lock()
            .expect("session mutex poisoned")
            .remove(&token);
    }
}

fn constant_time_eq(expected: &[u8], supplied: &[u8]) -> bool {
    let mut difference = expected.len() ^ supplied.len();
    for index in 0..expected.len().max(supplied.len()) {
        difference |=
            usize::from(*expected.get(index).unwrap_or(&0) ^ *supplied.get(index).unwrap_or(&0));
    }
    difference == 0
}

/// Authorize privileged local maintenance requests from the same-origin Manager,
/// or API clients carrying the private service Bearer token.
fn same_origin_browser_request(headers: &HeaderMap) -> bool {
    headers.contains_key(ORIGIN) && headers.contains_key(HOST) && origin_is_same_origin(headers)
}

pub fn authorize(headers: &HeaderMap) -> Result<(), ApiError> {
    if bearer_authorized(headers) || valid_session(headers) || same_origin_browser_request(headers)
    {
        Ok(())
    } else {
        Err(ApiError::Unauthorized)
    }
}

fn bearer_authorized(headers: &HeaderMap) -> bool {
    let expected = restart_token().unwrap_or_default();
    if expected.trim().is_empty() {
        return false;
    }
    let supplied = headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or("");
    constant_time_eq(expected.trim().as_bytes(), supplied.as_bytes())
}

fn origin_matches(origin: &str, host: &str, expected_scheme: &str) -> bool {
    let Some((scheme, authority)) = origin.split_once("://") else {
        return false;
    };
    scheme.eq_ignore_ascii_case(expected_scheme)
        && !authority.is_empty()
        && !authority.contains('/')
        && !authority.contains('?')
        && !authority.contains('#')
        && authority.eq_ignore_ascii_case(host)
}

fn origin_is_same_origin(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(ORIGIN).and_then(|value| value.to_str().ok()) else {
        // Non-browser state-changing clients must use the private service token.
        return bearer_authorized(headers);
    };
    let Some(host) = headers.get(HOST).and_then(|value| value.to_str().ok()) else {
        return false;
    };
    let Some(expected_scheme) = configured_public_scheme() else {
        return false;
    };
    origin_matches(origin, host, &expected_scheme)
}

fn public_manager_asset(method: &Method, path: &str) -> bool {
    method == Method::GET
        && matches!(
            path,
            "/" | "/manager" | "/manager/" | "/manager/assets/app.js" | "/manager/assets/app.css"
        )
}

fn public_auth_route(method: &Method, path: &str) -> bool {
    (method == Method::GET && path == "/api/auth/status")
        || (method == Method::POST && path == "/api/auth/login")
        || (method == Method::POST && path == "/api/auth/logout")
        || (method == Method::POST && path == "/api/auth/reset")
}

/// Remove the configured Web Manager password and invalidate every session.
pub fn clear_master_password() -> Result<(), String> {
    let path = auth_file();
    match fs::remove_file(&path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("cannot remove master-password file: {error}")),
    }
    SESSIONS.lock().expect("session mutex poisoned").clear();
    LOGIN_ATTEMPTS
        .lock()
        .expect("login rate-limit mutex poisoned")
        .clear();
    Ok(())
}

pub async fn auth_status(headers: HeaderMap) -> Json<AuthStatus> {
    Json(AuthStatus {
        configured: matches!(read_password_record(), Ok(Some(_))),
        session_valid: valid_session(&headers),
    })
}

pub async fn setup_master_password(
    headers: HeaderMap,
    Json(input): Json<PasswordRequest>,
) -> Result<Response, ApiError> {
    if input.password.len() < 12
        || input.password.len() > 1024
        || !input
            .password
            .bytes()
            .all(|byte| (0x20..=0x7e).contains(&byte))
    {
        return Err(ApiError::bad_request(
            "password must contain 12-1024 ASCII characters",
        ));
    }
    let _guard = SETUP_LOCK.lock().await;
    if read_password_record()
        .map_err(ApiError::Internal)?
        .is_some()
    {
        return Err(ApiError::conflict("master password is already configured"));
    }
    let mut salt = [0u8; 16];
    rand_bytes(&mut salt).map_err(|error| ApiError::Internal(error.to_string()))?;
    let password = input.password;
    let salt_for_hash = salt.to_vec();
    let hash = tokio::task::spawn_blocking(move || {
        derive_password_hash(&password, &salt_for_hash, PASSWORD_ITERATIONS)
    })
    .await
    .map_err(|error| ApiError::Internal(error.to_string()))?
    .map_err(ApiError::Internal)?;
    let record = PasswordRecord {
        version: 1,
        iterations: PASSWORD_ITERATIONS,
        salt: hex_encode(&salt),
        hash: hex_encode(&hash),
    };
    write_password_record(&record).map_err(ApiError::Internal)?;
    let token = make_session();
    let mut response = (StatusCode::OK, Json(serde_json::json!({"ok": true}))).into_response();
    response
        .headers_mut()
        .insert(SET_COOKIE, cookie_header(&token, &headers).parse().unwrap());
    Ok(response)
}

pub async fn login(
    headers: HeaderMap,
    Json(input): Json<PasswordRequest>,
) -> Result<Response, ApiError> {
    if input.password.len() > 1024
        || !input
            .password
            .bytes()
            .all(|byte| (0x20..=0x7e).contains(&byte))
    {
        return Err(ApiError::Unauthorized);
    }
    {
        let mut attempts = LOGIN_ATTEMPTS
            .lock()
            .expect("login rate-limit mutex poisoned");
        attempts.retain(|attempt| attempt.elapsed() < Duration::from_secs(60));
        if attempts.len() >= 10 {
            return Ok((
                StatusCode::TOO_MANY_REQUESTS,
                Json(serde_json::json!({"error":"too many login attempts","error_ru":"Слишком много попыток входа. Подождите минуту и попробуйте снова."})),
            )
                .into_response());
        }
        attempts.push(Instant::now());
    }
    let record = read_password_record()
        .map_err(ApiError::Internal)?
        .ok_or_else(|| ApiError::Unavailable("master password has not been configured".into()))?;
    if record.version != 1 || !(PASSWORD_ITERATIONS..=2_000_000).contains(&record.iterations) {
        return Err(ApiError::Internal(
            "unsupported master-password record parameters".into(),
        ));
    }
    let salt = hex_decode(&record.salt).map_err(ApiError::Internal)?;
    let expected = hex_decode(&record.hash).map_err(ApiError::Internal)?;
    if salt.len() != 16 || expected.len() != 32 {
        return Err(ApiError::Internal(
            "invalid master-password record lengths".into(),
        ));
    }
    let password = input.password;
    let iterations = record.iterations;
    let actual =
        tokio::task::spawn_blocking(move || derive_password_hash(&password, &salt, iterations))
            .await
            .map_err(|error| ApiError::Internal(error.to_string()))?
            .map_err(ApiError::Internal)?;
    if !constant_time_eq(&expected, &actual) {
        return Err(ApiError::Unauthorized);
    }
    LOGIN_ATTEMPTS
        .lock()
        .expect("login rate-limit mutex poisoned")
        .clear();
    let token = make_session();
    let mut response = (StatusCode::OK, Json(serde_json::json!({"ok": true}))).into_response();
    response
        .headers_mut()
        .insert(SET_COOKIE, cookie_header(&token, &headers).parse().unwrap());
    Ok(response)
}

pub async fn change_master_password(
    headers: HeaderMap,
    Json(input): Json<PasswordChangeRequest>,
) -> Result<Response, ApiError> {
    if !valid_session(&headers) {
        return Err(ApiError::Unauthorized);
    }
    if input.new_password.len() < 12
        || input.new_password.len() > 1024
        || !input
            .new_password
            .bytes()
            .all(|byte| (0x20..=0x7e).contains(&byte))
    {
        return Err(ApiError::bad_request(
            "new password must contain 12-1024 ASCII characters",
        ));
    }
    let record = read_password_record()
        .map_err(ApiError::Internal)?
        .ok_or(ApiError::Unauthorized)?;
    if record.version != 1 || !(PASSWORD_ITERATIONS..=2_000_000).contains(&record.iterations) {
        return Err(ApiError::Internal(
            "unsupported master-password record parameters".into(),
        ));
    }
    let salt = hex_decode(&record.salt).map_err(ApiError::Internal)?;
    let expected = hex_decode(&record.hash).map_err(ApiError::Internal)?;
    if salt.len() != 16 || expected.len() != 32 {
        return Err(ApiError::Internal(
            "invalid master-password record lengths".into(),
        ));
    }
    let password = input.current_password;
    let iterations = record.iterations;
    let actual =
        tokio::task::spawn_blocking(move || derive_password_hash(&password, &salt, iterations))
            .await
            .map_err(|error| ApiError::Internal(error.to_string()))?
            .map_err(ApiError::Internal)?;
    if !constant_time_eq(&expected, &actual) {
        return Err(ApiError::Unauthorized);
    }

    let mut salt = [0u8; 16];
    rand_bytes(&mut salt).map_err(|error| ApiError::Internal(error.to_string()))?;
    let password = input.new_password;
    let salt_for_hash = salt.to_vec();
    let hash = tokio::task::spawn_blocking(move || {
        derive_password_hash(&password, &salt_for_hash, PASSWORD_ITERATIONS)
    })
    .await
    .map_err(|error| ApiError::Internal(error.to_string()))?
    .map_err(ApiError::Internal)?;
    write_password_record(&PasswordRecord {
        version: 1,
        iterations: PASSWORD_ITERATIONS,
        salt: hex_encode(&salt),
        hash: hex_encode(&hash),
    })
    .map_err(ApiError::Internal)?;

    SESSIONS.lock().expect("session mutex poisoned").clear();
    let token = make_session();
    let mut response = (StatusCode::OK, Json(serde_json::json!({"ok": true}))).into_response();
    response
        .headers_mut()
        .insert(SET_COOKIE, cookie_header(&token, &headers).parse().unwrap());
    Ok(response)
}

pub async fn logout(headers: HeaderMap) -> Response {
    clear_session(&headers);
    let mut response = (StatusCode::OK, Json(serde_json::json!({"ok": true}))).into_response();
    response.headers_mut().insert(
        SET_COOKIE,
        format!("{SESSION_COOKIE}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0")
            .parse()
            .unwrap(),
    );
    response
}

fn single_path_segment(path: &str, prefix: &str) -> bool {
    path.strip_prefix(prefix)
        .is_some_and(|tail| !tail.is_empty() && !tail.contains('/'))
}

/// The master password protects camera inventory and credential mutations only.
/// Read-only status, panel switching, display controls, networking and integrations
/// remain available to the local Manager without a camera-configuration session.
fn requires_master_session(method: &Method, path: &str) -> bool {
    if public_manager_asset(method, path) || public_auth_route(method, path) {
        return false;
    }

    if *method == Method::POST
        && (path == "/api/auth/change-password"
            || matches!(
                path,
                "/api/cameras"
                    | "/api/cameras/bulk"
                    | "/api/camera-credentials"
                    | "/api/backup/export"
                    | "/api/backup/restore"
            ))
    {
        return true;
    }

    if (*method == Method::PUT || *method == Method::DELETE)
        && (single_path_segment(path, "/api/cameras/")
            || single_path_segment(path, "/api/camera-credentials/"))
    {
        return true;
    }

    false
}

pub async fn require_api_token(request: Request<Body>, next: Next) -> Response {
    let method = request.method().clone();
    let path = request.uri().path().to_string();
    if method != Method::GET && !origin_is_same_origin(request.headers()) {
        return StatusCode::FORBIDDEN.into_response();
    }

    let refreshed_session = if method == Method::POST
        && matches!(
            path.as_str(),
            "/api/auth/logout"
                | "/api/auth/login"
                | "/api/auth/setup"
                | "/api/auth/reset"
                | "/api/auth/change-password"
        ) {
        None
    } else {
        touch_session(request.headers())
    };
    if public_manager_asset(&method, &path) || public_auth_route(&method, &path) {
        let mut response = next.run(request).await;
        if let Some(token) = refreshed_session {
            if let Ok(value) = cookie_header(&token, &HeaderMap::new()).parse() {
                response.headers_mut().insert(SET_COOKIE, value);
            }
        }
        return response;
    }

    if method == Method::POST && path == "/api/auth/setup" {
        let first_run = matches!(read_password_record(), Ok(None));
        if !first_run {
            return ApiError::Unauthorized.into_response();
        }
        return next.run(request).await;
    }

    let password_change_session_valid = method == Method::POST
        && path == "/api/auth/change-password"
        && valid_session(request.headers());
    if requires_master_session(&method, &path)
        && !bearer_authorized(request.headers())
        && refreshed_session.is_none()
        && !password_change_session_valid
    {
        return ApiError::Unauthorized.into_response();
    }

    let mut response = next.run(request).await;
    if let Some(token) = refreshed_session {
        if let Ok(value) = cookie_header(&token, &HeaderMap::new()).parse() {
            response.headers_mut().insert(SET_COOKIE, value);
        }
    }
    response
}

#[cfg(test)]
mod tests {
    use super::{
        clear_session, constant_time_eq, hex_decode, hex_encode, make_session,
        origin_is_same_origin, origin_matches, public_auth_route, public_manager_asset,
        requires_master_session, same_origin_browser_request, valid_session, SESSIONS,
    };
    use axum::http::{HeaderMap, HeaderValue, Method};
    use std::time::{Duration, Instant};

    #[test]
    fn bearer_token_comparison_is_exact() {
        assert!(constant_time_eq(b"secret", b"secret"));
        assert!(!constant_time_eq(b"secret", b"secret "));
        assert!(!constant_time_eq(b"secret", b""));
        assert!(!constant_time_eq(b"secret", b"secreT"));
    }

    #[test]
    fn hex_encoding_round_trips() {
        let value = [0u8, 1, 15, 16, 127, 255];
        assert_eq!(hex_decode(&hex_encode(&value)).unwrap(), value);
    }

    #[test]
    fn only_static_manager_get_routes_are_public() {
        assert!(public_manager_asset(&Method::GET, "/"));
        assert!(public_manager_asset(&Method::GET, "/manager"));
        assert!(public_manager_asset(&Method::GET, "/manager/assets/app.js"));
        assert!(!public_manager_asset(&Method::POST, "/manager"));
        assert!(!public_manager_asset(&Method::GET, "/api/status"));
        assert!(!public_manager_asset(&Method::GET, "/manager/api/config"));
    }

    #[test]
    fn state_changing_requests_reject_cross_origin_headers() {
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::HOST,
            HeaderValue::from_static("wallvision.local"),
        );
        headers.insert(
            axum::http::header::ORIGIN,
            HeaderValue::from_static("https://attacker.example"),
        );
        assert!(!origin_is_same_origin(&headers));

        headers.insert(
            axum::http::header::ORIGIN,
            HeaderValue::from_static("http://wallvision.local"),
        );
        assert!(origin_matches(
            "http://wallvision.local",
            "wallvision.local",
            "http"
        ));
        assert!(!origin_matches(
            "https://wallvision.local",
            "wallvision.local",
            "http"
        ));
        assert!(!origin_matches(
            "http://wallvision.local:8443",
            "wallvision.local",
            "http"
        ));
        assert!(!origin_matches(
            "http://attacker.example",
            "wallvision.local",
            "http"
        ));
        assert!(origin_is_same_origin(&headers));
    }

    #[test]
    fn requests_without_origin_require_the_private_service_token() {
        assert!(!origin_is_same_origin(&HeaderMap::new()));
    }

    #[test]
    fn only_camera_configuration_mutations_require_master_session() {
        for (method, path) in [
            (Method::POST, "/api/cameras"),
            (Method::POST, "/api/cameras/bulk"),
            (Method::PUT, "/api/cameras/front"),
            (Method::DELETE, "/api/cameras/front"),
            (Method::POST, "/api/camera-credentials"),
            (Method::PUT, "/api/camera-credentials/profile-1"),
            (Method::DELETE, "/api/camera-credentials/profile-1"),
            (Method::POST, "/api/backup/export"),
            (Method::POST, "/api/backup/restore"),
        ] {
            assert!(
                requires_master_session(&method, path),
                "camera configuration must require master-password protection: {method} {path}"
            );
        }
    }

    #[test]
    fn read_only_panel_and_operational_routes_do_not_require_master_session() {
        for (method, path) in [
            (Method::GET, "/api/cameras"),
            (Method::GET, "/api/camera-credentials"),
            (Method::GET, "/api/camera-credentials/profile-1"),
            (Method::GET, "/api/panels"),
            (Method::GET, "/api/status"),
            (Method::GET, "/api/logs"),
            (Method::GET, "/api/network"),
            (Method::GET, "/api/matter/status"),
            (Method::POST, "/api/pause"),
            (Method::POST, "/api/resume"),
            (Method::POST, "/api/tv/show"),
            (Method::POST, "/api/tv/return"),
            (Method::POST, "/api/grid"),
            (Method::POST, "/api/fullscreen"),
            (Method::POST, "/api/cameras/front/test"),
            (Method::POST, "/api/network/wifi/scan"),
            (Method::POST, "/api/discovery/rtsp"),
            (Method::POST, "/api/panels"),
            (Method::PUT, "/api/panels/garage"),
            (Method::DELETE, "/api/panels/garage"),
            (Method::PUT, "/api/panels/order"),
            (Method::PUT, "/api/settings"),
            (Method::PUT, "/api/matter/settings"),
            (Method::POST, "/api/matter/admin/commissioning/open"),
            (Method::POST, "/api/matter/admin/commissioning/revoke"),
            (Method::DELETE, "/api/matter/admin/fabrics/2"),
            (Method::POST, "/api/matter/admin/reset"),
            (Method::POST, "/api/network/apply"),
            (Method::POST, "/api/network/camera-bridge/apply"),
            (Method::POST, "/api/restart"),
            (Method::POST, "/api/update/install"),
        ] {
            assert!(
                !requires_master_session(&method, path),
                "non-camera operation must not require the camera master password: {method} {path}"
            );
        }
    }

    #[test]
    fn unclassified_routes_do_not_accidentally_become_camera_password_gates() {
        for (method, path) in [
            (Method::POST, "/api/new-feature/mutate"),
            (Method::PATCH, "/api/cameras/front"),
            (Method::DELETE, "/api/new-feature/item"),
            (Method::PUT, "/api/network/new-setting"),
            (Method::POST, "/api/cameras/front/test/extra"),
            (Method::POST, "/api/panels/garage/activate/extra"),
        ] {
            assert!(
                !requires_master_session(&method, path),
                "unclassified operation is not a camera configuration mutation: {method} {path}"
            );
        }
    }

    #[test]
    fn same_origin_origin_guard_does_not_replace_master_session_authorization() {
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::HOST,
            HeaderValue::from_static("wallvision.local"),
        );
        headers.insert(
            axum::http::header::ORIGIN,
            HeaderValue::from_static("http://wallvision.local"),
        );
        assert!(same_origin_browser_request(&headers));
        assert!(requires_master_session(&Method::POST, "/api/cameras"));
        assert!(!requires_master_session(&Method::POST, "/api/restart"));
        assert!(!requires_master_session(&Method::POST, "/api/backup/export"));
        headers.insert(
            axum::http::header::ORIGIN,
            HeaderValue::from_static("https://attacker.example"),
        );
        assert!(!same_origin_browser_request(&headers));
        assert!(!same_origin_browser_request(&HeaderMap::new()));
    }

    #[test]
    fn auth_status_session_validation_tracks_the_browser_cookie() {
        let token = make_session();
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::COOKIE,
            HeaderValue::from_str(&format!("wallvision_session={token}")).unwrap(),
        );
        assert!(valid_session(&headers));
        clear_session(&headers);
        assert!(!valid_session(&headers));
        assert!(!valid_session(&HeaderMap::new()));
    }

    #[test]
    fn expired_camera_sessions_are_rejected_and_pruned() {
        let token = make_session();
        SESSIONS
            .lock()
            .unwrap()
            .insert(token.clone(), Instant::now() - Duration::from_secs(1));

        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::COOKIE,
            HeaderValue::from_str(&format!("wallvision_session={token}")).unwrap(),
        );

        assert!(!valid_session(&headers));
        assert!(!SESSIONS.lock().unwrap().contains_key(&token));
    }

    #[test]
    fn login_status_and_logout_auth_routes_are_public() {
        assert!(public_auth_route(&Method::GET, "/api/auth/status"));
        assert!(public_auth_route(&Method::POST, "/api/auth/login"));
        assert!(!public_auth_route(&Method::POST, "/api/auth/setup"));
        assert!(!public_auth_route(&Method::GET, "/api/status"));
    }
}
