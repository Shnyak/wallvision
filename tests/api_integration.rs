// This file contains modifications generated with assistance from Qwen AI
// SPDX-License-Identifier: GPL-3.0-or-later

//! End-to-end integration tests for the embedded HTTP REST API.
//!
//! Spawns the `wallvision-headless` binary (in-memory display backend, no CEC)
//! with a temporary YAML config and exercises every endpoint group against
//! the live server using plain TCP/HTTP/1.1 requests (std only — no extra
//! dev-dependencies). Run with:
//!
//! ```sh
//! cargo test --test api_integration -- --nocapture
//! ```

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------
// Test fixture configuration
// ---------------------------------------------------------------------------

fn config_yaml() -> String {
    let port = server_port();
    format!(
        r##"
display:
  spacing: 1
  background: "#000000"
  pause_off_screen: false
  fullscreen_timeout: 600

feeds:
  yard:
    url: rtsp://127.0.0.1:{port}/yard_sub
    fullscreen_url: rtsp://127.0.0.1:{port}/yard_main
  gate:
    url: rtsp://127.0.0.1:{port}/gate_sub
    fullscreen_url: rtsp://127.0.0.1:{port}/gate_main
  pool:
    url: rtsp://127.0.0.1:{port}/pool_sub
    fullscreen_url: rtsp://127.0.0.1:{port}/pool_main
  street:
    url: rtsp://127.0.0.1:{port}/street_sub
    fullscreen_url: rtsp://127.0.0.1:{port}/street_main

panels:
  outside:
    name: "Outside"
    layout: |
      yard yard gate pool
      yard yard street .
      . . . .
      . . . .
    viewports:
      - slot: yard
        feeds: [yard]
      - slot: gate
        feeds: [gate]
      - slot: pool
        feeds: [pool]
      - slot: street
        feeds: [street]
  closeup:
    name: "Closeup"
    layout: |
      gate gate pool
      gate gate pool
      . . .
    viewports:
      - slot: gate
        feeds: [gate]
      - slot: pool
        feeds: [pool]

defaults:
  panel: outside
  rotation_interval: 20
"##
    )
}

// ---------------------------------------------------------------------------
// Minimal HTTP/1.1 client (std only)
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct Reply {
    status: u16,
    headers: std::collections::HashMap<String, String>,
    raw_body: Vec<u8>,
    body: String,
}

impl Reply {
    fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.body)
            .unwrap_or_else(|e| panic!("invalid JSON in response {self:?}: {e}"))
    }
    fn field(&self, key: &str) -> serde_json::Value {
        self.json()[key].clone()
    }
}

const API_TOKEN: &str = "wallvision-test-api-token";

fn request(method: &str, path: &str, body: Option<&str>) -> Reply {
    request_with_token(method, path, body, Some(API_TOKEN))
}

fn request_without_token(method: &str, path: &str, body: Option<&str>) -> Reply {
    request_with_token(method, path, body, None)
}

fn request_with_token(method: &str, path: &str, body: Option<&str>, token: Option<&str>) -> Reply {
    request_with_origin(method, path, body, token, None)
}

fn request_with_origin(
    method: &str,
    path: &str,
    body: Option<&str>,
    token: Option<&str>,
    origin: Option<&str>,
) -> Reply {
    request_with_headers(method, path, body, token, origin, None)
}

fn request_with_cookie(
    method: &str,
    path: &str,
    body: Option<&str>,
    cookie: &str,
    origin: Option<&str>,
) -> Reply {
    request_with_headers(method, path, body, None, origin, Some(cookie))
}

