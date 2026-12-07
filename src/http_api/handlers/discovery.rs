// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded WS-Discovery probe for ONVIF devices on the local network.
//! This does not scan arbitrary ports or attempt credentials.
use std::{
    collections::HashMap,
    net::{Ipv4Addr, SocketAddr},
    process::Stdio,
    time::{Duration, Instant},
};

use axum::extract::Json;
use serde::{Deserialize, Serialize};
use tokio::{net::UdpSocket, process::Command, sync::Semaphore, time::timeout_at};

use crate::http_api::errors::ApiError;

static DISCOVERY_SEMAPHORE: Semaphore = Semaphore::const_new(1);
const MULTICAST: &str = "239.255.255.250:3702";

#[derive(Debug, Deserialize)]
pub struct DiscoveryRequest {
    /// Optional interface name. When selected, the probe socket binds to its IPv4 address.
    #[serde(default)]
    pub interface: Option<String>,
    /// Optional IPv4 CIDR filter, e.g. 192.168.1.0/24. WS-Discovery remains
    /// multicast; the filter only limits which replies are returned.
    #[serde(default)]
    pub subnet: Option<String>,
    /// Additional CIDR ranges are combined with subnet as an allow-list union.
    #[serde(default)]
    pub additional_cidrs: Vec<String>,
    /// Reply collection window, clamped to 1-8 seconds.
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OnvifDevice {
    pub host: String,
    pub xaddrs: Vec<String>,
    pub types: Option<String>,
    pub scopes: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct DiscoveryResponse {
    pub devices: Vec<OnvifDevice>,
    pub elapsed_ms: u64,
    pub method: String,
}

pub async fn discover_onvif(
    Json(request): Json<DiscoveryRequest>,
) -> Result<Json<DiscoveryResponse>, ApiError> {
    let _permit = DISCOVERY_SEMAPHORE
        .try_acquire()
        .map_err(|_| ApiError::Unavailable("ONVIF discovery is already running".into()))?;
    if request.additional_cidrs.len() > 16 {
        return Err(ApiError::bad_request(
            "at most 16 additional CIDR ranges are allowed",
        ));
    }
    let interface = request.interface.as_deref();
    let (bind_address, derived_subnet) = if let Some(interface) = interface {
        if !valid_discovery_interface(interface) {
            return Err(ApiError::bad_request("invalid discovery interface name"));
        }
        let (address, subnet) = interface_ipv4_address(interface).await?;
        (SocketAddr::new(address.into(), 0), Some(subnet))
    } else {
        ("0.0.0.0:0".parse().expect("static socket address"), None)
    };
    let mut filters = Vec::new();
    if let Some(subnet) = request.subnet.as_deref() {
        filters.push(parse_cidr(subnet).map_err(ApiError::bad_request)?);
    } else if let Some(subnet) = derived_subnet {
        filters.push(subnet);
    }
    for cidr in &request.additional_cidrs {
        if cidr.len() > 64 {
            return Err(ApiError::bad_request("additional CIDR entry is too long"));
        }
        filters.push(parse_cidr(cidr).map_err(ApiError::bad_request)?);
    }
    let timeout_ms = request.timeout_ms.unwrap_or(3000).clamp(1000, 8000);
    let started = Instant::now();

    let socket = UdpSocket::bind(bind_address).await.map_err(|error| {
        ApiError::Unavailable(format!("cannot open WS-Discovery socket: {error}"))
    })?;
    socket.set_broadcast(true).map_err(|error| {
        ApiError::Unavailable(format!("cannot enable discovery broadcast: {error}"))
    })?;

    let message_id = uuid::Uuid::new_v4();
    let probe = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<e:Envelope xmlns:e="http://www.w3.org/2003/05/soap-envelope"
 xmlns:w="http://schemas.xmlsoap.org/ws/2004/08/addressing"
 xmlns:d="http://schemas.xmlsoap.org/ws/2005/04/discovery">
 <e:Header>
  <w:MessageID>urn:uuid:{message_id}</w:MessageID>
  <w:To>urn:schemas-xmlsoap-org:ws:2005:04:discovery</w:To>
  <w:Action>http://schemas.xmlsoap.org/ws/2005/04/discovery/Probe</w:Action>
 </e:Header>
 <e:Body><d:Probe/></e:Body>
</e:Envelope>"#
    );
    socket
        .send_to(probe.as_bytes(), MULTICAST)
        .await
        .map_err(|error| {
            ApiError::Unavailable(format!("cannot send WS-Discovery probe: {error}"))
        })?;

    let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
    let mut buffer = vec![0u8; 16 * 1024];
    let mut devices: HashMap<String, OnvifDevice> = HashMap::new();

    loop {
        let received = match timeout_at(deadline, socket.recv_from(&mut buffer)).await {
            Ok(Ok((size, _peer))) => size,
            Ok(Err(error)) => {
                return Err(ApiError::Unavailable(format!(
                    "WS-Discovery receive failed: {error}"
                )));
            }
            Err(_) => break,
        };
        let xml = String::from_utf8_lossy(&buffer[..received]);
        let xaddrs = extract_local_element(&xml, "XAddrs")
            .unwrap_or_default()
            .split_whitespace()
            .map(xml_unescape)
            .filter(|value| value.starts_with("http://") || value.starts_with("https://"))
            .collect::<Vec<_>>();
        if xaddrs.is_empty() {
            continue;
        }
        let Some(host) = xaddrs.iter().find_map(|url| url_host(url)) else {
            continue;
        };
        if !filters.is_empty() && !filters.iter().any(|network| cidr_contains(*network, &host)) {
            continue;
        }
        let key = host.to_string();
        let entry = devices.entry(key.clone()).or_insert_with(|| OnvifDevice {
            host: key,
            xaddrs: Vec::new(),
            types: extract_local_element(&xml, "Types").map(|value| xml_unescape(&value)),
            scopes: extract_local_element(&xml, "Scopes").map(|value| xml_unescape(&value)),
        });
        for address in xaddrs {
            if !entry.xaddrs.contains(&address) {
                entry.xaddrs.push(address);
            }
        }
    }

    let mut devices = devices.into_values().collect::<Vec<_>>();
    devices.sort_by(|left, right| left.host.cmp(&right.host));
    Ok(Json(DiscoveryResponse {
        devices,
        elapsed_ms: started.elapsed().as_millis() as u64,
        method: interface
            .map(|name| format!("WS-Discovery multicast via {name}"))
            .unwrap_or_else(|| "WS-Discovery multicast via default route".into()),
    }))
}

#[derive(Debug, Deserialize)]
pub struct DeviceInfoRequest {
    /// ONVIF XAddr returned by WS-Discovery. Only literal private IPv4 targets are accepted.
    pub xaddr: String,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct DeviceInfoResponse {
    pub host: String,
    pub manufacturer: Option<String>,
    pub model: Option<String>,
    pub firmware_version: Option<String>,
    pub serial_number: Option<String>,
    pub hardware_id: Option<String>,
}

static DEVICE_INFO_SEMAPHORE: Semaphore = Semaphore::const_new(2);

/// Query one discovered ONVIF endpoint using credentials explicitly supplied by the operator.
/// No credential guessing, arbitrary DNS targets, or unbounded response bodies.
pub async fn get_device_info(
    Json(request): Json<DeviceInfoRequest>,
) -> Result<Json<DeviceInfoResponse>, ApiError> {
    let _permit = DEVICE_INFO_SEMAPHORE
        .try_acquire()
        .map_err(|_| ApiError::Unavailable("ONVIF device query limit reached".into()))?;
    if request.username.as_deref().is_some_and(str::is_empty)
        || (request.username.is_none() && request.password.is_some())
    {
        return Err(ApiError::bad_request(
            "provide a non-empty username when supplying ONVIF credentials",
        ));
    }
    let (url, address) = validate_onvif_xaddr(&request.xaddr)?;

    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(5))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|error| ApiError::Unavailable(format!("cannot create ONVIF client: {error}")))?;
    let envelope = r#"<?xml version="1.0" encoding="UTF-8"?>
<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope"
 xmlns:tds="http://www.onvif.org/ver10/device/wsdl">
 <s:Body><tds:GetDeviceInformation/></s:Body>
</s:Envelope>"#;
    let call = client
        .post(url)
        .header("Content-Type", "application/soap+xml; charset=utf-8")
        .body(envelope);
    let response = super::onvif_auth::send(
        &client,
        call,
        request.username.as_deref(),
        request.password.as_deref(),
    )
    .await
    .map_err(|_| {
        ApiError::Unavailable(
            "ONVIF authentication failed; check credentials and device authentication mode".into(),
        )
    })?;
    if !response.status().is_success() {
        return Err(ApiError::Unavailable(format!(
            "ONVIF device returned HTTP {}",
            response.status()
        )));
    }
    if response
        .content_length()
        .is_some_and(|length| length > 65_536)
    {
        return Err(ApiError::Unavailable(
            "ONVIF response exceeds 64 KiB".into(),
        ));
    }
    let mut bytes = Vec::new();
    let mut response = response;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| ApiError::Unavailable("could not read ONVIF response".into()))?
    {
        if bytes.len() + chunk.len() > 65_536 {
            return Err(ApiError::Unavailable(
                "ONVIF response exceeds 64 KiB".into(),
            ));
        }
        bytes.extend_from_slice(&chunk);
    }
    let xml = std::str::from_utf8(&bytes)
        .map_err(|_| ApiError::Unavailable("ONVIF response is not UTF-8 XML".into()))?;
    Ok(Json(DeviceInfoResponse {
        host: address.to_string(),
        manufacturer: extract_local_element(xml, "Manufacturer").map(|v| xml_unescape(&v)),
        model: extract_local_element(xml, "Model").map(|v| xml_unescape(&v)),
        firmware_version: extract_local_element(xml, "FirmwareVersion").map(|v| xml_unescape(&v)),
        serial_number: extract_local_element(xml, "SerialNumber").map(|v| xml_unescape(&v)),
        hardware_id: extract_local_element(xml, "HardwareId").map(|v| xml_unescape(&v)),
    }))
}

