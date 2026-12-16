// SPDX-License-Identifier: GPL-3.0-or-later
//! NetworkManager inventory and controlled configuration through the privileged broker.
use std::{process::Stdio, time::Duration};

use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    time::{sleep, Instant},
};

use axum::extract::Path;
use axum::Json;
use serde::{Deserialize, Serialize};
use tokio::{process::Command, time::timeout};

use crate::http_api::errors::ApiError;

const COMMAND_TIMEOUT: Duration = Duration::from_secs(4);
const SCAN_TIMEOUT: Duration = Duration::from_secs(20);
const SCAN_MIN_WAIT: Duration = Duration::from_secs(5);
const SCAN_MAX_WAIT: Duration = Duration::from_secs(15);
const OUTPUT_LIMIT: usize = 64 * 1024;
const NETWORK_BROKER_SOCKET: &str = "/run/wallvision-network.sock";
const NMCLI_BIN: &str = "/usr/bin/nmcli";
const IP_BIN: &str = "/usr/sbin/ip";

fn is_visible_network_interface(interface: &str) -> bool {
    interface != "lo"
}

#[derive(Debug, Serialize)]
pub struct NetworkStatus {
    pub available: bool,
    pub devices: Vec<NetworkDevice>,
    pub message: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct NetworkDevice {
    pub interface: String,
    pub kind: String,
    pub state: String,
    pub connection: Option<String>,
    pub mac: Option<String>,
    pub driver: Option<String>,
    pub ssid: Option<String>,
    pub wifi_signal: Option<u8>,
    pub wifi_security: Option<String>,
    pub ipv4_method: Option<String>,
    pub addresses: Vec<String>,
    pub gateway: Option<String>,
    pub routes: Vec<NetworkRoute>,
}

#[derive(Debug, Serialize)]
pub struct NetworkRoute {
    pub family: String,
    pub destination: String,
    pub gateway: Option<String>,
    pub metric: Option<u32>,
    pub table: Option<String>,
    pub protocol: Option<String>,
    pub is_default: bool,
}

#[derive(Debug, Serialize)]
pub struct WifiScanResponse {
    pub interface: String,
    pub networks: Vec<WifiNetwork>,
}

#[derive(Debug, Deserialize)]
pub struct WifiScanRequest {
    pub interface: String,
}

#[derive(Debug, Serialize)]
pub struct WifiNetwork {
    pub ssid: String,
    pub bssid: String,
    pub channel: Option<String>,
    pub rate: Option<String>,
    pub signal: Option<u8>,
    pub security: Option<String>,
    pub in_use: bool,
}

/// Read current Ethernet/Wi-Fi state without changing the host network.
pub async fn status() -> Result<Json<NetworkStatus>, ApiError> {
    let output = match run_nmcli(
        &[
            "--terse",
            "--escape",
            "yes",
            "--fields",
            "DEVICE,TYPE,STATE,CONNECTION",
            "device",
            "status",
        ],
        COMMAND_TIMEOUT,
    )
    .await
    {
        Ok(output) => output,
        Err(message) if message.contains("not found") => {
            return Ok(Json(NetworkStatus {
                available: false,
                devices: Vec::new(),
                message: Some("NetworkManager (nmcli) не установлен или недоступен".into()),
            }));
        }
        Err(message) => {
            return Ok(Json(NetworkStatus {
                available: false,
                devices: Vec::new(),
                message: Some(message),
            }));
        }
    };

    let mut devices = Vec::new();
    for line in output.lines().filter(|line| !line.trim().is_empty()) {
        let fields = split_escaped(line, ':');
        if fields.len() < 4 {
            continue;
        }
        let interface = fields[0].clone();
        if interface.is_empty() || !is_visible_network_interface(&interface) || interface.len() > 15
        {
            continue;
        }
        let details = run_nmcli(
            &[
                "--terse",
                "--escape",
                "yes",
                "--fields",
                "GENERAL.HWADDR,GENERAL.DRIVER,GENERAL.CON-UUID,IP4.ADDRESS,IP4.GATEWAY,IP6.ADDRESS,IP6.GATEWAY",
                "device",
                "show",
                &interface,
            ],
            COMMAND_TIMEOUT,
        )
        .await
        .unwrap_or_default();
        let mut addresses = Vec::new();
        let mut gateway = None;
        let mut mac = None;
        let mut driver = None;
        let mut connection_uuid = None;
        for detail in details.lines() {
            if let Some((key, value)) = split_escaped_once(detail, ':') {
                if key == "GENERAL.HWADDR" && !value.is_empty() && value != "--" {
                    mac = Some(value);
                } else if key == "GENERAL.DRIVER" && !value.is_empty() && value != "--" {
                    driver = Some(value);
                } else if key == "GENERAL.CON-UUID" && !value.is_empty() && value != "--" {
                    connection_uuid = Some(value);
                } else if (key.starts_with("IP4.ADDRESS") || key.starts_with("IP6.ADDRESS"))
                    && !value.is_empty()
                {
                    addresses.push(value);
                } else if (key == "IP4.GATEWAY" || key == "IP6.GATEWAY")
                    && !value.is_empty()
                    && value != "--"
                {
                    gateway.get_or_insert(value);
                }
            }
        }
        let kind = fields[1].clone();
        let (ssid, wifi_signal, wifi_security) = if kind == "wifi" {
            let wifi = run_nmcli(
                &[
                    "--terse",
                    "--escape",
                    "yes",
                    "--fields",
                    "IN-USE,SSID,SIGNAL,SECURITY",
                    "device",
                    "wifi",
                    "list",
                    "ifname",
                    &interface,
                    "--rescan",
                    "no",
                ],
                COMMAND_TIMEOUT,
            )
            .await
            .unwrap_or_default();
            active_wifi_details(&wifi)
        } else {
            (None, None, None)
        };
        let ipv4_method = if let Some(uuid) = connection_uuid.as_deref() {
            run_nmcli(
                &[
                    "--get-values",
                    "ipv4.method",
                    "connection",
                    "show",
                    "uuid",
                    uuid,
                ],
                COMMAND_TIMEOUT,
            )
            .await
            .ok()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty() && value != "--")
        } else {
            None
        };
        let routes = interface_routes(&interface).await;
        devices.push(NetworkDevice {
            interface,
            kind,
            state: fields[2].clone(),
            connection: nonempty(fields.get(3)),
            mac,
            driver,
            ssid,
            wifi_signal,
            wifi_security,
            ipv4_method,
            addresses,
            gateway,
            routes,
        });
    }