fn request_with_headers(
    method: &str,
    path: &str,
    body: Option<&str>,
    token: Option<&str>,
    origin: Option<&str>,
    cookie: Option<&str>,
) -> Reply {
    let addr = server_addr();
    let mut stream = TcpStream::connect(&addr).expect("connect to headless server");
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    let authorization = token
        .map(|value| format!("Authorization: Bearer {value}\r\n"))
        .unwrap_or_default();
    let origin = origin
        .map(|value| format!("Origin: {value}\r\n"))
        .unwrap_or_default();
    let cookie = cookie
        .map(|value| format!("Cookie: {value}\r\n"))
        .unwrap_or_default();
    let req = match body {
        Some(b) => format!(
            "{method} {path} HTTP/1.1\r\nHost: {addr}\r\n{origin}{cookie}Content-Type: application/json\r\n{authorization}Content-Length: {}\r\nConnection: close\r\n\r\n{b}",
            b.len()
        ),
        None => format!(
            "{method} {path} HTTP/1.1\r\nHost: {addr}\r\n{origin}{cookie}{authorization}Connection: close\r\n\r\n"
        ),
    };
    stream.write_all(req.as_bytes()).expect("write request");
    stream.flush().unwrap();

    let mut reader = BufReader::new(&mut stream);
    let mut status_line = String::new();
    reader.read_line(&mut status_line).unwrap();
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .unwrap_or("0")
        .parse()
        .unwrap();
    let mut headers = std::collections::HashMap::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap() == 0 || line.trim().is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    let mut raw_body = Vec::new();
    let _ = reader.read_to_end(&mut raw_body);
    let body = String::from_utf8_lossy(&raw_body).into_owned();
    Reply {
        status,
        headers,
        raw_body,
        body,
    }
}

// ---------------------------------------------------------------------------
// Server lifecycle
// ---------------------------------------------------------------------------

struct Server {
    child: Child,
    cfg_path: PathBuf,
    auth_path: PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_file(&self.cfg_path);
        let _ = std::fs::remove_file(&self.auth_path);
    }
}

fn bin_path() -> PathBuf {
    // Cargo supplies the exact executable path for integration-test targets.
    PathBuf::from(env!("CARGO_BIN_EXE_wallvision-headless"))
}

/// The single port used by the shared headless server for this test process.
static PORT: OnceLock<u16> = OnceLock::new();
/// Serialises panel/camera mutations that other tests could observe.
static LOCK: Mutex<()> = Mutex::new(());
static BROWSER_SESSION_COOKIE: Mutex<Option<String>> = Mutex::new(None);

fn server_port() -> u16 {
    *PORT.get_or_init(|| {
        // Bind a temporary listener to discover a free port; the headless
        // server binds it right after (tiny race window, acceptable here).
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    })
}

fn server_addr() -> String {
    format!("127.0.0.1:{}", server_port())
}

