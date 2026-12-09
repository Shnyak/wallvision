// SPDX-License-Identifier: GPL-3.0-or-later
//! Read-only vendor-specific NVR channel discovery.
//! Only private/link-local IPv4 targets are accepted. Credentials are sent
//! only after an HTTP Basic/Digest challenge and are never returned or logged.

use std::{collections::BTreeMap, net::Ipv4Addr, time::Duration};

use axum::extract::Json;
use reqwest::{Client, Response, StatusCode, Url};
use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;

use crate::http_api::{errors::ApiError, state::AppState};
use axum::extract::State;

static NVR_SEMAPHORE: Semaphore = Semaphore::const_new(2);
const MAX_RESPONSE_BYTES: usize = 64 * 1024;
const MAX_CHANNELS: u32 = 64;

fn default_http_port() -> u16 {
    80
}

fn default_rtsp_port() -> u16 {
    554
}

#[derive(Deserialize)]
pub struct NvrDiscoveryRequest {
    pub host: String,
    #[serde(default = "default_http_port")]
    pub http_port: u16,
    #[serde(default = "default_rtsp_port")]
    pub rtsp_port: u16,
    #[serde(default = "default_vendor")]
    pub vendor: String,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub credential_profile_id: Option<String>,
}

fn default_vendor() -> String {
    "auto".into()
}

#[derive(Debug, Clone, Serialize)]
pub struct NvrChannel {
    pub channel: u32,
    pub name: String,
    pub main_stream_path: String,
    pub sub_stream_path: String,
    pub online: Option<bool>,
    pub source_ip: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct NvrDiscoveryResponse {
    pub host: String,
    pub vendor: String,
    pub model: Option<String>,
    pub rtsp_port: u16,
    pub channels: Vec<NvrChannel>,
    pub manual_channel_fallback: bool,
}

pub async fn discover_nvr_channels(
    State(state): State<AppState>,
    Json(mut request): Json<NvrDiscoveryRequest>,
) -> Result<Json<NvrDiscoveryResponse>, ApiError> {
    if let Some(profile_id) = request.credential_profile_id.take() {
        let config = state.config.read().await;
        let profile = config
            .credential_profiles
            .get(&profile_id)
            .ok_or_else(|| ApiError::bad_request("credential profile not found"))?;
        request.username = Some(profile.username.clone());
        request.password = Some(profile.password.clone());
    }
    let _permit = NVR_SEMAPHORE
        .try_acquire()
        .map_err(|_| ApiError::Unavailable("device discovery is already running".into()))?;
    let address = validate_host(&request.host)?;
    if request.http_port == 0 || request.rtsp_port == 0 {
        return Err(ApiError::bad_request(
            "HTTP and RTSP ports must be between 1 and 65535",
        ));
    }
    validate_credentials(request.username.as_deref(), request.password.as_deref())?;

    let vendor = request.vendor.trim().to_ascii_lowercase();
    if !matches!(vendor.as_str(), "auto" | "hikvision" | "dahua") {
        return Err(ApiError::bad_request(
            "vendor must be auto, hikvision or dahua",
        ));
    }

    let base = Url::parse(&format!("http://{}:{}/", address, request.http_port))
        .map_err(|_| ApiError::bad_request("invalid NVR address"))?;
    let client = Client::builder()
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(6))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| ApiError::Unavailable("cannot create NVR HTTP client".into()))?;

    let result = match vendor.as_str() {
        "hikvision" => {
            discover_hikvision(
                &client,
                &base,
                address,
                request.rtsp_port,
                request.username.as_deref(),
                request.password.as_deref(),
            )
            .await?
        }
        "dahua" => {
            discover_dahua(
                &client,
                &base,
                address,
                request.rtsp_port,
                request.username.as_deref(),
                request.password.as_deref(),
            )
            .await?
        }
        _ => {
            if let Some(result) = discover_hikvision(
                &client,
                &base,
                address,
                request.rtsp_port,
                request.username.as_deref(),
                request.password.as_deref(),
            )
            .await?
            {
                Some(result)
            } else {
                discover_dahua(
                    &client,
                    &base,
                    address,
                    request.rtsp_port,
                    request.username.as_deref(),
                    request.password.as_deref(),
                )
                .await?
            }
        }
    };

    let (vendor, model, channels) = result.ok_or_else(|| {
        ApiError::Unavailable(
            "NVR vendor API was not recognized. Select Hikvision or Dahua manually, or use manual channel fallback.".into(),
        )
    })?;
    if channels.is_empty() {
        return Err(ApiError::Unavailable(
            "NVR API responded but did not return any channels".into(),
        ));
    }

    Ok(Json(NvrDiscoveryResponse {
        host: address.to_string(),
        vendor,
        model,
        rtsp_port: request.rtsp_port,
        channels,
        manual_channel_fallback: true,
    }))
}