    // Keep the built-in Raspberry Pi interfaces visible even when absent;
    // all additional USB and virtual NetworkManager devices remain listed.
    for (interface, kind) in [("eth0", "ethernet"), ("wlan0", "wifi")] {
        if !devices.iter().any(|device| device.interface == interface) {
            devices.push(NetworkDevice {
                interface: interface.into(),
                kind: kind.into(),
                state: "не обнаружен".into(),
                connection: None,
                mac: None,
                driver: None,
                ssid: None,
                wifi_signal: None,
                wifi_security: None,
                ipv4_method: None,
                addresses: Vec::new(),
                gateway: None,
                routes: Vec::new(),
            });
        }
    }
    devices.sort_by(|left, right| left.interface.cmp(&right.interface));

    Ok(Json(NetworkStatus {
        available: true,
        devices,
        message: None,
    }))
}

/// Trigger a bounded, on-demand Wi-Fi scan. No connection or profile is changed.
pub async fn scan_wifi(
    Json(input): Json<WifiScanRequest>,
) -> Result<Json<WifiScanResponse>, ApiError> {
    if !valid_interface_name(&input.interface) {
        return Err(ApiError::bad_request("invalid network interface name"));
    }

    let inventory = run_nmcli(
        &[
            "--terse",
            "--escape",
            "yes",
            "--fields",
            "DEVICE,TYPE",
            "device",
            "status",
        ],
        COMMAND_TIMEOUT,
    )
    .await
    .map_err(ApiError::Unavailable)?;
    if !inventory_has_wifi_interface(&inventory, &input.interface) {
        return Err(ApiError::bad_request(
            "selected interface is not an available Wi-Fi adapter",
        ));
    }

    // NetworkManager starts device scans asynchronously. Asking for a list with
    // --rescan yes can therefore return the previous cache (often only the
    // currently connected AP). Trigger the scan explicitly, then poll its
    // cached results until the discovered BSSID set settles.
    run_nmcli(
        &["device", "wifi", "rescan", "ifname", &input.interface],
        COMMAND_TIMEOUT,
    )
    .await
    .map_err(ApiError::Unavailable)?;

    let scan_started = Instant::now();
    let mut previous_fingerprint: Option<Vec<String>> = None;
    let mut stable_observations = 0_u8;
    let output = loop {
        let current = run_nmcli(
            &[
                "--terse",
                "--escape",
                "yes",
                "--fields",
                "IN-USE,SSID,BSSID,CHAN,RATE,SIGNAL,SECURITY",
                "device",
                "wifi",
                "list",
                "ifname",
                &input.interface,
                "--rescan",
                "no",
            ],
            SCAN_TIMEOUT,
        )
        .await
        .map_err(ApiError::Unavailable)?;

        let fingerprint = wifi_scan_fingerprint(&current);
        if scan_started.elapsed() >= SCAN_MIN_WAIT {
            if previous_fingerprint.as_ref() == Some(&fingerprint) {
                stable_observations = stable_observations.saturating_add(1);
            } else {
                stable_observations = 0;
            }
            if stable_observations >= 1 || scan_started.elapsed() >= SCAN_MAX_WAIT {
                break current;
            }
        }
        previous_fingerprint = Some(fingerprint);
        if scan_started.elapsed() >= SCAN_MAX_WAIT {
            break current;
        }
        sleep(Duration::from_secs(1)).await;
    };
    let mut networks = Vec::new();
    for line in output.lines().filter(|line| !line.trim().is_empty()) {
        let fields = split_escaped(line, ':');
        if fields.len() < 7 || fields[1].is_empty() {
            continue;
        }
        let signal = fields[5].parse::<u8>().ok().filter(|value| *value <= 100);
        networks.push(WifiNetwork {
            ssid: fields[1].clone(),
            bssid: fields[2].clone(),
            channel: nonempty(fields.get(3)),
            rate: nonempty(fields.get(4)),
            signal,
            security: nonempty(fields.get(6)),
            in_use: fields[0] == "*",
        });
    }
    let networks = strongest_networks_by_ssid(networks);
    Ok(Json(WifiScanResponse {
        interface: input.interface,
        networks,
    }))
}