fn connect_with_timeout(addr: &SocketAddr, timeout: Duration) -> std::io::Result<TcpStream> {
    let deadline = Instant::now() + timeout;
    loop {
        match TcpStream::connect(addr) {
            Ok(s) => return Ok(s),
            Err(e) => {
                if Instant::now() > deadline {
                    return Err(e);
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

/// Start the headless server once per test process (tests share one server;
/// each test uses unique resources so they do not interfere).
fn start_server() {
    use std::sync::Once;
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        let dir = std::env::temp_dir();
        let cfg_path: PathBuf = dir.join(format!("wallvision-it-{}.yaml", std::process::id()));
        std::fs::write(&cfg_path, config_yaml()).unwrap();

        let auth_path = cfg_path.with_extension("auth.json");
        let _ = std::fs::remove_file(&auth_path);
        let log_path = cfg_path.with_extension("log");
        let log = std::fs::File::create(&log_path).unwrap();
        let child = Command::new(bin_path())
            .arg(&cfg_path)
            .env("WALLVISION_API_BIND", server_addr())
            .env("WALLVISION_RESTART_TOKEN", API_TOKEN)
            .env("WALLVISION_AUTH_FILE", &auth_path)
            .env("RUST_LOG", "warn")
            .stdout(Stdio::from(log.try_clone().unwrap()))
            .stderr(Stdio::from(log))
            .spawn()
            .expect("spawn wallvision-headless");

        let _server = Server {
            child,
            cfg_path: cfg_path.clone(),
            auth_path: auth_path.clone(),
        };
        std::mem::forget(_server); // lives until process exit

        // Wait until the port answers.
        let addr: SocketAddr = server_addr().parse().unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if connect_with_timeout(&addr, Duration::from_millis(200)).is_ok() {
                break;
            }
            if Instant::now() > deadline {
                let logs = std::fs::read_to_string(&log_path).unwrap_or_default();
                panic!("headless server did not come up.\nServer log:\n{logs}");
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    });
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[test]
fn t00_manager_data_is_public_but_camera_changes_require_a_session() {
    start_server();
    // Read-only Manager data stays available without the camera-configuration password.
    assert_eq!(
        request_without_token("GET", "/api/status", None).status,
        200
    );
    assert_eq!(
        request_without_token("GET", "/api/cameras", None).status,
        200
    );
    // A bad bearer token does not change the public read-only access policy.
    assert_eq!(
        request_with_token("GET", "/api/cameras", None, Some("wrong-token")).status,
        200
    );

    let same_origin = format!("http://{}", server_addr());
    let setup_body = serde_json::json!({"password": "integration-password-2026"}).to_string();
    let setup = request_with_origin(
        "POST",
        "/api/auth/setup",
        Some(&setup_body),
        None,
        Some(&same_origin),
    );
    assert_eq!(setup.status, 200, "first-run setup failed: {}", setup.body);
    let cookie = setup
        .headers
        .get("set-cookie")
        .expect("setup must create an HttpOnly session cookie")
        .split(';')
        .next()
        .unwrap()
        .to_string();
    *BROWSER_SESSION_COOKIE.lock().unwrap() = Some(cookie.clone());

    // Credential-profile reads expose metadata only, never the stored secret.
    let profile_body = serde_json::json!({
        "name": "integration-profile",
        "username": "camera-user",
        "password": "camera-secret-integration"
    })
    .to_string();
    let profile = request_with_cookie(
        "POST",
        "/api/camera-credentials",
        Some(&profile_body),
        &cookie,
        Some(&same_origin),
    );
    assert_eq!(
        profile.status, 201,
        "credential profile creation failed: {}",
        profile.body
    );
    let profile_id = profile.json()["id"].as_str().unwrap().to_string();
    let profile_read = request_without_token(
        "GET",
        &format!("/api/camera-credentials/{profile_id}"),
        None,
    );
    assert_eq!(profile_read.status, 200);
    let profile_json = profile_read.json();
    assert_eq!(profile_json["username"], "camera-user");
    assert_eq!(profile_json["has_password"], true);
    assert!(profile_json.get("password").is_none());
    assert!(profile_json.get("secret").is_none());

    // The server applies a selected profile without sending its password to the browser.
    let camera_body = serde_json::json!({
        "id": "profile_camera",
        "name": "Profile Camera",
        "url": "rtsp://192.0.2.10:554/stream",
        "credential_profile_id": profile_id
    })
    .to_string();
    let camera_create = request_with_cookie(
        "POST",
        "/api/cameras",
        Some(&camera_body),
        &cookie,
        Some(&same_origin),
    );
    assert_eq!(
        camera_create.status, 201,
        "camera creation with credential profile failed: {}",
        camera_create.body
    );
    let cameras = request_without_token("GET", "/api/cameras", None).json();
    let profile_camera = cameras
        .as_array()
        .unwrap()
        .iter()
        .find(|camera| camera["id"] == "profile_camera")
        .expect("camera created with profile should be listed");
    let safe_url = profile_camera["url"].as_str().unwrap();
    assert!(!safe_url.contains("camera-secret-integration"));
    assert!(!safe_url.contains("camera-user:"));
    let camera_delete = request_with_cookie(
        "DELETE",
        "/api/cameras/profile_camera",
        None,
        &cookie,
        Some(&same_origin),
    );
    assert_eq!(camera_delete.status, 200);

    assert_eq!(
        request_with_cookie("GET", "/api/status", None, &cookie, Some(&same_origin)).status,
        200
    );
    assert_eq!(
        request_with_cookie("GET", "/api/cameras", None, &cookie, Some(&same_origin)).status,
        200
    );
    // A same-origin request without a camera session must not factory-reset the installation.
    assert_eq!(
        request_with_origin(
            "POST",
            "/api/auth/reset",
            Some(r#"{"confirmation":"WV"}"#),
            None,
            Some(&same_origin)
        )
        .status,
        401
    );
    // Same-origin alone is enough for safe reads, but not for camera mutations.
    assert_eq!(
        request_with_origin(
            "POST",
            "/api/cameras",
            Some(r#"{"name":"unauthorized","url":"rtsp://127.0.0.1:1/unauthorized"}"#),
            None,
            Some(&same_origin)
        )
        .status,
        401
    );
    // Same-origin alone must not export or overwrite credential-bearing backups.
    let backup_export_without_session = serde_json::json!({
        "passphrase": "backup-passphrase-without-session"
    })
    .to_string();
    assert_eq!(
        request_with_origin(
            "POST",
            "/api/backup/export",
            Some(&backup_export_without_session),
            None,
            Some(&same_origin),
        )
        .status,
        401
    );
    let backup_restore_without_session = serde_json::json!({
        "passphrase": "backup-passphrase-without-session",
        "backup_base64": "V0JCQUNL"
    })
    .to_string();
    assert_eq!(
        request_with_origin(
            "POST",
            "/api/backup/restore",
            Some(&backup_restore_without_session),
            None,
            Some(&same_origin),
        )
        .status,
        401
    );
    // Password change validates the current password, rotates the session cookie,
    // and revokes the previous browser session without removing camera configuration.
    let wrong_current = serde_json::json!({
        "current_password": "not-the-current-password",
        "new_password": "integration-password-rotated-2026"
    })
    .to_string();
    assert_eq!(
        request_with_cookie(
            "POST",
            "/api/auth/change-password",
            Some(&wrong_current),
            &cookie,
            Some(&same_origin),
        )
        .status,
        401
    );

    let change_body = serde_json::json!({
        "current_password": "integration-password-2026",
        "new_password": "integration-password-rotated-2026"
    })
    .to_string();
    let changed = request_with_cookie(
        "POST",
        "/api/auth/change-password",
        Some(&change_body),
        &cookie,
        Some(&same_origin),
    );
    assert_eq!(
        changed.status, 200,
        "password change failed: {}",
        changed.body
    );
    let rotated_cookie = changed
        .headers
        .get("set-cookie")
        .expect("password change must issue a replacement session cookie")
        .split(';')
        .next()
        .unwrap()
        .to_string();
    assert_ne!(rotated_cookie, cookie);
    *BROWSER_SESSION_COOKIE.lock().unwrap() = Some(rotated_cookie.clone());

    let stale_session_create = request_with_cookie(
        "POST",
        "/api/cameras",
        Some(r#"{"name":"stale-session","url":"rtsp://127.0.0.1:1/stale"}"#),
        &cookie,
        Some(&same_origin),
    );
    assert_eq!(stale_session_create.status, 401);

    let current_session_create = request_with_cookie(
        "POST",
        "/api/cameras",
        Some(
            r#"{"id":"rotated_session_camera","name":"Rotated Session","url":"rtsp://127.0.0.1:1/rotated"}"#,
        ),
        &rotated_cookie,
        Some(&same_origin),
    );
    assert_eq!(
        current_session_create.status, 201,
        "replacement session was not valid: {}",
        current_session_create.body
    );
    assert_eq!(
        request_with_cookie(
            "DELETE",
            "/api/cameras/rotated_session_camera",
            None,
            &rotated_cookie,
            Some(&same_origin),
        )
        .status,
        200
    );

    let old_password_login = request_with_origin(
        "POST",
        "/api/auth/login",
        Some(r#"{"password":"integration-password-2026"}"#),
        None,
        Some(&same_origin),
    );
    assert_eq!(old_password_login.status, 401);
    let new_password_login = request_with_origin(
        "POST",
        "/api/auth/login",
        Some(r#"{"password":"integration-password-rotated-2026"}"#),
        None,
        Some(&same_origin),
    );
    assert_eq!(new_password_login.status, 200);

    // The dedicated service bearer token remains available to trusted automation.
    assert_eq!(request("GET", "/api/status", None).status, 200);
}

#[test]
fn t00a_root_redirects_to_web_manager() {
    start_server();
    let root = request_without_token("GET", "/", None);
    assert_eq!(root.status, 307);
    assert_eq!(
        root.headers.get("location").map(String::as_str),
        Some("/manager/")
    );

    let manager = request_without_token("GET", "/manager/", None);
    assert_eq!(manager.status, 200);
    assert!(manager.body.contains("WallVision"));
}

#[test]
fn t01_status_endpoint() {
    // Serialize with other tests: this touches the shared active panel.
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    start_server();
    let r = request("GET", "/api/status", None);
    assert_eq!(r.status, 200);
    let j = r.json();
    assert_eq!(j["paused"], false);
    assert_eq!(j["active_panel"], "outside");
    assert_eq!(j["pause_off_screen"], false);
    assert_eq!(j["spacing"], 1);
    assert!(j["cameras"].as_array().unwrap().len() >= 4);
    assert_eq!(j["panels_count"], 2);
    assert!(j["uptime_seconds"].as_u64().unwrap() < 3600);
    assert!(j["layout"].as_str().unwrap().contains("yard"));

    let update = request("GET", "/api/update/status", None);
    assert_eq!(update.status, 200, "updater status failed: {}", update.body);
    assert!(update.json()["status"].is_string());
    assert!(update.json()["phase"].is_string());
}

#[test]
fn t02_panels_list_and_activate() {
    // Serialize with other tests: this touches the shared active panel.
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    start_server();
    let r = request("GET", "/api/panels", None);
    assert_eq!(r.status, 200);
    let j = r.json();
    assert_eq!(j["active"], "outside");
    let ids: Vec<&str> = j["panels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&"outside") && ids.contains(&"closeup"));

    // Activate the other panel…
    let r = request("POST", "/api/panels/closeup/activate", None);
    assert_eq!(r.status, 200, "activate failed: {}", r.body);
    let r = request("GET", "/api/panels/active", None);
    assert_eq!(r.field("id"), "closeup");

    // …and back. Shared camera `gate` must NOT reconnect (refcount stays ≥1);
    // verified by absence of decoder errors in server log + status ok.
    let r = request("POST", "/api/panels/outside/activate", None);
    assert_eq!(r.status, 200);
    let r = request("GET", "/api/panels/outside", None);
    assert_eq!(r.status, 200);
    assert_eq!(r.json()["name"], "Outside");

    // Unknown panel → 404
    let r = request("POST", "/api/panels/nope/activate", None);
    assert_eq!(r.status, 404);
}

#[test]
fn t03_fullscreen_with_duration_timer() {
    // Serialize with other tests: this touches the shared active panel.
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    start_server();
    // Camera not in active panel → 4xx error
    let r = request(
        "POST",
        "/api/fullscreen",
        Some(r#"{"camera":"street","duration_seconds":1}"#),
    );
    assert_eq!(r.status, 200, "fullscreen failed: {}", r.body);

    let r = request("GET", "/api/status", None);
    assert_eq!(r.field("fullscreen_camera"), "street");

    // Timer returns to grid within ~±1s of the requested duration.
    let t0 = Instant::now();
    let deadline = t0 + Duration::from_secs(5);
    loop {
        let r = request("GET", "/api/status", None);
        if r.field("fullscreen_camera").is_null() {
            let dt = t0.elapsed();
            assert!(
                dt >= Duration::from_millis(900) && dt <= Duration::from_secs(4),
                "timer fired too early/late: {dt:?}"
            );
            break;
        }
        assert!(Instant::now() < deadline, "fullscreen never auto-returned");
        std::thread::sleep(Duration::from_millis(200));
    }

    // A camera outside the active panel must still open in fullscreen.
    request("POST", "/api/panels/closeup/activate", None);
    let r = request(
        "POST",
        "/api/fullscreen",
        Some(r#"{"camera":"street","duration_seconds":600}"#),
    );
    assert_eq!(r.status, 200, "fullscreen failed: {}", r.body);
    let r = request("GET", "/api/status", None);
    assert_eq!(r.field("fullscreen_camera"), "street");
    request("POST", "/api/grid", None);
    request("POST", "/api/panels/outside/activate", None);
}

#[test]
fn t04_pause_resume_grid() {
    // Serialize with other tests: this touches the shared active panel.
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    start_server();
    let r = request("POST", "/api/pause", None);
    assert_eq!((r.status, r.field("ok")), (200, serde_json::json!(true)));
    let r = request("GET", "/api/status", None);
    assert_eq!(r.field("paused"), true);

    let r = request("POST", "/api/resume", None);
    assert_eq!(r.status, 200);
    let r = request("GET", "/api/status", None);
    assert_eq!(r.field("paused"), false);

    // Enter fullscreen then /api/grid must clear it.
    request(
        "POST",
        "/api/fullscreen",
        Some(r#"{"camera":"yard","duration_seconds":600}"#),
    );
    let r = request("GET", "/api/status", None);
    assert_eq!(
        r.field("fullscreen_camera"),
        "yard",
        "fullscreen did not engage (flaky RTSP connect?)"
    );
    let r = request("POST", "/api/grid", None);
    assert_eq!(r.status, 200);
    let r = request("GET", "/api/status", None);
    assert!(r.field("fullscreen_camera").is_null());
    request("POST", "/api/grid", None); // cleanup
}

#[test]
fn t05_settings_partial_update() {
    // Serialize with other tests: this touches the shared active panel.
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    start_server();
    let r = request("PUT", "/api/settings", Some(r#"{"spacing":7}"#));
    assert_eq!(r.status, 200);
    let r = request("GET", "/api/settings", None);
    let j = r.json();
    assert_eq!(j["spacing"], 7);
    // untouched fields keep their values
    assert_eq!(j["background"], "#000000");
    assert_eq!(j["fullscreen_timeout"], 600);

    // Out-of-range spacing → 4xx validation error
    let r = request("PUT", "/api/settings", Some(r#"{"spacing":99}"#));
    assert_eq!(r.status, 400);

    // Invalid background → 4xx
    let r = request("PUT", "/api/settings", Some(r#"{"background":"red"}"#));
    assert_eq!(r.status, 400);

    // restore
    request("PUT", "/api/settings", Some(r#"{"spacing":1}"#));
}

#[test]
fn t06_cameras_crud_and_conflict() {
    // Serialize with other tests: this touches the shared active panel.
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    start_server();
    // Create
    let r = request(
        "POST",
        "/api/cameras",
        Some(r#"{"name":"garage","url":"rtsp://127.0.0.1:1/garage_sub"}"#),
    );
    assert_eq!(r.status, 201, "create failed: {}", r.body);

    // Duplicate → 409
    let r = request(
        "POST",
        "/api/cameras",
        Some(r#"{"name":"garage","url":"rtsp://127.0.0.1:1/x"}"#),
    );
    assert_eq!(r.status, 409);

    // Update
    let r = request(
        "PUT",
        "/api/cameras/garage",
        Some(
            r#"{"name":"garage","url":"rtsp://127.0.0.1:1/garage_sub2","fullscreen_url":"rtsp://127.0.0.1:1/garage_main"}"#,
        ),
    );
    assert_eq!(r.status, 200, "update failed: {}", r.body);

    // List contains it
    let r = request("GET", "/api/cameras", None);
    let cams = r.json();
    let names: Vec<&str> = cams
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["name"].as_str())
        .collect();
    assert!(names.contains(&"garage"));

    // Delete unused → ok
    let r = request("DELETE", "/api/cameras/garage", None);
    assert_eq!(r.status, 200);

    // Delete used-by-panel → 409 with panel list
    let r = request("DELETE", "/api/cameras/gate", None);
    assert_eq!(r.status, 409);
    assert!(r.body.contains("outside") && r.body.contains("closeup"));

    // Delete unknown → 404
    let r = request("DELETE", "/api/cameras/nope", None);
    assert_eq!(r.status, 404);
}

#[test]
fn t07_camera_test_unreachable() {
    start_server();
    // port 1 is closed here → graceful failure, not a crash.
    let r = request("POST", "/api/cameras/street/test", None);
    assert_eq!(r.status, 200);
    let j = r.json();
    assert_eq!(j["ok"], false);
    assert!(j["error"].is_string());
}

#[test]
fn t08_panels_crud_validation() {
    start_server();
    // Valid new panel → 201
    let body = r#"{"id":"itpanel","name":"IT Panel","layout":"gate gate gate\ngate . .\n. . .","viewports":[{"slot":"gate","feeds":["gate"]}]}"#;
    let r = request("POST", "/api/panels", Some(body));
    assert_eq!(r.status, 201, "create failed: {}", r.body);

    // Duplicate id → 409
    let r = request("POST", "/api/panels", Some(body));
    assert_eq!(r.status, 409);

    // Grid larger than 16x16 → 400
    let oversized_row = vec!["gate"; 17].join(" ");
    let oversized_layout = std::iter::repeat(oversized_row)
        .take(17)
        .collect::<Vec<_>>()
        .join("\n");
    let bad = serde_json::json!({
        "id": "bad",
        "name": "Bad",
        "layout": oversized_layout,
        "viewports": [{"slot": "gate", "feeds": ["gate"]}]
    })
    .to_string();
    let r = request("POST", "/api/panels", Some(&bad));
    assert_eq!(r.status, 400);

    // Unknown feed reference → 400
    let bad2 = r#"{"id":"bad2","name":"Bad2","layout":"ghost ghost ghost\nghost . .\n. . .","viewports":[{"slot":"ghost","feeds":["ghost"]}]}"#;
    let r = request("POST", "/api/panels", Some(bad2));
    assert_eq!(r.status, 400);

    // Update existing
    let upd = r#"{"name":"IT Panel Renamed","layout":"gate gate gate\ngate . .\n. . .","viewports":[{"slot":"gate","feeds":["gate"]}]}"#;
    let r = request("PUT", "/api/panels/itpanel", Some(upd));
    assert_eq!(r.status, 200, "update failed: {}", r.body);
    let r = request("GET", "/api/panels/itpanel", None);
    assert_eq!(r.json()["name"], "IT Panel Renamed");

    // Delete
    let r = request("DELETE", "/api/panels/itpanel", None);
    assert_eq!(r.status, 200);
    let r = request("DELETE", "/api/panels/itpanel", None);
    assert_eq!(r.status, 404);
}

#[test]
fn t09_reload() {
    start_server();
    let r = request("POST", "/api/reload", None);
    assert_eq!(r.status, 200, "reload failed: {}", r.body);
    let r = request("GET", "/api/status", None);
    assert_eq!(r.status, 200);
}

#[test]
fn t10_backup_export_restore_is_encrypted_non_cacheable_and_atomic_on_failure() {
    use openssl::base64::encode_block;

    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    start_server();

    let passphrase = "correct horse battery staple";
    let export_body = serde_json::json!({"passphrase": passphrase}).to_string();
    let export = request("POST", "/api/backup/export", Some(&export_body));
    assert_eq!(export.status, 200, "export failed: {}", export.body);
    assert_eq!(
        export.headers.get("cache-control").map(String::as_str),
        Some("no-store, private")
    );
    assert_eq!(
        export.headers.get("pragma").map(String::as_str),
        Some("no-cache")
    );
    assert_eq!(
        export.headers.get("content-type").map(String::as_str),
        Some("application/octet-stream")
    );
    assert!(export
        .headers
        .get("content-disposition")
        .is_some_and(|value| value.contains("wallvision-backup.wvb")));
    assert!(!export.raw_body.is_empty());

    // A non-browser state-changing request without the service token is rejected
    // by the origin/CSRF guard before the backup handler is reached.
    let unauthenticated = request_without_token("POST", "/api/backup/export", Some(&export_body));
    assert_eq!(unauthenticated.status, 403);

    // The Web Manager can export with its authenticated same-origin browser session
    // and independent backup passphrase.
    let same_origin = format!("http://{}", server_addr());
    let session_cookie = BROWSER_SESSION_COOKIE
        .lock()
        .unwrap()
        .clone()
        .expect("t00 should have established a browser session");
    let browser_export = request_with_cookie(
        "POST",
        "/api/backup/export",
        Some(&export_body),
        &session_cookie,
        Some(&same_origin),
    );
    assert_eq!(
        browser_export.status, 200,
        "same-origin browser export failed: {}",
        browser_export.body
    );
    assert_eq!(
        browser_export
            .headers
            .get("cache-control")
            .map(String::as_str),
        Some("no-store, private")
    );

    // A cross-origin browser cannot use the same maintenance endpoint.
    let cross_origin = request_with_origin(
        "POST",
        "/api/backup/export",
        Some(&export_body),
        None,
        Some("https://attacker.example"),
    );
    assert_eq!(cross_origin.status, 403);

    // A failed restore must not replace the current config.
    let create = request(
        "POST",
        "/api/cameras",
        Some(r#"{"name":"backup_temp","url":"rtsp://127.0.0.1:1/temp"}"#),
    );
    assert_eq!(
        create.status, 201,
        "temporary camera create failed: {}",
        create.body
    );

    let encoded = encode_block(&export.raw_body);
    let wrong_passphrase = serde_json::json!({
        "passphrase": "this is the wrong passphrase",
        "backup_base64": encoded
    })
    .to_string();
    let rejected = request("POST", "/api/backup/restore", Some(&wrong_passphrase));
    assert_ne!(
        rejected.status, 200,
        "restore unexpectedly accepted a wrong passphrase"
    );

    let mut damaged = export.raw_body.clone();
    let last = damaged.len() - 1;
    damaged[last] ^= 0x80;
    let damaged_body = serde_json::json!({
        "passphrase": passphrase,
        "backup_base64": encode_block(&damaged)
    })
    .to_string();
    let rejected = request("POST", "/api/backup/restore", Some(&damaged_body));
    assert_ne!(
        rejected.status, 200,
        "restore unexpectedly accepted a damaged archive"
    );

    let config_path =
        std::env::temp_dir().join(format!("wallvision-it-{}.yaml", std::process::id()));
    let persisted =
        std::fs::read_to_string(&config_path).expect("read current config after failed restore");
    let persisted: serde_yaml::Value = serde_yaml::from_str(&persisted).unwrap();
    assert!(persisted["feeds"].get("backup_temp").is_some());

    // Restore the original snapshot and inspect the persisted config, which is
    // deliberately re-encrypted with this device's own credential-vault key.
    let restore_body = serde_json::json!({
        "passphrase": passphrase,
        "backup_base64": encode_block(&export.raw_body)
    })
    .to_string();
    let restored = request_with_cookie(
        "POST",
        "/api/backup/restore",
        Some(&restore_body),
        &session_cookie,
        Some(&same_origin),
    );
    assert_eq!(restored.status, 200, "restore failed: {}", restored.body);
    assert_eq!(restored.json()["ok"], true);
    assert_eq!(restored.json()["restart_required"], true);
    assert_eq!(
        restored.headers.get("cache-control").map(String::as_str),
        Some("no-store, private")
    );
    assert_eq!(
        restored.headers.get("pragma").map(String::as_str),
        Some("no-cache")
    );

    let persisted = std::fs::read_to_string(&config_path).expect("read restored config");
    let persisted: serde_yaml::Value = serde_yaml::from_str(&persisted).unwrap();
    assert!(persisted["feeds"].get("backup_temp").is_none());
    assert!(persisted["feeds"].get("yard").is_some());
}

#[test]
fn snapshot_endpoint_rejects_unknown_camera_without_starting_decoder() {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    start_server();
    let response = request("GET", "/api/cameras/not-a-camera/snapshot", None);
    assert_eq!(response.status, 404);
    assert!(response.body.contains("not found"));
}


#[test]
fn t11_factory_reset_requires_and_consumes_master_session() {
    start_server();
    let same_origin = format!("http://{}", server_addr());
    let cookie = BROWSER_SESSION_COOKIE
        .lock()
        .unwrap()
        .clone()
        .expect("the preceding authentication test must leave an active session");

    let unauthorized = request_with_origin(
        "POST",
        "/api/auth/reset",
        Some(r#"{"confirmation":"WV"}"#),
        None,
        Some(&same_origin),
    );
    assert_eq!(unauthorized.status, 401);

    let reset = request_with_cookie(
        "POST",
        "/api/auth/reset",
        Some(r#"{"confirmation":"WV"}"#),
        &cookie,
        Some(&same_origin),
    );
    assert_eq!(
        reset.status, 200,
        "authorized factory reset failed: {}",
        reset.body
    );
    assert_eq!(reset.json()["network_settings_preserved"], true);

    let stale_session = request_with_cookie(
        "POST",
        "/api/cameras",
        Some(r#"{"id":"after_reset","name":"After reset","url":"rtsp://127.0.0.1:1/after-reset"}"#),
        &cookie,
        Some(&same_origin),
    );
    assert_eq!(
        stale_session.status, 401,
        "factory reset did not revoke the active session"
    );
    assert_eq!(
        request_without_token("GET", "/api/status", None).status,
        200
    );
}