async fn discover_hikvision(
    client: &Client,
    base: &Url,
    address: Ipv4Addr,
    rtsp_port: u16,
    username: Option<&str>,
    password: Option<&str>,
) -> Result<Option<(String, Option<String>, Vec<NvrChannel>)>, ApiError> {
    let Some(info) = get_text(client, base, "/ISAPI/System/deviceInfo", username, password).await?
    else {
        return Ok(None);
    };
    if extract_blocks(&info, "DeviceInfo").is_empty() {
        return Ok(None);
    }

    let device_type = local_element(&info, "deviceType");
    let model = local_element(&info, "model").or_else(|| device_type.clone());
    let standalone_camera = is_hikvision_camera(device_type.as_deref(), model.as_deref());
    let input_xml = get_text(
        client,
        base,
        "/ISAPI/ContentMgmt/InputProxy/channels",
        username,
        password,
    )
    .await
    .ok()
    .flatten()
    .unwrap_or_default();
    let status_xml = get_text(
        client,
        base,
        "/ISAPI/ContentMgmt/InputProxy/channels/status",
        username,
        password,
    )
    .await
    .ok()
    .flatten()
    .unwrap_or_default();
    let streams_xml = get_text(
        client,
        base,
        "/ISAPI/Streaming/channels",
        username,
        password,
    )
    .await
    .ok()
    .flatten()
    .unwrap_or_default();

    let mut channels = parse_hikvision_channels(&input_xml, &status_xml, &streams_xml, rtsp_port);
    if channels.is_empty() && standalone_camera {
        channels.push(NvrChannel {
            channel: 1,
            name: "Camera 1".into(),
            main_stream_path: "/Streaming/Channels/101".into(),
            sub_stream_path: "/Streaming/Channels/102".into(),
            online: None,
            source_ip: None,
        });
    }
    if channels.is_empty() {
        return Err(ApiError::Unavailable(
            "Hikvision API responded, but no camera or NVR channels were returned".into(),
        ));
    }
    let _ = address;
    Ok(Some(("Hikvision".into(), model, channels)))
}

async fn discover_dahua(
    client: &Client,
    base: &Url,
    address: Ipv4Addr,
    rtsp_port: u16,
    username: Option<&str>,
    password: Option<&str>,
) -> Result<Option<(String, Option<String>, Vec<NvrChannel>)>, ApiError> {
    let Some(system_info) = get_text(
        client,
        base,
        "/cgi-bin/magicBox.cgi?action=getSystemInfo",
        username,
        password,
    )
    .await?
    else {
        return Ok(None);
    };
    if !system_info.contains("deviceType=")
        && !system_info.contains("deviceModel=")
        && local_element(&system_info, "deviceType").is_none()
    {
        return Ok(None);
    }

    let device_type =
        key_value(&system_info, "deviceType").or_else(|| local_element(&system_info, "deviceType"));
    let model = key_value(&system_info, "deviceModel")
        .or_else(|| key_value(&system_info, "model"))
        .or_else(|| local_element(&system_info, "deviceModel"))
        .or_else(|| local_element(&system_info, "model"));
    let standalone_camera = is_dahua_camera(device_type.as_deref(), model.as_deref());
    let count_text = get_text(
        client,
        base,
        "/cgi-bin/devVideoInput.cgi?action=getCollect",
        username,
        password,
    )
    .await
    .ok()
    .flatten();
    let titles_text = get_text(
        client,
        base,
        "/cgi-bin/configManager.cgi?action=getConfig&name=ChannelTitle",
        username,
        password,
    )
    .await
    .ok()
    .flatten();
    let titles = parse_dahua_channel_titles(titles_text.as_deref().unwrap_or_default());
    let count = determine_dahua_channel_count(
        count_text.as_deref().unwrap_or_default(),
        &titles,
        standalone_camera,
    )
    .ok_or_else(|| {
        ApiError::Unavailable("Dahua API did not report the video input channel count".into())
    })?;
    if count == 0 || count > MAX_CHANNELS {
        return Err(ApiError::Unavailable(
            "Dahua returned an unsupported channel count".into(),
        ));
    }

    let channels = (1..=count)
        .map(|channel| NvrChannel {
            channel,
            name: titles
                .get(&(channel - 1))
                .cloned()
                .unwrap_or_else(|| format!("Channel {channel}")),
            main_stream_path: format!("/cam/realmonitor?channel={channel}&subtype=0"),
            sub_stream_path: format!("/cam/realmonitor?channel={channel}&subtype=1"),
            online: None,
            source_ip: None,
        })
        .collect();
    let _ = address;
    let _ = rtsp_port;
    Ok(Some(("Dahua".into(), model, channels)))
}