fn validate_onvif_xaddr(value: &str) -> Result<(reqwest::Url, Ipv4Addr), ApiError> {
    let url =
        reqwest::Url::parse(value).map_err(|_| ApiError::bad_request("invalid ONVIF XAddr"))?;
    if !matches!(url.scheme(), "http" | "https")
        || url.username() != ""
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(ApiError::bad_request(
            "ONVIF XAddr must be an HTTP(S) URL without embedded credentials or fragment",
        ));
    }
    let host = url
        .host_str()
        .ok_or_else(|| ApiError::bad_request("ONVIF XAddr has no host"))?;
    let address = host
        .parse::<Ipv4Addr>()
        .map_err(|_| ApiError::bad_request("ONVIF XAddr must use a literal IPv4 address"))?;
    if !(address.is_private() || address.is_link_local()) || address.is_loopback() {
        return Err(ApiError::bad_request(
            "ONVIF target must be on a private or link-local IPv4 network",
        ));
    }
    Ok((url, address))
}

#[derive(Debug, Deserialize)]
pub struct ProfilesRequest {
    pub xaddr: String,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OnvifProfile {
    pub token: String,
    pub name: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ProfilesResponse {
    pub host: String,
    pub profiles: Vec<OnvifProfile>,
}

/// Read media profiles from one explicitly selected ONVIF device.
pub async fn get_media_profiles(
    Json(request): Json<ProfilesRequest>,
) -> Result<Json<ProfilesResponse>, ApiError> {
    let _permit = DEVICE_INFO_SEMAPHORE
        .try_acquire()
        .map_err(|_| ApiError::Unavailable("ONVIF device query limit reached".into()))?;
    validate_credentials(request.username.as_deref(), request.password.as_deref())?;
    let (url, address) = validate_onvif_xaddr(&request.xaddr)?;
    let media_url = onvif_media_service_url(
        url,
        address,
        request.username.as_deref(),
        request.password.as_deref(),
    )
    .await?;
    let xml = onvif_soap_post(
        media_url,
        request.username.as_deref(),
        request.password.as_deref(),
        r#"<trt:GetProfiles/>"#,
    )
    .await?;
    let profiles = extract_profiles(&xml);
    if profiles.is_empty() {
        return Err(ApiError::Unavailable(
            "ONVIF device returned no media profiles".into(),
        ));
    }
    Ok(Json(ProfilesResponse {
        host: address.to_string(),
        profiles,
    }))
}

#[derive(Debug, Deserialize)]
pub struct StreamUriRequest {
    pub xaddr: String,
    pub profile_token: String,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct StreamUriResponse {
    pub host: String,
    pub profile_token: String,
    pub uri: String,
}

/// Resolve an RTSP URI for a profile explicitly selected by the operator.
pub async fn get_stream_uri(
    Json(request): Json<StreamUriRequest>,
) -> Result<Json<StreamUriResponse>, ApiError> {
    let _permit = DEVICE_INFO_SEMAPHORE
        .try_acquire()
        .map_err(|_| ApiError::Unavailable("ONVIF device query limit reached".into()))?;
    validate_credentials(request.username.as_deref(), request.password.as_deref())?;
    if request.profile_token.is_empty()
        || request.profile_token.len() > 256
        || request.profile_token.chars().any(char::is_control)
    {
        return Err(ApiError::bad_request("invalid ONVIF profile token"));
    }
    let (url, address) = validate_onvif_xaddr(&request.xaddr)?;
    let token = xml_escape(&request.profile_token);
    let body = format!(
        r#"<trt:GetStreamUri>
<trt:StreamSetup><tt:Stream>RTP-Unicast</tt:Stream>
<tt:Transport><tt:Protocol>RTSP</tt:Protocol></tt:Transport></trt:StreamSetup>
<trt:ProfileToken>{token}</trt:ProfileToken>
</trt:GetStreamUri>"#
    );
    let media_url = onvif_media_service_url(
        url,
        address,
        request.username.as_deref(),
        request.password.as_deref(),
    )
    .await?;
    let xml = onvif_soap_post(
        media_url,
        request.username.as_deref(),
        request.password.as_deref(),
        &body,
    )
    .await?;
    let uri = extract_local_element(&xml, "Uri")
        .map(|value| xml_unescape(&value))
        .ok_or_else(|| ApiError::Unavailable("ONVIF device did not return a stream URI".into()))?;
    let stream_url = reqwest::Url::parse(&uri)
        .map_err(|_| ApiError::Unavailable("ONVIF returned an invalid stream URI".into()))?;
    let expected_host = address.to_string();
    if !matches!(stream_url.scheme(), "rtsp" | "rtsps")
        || stream_url.host_str() != Some(expected_host.as_str())
    {
        return Err(ApiError::Unavailable(
            "ONVIF returned an RTSP URI that does not point to the discovered device".into(),
        ));
    }
    Ok(Json(StreamUriResponse {
        host: address.to_string(),
        profile_token: request.profile_token,
        uri,
    }))
}

fn validate_credentials(username: Option<&str>, password: Option<&str>) -> Result<(), ApiError> {
    if username.is_some_and(str::is_empty) || (username.is_none() && password.is_some()) {
        return Err(ApiError::bad_request(
            "provide a non-empty username when supplying ONVIF credentials",
        ));
    }
    Ok(())
}

async fn onvif_soap_post(
    url: reqwest::Url,
    username: Option<&str>,
    password: Option<&str>,
    body: &str,
) -> Result<String, ApiError> {
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(5))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|error| ApiError::Unavailable(format!("cannot create ONVIF client: {error}")))?;
    let envelope = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope"
 xmlns:tds="http://www.onvif.org/ver10/device/wsdl"
 xmlns:trt="http://www.onvif.org/ver10/media/wsdl"
 xmlns:tt="http://www.onvif.org/ver10/schema">
 <s:Body>{body}</s:Body>
</s:Envelope>"#
    );
    let call = client
        .post(url)
        .header("Content-Type", "application/soap+xml; charset=utf-8")
        .body(envelope);
    let mut response = super::onvif_auth::send(&client, call, username, password)
        .await
        .map_err(|_| {
            ApiError::Unavailable(
                "ONVIF authentication failed; check credentials and device authentication mode"
                    .into(),
            )
        })?;
    if !response.status().is_success() {
        return Err(ApiError::Unavailable(format!(
            "ONVIF device returned HTTP {}",
            response.status()
        )));
    }
    if response
        .content_length()
        .is_some_and(|length| length > 65_536)
    {
        return Err(ApiError::Unavailable(
            "ONVIF response exceeds 64 KiB".into(),
        ));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| ApiError::Unavailable("could not read ONVIF response".into()))?
    {
        if bytes.len() + chunk.len() > 65_536 {
            return Err(ApiError::Unavailable(
                "ONVIF response exceeds 64 KiB".into(),
            ));
        }
        bytes.extend_from_slice(&chunk);
    }
    String::from_utf8(bytes)
        .map_err(|_| ApiError::Unavailable("ONVIF response is not UTF-8 XML".into()))
}