fn wifi_scan_fingerprint(output: &str) -> Vec<String> {
    let mut bssids = output
        .lines()
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| {
            let fields = split_escaped(line, ':');
            (fields.len() >= 3 && !fields[2].is_empty()).then(|| fields[2].clone())
        })
        .collect::<Vec<_>>();
    bssids.sort();
    bssids.dedup();
    bssids
}

fn strongest_networks_by_ssid(mut networks: Vec<WifiNetwork>) -> Vec<WifiNetwork> {
    networks.sort_by(|left, right| {
        left.ssid
            .cmp(&right.ssid)
            .then_with(|| right.signal.unwrap_or(0).cmp(&left.signal.unwrap_or(0)))
    });
    // One row per SSID: because the list is grouped by SSID and strongest
    // signal first, deduplication retains the best BSSID for each network.
    networks.dedup_by(|left, right| left.ssid == right.ssid);
    networks.sort_by(|left, right| {
        right
            .signal
            .unwrap_or(0)
            .cmp(&left.signal.unwrap_or(0))
            .then_with(|| left.ssid.cmp(&right.ssid))
    });
    networks.truncate(128);
    networks
}

fn active_wifi_details(output: &str) -> (Option<String>, Option<u8>, Option<String>) {
    output
        .lines()
        .filter(|line| !line.trim().is_empty())
        .find_map(|line| {
            let fields = split_escaped(line, ':');
            if fields.len() < 4 || fields[0] != "*" {
                return None;
            }
            let signal = fields[2].parse::<u8>().ok().filter(|value| *value <= 100);
            Some((nonempty(fields.get(1)), signal, nonempty(fields.get(3))))
        })
        .unwrap_or((None, None, None))
}

fn valid_interface_name(interface: &str) -> bool {
    !interface.is_empty()
        && interface.len() <= 15
        && interface
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b':'))
}

fn inventory_has_wifi_interface(inventory: &str, selected: &str) -> bool {
    inventory.lines().any(|line| {
        let fields = split_escaped(line, ':');
        fields.len() >= 2 && fields[0] == selected && fields[1] == "wifi"
    })
}

async fn run_nmcli(args: &[&str], limit: Duration) -> Result<String, String> {
    let mut command = Command::new(NMCLI_BIN);
    command
        .args(args)
        .env("LC_ALL", "C")
        .env("LANG", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let output = timeout(limit, command.output())
        .await
        .map_err(|_| "NetworkManager запрос превысил время ожидания".to_string())?
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                "nmcli not found".to_string()
            } else {
                "не удалось выполнить запрос NetworkManager".to_string()
            }
        })?;
    if output.stdout.len() > OUTPUT_LIMIT {
        return Err("NetworkManager вернул слишком большой ответ".into());
    }
    if !output.status.success() {
        return Err("NetworkManager отклонил запрос состояния сети".into());
    }
    String::from_utf8(output.stdout)
        .map_err(|_| "NetworkManager вернул некорректный текстовый ответ".into())
}

fn split_escaped(value: &str, delimiter: char) -> Vec<String> {
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut escaped = false;
    for character in value.chars() {
        if escaped {
            current.push(character);
            escaped = false;
        } else if character == '\\' {
            escaped = true;
        } else if character == delimiter {
            fields.push(std::mem::take(&mut current));
        } else {
            current.push(character);
        }
    }
    if escaped {
        current.push('\\');
    }
    fields.push(current);
    fields
}