async fn get_text(
    client: &Client,
    base: &Url,
    path: &str,
    username: Option<&str>,
    password: Option<&str>,
) -> Result<Option<String>, ApiError> {
    let url = base
        .join(path)
        .map_err(|_| ApiError::bad_request("invalid vendor API path"))?;
    let request = client.get(url);
    let response = super::onvif_auth::send(client, request, username, password)
        .await
        .map_err(|_| {
            ApiError::Unavailable(
                "device HTTP API request failed; check address, port and credentials".into(),
            )
        })?;
    match response.status() {
        StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED | StatusCode::NOT_IMPLEMENTED => {
            return Ok(None);
        }
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            return Err(ApiError::Unavailable(
                "device rejected the supplied credentials or API access is disabled".into(),
            ));
        }
        status if !status.is_success() => {
            return Err(ApiError::Unavailable(format!(
                "device HTTP API returned status {status}"
            )));
        }
        _ => {}
    }
    read_bounded_text(response).await.map(Some)
}

async fn read_bounded_text(mut response: Response) -> Result<String, ApiError> {
    if response
        .content_length()
        .is_some_and(|length| length > MAX_RESPONSE_BYTES as u64)
    {
        return Err(ApiError::Unavailable(
            "device API response exceeds 64 KiB".into(),
        ));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| ApiError::Unavailable("could not read device API response".into()))?
    {
        if bytes.len() + chunk.len() > MAX_RESPONSE_BYTES {
            return Err(ApiError::Unavailable(
                "NVR API response exceeds 64 KiB".into(),
            ));
        }
        bytes.extend_from_slice(&chunk);
    }
    String::from_utf8(bytes)
        .map_err(|_| ApiError::Unavailable("device API response is not UTF-8".into()))
}

fn validate_host(value: &str) -> Result<Ipv4Addr, ApiError> {
    if value.len() > 15 {
        return Err(ApiError::bad_request(
            "NVR host must be a private IPv4 address",
        ));
    }
    let address = value
        .parse::<Ipv4Addr>()
        .map_err(|_| ApiError::bad_request("device host must be a literal IPv4 address"))?;
    if !(address.is_private() || address.is_link_local())
        || address.is_loopback()
        || address.is_unspecified()
        || address.is_multicast()
    {
        return Err(ApiError::bad_request(
            "device target must be on a private or link-local IPv4 network",
        ));
    }
    Ok(address)
}

fn validate_credentials(username: Option<&str>, password: Option<&str>) -> Result<(), ApiError> {
    if username.is_some_and(str::is_empty)
        || (username.is_none() && password.is_some())
        || username.is_some_and(|value| value.len() > 256 || value.chars().any(char::is_control))
        || password.is_some_and(|value| value.len() > 1024 || value.chars().any(char::is_control))
    {
        return Err(ApiError::bad_request(
            "invalid NVR credentials; username must be non-empty and credentials must be bounded",
        ));
    }
    Ok(())
}

#[derive(Default)]
struct HikvisionChannelBuilder {
    name: Option<String>,
    main_path: Option<String>,
    sub_path: Option<String>,
    online: Option<bool>,
    source_ip: Option<String>,
}