async fn onvif_media_service_url(
    device_url: reqwest::Url,
    device_address: Ipv4Addr,
    username: Option<&str>,
    password: Option<&str>,
) -> Result<reqwest::Url, ApiError> {
    let capabilities = onvif_soap_post(
        device_url.clone(),
        username,
        password,
        r#"<tds:GetCapabilities><tds:Category>All</tds:Category></tds:GetCapabilities>"#,
    )
    .await?;
    let media_xaddr = extract_media_xaddr(&capabilities).ok_or_else(|| {
        ApiError::Unavailable("ONVIF device did not advertise a Media service XAddr".into())
    })?;
    let (media_url, media_address) = validate_onvif_xaddr(&media_xaddr)?;
    if media_address != device_address {
        return Err(ApiError::bad_request(
            "ONVIF Media service must use the same local device address",
        ));
    }
    Ok(media_url)
}

fn extract_media_xaddr(xml: &str) -> Option<String> {
    let mut offset = 0;
    while let Some(relative) = xml[offset..].find('<') {
        let start = offset + relative;
        let end = start + xml[start..].find('>')?;
        let tag = &xml[start..=end];
        if tag.starts_with("</") {
            offset = end + 1;
            continue;
        }
        let name = tag[1..]
            .split(|character: char| character.is_whitespace() || character == '>')
            .next()?;
        if name.rsplit(':').next() == Some("Media") {
            let closing = format!("</{name}>");
            let body_start = end + 1;
            let body_end = body_start + xml[body_start..].find(&closing)?;
            return extract_local_element(&xml[body_start..body_end], "XAddr")
                .map(|value| xml_unescape(&value));
        }
        offset = end + 1;
    }
    None
}