fn unescape_nmcli_field(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    let mut escaped = false;
    for character in value.chars() {
        if escaped {
            output.push(character);
            escaped = false;
        } else if character == '\\' {
            escaped = true;
        } else {
            output.push(character);
        }
    }
    if escaped {
        output.push('\\');
    }
    output
}

fn split_escaped_once(value: &str, delimiter: char) -> Option<(String, String)> {
    let mut escaped = false;
    for (index, character) in value.char_indices() {
        if escaped {
            escaped = false;
        } else if character == '\\' {
            escaped = true;
        } else if character == delimiter {
            let left = unescape_nmcli_field(&value[..index]);
            // Values may contain further unescaped delimiters (for example a
            // MAC address). Only the first delimiter separates key from value.
            let right = unescape_nmcli_field(&value[index + character.len_utf8()..]);
            return Some((left, right));
        }
    }
    None
}

fn nonempty(value: Option<&String>) -> Option<String> {
    value
        .filter(|value| !value.is_empty() && *value != "--")
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::{
        active_wifi_details, inventory_has_wifi_interface, split_escaped, split_escaped_once,
        strongest_networks_by_ssid, valid_interface_name, wifi_scan_fingerprint, WifiNetwork,
    };

    #[test]
    fn interface_name_validation_accepts_linux_network_names_and_rejects_invalid_input() {
        for name in ["eth0", "wlan0", "enx001122334455", "usb_wifi-1", "wlan0:1"] {
            assert!(
                valid_interface_name(name),
                "expected {name:?} to be accepted"
            );
        }
        for name in [
            "",
            "interface-name-too-long",
            "bad/name",
            "two names",
            "wifi\\n0",
        ] {
            assert!(
                !valid_interface_name(name),
                "expected {name:?} to be rejected"
            );
        }
    }

    #[test]
    fn wifi_scan_fingerprint_ignores_signal_changes_and_row_order() {
        let first = "*:GuestGJ:aa\\:bb\\:cc\\:dd\\:ee\\:01:1:54 Mbit/s:80:WPA2\n:Other:aa\\:bb\\:cc\\:dd\\:ee\\:02:6:54 Mbit/s:60:WPA2";
        let second = ":Other:aa\\:bb\\:cc\\:dd\\:ee\\:02:6:54 Mbit/s:57:WPA2\n*:GuestGJ:aa\\:bb\\:cc\\:dd\\:ee\\:01:1:54 Mbit/s:76:WPA2";
        assert_eq!(wifi_scan_fingerprint(first), wifi_scan_fingerprint(second));
    }

    #[test]
    fn wifi_scan_deduplication_keeps_the_strongest_bssid_per_ssid() {
        let networks = vec![
            WifiNetwork {
                ssid: "Office".into(),
                bssid: "aa:aa".into(),
                channel: None,
                rate: None,
                signal: Some(42),
                security: None,
                in_use: false,
            },
            WifiNetwork {
                ssid: "Guest".into(),
                bssid: "bb:bb".into(),
                channel: None,
                rate: None,
                signal: Some(65),
                security: None,
                in_use: false,
            },
            WifiNetwork {
                ssid: "Office".into(),
                bssid: "cc:cc".into(),
                channel: None,
                rate: None,
                signal: Some(88),
                security: None,
                in_use: false,
            },
        ];
        let networks = strongest_networks_by_ssid(networks);
        assert_eq!(networks.len(), 2);
        assert_eq!(networks[0].ssid, "Office");
        assert_eq!(networks[0].bssid, "cc:cc");
        assert_eq!(networks[0].signal, Some(88));
    }

    #[test]
    fn active_wifi_details_are_taken_only_from_the_in_use_network() {
        let output = "*:Office\\: North:78:WPA2\n:Guest:42:--\n";
        assert_eq!(
            active_wifi_details(output),
            (Some("Office: North".into()), Some(78), Some("WPA2".into()))
        );
    }

    #[test]
    fn active_wifi_details_are_empty_when_no_network_is_in_use() {
        assert_eq!(active_wifi_details(":Guest:42:WPA2\\n"), (None, None, None));
    }

    #[test]
    fn wifi_scan_selection_matches_the_exact_wifi_adapter() {
        let inventory = "eth0:ethernet:connected:LAN\nwlan0:wifi:connected:Home\nwlx001122334455:wifi:disconnected:--\n";
        assert!(inventory_has_wifi_interface(inventory, "wlan0"));
        assert!(inventory_has_wifi_interface(inventory, "wlx001122334455"));
        assert!(!inventory_has_wifi_interface(inventory, "eth0"));
        assert!(!inventory_has_wifi_interface(inventory, "wlan1"));
    }

    #[test]
    fn nmcli_escaped_fields_preserve_colons_and_backslashes() {
        assert_eq!(
            split_escaped(r"wlan0:wifi:connected:Office\: North", ':'),
            vec!["wlan0", "wifi", "connected", "Office: North"]
        );
        assert_eq!(
            split_escaped(r"wlan0:wifi:connected:Lab\\AP", ':'),
            vec!["wlan0", "wifi", "connected", "Lab\\AP"]
        );
    }

    #[test]
    fn nmcli_key_value_parser_splits_only_the_first_unescaped_colon() {
        assert_eq!(
            split_escaped_once(r"IP4.ADDRESS[1]:192.168.1.20/24", ':'),
            Some(("IP4.ADDRESS[1]".into(), "192.168.1.20/24".into()))
        );
        assert_eq!(
            split_escaped_once(r"GENERAL.CONNECTION:Office\: North", ':'),
            Some(("GENERAL.CONNECTION".into(), "Office: North".into()))
        );
        assert_eq!(
            split_escaped_once("GENERAL.HWADDR:B8:27:EB:70:8A:D6", ':'),
            Some(("GENERAL.HWADDR".into(), "B8:27:EB:70:8A:D6".into()))
        );
        assert_eq!(
            split_escaped_once(r"GENERAL.CONNECTION:Lab\: AP:5GHz", ':'),
            Some(("GENERAL.CONNECTION".into(), "Lab: AP:5GHz".into()))
        );
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkStaticRouteRequest {
    pub destination: String,
    pub next_hop: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metric: Option<u32>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct IpSettingsRequest {
    pub method: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub addresses: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gateway: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dns: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_metric: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub routes: Vec<NetworkStaticRouteRequest>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkApplyRequest {
    pub interface: String,
    #[serde(default)]
    pub expected_mac: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub security: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    pub ipv4: IpSettingsRequest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ipv6: Option<IpSettingsRequest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub autoconnect_priority: Option<i32>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct NetworkApplyResponse {
    pub transaction_id: String,
    pub token: String,
    pub rollback_seconds: u64,
    pub interface: String,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct NetworkConfirmResponse {
    pub confirmed: bool,
    pub interface: String,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct NetworkRollbackResponse {
    pub rolled_back: bool,
    pub interface: Option<String>,
    pub reason: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkTransactionRequest {
    pub transaction_id: String,
    pub token: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CameraBridgePreflightRequest {
    pub camera_interface: String,
    pub camera_mac: String,
    pub uplink_interface: String,
    pub uplink_mac: String,
    pub uplink_gateway: String,
    #[serde(default)]
    pub uplink_dns: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera_cidr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera_address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool_start: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool_end: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_priority: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub table: Option<u32>,
}

/// Read-only Camera Bridge preflight. It verifies live MAC bindings, routes,
/// address overlap and policy-routing resources without changing host state.
pub async fn validate_camera_bridge(
    Json(input): Json<CameraBridgePreflightRequest>,
) -> Result<Json<Value>, ApiError> {
    let mut payload = serde_json::to_value(input)
        .map_err(|error| ApiError::Internal(format!("invalid camera bridge request: {error}")))?;
    payload
        .as_object_mut()
        .ok_or_else(|| ApiError::Internal("camera bridge request is not an object".into()))?
        .insert("op".into(), Value::String("validate_camera_bridge".into()));
    Ok(Json(broker_request(payload).await?))
}

/// Apply Camera Bridge as a temporary transaction. The broker restores the
/// previous network state unless the browser explicitly confirms the change.
pub async fn apply_camera_bridge(
    Json(input): Json<CameraBridgePreflightRequest>,
) -> Result<Json<Value>, ApiError> {
    let mut payload = serde_json::to_value(input)
        .map_err(|error| ApiError::Internal(format!("invalid camera bridge request: {error}")))?;
    payload
        .as_object_mut()
        .ok_or_else(|| ApiError::Internal("camera bridge request is not an object".into()))?
        .insert("op".into(), Value::String("apply_camera_bridge".into()));
    Ok(Json(broker_request(payload).await?))
}

/// Confirm the temporary Camera Bridge transaction after verifying connectivity.
pub async fn confirm_camera_bridge(
    Json(input): Json<NetworkTransactionRequest>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        broker_request(json!({
            "op": "confirm_camera_bridge",
            "transaction_id": input.transaction_id,
            "token": input.token
        }))
        .await?,
    ))
}

/// Explicitly roll back a pending Camera Bridge transaction.
pub async fn rollback_camera_bridge(
    Json(input): Json<NetworkTransactionRequest>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        broker_request(json!({
            "op": "rollback_camera_bridge",
            "transaction_id": input.transaction_id,
            "token": input.token
        }))
        .await?,
    ))
}

/// Return the persisted state of the confirmed Camera Bridge without exposing secrets.
pub async fn camera_bridge_status() -> Result<Json<Value>, ApiError> {
    Ok(Json(
        broker_request(json!({"op": "camera_bridge_status"})).await?,
    ))
}

/// Deactivate the confirmed bridge and restore the saved interface state.
pub async fn deactivate_camera_bridge() -> Result<Json<Value>, ApiError> {
    Ok(Json(
        broker_request(json!({"op": "deactivate_camera_bridge"})).await?,
    ))
}

/// Create and activate a candidate profile. The root broker retains the old
/// connection and starts an independent rollback timer until explicit confirm.
pub async fn apply_profile(
    Json(input): Json<NetworkApplyRequest>,
) -> Result<Json<NetworkApplyResponse>, ApiError> {
    let mut payload = serde_json::to_value(input)
        .map_err(|error| ApiError::Internal(format!("invalid network request: {error}")))?;
    payload
        .as_object_mut()
        .ok_or_else(|| ApiError::Internal("network request is not an object".into()))?
        .insert("op".into(), Value::String("apply_profile".into()));
    Ok(Json(broker_request(payload).await?))
}

/// Confirm the candidate only after the browser reconnects through the new path.
pub async fn confirm_profile(
    Json(input): Json<NetworkTransactionRequest>,
) -> Result<Json<NetworkConfirmResponse>, ApiError> {
    Ok(Json(
        broker_request(json!({
            "op": "confirm",
            "transaction_id": input.transaction_id,
            "token": input.token
        }))
        .await?,
    ))
}

/// Explicitly cancel a pending network change and restore the previous profile.
pub async fn rollback_profile(
    Json(input): Json<NetworkTransactionRequest>,
) -> Result<Json<NetworkRollbackResponse>, ApiError> {
    Ok(Json(
        broker_request(json!({
            "op": "rollback",
            "transaction_id": input.transaction_id,
            "token": input.token
        }))
        .await?,
    ))
}

async fn broker_request<T: DeserializeOwned + Send + 'static>(
    request: Value,
) -> Result<T, ApiError> {
    let payload = serde_json::to_vec(&request)
        .map_err(|error| ApiError::Internal(format!("cannot encode network request: {error}")))?;
    if payload.len() > OUTPUT_LIMIT {
        return Err(ApiError::bad_request("network request exceeds size limit"));
    }
    let mut stream = tokio::time::timeout(
        Duration::from_secs(4),
        UnixStream::connect(NETWORK_BROKER_SOCKET),
    )
    .await
    .map_err(|_| ApiError::Unavailable("network broker connection timed out".into()))?
    .map_err(|_| ApiError::Unavailable("network broker is unavailable".into()))?;
    tokio::time::timeout(Duration::from_secs(4), stream.write_all(&payload))
        .await
        .map_err(|_| ApiError::Unavailable("network broker write timed out".into()))?
        .map_err(|_| ApiError::Unavailable("network broker write failed".into()))?;
    tokio::time::timeout(Duration::from_secs(4), stream.shutdown())
        .await
        .map_err(|_| ApiError::Unavailable("network broker request shutdown timed out".into()))?
        .map_err(|_| ApiError::Unavailable("network broker request shutdown failed".into()))?;

    let mut response = Vec::new();
    tokio::time::timeout(
        Duration::from_secs(40),
        stream
            .take((OUTPUT_LIMIT + 1) as u64)
            .read_to_end(&mut response),
    )
    .await
    .map_err(|_| ApiError::Unavailable("network broker response timed out".into()))?
    .map_err(|_| ApiError::Unavailable("network broker response failed".into()))?;
    if response.len() > OUTPUT_LIMIT {
        return Err(ApiError::Unavailable(
            "network broker response exceeds size limit".into(),
        ));
    }
    let mut value: Value = serde_json::from_slice(&response)
        .map_err(|_| ApiError::Unavailable("network broker returned invalid JSON".into()))?;
    let object = value.as_object_mut().ok_or_else(|| {
        ApiError::Unavailable("network broker returned an invalid response".into())
    })?;
    if object.remove("ok").and_then(|ok| ok.as_bool()) != Some(true) {
        let message = object
            .remove("error")
            .and_then(|error| error.as_str().map(str::to_owned))
            .unwrap_or_else(|| "network broker rejected the operation".into());
        return Err(ApiError::bad_request(message));
    }
    serde_json::from_value(value)
        .map_err(|_| ApiError::Unavailable("network broker response schema mismatch".into()))
}

async fn interface_routes(interface: &str) -> Vec<NetworkRoute> {
    if !valid_interface_name(interface) {
        return Vec::new();
    }
    let mut routes = Vec::new();
    for (family, args) in [
        (
            "IPv4",
            vec!["-j", "route", "show", "table", "all", "dev", interface],
        ),
        (
            "IPv6",
            vec![
                "-6", "-j", "route", "show", "table", "all", "dev", interface,
            ],
        ),
    ] {
        let mut command = Command::new(IP_BIN);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let output = match timeout(COMMAND_TIMEOUT, command.output()).await {
            Ok(Ok(output)) if output.status.success() && output.stdout.len() <= OUTPUT_LIMIT => {
                output
            }
            _ => continue,
        };
        let Ok(value) = serde_json::from_slice::<Value>(&output.stdout) else {
            continue;
        };
        routes.extend(parse_route_values(&value, family));
    }
    routes.truncate(128);
    routes
}

#[cfg(test)]
mod route_tests {
    use super::*;

    #[test]
    fn parses_default_and_static_route_metrics() {
        let output = r#"[{"dst":"default","gateway":"192.168.1.1","dev":"eth0","protocol":"dhcp","metric":100,"table":254},{"dst":"10.20.0.0/16","gateway":"192.168.1.2","dev":"eth0","metric":250}]"#;
        let value: Value = serde_json::from_str(output).unwrap();
        let routes = parse_route_values(&value, "IPv4");
        assert_eq!(routes.len(), 2);
        assert!(routes[0].is_default);
        assert_eq!(routes[0].metric, Some(100));
        assert_eq!(routes[1].destination, "10.20.0.0/16");
        assert_eq!(routes[1].metric, Some(250));
    }
}

fn parse_route_values(value: &Value, family: &str) -> Vec<NetworkRoute> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .take(128)
        .map(|item| {
            let destination = item
                .get("dst")
                .and_then(Value::as_str)
                .unwrap_or("default")
                .to_owned();
            NetworkRoute {
                family: family.to_owned(),
                is_default: destination == "default"
                    || destination == "0.0.0.0/0"
                    || destination == "::/0",
                destination,
                gateway: item
                    .get("gateway")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                metric: item
                    .get("metric")
                    .and_then(Value::as_u64)
                    .and_then(|number| u32::try_from(number).ok()),
                table: item.get("table").and_then(|value| {
                    value
                        .as_str()
                        .map(str::to_owned)
                        .or_else(|| value.as_u64().map(|number| number.to_string()))
                }),
                protocol: item
                    .get("protocol")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            }
        })
        .collect()
}

#[derive(Debug, Deserialize)]
pub struct NetworkProfilePriorityRequest {
    pub priority: i32,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct NetworkSavedProfile {
    pub uuid: String,
    pub name: String,
    pub kind: String,
    pub interface: Option<String>,
    pub active: bool,
    pub autoconnect: bool,
    pub priority: i32,
    pub ipv4_method: String,
    pub ipv6_method: String,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct NetworkProfilesResponse {
    pub profiles: Vec<NetworkSavedProfile>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct NetworkProfileUpdateResponse {
    pub updated: Option<bool>,
    pub deleted: Option<bool>,
    pub uuid: String,
    pub priority: Option<i32>,
}

/// Return only connection profiles created and managed by WallVision.
pub async fn saved_profiles() -> Result<Json<NetworkProfilesResponse>, ApiError> {
    Ok(Json(broker_request(json!({"op": "list_profiles"})).await?))
}

/// Explicitly activate a saved Wi-Fi profile without resubmitting its password.
pub async fn connect_saved_profile(
    Path(uuid): Path<String>,
) -> Result<Json<NetworkProfileUpdateResponse>, ApiError> {
    Ok(Json(
        broker_request(json!({"op": "connect_profile", "uuid": uuid})).await?,
    ))
}

/// Disconnect a saved Wi-Fi profile while retaining its credentials.
pub async fn disconnect_saved_profile(
    Path(uuid): Path<String>,
) -> Result<Json<NetworkProfileUpdateResponse>, ApiError> {
    Ok(Json(
        broker_request(json!({"op": "disconnect_profile", "uuid": uuid})).await?,
    ))
}

/// Change autoconnect priority for one WallVision-owned profile.
pub async fn set_profile_priority(
    Path(uuid): Path<String>,
    Json(input): Json<NetworkProfilePriorityRequest>,
) -> Result<Json<NetworkProfileUpdateResponse>, ApiError> {
    Ok(Json(
        broker_request(json!({
            "op": "set_profile_priority",
            "uuid": uuid,
            "priority": input.priority
        }))
        .await?,
    ))
}

/// Forget a saved Wi-Fi profile, disconnecting it first when it is active.
pub async fn delete_saved_profile(
    Path(uuid): Path<String>,
) -> Result<Json<NetworkProfileUpdateResponse>, ApiError> {
    Ok(Json(
        broker_request(json!({"op": "delete_profile", "uuid": uuid})).await?,
    ))
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkForwardingRequest {
    pub ingress_interface: String,
    #[serde(default)]
    pub ingress_mac: String,
    pub egress_interface: String,
    #[serde(default)]
    pub egress_mac: String,
    pub source_cidr: String,
    pub protocol: String,
    pub external_port: u16,
    pub destination_ip: String,
    pub destination_port: u16,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct NetworkForwardingRule {
    pub id: String,
    pub ingress_interface: String,
    pub ingress_mac: String,
    pub egress_interface: String,
    pub egress_mac: String,
    pub source_cidr: String,
    pub confirmed: bool,
    pub protocol: String,
    pub external_port: u16,
    pub destination_ip: String,
    pub destination_port: u16,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct NetworkForwardingListResponse {
    pub rules: Vec<NetworkForwardingRule>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct NetworkForwardingCreateResponse {
    pub rule: NetworkForwardingRule,
    pub confirmation_token: String,
}

#[derive(Debug, Deserialize)]
pub struct NetworkForwardingConfirmRequest {
    pub token: String,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct NetworkForwardingConfirmResponse {
    pub confirmed: bool,
    pub rule_id: String,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct NetworkForwardingDeleteResponse {
    pub deleted: bool,
    pub rule_id: String,
}

/// List explicitly enabled inbound DNAT rules owned by WallVision.
pub async fn list_forwarding() -> Result<Json<NetworkForwardingListResponse>, ApiError> {
    Ok(Json(
        broker_request(json!({"op": "list_forwarding"})).await?,
    ))
}

/// Enable one explicit inbound port-forwarding rule. Disabled by default.
pub async fn add_forwarding(
    Json(input): Json<NetworkForwardingRequest>,
) -> Result<Json<NetworkForwardingCreateResponse>, ApiError> {
    let mut payload = serde_json::to_value(input)
        .map_err(|error| ApiError::Internal(format!("invalid forwarding request: {error}")))?;
    payload
        .as_object_mut()
        .ok_or_else(|| ApiError::Internal("forwarding request is not an object".into()))?
        .insert("op".into(), Value::String("add_forwarding".into()));
    Ok(Json(broker_request(payload).await?))
}

/// Remove only the selected WallVision-owned nftables rule.
pub async fn delete_forwarding(
    Path(rule_id): Path<String>,
) -> Result<Json<NetworkForwardingDeleteResponse>, ApiError> {
    Ok(Json(
        broker_request(json!({"op": "delete_forwarding", "rule_id": rule_id})).await?,
    ))
}

/// Confirm an inbound DNAT rule after verifying reachability. Unconfirmed rules
/// are removed automatically after the broker's 90-second deadline.
pub async fn confirm_forwarding(
    Path(rule_id): Path<String>,
    Json(input): Json<NetworkForwardingConfirmRequest>,
) -> Result<Json<NetworkForwardingConfirmResponse>, ApiError> {
    Ok(Json(
        broker_request(json!({
            "op": "confirm_forwarding",
            "rule_id": rule_id,
            "token": input.token
        }))
        .await?,
    ))
}

#[cfg(test)]
mod camera_bridge_api_tests {
    use super::*;

    #[test]
    fn loopback_interface_is_hidden_but_physical_interfaces_remain_visible() {
        assert!(!is_visible_network_interface("lo"));
        assert!(is_visible_network_interface("eth0"));
        assert!(is_visible_network_interface("wlan0"));
        assert!(is_visible_network_interface("wlan1"));
    }

    #[test]
    fn camera_bridge_preflight_request_accepts_explicit_adapter_bindings() {
        let request: CameraBridgePreflightRequest = serde_json::from_value(json!({
            "camera_interface": "eth0",
            "camera_mac": "02:00:00:00:00:01",
            "uplink_interface": "wlan1",
            "uplink_mac": "02:00:00:00:00:02",
            "uplink_gateway": "192.0.2.1"
        }))
        .unwrap();
        assert_eq!(request.camera_interface, "eth0");
        assert_eq!(request.uplink_interface, "wlan1");
        assert!(request.uplink_dns.is_empty());
    }

    #[test]
    fn camera_bridge_preflight_request_rejects_unknown_fields() {
        let result = serde_json::from_value::<CameraBridgePreflightRequest>(json!({
            "camera_interface": "eth0",
            "camera_mac": "02:00:00:00:00:01",
            "uplink_interface": "wlan1",
            "uplink_mac": "02:00:00:00:00:02",
            "uplink_gateway": "192.0.2.1",
            "run_shell": "true"
        }));
        assert!(result.is_err());
    }
}