fn parse_hikvision_channels(
    input_xml: &str,
    status_xml: &str,
    streams_xml: &str,
    _rtsp_port: u16,
) -> Vec<NvrChannel> {
    let mut channels: BTreeMap<u32, HikvisionChannelBuilder> = BTreeMap::new();
    for block in extract_blocks(input_xml, "InputProxyChannel") {
        let Some(channel) = local_element(block, "id").and_then(|value| value.parse::<u32>().ok())
        else {
            continue;
        };
        let entry = channels.entry(channel).or_default();
        entry.name = local_element(block, "name");
        entry.source_ip = local_element(block, "ipAddress");
    }

    for block in extract_blocks(status_xml, "InputProxyChannelStatus") {
        let Some(channel) = local_element(block, "id").and_then(|value| value.parse::<u32>().ok())
        else {
            continue;
        };
        channels.entry(channel).or_default().online =
            local_element(block, "online").map(|value| value.eq_ignore_ascii_case("true"));
    }

    for block in extract_blocks(streams_xml, "StreamingChannel") {
        let Some(stream_id) =
            local_element(block, "id").and_then(|value| value.parse::<u32>().ok())
        else {
            continue;
        };
        let channel = local_element(block, "dynVideoInputChannelID")
            .or_else(|| local_element(block, "videoInputChannelID"))
            .and_then(|value| value.parse::<u32>().ok())
            .unwrap_or_else(|| {
                if stream_id >= 100 {
                    stream_id / 100
                } else {
                    stream_id
                }
            });
        if channel == 0 || channel > MAX_CHANNELS {
            continue;
        }
        let stream_type = if stream_id >= 100 { stream_id % 100 } else { 1 };
        let path = format!("/Streaming/Channels/{stream_id}");
        let entry = channels.entry(channel).or_default();
        if entry.name.is_none() {
            entry.name =
                local_element(block, "channelName").filter(|value| !value.trim().is_empty());
        }
        match stream_type {
            1 => entry.main_path = Some(path),
            2 => entry.sub_path = Some(path),
            _ if entry.main_path.is_none() => entry.main_path = Some(path),
            _ => {}
        }
    }

    channels
        .into_iter()
        .map(|(channel, mut entry)| NvrChannel {
            channel,
            name: entry
                .name
                .take()
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| format!("Channel {channel}")),
            main_stream_path: entry
                .main_path
                .unwrap_or_else(|| format!("/Streaming/Channels/{}01", channel)),
            sub_stream_path: entry
                .sub_path
                .unwrap_or_else(|| format!("/Streaming/Channels/{}02", channel)),
            online: entry.online,
            source_ip: entry.source_ip,
        })
        .collect()
}

fn is_hikvision_camera(device_type: Option<&str>, model: Option<&str>) -> bool {
    let device_type = device_type.unwrap_or_default().to_ascii_lowercase();
    let model = model.unwrap_or_default().to_ascii_lowercase();
    device_type.contains("camera") || device_type.contains("ipc") || model.starts_with("ds-2cd")
}

fn is_dahua_camera(device_type: Option<&str>, model: Option<&str>) -> bool {
    let device_type = device_type.unwrap_or_default().to_ascii_lowercase();
    let model = model.unwrap_or_default().to_ascii_lowercase();
    device_type.contains("ipc") || device_type.contains("camera") || model.contains("ipc")
}

fn determine_dahua_channel_count(
    count_response: &str,
    titles: &BTreeMap<u32, String>,
    standalone_camera: bool,
) -> Option<u32> {
    parse_dahua_channel_count(count_response)
        .filter(|count| *count > 0)
        .or_else(|| titles.keys().max().map(|index| index + 1))
        .or_else(|| standalone_camera.then_some(1))
}

fn parse_dahua_channel_count(response: &str) -> Option<u32> {
    response.lines().find_map(|line| {
        line.trim()
            .strip_prefix("result=")
            .and_then(|value| value.trim().parse::<u32>().ok())
    })
}

fn parse_dahua_channel_titles(response: &str) -> BTreeMap<u32, String> {
    let mut titles = BTreeMap::new();
    for line in response.lines() {
        let Some(rest) = line.trim().strip_prefix("table.ChannelTitle[") else {
            continue;
        };
        let Some((index, name)) = rest.split_once("].Name=") else {
            continue;
        };
        let Ok(index) = index.parse::<u32>() else {
            continue;
        };
        if index < MAX_CHANNELS {
            let name = xml_unescape(name.trim());
            if !name.is_empty() {
                titles.insert(index, name);
            }
        }
    }
    titles
}

fn key_value(response: &str, key: &str) -> Option<String> {
    response.lines().find_map(|line| {
        line.trim()
            .strip_prefix(&format!("{key}="))
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    })
}

fn extract_blocks<'a>(xml: &'a str, local_name: &str) -> Vec<&'a str> {
    let mut blocks = Vec::new();
    let mut offset = 0;
    while let Some(relative) = xml[offset..].find('<') {
        let start = offset + relative;
        let Some(end_relative) = xml[start..].find('>') else {
            break;
        };
        let end = start + end_relative;
        let tag = &xml[start..=end];
        if tag.starts_with("</") || tag.ends_with("/>") {
            offset = end + 1;
            continue;
        }
        let qualified_name = tag[1..]
            .split(|character: char| {
                character.is_whitespace() || character == '/' || character == '>'
            })
            .next()
            .unwrap_or("");
        let local = qualified_name.rsplit(':').next().unwrap_or(qualified_name);
        if local == local_name {
            let closing = format!("</{qualified_name}>");
            if let Some(close_relative) = xml[end + 1..].find(&closing) {
                let close_start = end + 1 + close_relative;
                let block_end = close_start + closing.len();
                blocks.push(&xml[start..block_end]);
                offset = block_end;
                continue;
            }
        }
        offset = end + 1;
    }
    blocks
}