fn extract_profiles(xml: &str) -> Vec<OnvifProfile> {
    let mut profiles = Vec::new();
    let mut offset = 0;
    while let Some(relative) = xml[offset..].find("<") {
        let start = offset + relative;
        let Some(end_relative) = xml[start..].find('>') else {
            break;
        };
        let end = start + end_relative;
        let tag = &xml[start..=end];
        let local = tag
            .trim_start_matches('<')
            .split_whitespace()
            .next()
            .unwrap_or("");
        if local.rsplit(':').next() != Some("Profiles") || tag.starts_with("</") {
            offset = end + 1;
            continue;
        }
        let Some(token) = xml_attribute(tag, "token") else {
            offset = end + 1;
            continue;
        };
        let rest = &xml[end + 1..];
        let closing = format!("</{local}>");
        let Some(close) = rest.find(&closing) else {
            offset = end + 1;
            continue;
        };
        let name = extract_local_element(&rest[..close], "Name").map(|value| xml_unescape(&value));
        profiles.push(OnvifProfile {
            token: xml_unescape(&token),
            name,
        });
        offset = end + 1 + close + closing.len();
        if offset >= xml.len() {
            break;
        }
    }
    profiles
}

fn xml_attribute(tag: &str, name: &str) -> Option<String> {
    let needle = format!("{name}=");
    let start = tag.find(&needle)? + needle.len();
    let quote = tag.as_bytes().get(start).copied()?;
    if quote != b'"' && quote != b'\'' {
        return None;
    }
    let value_start = start + 1;
    let value_end = tag[value_start..].find(char::from(quote))? + value_start;
    Some(tag[value_start..value_end].to_string())
}

fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[derive(Clone, Copy)]
pub(crate) struct Ipv4Cidr {
    pub(crate) network: u32,
    pub(crate) prefix: u8,
}

pub(crate) fn valid_discovery_interface(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 15
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b':'))
}

pub(crate) async fn interface_ipv4_address(
    interface: &str,
) -> Result<(Ipv4Addr, Ipv4Cidr), ApiError> {
    let output = tokio::time::timeout(
        Duration::from_secs(3),
        Command::new("/usr/sbin/ip")
            .args(["-4", "-o", "addr", "show", "dev", interface])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| ApiError::Unavailable("interface address lookup timed out".into()))?
    .map_err(|_| ApiError::Unavailable("iproute2 is unavailable".into()))?;
    if !output.status.success() || output.stdout.len() > 16 * 1024 {
        return Err(ApiError::Unavailable(
            "could not read selected interface addresses".into(),
        ));
    }
    let text = std::str::from_utf8(&output.stdout)
        .map_err(|_| ApiError::Unavailable("interface address output is invalid".into()))?;
    parse_interface_ipv4(text).ok_or_else(|| {
        ApiError::Unavailable("selected interface has no usable IPv4 address".into())
    })
}

fn parse_interface_ipv4(output: &str) -> Option<(Ipv4Addr, Ipv4Cidr)> {
    for line in output.lines() {
        let fields = line.split_whitespace().collect::<Vec<_>>();
        if let Some(index) = fields.iter().position(|field| *field == "inet") {
            if let Some(cidr) = fields.get(index + 1) {
                let address = cidr.split('/').next()?.parse::<Ipv4Addr>().ok()?;
                if address.is_loopback() || address.is_unspecified() {
                    continue;
                }
                let subnet = parse_cidr(cidr).ok()?;
                return Some((address, subnet));
            }
        }
    }
    None
}

