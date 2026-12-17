// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded RTSP endpoint discovery on explicitly selected private IPv4 ranges.
//!
//! The probe sends unauthenticated OPTIONS only. It never guesses credentials
//! or sends a camera-control command; returned stream paths are candidates
//! that must be checked and supplied with credentials by the operator.

use std::{
    collections::HashSet,
    net::{Ipv4Addr, SocketAddr},
    process::Stdio,
    time::{Duration, Instant},
};

use axum::extract::{Json, State};
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpSocket, UdpSocket},
    process::Command,
    sync::Semaphore,
    time::timeout,
};

use crate::http_api::{
    errors::ApiError,
    handlers::discovery::{
        interface_ipv4_address, parse_cidr, valid_discovery_interface, Ipv4Cidr,
    },
    state::AppState,
};

static RTSP_SCAN_SEMAPHORE: Semaphore = Semaphore::const_new(1);
const MAX_SCAN_HOSTS: usize = 4096;
const MAX_SCAN_PORTS: usize = 8;
const DEFAULT_PORTS: [u16; 3] = [554, 8554, 10554];

#[derive(Debug, Deserialize)]
pub struct RtspDiscoveryRequest {
    #[serde(default)]
    pub interface: Option<String>,
    #[serde(default)]
    pub subnet: Option<String>,
    #[serde(default)]
    pub additional_cidrs: Vec<String>,
    #[serde(default)]
    pub ports: Vec<u16>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RtspStreamCandidate {
    pub label: String,
    pub path: String,
    pub uri: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct RtspDevice {
    pub host: String,
    pub port: u16,
    pub status_code: u16,
    pub server: Option<String>,
    pub vendor: Option<String>,
    pub requires_auth: bool,
    pub candidates: Vec<RtspStreamCandidate>,
}

#[derive(Debug, Serialize)]
pub struct RtspDiscoveryResponse {
    pub devices: Vec<RtspDevice>,
    pub scanned_hosts: usize,
    pub scanned_ports: usize,
    pub scanned_targets: usize,
    pub elapsed_ms: u64,
}

#[derive(Debug, Deserialize)]
pub struct RtspCredentialCheckRequest {
    pub candidates: Vec<RtspStreamCandidate>,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub credential_profile_id: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct RtspCredentialCheckResponse {
    pub valid_candidates: Vec<RtspStreamCandidate>,
    pub error: Option<String>,
}

/// Verify a supplied credential set against candidate RTSP paths by asking
/// FFprobe to open a video stream. Credentials are never returned or logged.
pub async fn verify_rtsp_credentials(
    State(state): State<AppState>,
    Json(request): Json<RtspCredentialCheckRequest>,
) -> Result<Json<RtspCredentialCheckResponse>, ApiError> {
    if request.candidates.is_empty() || request.candidates.len() > 24 {
        return Err(ApiError::bad_request(
            "provide between 1 and 24 RTSP candidates",
        ));
    }
    if request.username.len() > 256 || request.password.len() > 1024 {
        return Err(ApiError::bad_request(
            "camera credentials exceed the allowed length",
        ));
    }
    let (username, password) = if let Some(profile_id) = request.credential_profile_id.as_deref() {
        let config = state.config.read().await;
        let profile = config
            .credential_profiles
            .get(profile_id)
            .ok_or_else(|| ApiError::bad_request("credential profile not found"))?;
        (profile.username.clone(), profile.password.clone())
    } else {
        (request.username, request.password)
    };

    let mut valid = futures::stream::iter(request.candidates.into_iter().map(|candidate| {
        let username = username.clone();
        let password = password.clone();
        async move {
            let url = rtsp_url_with_credentials(&candidate.uri, &username, &password).ok()?;
            if verify_rtsp_video(&url).await {
                Some(candidate)
            } else {
                None
            }
        }
    }))
    .buffer_unordered(4)
    .filter_map(|candidate| async move { candidate })
    .collect::<Vec<_>>()
    .await;
    valid.sort_by(|left, right| left.label.cmp(&right.label));
    let error = if valid.is_empty() {
        Some("Не удалось открыть видеопоток: проверьте логин, пароль и RTSP-адрес.".to_string())
    } else {
        None
    };
    Ok(Json(RtspCredentialCheckResponse {
        valid_candidates: valid,
        error,
    }))
}

fn encode_rtsp_userinfo(value: &str) -> String {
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

fn rtsp_url_with_credentials(uri: &str, username: &str, password: &str) -> Result<String, String> {
    let (scheme, remainder) = uri.split_once("://").ok_or("invalid RTSP candidate URL")?;
    if scheme != "rtsp" && scheme != "rtspt" {
        return Err("candidate must use RTSP".into());
    }
    let authority_end = remainder
        .find(|ch| matches!(ch, '/' | '?' | '#'))
        .unwrap_or(remainder.len());
    let authority = &remainder[..authority_end];
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let (host, port) = match host_port.rsplit_once(':') {
        Some((host, port)) if port.bytes().all(|byte| byte.is_ascii_digit()) => (host, Some(port)),
        _ => (host_port, None),
    };
    if host.is_empty() {
        return Err("candidate has no host".into());
    }
    let address = host
        .parse::<Ipv4Addr>()
        .map_err(|_| "candidate host must be an IPv4 address")?;
    if !is_private_or_link_local(address) {
        return Err(
            "RTSP verification is restricted to private and link-local IPv4 addresses".into(),
        );
    }
    if port.is_some_and(|value| value.parse::<u16>().is_err()) {
        return Err("candidate contains an invalid RTSP port".into());
    }
    if uri.len() > 4096 || remainder[authority_end..].len() > 2048 {
        return Err("candidate RTSP URL is too long".into());
    }
    if username.is_empty() && password.is_empty() {
        return Ok(uri.to_string());
    }
    Ok(format!(
        "{scheme}://{}:{}@{}{}",
        encode_rtsp_userinfo(username),
        encode_rtsp_userinfo(password),
        host_port,
        &remainder[authority_end..]
    ))
}

async fn verify_rtsp_video(url: &str) -> bool {
    let mut command = Command::new("ffprobe");
    command
        .args([
            "-v",
            "error",
            "-rtsp_transport",
            "tcp",
            "-timeout",
            "7000000",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=codec_type,width,height",
            "-of",
            "json",
        ])
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let output = match timeout(Duration::from_secs(9), command.output()).await {
        Ok(Ok(output)) if output.status.success() => output,
        _ => return false,
    };
    let parsed: serde_json::Value = match serde_json::from_slice(&output.stdout) {
        Ok(value) => value,
        Err(_) => return false,
    };
    parsed
        .get("streams")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|streams| !streams.is_empty())
}

pub async fn discover_rtsp_devices(
    Json(request): Json<RtspDiscoveryRequest>,
) -> Result<Json<RtspDiscoveryResponse>, ApiError> {
    let _permit = RTSP_SCAN_SEMAPHORE
        .try_acquire()
        .map_err(|_| ApiError::Unavailable("RTSP discovery is already running".into()))?;
    if request.additional_cidrs.len() > 16 {
        return Err(ApiError::bad_request(
            "at most 16 additional CIDR ranges are allowed",
        ));
    }

    let selected_interface = match request.interface.as_deref() {
        Some(interface) => Some(interface.to_string()),
        None if request.subnet.is_none() && request.additional_cidrs.is_empty() => {
            Some(default_route_interface().await?)
        }
        None => None,
    };
    let (local_address, derived_subnet) = if let Some(interface) = selected_interface.as_deref() {
        if !valid_discovery_interface(interface) {
            return Err(ApiError::bad_request("invalid discovery interface name"));
        }
        let (address, subnet) = interface_ipv4_address(interface).await?;
        (Some(address), Some(subnet))
    } else {
        (None, None)
    };

    let mut cidrs = Vec::new();
    if let Some(subnet) = request.subnet.as_deref() {
        cidrs.push(parse_cidr(subnet).map_err(ApiError::bad_request)?);
    } else if let Some(subnet) = derived_subnet {
        cidrs.push(subnet);
    }
    for cidr in &request.additional_cidrs {
        if cidr.len() > 64 {
            return Err(ApiError::bad_request("additional CIDR entry is too long"));
        }
        cidrs.push(parse_cidr(cidr).map_err(ApiError::bad_request)?);
    }
    if cidrs.is_empty() {
        return Err(ApiError::bad_request(
            "select a network interface or enter at least one IPv4 CIDR range",
        ));
    }

    let mut hosts = HashSet::new();
    for cidr in cidrs {
        if !cidr_is_local(cidr) {
            return Err(ApiError::bad_request(
                "RTSP discovery is restricted to RFC1918 and link-local IPv4 networks",
            ));
        }
        for host in enumerate_hosts(cidr, MAX_SCAN_HOSTS).map_err(ApiError::bad_request)? {
            if Some(host) != local_address {
                hosts.insert(host);
                if hosts.len() > MAX_SCAN_HOSTS {
                    return Err(ApiError::bad_request(
                        "RTSP scan is limited to 4096 IPv4 hosts",
                    ));
                }
            }
        }
    }
    if hosts.is_empty() {
        return Err(ApiError::bad_request(
            "the selected scan ranges contain no remote hosts",
        ));
    }

    let mut ports = if request.ports.is_empty() {
        DEFAULT_PORTS.to_vec()
    } else {
        request.ports.clone()
    };
    if ports.len() > MAX_SCAN_PORTS || ports.contains(&0) {
        return Err(ApiError::bad_request(
            "RTSP scan accepts 1-8 valid TCP ports",
        ));
    }
    ports.sort_unstable();
    ports.dedup();

    let mut hosts: Vec<Ipv4Addr> = hosts.into_iter().collect();
    hosts.sort_unstable();
    let scanned_hosts = hosts.len();
    let scanned_ports = ports.len();
    let scanned_targets = scanned_hosts.saturating_mul(scanned_ports);
    let probe_timeout = Duration::from_millis(request.timeout_ms.unwrap_or(900).clamp(250, 2000));
    let started = Instant::now();
    // Materialize the bounded target list so the async handler does not
    // retain a borrow of the local ports vector across the stream pipeline.
    let targets: Vec<(Ipv4Addr, u16)> = hosts
        .into_iter()
        .flat_map(|host| ports.iter().copied().map(move |port| (host, port)))
        .collect();
    let mut devices: Vec<RtspDevice> =
        futures::stream::iter(targets)
            .map(|(host, port)| async move {
                probe_rtsp(host, port, probe_timeout, local_address).await
            })
            .buffer_unordered(64)
            .filter_map(|device| async move { device })
            .collect()
            .await;
    devices.sort_by(|left, right| left.host.cmp(&right.host).then(left.port.cmp(&right.port)));

    Ok(Json(RtspDiscoveryResponse {
        devices,
        scanned_hosts,
        scanned_ports,
        scanned_targets,
        elapsed_ms: started.elapsed().as_millis() as u64,
    }))
}

async fn default_route_interface() -> Result<String, ApiError> {
    let output = timeout(
        Duration::from_secs(3),
        Command::new("/usr/sbin/ip")
            .args(["-4", "route", "show", "default"])
            .output(),
    )
    .await
    .map_err(|_| ApiError::Unavailable("timed out while reading the default IPv4 route".into()))?
    .map_err(|error| {
        ApiError::Unavailable(format!("could not read the default IPv4 route: {error}"))
    })?;
    if !output.status.success() {
        return Err(ApiError::Unavailable(
            "ip route could not determine the default IPv4 interface".into(),
        ));
    }
    let routes = String::from_utf8_lossy(&output.stdout);
    parse_default_route_interface(&routes)
        .filter(|interface| valid_discovery_interface(interface))
        .map(str::to_string)
        .ok_or_else(|| {
            ApiError::Unavailable(
                "could not determine the default IPv4 interface; select one or enter a CIDR range"
                    .into(),
            )
        })
}

fn parse_default_route_interface(routes: &str) -> Option<&str> {
    routes.lines().find_map(|line| {
        let mut words = line.split_whitespace();
        if words.next()? != "default" {
            return None;
        }
        while let Some(word) = words.next() {
            if word == "dev" {
                return words.next();
            }
        }
        None
    })
}

fn cidr_is_local(cidr: Ipv4Cidr) -> bool {
    let size = 1u64 << (32 - cidr.prefix);
    let network = u64::from(cidr.network);
    let first = if cidr.prefix <= 30 {
        network + 1
    } else {
        network
    };
    let last = if cidr.prefix <= 30 {
        network + size - 2
    } else {
        network + size - 1
    };
    is_private_or_link_local(Ipv4Addr::from(first as u32))
        && is_private_or_link_local(Ipv4Addr::from(last as u32))
}

fn is_private_or_link_local(address: Ipv4Addr) -> bool {
    let [first, second, _, _] = address.octets();
    first == 10
        || (first == 172 && (16..=31).contains(&second))
        || (first == 192 && second == 168)
        || (first == 169 && second == 254)
}

fn enumerate_hosts(cidr: Ipv4Cidr, max_hosts: usize) -> Result<Vec<Ipv4Addr>, String> {
    let size = 1u64 << (32 - cidr.prefix);
    let network = u64::from(cidr.network);
    let (first, last) = if cidr.prefix <= 30 {
        (network + 1, network + size - 2)
    } else {
        (network, network + size - 1)
    };
    let count = last.saturating_sub(first).saturating_add(1);
    if count > max_hosts as u64 {
        return Err(format!("RTSP scan is limited to {MAX_SCAN_HOSTS} IPv4 hosts; split the range into smaller CIDRs"));
    }
    Ok((first..=last)
        .map(|value| Ipv4Addr::from(value as u32))
        .collect())
}

async fn probe_rtsp(
    host: Ipv4Addr,
    port: u16,
    probe_timeout: Duration,
    preferred_source: Option<Ipv4Addr>,
) -> Option<RtspDevice> {
    let address = SocketAddr::from((host, port));

    // In automatic mode, ask the kernel which source address it would use
    // for this destination. This is a route lookup only: UDP connect does
    // not send a packet. Binding the TCP socket to that source address keeps
    // the RTSP probe on the same interface selected by the routing table.
    let source = if let Some(source) = preferred_source {
        source
    } else {
        let route_socket = timeout(
            probe_timeout,
            UdpSocket::bind(SocketAddr::from(([0, 0, 0, 0], 0))),
        )
        .await
        .ok()?
        .ok()?;
        timeout(probe_timeout, route_socket.connect(address))
            .await
            .ok()?
            .ok()?;
        match route_socket.local_addr().ok()?.ip() {
            std::net::IpAddr::V4(source) => source,
            std::net::IpAddr::V6(_) => return None,
        }
    };

    let socket = TcpSocket::new_v4().ok()?;
    socket.bind(SocketAddr::from((source, 0))).ok()?;
    let mut stream = timeout(probe_timeout, socket.connect(address))
        .await
        .ok()?
        .ok()?;
    let request = format!(
        "OPTIONS rtsp://{host}:{port}/ RTSP/1.0\r\nCSeq: 1\r\nUser-Agent: WallVision\r\n\r\n"
    );
    timeout(probe_timeout, stream.write_all(request.as_bytes()))
        .await
        .ok()?
        .ok()?;
    let mut buffer = [0u8; 4096];
    let size = timeout(probe_timeout, stream.read(&mut buffer))
        .await
        .ok()?
        .ok()?;
    if size == 0 {
        return None;
    }
    parse_rtsp_response(host, port, &String::from_utf8_lossy(&buffer[..size]))
}

fn parse_rtsp_response(host: Ipv4Addr, port: u16, response: &str) -> Option<RtspDevice> {
    let status_line = response.lines().next()?.trim();
    if !status_line.starts_with("RTSP/1.0 ") && !status_line.starts_with("RTSP/2.0 ") {
        return None;
    }
    let status_code = status_line.split_whitespace().nth(1)?.parse::<u16>().ok()?;
    let server = response.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.eq_ignore_ascii_case("server")
            .then(|| value.trim().chars().take(128).collect::<String>())
    });
    let requires_auth = status_code == 401
        || response.lines().any(|line| {
            line.split_once(':')
                .is_some_and(|(key, _)| key.eq_ignore_ascii_case("www-authenticate"))
        });
    let vendor = detect_vendor(server.as_deref());
    let host_text = host.to_string();
    let candidates = candidate_paths(vendor.as_deref())
        .into_iter()
        .map(|(label, path)| RtspStreamCandidate {
            label: label.to_string(),
            path: path.to_string(),
            uri: format!("rtsp://{host_text}:{port}{path}"),
        })
        .collect();
    Some(RtspDevice {
        host: host_text,
        port,
        status_code,
        server,
        vendor,
        requires_auth,
        candidates,
    })
}

fn detect_vendor(server: Option<&str>) -> Option<String> {
    let server = server?.to_ascii_lowercase();
    if server.contains("hikvision") || server.contains("hik-webs") {
        Some("Hikvision".into())
    } else if server.contains("dahua") || server.contains("dvr") {
        Some("Dahua".into())
    } else if server.contains("reolink") {
        Some("Reolink".into())
    } else if server.contains("axis") {
        Some("Axis".into())
    } else if server.contains("uniview") || server.contains("unv") {
        Some("Uniview".into())
    } else {
        None
    }
}

fn candidate_paths(vendor: Option<&str>) -> Vec<(&'static str, &'static str)> {
    match vendor {
        Some("Hikvision") => vec![
            ("Основной поток", "/Streaming/Channels/101"),
            ("Дополнительный поток", "/Streaming/Channels/102"),
        ],
        Some("Dahua") => vec![
            ("Основной поток", "/cam/realmonitor?channel=1&subtype=0"),
            (
                "Дополнительный поток",
                "/cam/realmonitor?channel=1&subtype=1",
            ),
        ],
        Some("Reolink") => vec![
            ("Основной поток", "/h264Preview_01_main"),
            ("Дополнительный поток", "/h264Preview_01_sub"),
        ],
        Some("Axis") => vec![("Поток", "/axis-media/media.amp")],
        Some("Uniview") => vec![("Поток", "/unicast/c1/s0/live")],
        _ => vec![
            ("RTSP live", "/live"),
            ("Поток 1", "/stream1"),
            ("H.264 preview", "/h264Preview_01_main"),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::{
        candidate_paths, cidr_is_local, detect_vendor, enumerate_hosts,
        parse_default_route_interface, parse_rtsp_response, rtsp_url_with_credentials,
    };
    use crate::http_api::handlers::discovery::{parse_cidr, Ipv4Cidr};
    use std::net::Ipv4Addr;

    #[test]
    fn rtsp_credentials_are_percent_encoded_without_changing_the_stream_path() {
        assert_eq!(
            rtsp_url_with_credentials(
                "rtsp://192.168.1.20:554/Streaming/Channels/101",
                "cam user",
                "p@ss:word",
            )
            .unwrap(),
            "rtsp://cam%20user:p%40ss%3Aword@192.168.1.20:554/Streaming/Channels/101",
        );
        assert_eq!(
            rtsp_url_with_credentials("rtsp://192.168.1.20/live", "", "").unwrap(),
            "rtsp://192.168.1.20/live",
        );
        assert!(rtsp_url_with_credentials("rtsp://8.8.8.8/live", "admin", "secret").is_err());
    }

    #[test]
    fn default_route_parser_uses_the_interface_from_ip_route_output() {
        assert_eq!(
            parse_default_route_interface(
                "default via 172.20.23.1 dev wlan0 proto dhcp metric 600\n"
            ),
            Some("wlan0"),
        );
        assert_eq!(parse_default_route_interface(""), None);
    }

    #[test]
    fn scan_ranges_are_limited_to_private_and_link_local_networks() {
        assert!(cidr_is_local(parse_cidr("192.168.50.0/24").unwrap()));
        assert!(cidr_is_local(parse_cidr("172.20.23.0/24").unwrap()));
        assert!(cidr_is_local(parse_cidr("10.10.0.0/16").unwrap()));
        assert!(cidr_is_local(parse_cidr("169.254.0.0/16").unwrap()));
        assert!(!cidr_is_local(parse_cidr("8.8.8.0/24").unwrap()));
        assert!(!cidr_is_local(parse_cidr("127.0.0.0/8").unwrap()));
    }

    #[test]
    fn cidr_enumeration_excludes_network_and_broadcast_addresses() {
        let hosts = enumerate_hosts(
            Ipv4Cidr {
                network: u32::from(Ipv4Addr::new(192, 168, 1, 0)),
                prefix: 30,
            },
            10,
        )
        .unwrap();
        assert_eq!(
            hosts,
            vec![Ipv4Addr::new(192, 168, 1, 1), Ipv4Addr::new(192, 168, 1, 2)]
        );
    }

    #[test]
    fn cidr_enumeration_rejects_large_ranges_before_scanning() {
        assert!(enumerate_hosts(
            Ipv4Cidr {
                network: 0,
                prefix: 16
            },
            4096
        )
        .is_err());
    }

    #[test]
    fn rtsp_server_banner_identifies_vendor_and_auth_requirement() {
        let response = "RTSP/1.0 401 Unauthorized\r\nCSeq: 1\r\nServer: Hikvision-Webs\r\nWWW-Authenticate: Digest realm=\"IP Camera\"\r\n\r\n";
        let device = parse_rtsp_response(Ipv4Addr::new(192, 168, 1, 20), 554, response).unwrap();
        assert_eq!(device.vendor.as_deref(), Some("Hikvision"));
        assert!(device.requires_auth);
        assert_eq!(device.candidates[0].path, "/Streaming/Channels/101");
    }

    #[test]
    fn unknown_server_gets_generic_candidates() {
        assert_eq!(detect_vendor(Some("Generic RTSP server")), None);
        assert_eq!(candidate_paths(None).len(), 3);
    }
}