fn local_element(xml: &str, local_name: &str) -> Option<String> {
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
        extract_blocks, parse_dahua_channel_count, parse_dahua_channel_titles,
        parse_hikvision_channels, validate_host,
    };

    #[test]
    fn validates_private_nvr_targets() {
        assert_eq!(
            validate_host("192.168.1.50").unwrap().to_string(),
            "192.168.1.50"
        );
        assert!(validate_host("8.8.8.8").is_err());
        assert!(validate_host("127.0.0.1").is_err());
        assert!(validate_host("nvr.local").is_err());
    }

    #[test]
    fn parses_hikvision_input_and_stream_channels() {
        let input = r#"<InputProxyChannelList><InputProxyChannel><id>1</id><name>Front Gate</name><sourceInputPortDescriptor><ipAddress>192.168.1.21</ipAddress></sourceInputPortDescriptor></InputProxyChannel><InputProxyChannel><id>2</id><name>Yard</name></InputProxyChannel></InputProxyChannelList>"#;
        let status = r#"<InputProxyChannelStatusList><InputProxyChannelStatus><id>1</id><online>true</online></InputProxyChannelStatus><InputProxyChannelStatus><id>2</id><online>false</online></InputProxyChannelStatus></InputProxyChannelStatusList>"#;
        let streams = r#"<StreamingChannelList><StreamingChannel><id>101</id><channelName>Main 1</channelName></StreamingChannel><StreamingChannel><id>102</id><channelName>Sub 1</channelName></StreamingChannel><StreamingChannel><id>201</id></StreamingChannel></StreamingChannelList>"#;
        let channels = parse_hikvision_channels(input, status, streams, 554);
        assert_eq!(channels.len(), 2);
        assert_eq!(channels[0].name, "Front Gate");
        assert_eq!(channels[0].main_stream_path, "/Streaming/Channels/101");
        assert_eq!(channels[0].sub_stream_path, "/Streaming/Channels/102");
        assert_eq!(channels[0].source_ip.as_deref(), Some("192.168.1.21"));
        assert_eq!(channels[0].online, Some(true));
        assert_eq!(channels[1].name, "Yard");
        assert_eq!(channels[1].online, Some(false));
        assert_eq!(channels[1].main_stream_path, "/Streaming/Channels/201");
    }

    #[test]
    fn detects_standalone_camera_models() {
        assert!(super::is_hikvision_camera(
            Some("IPCamera"),
            Some("DS-2CD2347G2")
        ));
        assert!(super::is_dahua_camera(Some("IPC-HDW"), Some("IPC-HDW1234")));
        assert!(!super::is_hikvision_camera(Some("NVR"), Some("DS-7608")));
        assert!(!super::is_dahua_camera(Some("NVR"), Some("NVR5216")));
    }

    #[test]
    fn standalone_dahua_camera_falls_back_to_one_channel() {
        let titles = std::collections::BTreeMap::new();
        assert_eq!(
            super::determine_dahua_channel_count("", &titles, true),
            Some(1)
        );
        assert_eq!(
            super::determine_dahua_channel_count("", &titles, false),
            None
        );
    }

    #[test]
    fn parses_dahua_channel_count_and_zero_based_titles() {
        let titles = parse_dahua_channel_titles(
            "table.ChannelTitle[0].Name=Front Gate\ntable.ChannelTitle[1].Name=Yard\n",
        );
        assert_eq!(parse_dahua_channel_count("result=2\n"), Some(2));
        assert_eq!(titles.get(&0).map(String::as_str), Some("Front Gate"));
        assert_eq!(titles.get(&1).map(String::as_str), Some("Yard"));
    }

    #[test]
    fn extracts_namespace_prefixed_channel_blocks() {
        let xml = r#"<a:StreamingChannelList><a:StreamingChannel><a:id>101</a:id></a:StreamingChannel></a:StreamingChannelList>"#;
        let blocks = extract_blocks(xml, "StreamingChannel");
        assert_eq!(blocks.len(), 1);
        assert!(blocks[0].contains("<a:id>101</a:id>"));
    }
}