pub(crate) fn parse_cidr(value: &str) -> Result<Ipv4Cidr, String> {
    let (address, prefix) = value
        .split_once('/')
        .ok_or_else(|| "subnet must use CIDR notation, for example 192.168.1.0/24".to_string())?;
    let address = address
        .parse::<Ipv4Addr>()
        .map_err(|_| "subnet must be an IPv4 CIDR".to_string())?;
    let prefix = prefix
        .parse::<u8>()
        .map_err(|_| "CIDR prefix must be between 0 and 32".to_string())?;
    if prefix > 32 {
        return Err("CIDR prefix must be between 0 and 32".into());
    }
    let mask = if prefix == 0 {
        0
    } else {
        u32::MAX << (32 - prefix)
    };
    Ok(Ipv4Cidr {
        network: u32::from(address) & mask,
        prefix,
    })
}

fn cidr_contains(network: Ipv4Cidr, host: &str) -> bool {
    let Ok(address) = host.parse::<Ipv4Addr>() else {
        return false;
    };
    let mask = if network.prefix == 0 {
        0
    } else {
        u32::MAX << (32 - network.prefix)
    };
    (u32::from(address) & mask) == network.network
}

fn url_host(url: &str) -> Option<String> {
    let (_, rest) = url.split_once("://")?;
    let authority = rest.split('/').next()?;
    let authority = authority.rsplit('@').next()?;
    if let Some(bracketed) = authority.strip_prefix('[') {
        return bracketed.split(']').next().map(str::to_string);
    }
    Some(authority.split(':').next().unwrap_or_default().to_string())
        .filter(|host| !host.is_empty())
}

fn extract_local_element(xml: &str, local_name: &str) -> Option<String> {
    let marker = format!("{local_name}>");
    let marker_index = xml.find(&marker)?;
    let open = xml[..marker_index].rfind('<')?;
    let value_start = marker_index + marker.len();
    let value_end = xml[value_start..].find("</")? + value_start;
    if value_end <= open {
        return None;
    }
    Some(xml[value_start..value_end].trim().to_string())
}

fn xml_unescape(value: &str) -> String {
    value
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

#[cfg(test)]
mod tests {
    use super::{
        cidr_contains, extract_local_element, extract_media_xaddr, extract_profiles, parse_cidr,
        parse_interface_ipv4, url_host, valid_discovery_interface, validate_onvif_xaddr,
        xml_unescape,
    };

    #[test]
    fn onvif_endpoint_validation_rejects_non_lan_and_ambiguous_targets() {
        assert!(validate_onvif_xaddr("http://192.168.1.20/onvif/device_service").is_ok());
        assert!(validate_onvif_xaddr("https://169.254.1.20/onvif/device_service").is_ok());
        assert!(validate_onvif_xaddr("http://8.8.8.8/onvif/device_service").is_err());
        assert!(validate_onvif_xaddr("http://127.0.0.1/onvif/device_service").is_err());
        assert!(validate_onvif_xaddr("http://camera.local/onvif/device_service").is_err());
        assert!(validate_onvif_xaddr("http://user:pass@192.168.1.20/onvif").is_err());
        assert!(validate_onvif_xaddr("http://192.168.1.20/onvif#fragment").is_err());
    }

    #[test]
    fn extracts_onvif_media_endpoint_and_profiles() {
        let capabilities = r#"<tds:Capabilities><tt:Media><tt:XAddr>http://192.168.1.20/onvif/media</tt:XAddr></tt:Media></tds:Capabilities>"#;
        assert_eq!(
            extract_media_xaddr(capabilities).as_deref(),
            Some("http://192.168.1.20/onvif/media")
        );

        let profiles = r#"<trt:GetProfilesResponse>
<trt:Profiles token="Profile_1"><tt:Name>Main Stream</tt:Name></trt:Profiles>
<trt:Profiles token="Profile_2"><tt:Name>Sub Stream</tt:Name></trt:Profiles>
</trt:GetProfilesResponse>"#;
        let parsed = extract_profiles(profiles);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].token, "Profile_1");
        assert_eq!(parsed[0].name.as_deref(), Some("Main Stream"));
        assert_eq!(parsed[1].token, "Profile_2");
        assert_eq!(parsed[1].name.as_deref(), Some("Sub Stream"));
    }

    #[test]
    fn xml_escape_protects_profile_token() {
        assert_eq!(
            super::xml_escape("Main&<stream>"),
            "Main&amp;&lt;stream&gt;"
        );
    }

    #[test]
    fn extracts_namespace_prefixed_onvif_fields() {
        let xml = r#"<d:ProbeMatch><d:XAddrs>http://192.168.1.20/onvif/device_service</d:XAddrs><d:Types>dn:NetworkVideoTransmitter</d:Types><d:Scopes>onvif://www.onvif.org/name/Cam&amp;Gate</d:Scopes></d:ProbeMatch>"#;
        assert_eq!(
            extract_local_element(xml, "XAddrs").as_deref(),
            Some("http://192.168.1.20/onvif/device_service")
        );
        assert_eq!(
            extract_local_element(xml, "Types").as_deref(),
            Some("dn:NetworkVideoTransmitter")
        );
        assert_eq!(
            xml_unescape(extract_local_element(xml, "Scopes").as_deref().unwrap()),
            "onvif://www.onvif.org/name/Cam&Gate"
        );
    }

    #[test]
    fn selected_interface_address_derives_its_subnet() {
        let parsed = parse_interface_ipv4(
            "2: wlan0 inet 192.168.10.24/24 brd 192.168.10.255 scope global wlan0",
        );
        assert_eq!(
            parsed.map(|value| value.0),
            Some("192.168.10.24".parse().unwrap())
        );
        assert!(parsed.is_some_and(|value| cidr_contains(value.1, "192.168.10.99")));
        assert!(!parsed.is_some_and(|value| cidr_contains(value.1, "192.168.11.99")));
    }

    #[test]
    fn discovery_interface_names_are_validated() {
        assert!(valid_discovery_interface("wlan0"));
        assert!(valid_discovery_interface("wlx001122334455"));
        assert!(!valid_discovery_interface("../eth0"));
        assert!(!valid_discovery_interface("eth0;reboot"));
    }

    #[test]
    fn extracts_device_host_and_filters_cidr() {
        assert_eq!(
            url_host("http://192.168.1.20:8080/onvif/device_service").as_deref(),
            Some("192.168.1.20")
        );
        let network = parse_cidr("192.168.1.0/24").unwrap();
        assert!(cidr_contains(network, "192.168.1.20"));
        assert!(!cidr_contains(network, "192.168.2.20"));
        assert!(parse_cidr("192.168.1.0/33").is_err());
    }
}
