#!/usr/bin/python3
"""Root-owned NetworkManager broker for narrowly-scoped WallVision changes.

The HTTP daemon connects through a systemd socket. Every request is bounded,
strictly typed, and authorized with SO_PEERCRED; no shell or secret argv.
"""
import contextlib
import fcntl
import hashlib
import importlib.util
import hmac
import ipaddress
import json
import os
import pwd
import re
import secrets
import socket
import stat
import struct
import subprocess
import sys
import tempfile
import uuid
from pathlib import Path

NMCLI = "/usr/bin/nmcli"
SYSTEMD_RUN = "/usr/bin/systemd-run"
SYSTEMCTL = "/usr/bin/systemctl"
HELPER = "/usr/lib/wallvision/network-helper.py"
NFT = "/usr/sbin/nft"
IP = "/usr/sbin/ip"
IP_FORWARD_PATH = Path("/proc/sys/net/ipv4/ip_forward")
STATE_DIR = Path("/var/lib/wallvision-network")
FORWARDING_STATE_PATH = STATE_DIR / "forwarding.json"
CAMERA_BRIDGE_ACTIVE_PATH = STATE_DIR / "camera-bridge-active.json"
CAMERA_DHCP_CONFIG_PATH = STATE_DIR / "camera-dhcp.conf"
CAMERA_DHCP_UNIT_PATH = Path("/etc/systemd/system/wallvision-camera-dhcp.service")
CAMERA_DHCP_UNIT = "wallvision-camera-dhcp.service"
CAMERA_NM_UNMANAGED_PATH = Path("/etc/NetworkManager/conf.d/90-wallvision-camera-bridge.conf")
PROFILE_DIR = Path("/etc/NetworkManager/system-connections")
MAX_REQUEST = 65536
MAX_OUTPUT = 65536
ROLLBACK_SECONDS = 90
INTERFACE_RE = re.compile(r"^[A-Za-z0-9_.:-]{1,15}$")
MAC_RE = re.compile(r"^(?:[0-9a-fA-F]{2}:){5}[0-9a-fA-F]{2}$")
TXN_RE = re.compile(r"^[0-9a-f]{32}$")
UUID_RE = re.compile(r"^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$")
ENV = {"PATH": "/usr/sbin:/usr/bin:/sbin:/bin", "LANG": "C", "LC_ALL": "C"}
BRIDGE_MODULE_PATH = Path(__file__).with_name("wallvision-camera-bridge.py")
_BRIDGE_SPEC = importlib.util.spec_from_file_location("wallvision_camera_bridge", BRIDGE_MODULE_PATH)
if _BRIDGE_SPEC is None or _BRIDGE_SPEC.loader is None:
    raise RuntimeError("camera bridge planner is unavailable")
camera_bridge = importlib.util.module_from_spec(_BRIDGE_SPEC)
_BRIDGE_SPEC.loader.exec_module(camera_bridge)


class BrokerError(Exception):
    pass


def sanitize_command_diagnostic(value):
    """Keep useful command diagnostics without exposing credentials."""
    text = value.decode("utf-8", errors="replace") if isinstance(value, bytes) else str(value)
    text = re.sub(
        r"(?i)\b(psk|password|passwd|secret|token)\b\s*([=:])\s*(?:'[^']*'|\"[^\"]*\"|[^\s,;]+)",
        r"\1\2[redacted]", text,
    )
    text = "".join(char if char.isprintable() or char in "\t " else " " for char in text)
    return " ".join(text.split())[:240]


def run_exec(command, timeout=15, check=True):
    """Run a fixed executable with argv only and bounded, secret-safe errors."""
    try:
        result = subprocess.run(
            command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
            stderr=subprocess.PIPE, timeout=timeout, env=ENV, check=False,
        )
    except subprocess.TimeoutExpired as error:
        raise BrokerError("network operation timed out") from error
    except OSError as error:
        raise BrokerError("required system command is unavailable") from error
    if len(result.stdout) > MAX_OUTPUT or len(result.stderr) > MAX_OUTPUT:
        raise BrokerError("system command output exceeded its limit")
    if check and result.returncode != 0:
        executable = Path(str(command[0])).name if command else "system command"
        operation = " ".join(str(part) for part in command[1:3])
        diagnostic = sanitize_command_diagnostic(result.stderr)
        detail = ": " + diagnostic if diagnostic else ""
        raise BrokerError(
            f"{executable} {operation} failed (exit {result.returncode}){detail}".strip()
        )
    try:
        return result.stdout.decode("utf-8")
    except UnicodeDecodeError as error:
        raise BrokerError("system command returned invalid text") from error


def split_nmcli(line, delimiter=":"):
    fields, current, escaped = [], [], False
    for char in line:
        if escaped:
            current.append(char)
            escaped = False
        elif char == "\\":
            escaped = True
        elif char == delimiter:
            fields.append("".join(current))
            current = []
        else:
            current.append(char)
    if escaped:
        current.append("\\")
    fields.append("".join(current))
    return fields


def peer_uid(connection):
    if not hasattr(socket, "SO_PEERCRED"):
        raise BrokerError("peer credential verification is unavailable")
    credentials = connection.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12)
    _pid, uid, _gid = struct.unpack("3i", credentials)
    try:
        expected_uid = pwd.getpwnam("wallvision").pw_uid
    except KeyError as error:
        raise BrokerError("WallVision system account is not installed") from error
    if uid != expected_uid:
        raise BrokerError("unauthorized local network broker client")
    return uid


def read_request(connection):
    connection.settimeout(5)
    chunks = bytearray()
    while True:
        chunk = connection.recv(min(8192, MAX_REQUEST + 1 - len(chunks)))
        if not chunk:
            break
        chunks.extend(chunk)
        if len(chunks) > MAX_REQUEST:
            raise BrokerError("request exceeds size limit")
    if not chunks:
        raise BrokerError("empty request")
    try:
        def unique_pairs(pairs):
            result = {}
            for key, item in pairs:
                if key in result:
                    raise ValueError("duplicate JSON field")
                result[key] = item
            return result
        decoder = json.JSONDecoder(object_pairs_hook=unique_pairs, parse_constant=lambda _v: (_ for _ in ()).throw(ValueError("invalid JSON constant")))
        text = chunks.decode("utf-8")
        value, end = decoder.raw_decode(text)
    except (UnicodeDecodeError, json.JSONDecodeError, ValueError) as error:
        raise BrokerError("request is not valid UTF-8 JSON") from error
    if text[end:].strip():
        raise BrokerError("request contains trailing data")
    if not isinstance(value, dict):
        raise BrokerError("request must be a JSON object")
    return value


def validate_keys(value, required, optional=()):
    if not isinstance(value, dict):
        raise BrokerError("invalid request object")
    keys = set(value)
    if not set(required).issubset(keys) or keys - set(required) - set(optional):
        raise BrokerError("request contains missing or unknown fields")


def validate_interface(value):
    if not isinstance(value, str) or not INTERFACE_RE.fullmatch(value):
        raise BrokerError("invalid network interface name")
    return value


def keyfile_escape(value):
    if not isinstance(value, str) or "\x00" in value:
        raise BrokerError("invalid NetworkManager keyfile value")
    value = value.replace("\\", "\\\\").replace(";", "\\;")
    value = value.replace("\n", "\\n").replace("\r", "\\r").replace("\t", "\\t")
    if value.startswith(" "):
        value = "\\s" + value[1:]
    if value.endswith(" "):
        value = value[:-1] + "\\s"
    return value


def validate_ip_settings(settings, family):
    if settings is None:
        settings = {"method": "auto"}
    validate_keys(settings, ("method",), ("addresses", "gateway", "dns", "route_metric", "routes"))
    method = settings["method"]
    allowed_methods = ("auto", "manual", "disabled") if family == 4 else ("auto", "manual", "ignore")
    if method not in allowed_methods:
        raise BrokerError("invalid IP configuration method")
    addresses = settings.get("addresses", [])
    dns = settings.get("dns", [])
    gateway = settings.get("gateway")
    metric = settings.get("route_metric", 100)
    if not isinstance(addresses, list) or len(addresses) > 8:
        raise BrokerError("invalid IP address list")
    if not isinstance(dns, list) or len(dns) > 4:
        raise BrokerError("invalid DNS server list")
    if not isinstance(metric, int) or isinstance(metric, bool) or not 0 <= metric <= 65535:
        raise BrokerError("invalid route metric")
    parsed_addresses = []
    for address in addresses:
        try:
            parsed = ipaddress.ip_interface(address)
        except (ValueError, TypeError) as error:
            raise BrokerError("invalid interface address") from error
        if parsed.version != family:
            raise BrokerError("address family does not match IP settings")
        parsed_addresses.append(str(parsed))
    parsed_dns = []
    for server in dns:
        try:
            parsed = ipaddress.ip_address(server)
        except (ValueError, TypeError) as error:
            raise BrokerError("invalid DNS address") from error
        if parsed.version != family:
            raise BrokerError("DNS address family does not match IP settings")
        parsed_dns.append(str(parsed))
    if gateway is not None:
        try:
            parsed_gateway = ipaddress.ip_address(gateway)
        except (ValueError, TypeError) as error:
            raise BrokerError("invalid gateway address") from error
        if parsed_gateway.version != family:
            raise BrokerError("gateway family does not match IP settings")
        gateway = str(parsed_gateway)
    routes = settings.get("routes", [])
    if not isinstance(routes, list) or len(routes) > 32:
        raise BrokerError("invalid static route list")
    parsed_routes = []
    for route in routes:
        validate_keys(route, ("destination", "next_hop"), ("metric",))
        try:
            destination = ipaddress.ip_network(route["destination"], strict=False)
            next_hop = ipaddress.ip_address(route["next_hop"])
        except (ValueError, TypeError) as error:
            raise BrokerError("invalid static route") from error
        if destination.version != family or next_hop.version != family:
            raise BrokerError("static route address family does not match IP settings")
        route_metric = route.get("metric", 100)
        if not isinstance(route_metric, int) or isinstance(route_metric, bool) or not 0 <= route_metric <= 65535:
            raise BrokerError("invalid static route metric")
        parsed_routes.append({
            "destination": str(destination), "next_hop": str(next_hop), "metric": route_metric,
        })
    if method == "manual" and not parsed_addresses:
        raise BrokerError("manual IP mode requires at least one address")
    if method in ("disabled", "ignore") and parsed_routes:
        raise BrokerError("static routes require an enabled IP family")
    if method != "manual" and (parsed_addresses or gateway or parsed_dns):
        raise BrokerError("addresses, gateway and DNS require manual IP mode")
    return {
        "method": method, "addresses": parsed_addresses, "gateway": gateway,
        "dns": parsed_dns, "route_metric": metric, "routes": parsed_routes,
    }


def validate_profile_request(request):
    validate_keys(
        request, ("op", "interface", "expected_mac", "kind", "ipv4"),
        ("ssid", "security", "password", "ipv6", "autoconnect_priority"),
    )
    if request["op"] != "apply_profile":
        raise BrokerError("unsupported operation")
    interface = validate_interface(request["interface"])
    expected_mac = request["expected_mac"]
    if not isinstance(expected_mac, str) or not MAC_RE.fullmatch(expected_mac):
        raise BrokerError("invalid expected MAC address")
    kind = request["kind"]
    if kind not in ("ethernet", "wifi"):
        raise BrokerError("unsupported adapter type")
    ipv4 = validate_ip_settings(request["ipv4"], 4)
    ipv6 = validate_ip_settings(request.get("ipv6", {"method": "auto"}), 6)
    priority = request.get("autoconnect_priority", 0)
    if not isinstance(priority, int) or isinstance(priority, bool) or not -999 <= priority <= 999:
        raise BrokerError("invalid autoconnect priority")
    ssid = request.get("ssid")
    security = request.get("security", "open")
    password = request.get("password")
    if kind == "wifi":
        if not isinstance(ssid, str) or not ssid or any(ord(c) < 32 for c in ssid):
            raise BrokerError("invalid Wi-Fi SSID")
        try:
            ssid_length = len(ssid.encode("utf-8"))
        except UnicodeEncodeError as error:
            raise BrokerError("invalid Wi-Fi SSID encoding") from error
        if ssid_length > 32:
            raise BrokerError("invalid Wi-Fi SSID")
        if security not in ("open", "wpa-psk", "sae"):
            raise BrokerError("unsupported Wi-Fi security mode")
        if security == "open" and password not in (None, ""):
            raise BrokerError("open Wi-Fi must not include a password")
        if security in ("wpa-psk", "sae"):
            if not isinstance(password, str):
                raise BrokerError("Wi-Fi password is required")
            try:
                encoded_length = len(password.encode("utf-8"))
            except UnicodeEncodeError as error:
                raise BrokerError("invalid Wi-Fi password encoding") from error
            if security == "wpa-psk":
                valid_passphrase = 8 <= encoded_length <= 63 and all(32 <= ord(c) <= 126 for c in password)
                valid_hex = len(password) == 64 and all(c in "0123456789abcdefABCDEF" for c in password)
                if not (valid_passphrase or valid_hex):
                    raise BrokerError("Wi-Fi password must be a WPA2 passphrase or 64-digit PSK")
            elif not (1 <= encoded_length <= 63 and all(ord(c) >= 32 for c in password)):
                raise BrokerError("Wi-Fi SAE password must contain 1 to 63 UTF-8 bytes")
    elif any(key in request for key in ("ssid", "security", "password")):
        raise BrokerError("Wi-Fi fields are not valid for Ethernet")
    return {
        "interface": interface, "expected_mac": expected_mac.lower() if expected_mac else "",
        "kind": kind, "ssid": ssid, "security": security, "password": password,
        "ipv4": ipv4, "ipv6": ipv6, "autoconnect_priority": priority,
    }


def device_snapshot(interface):
    inventory = run_exec([
        NMCLI, "--terse", "--escape", "yes", "--fields", "DEVICE,TYPE",
        "device", "status",
    ])
    device_type = None
    for line in inventory.splitlines():
        fields = split_nmcli(line)
        if len(fields) >= 2 and fields[0] == interface:
            device_type = fields[1]
            break
    if device_type is None:
        raise BrokerError("selected network adapter is not present")
    details = run_exec([
        NMCLI, "--get-values",
        "GENERAL.TYPE,GENERAL.HWADDR,GENERAL.CON-UUID,GENERAL.STATE",
        "device", "show", interface,
    ]).splitlines()
    details += [""] * (4 - len(details))
    state_text = details[3].strip()
    state_code = state_text.split(" ", 1)[0]
    managed = (state_code != "10") if state_code.isdigit() else None
    mac = details[1].strip().replace("\\:", ":").lower()
    return {
        "kind": details[0].strip() or device_type,
        "mac": mac if mac not in ("", "--") else "",
        "connection_uuid": details[2].strip() if details[2].strip() not in ("", "--") else "",
        "managed": managed,
    }


def camera_nm_unmanaged_contents(config):
    """Match only the selected camera adapter by its verified hardware address."""
    config = camera_bridge.validate_bridge_request(config)
    return (
        "[device-wallvision-camera-bridge]\n"
        "match-device=mac:" + config["camera_mac"] + "\n"
        "managed=0\n"
    )


def ensure_camera_nm_unmanaged(config):
    """Persistently exclude the camera NIC from NetworkManager ownership."""
    expected = camera_nm_unmanaged_contents(config)
    path = CAMERA_NM_UNMANAGED_PATH
    if path.exists():
        try:
            metadata = path.lstat()
            current = path.read_text(encoding="utf-8")
        except OSError as error:
            raise BrokerError("camera NetworkManager ownership file is unavailable") from error
        if not stat.S_ISREG(metadata.st_mode) or current != expected:
            raise BrokerError("camera NetworkManager ownership file belongs to another configuration")
    else:
        atomic_text(path, expected, 0o644)
    run_exec([NMCLI, "general", "reload"], timeout=15)
    run_exec([NMCLI, "device", "set", config["camera_interface"], "managed", "no"], timeout=10)
    snapshot = device_snapshot(config["camera_interface"])
    if snapshot.get("mac", "").lower() != config["camera_mac"] or snapshot.get("managed") is not False:
        raise BrokerError("NetworkManager did not release the selected camera adapter")
    return True


def restore_camera_network_manager(config, state):
    """Remove only our MAC-scoped exclusion and restore the prior NM profile."""
    if not state.get("camera_nm_unmanaged_config_created", False):
        return False
    path = CAMERA_NM_UNMANAGED_PATH
    expected = camera_nm_unmanaged_contents(config)
    if path.exists():
        try:
            metadata = path.lstat()
            current = path.read_text(encoding="utf-8")
        except OSError as error:
            raise BrokerError("camera NetworkManager ownership file is unavailable") from error
        if not stat.S_ISREG(metadata.st_mode) or current != expected:
            raise BrokerError("camera NetworkManager ownership file was changed outside WallVision")
        path.unlink()
    run_exec([NMCLI, "general", "reload"], timeout=15)
    if state.get("original_nm_managed", False):
        run_exec([NMCLI, "device", "set", config["camera_interface"], "managed", "yes"], timeout=10)
        connection_uuid = state.get("original_connection_uuid", "")
        if not connection_uuid or not UUID_RE.fullmatch(connection_uuid):
            raise BrokerError("original NetworkManager connection is unavailable for camera adapter recovery")
        run_exec([
            NMCLI, "connection", "up", "uuid", connection_uuid,
            "ifname", config["camera_interface"],
        ], timeout=35)
        return True
    run_exec([NMCLI, "device", "set", config["camera_interface"], "managed", "no"], timeout=10)
    return False


def ip_keyfile_section(name, settings):
    lines = ["[" + name + "]", "method=" + settings["method"], "route-metric=" + str(settings["route_metric"])]
    if settings["method"] == "manual":
        for index, address in enumerate(settings["addresses"], 1):
            lines.append("address" + str(index) + "=" + address)
        if settings["gateway"]:
            lines.append("gateway=" + settings["gateway"])
        if settings["dns"]:
            lines.append("dns=" + ";".join(settings["dns"]) + ";")
    for index, route in enumerate(settings["routes"], 1):
        lines.append(
            "route" + str(index) + "=" + route["destination"] + "," +
            route["next_hop"] + "," + str(route["metric"])
        )
    return lines


def build_keyfile(profile):
    lines = [
        "[connection]",
        "id=WallVision-" + profile["interface"] + "-" + profile["candidate_uuid"],
        "uuid=" + profile["candidate_uuid"],
        "type=" + profile["kind"],
        "interface-name=" + profile["interface"],
        "autoconnect=false",
        "autoconnect-priority=" + str(profile["autoconnect_priority"]),
    ]
    if profile["kind"] == "ethernet":
        lines.append("[ethernet]")
    else:
        lines.extend(["[wifi]", "mode=infrastructure", "ssid=" + keyfile_escape(profile["ssid"])])
        if profile["security"] in ("wpa-psk", "sae"):
            lines.extend([
                "[wifi-security]",
                "key-mgmt=" + ("sae" if profile["security"] == "sae" else "wpa-psk"),
                *(["pmf=3"] if profile["security"] == "sae" else []),
                "psk=" + keyfile_escape(profile["password"]),
            ])
    lines.extend(ip_keyfile_section("ipv4", profile["ipv4"]))
    lines.extend(ip_keyfile_section("ipv6", profile["ipv6"]))
    return "\n".join(lines) + "\n"


def atomic_json(path, value):
    path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    fd, temporary = tempfile.mkstemp(prefix=".txn-", dir=str(path.parent))
    try:
        os.fchmod(fd, 0o600)
        with os.fdopen(fd, "w", encoding="utf-8") as stream:
            json.dump(value, stream, separators=(",", ":"), ensure_ascii=True)
            stream.write("\n")
        os.replace(temporary, path)
        os.chmod(path, 0o600)
    finally:
        try:
            os.unlink(temporary)
        except FileNotFoundError:
            pass


def atomic_text(path, value, mode=0o600):
    """Atomically install generated text with explicit permissions."""
    if not isinstance(value, str) or len(value.encode("utf-8")) > 65536:
        raise BrokerError("generated network configuration is invalid or too large")
    path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    fd, temporary = tempfile.mkstemp(prefix=".wallvision-", dir=str(path.parent))
    try:
        os.fchmod(fd, mode)
        with os.fdopen(fd, "w", encoding="utf-8") as stream:
            stream.write(value)
            stream.flush()
            os.fsync(stream.fileno())
        os.replace(temporary, path)
        os.chmod(path, mode)
    finally:
        try:
            os.unlink(temporary)
        except FileNotFoundError:
            pass


def camera_dhcp_file_contents(config):
    return (
        camera_bridge.render_dnsmasq_config(config),
        camera_bridge.render_dnsmasq_systemd_unit(str(CAMERA_DHCP_CONFIG_PATH)),
    )


def ensure_camera_dhcp_service(config):
    """Install and start a DHCP-only dnsmasq unit bound to the camera port."""
    config_text, unit_text = camera_dhcp_file_contents(config)
    for path, expected, mode in (
        (CAMERA_DHCP_CONFIG_PATH, config_text, 0o600),
        (CAMERA_DHCP_UNIT_PATH, unit_text, 0o644),
    ):
        if path.exists():
            try:
                metadata = path.lstat()
                actual = path.read_text(encoding="utf-8")
            except OSError as error:
                raise BrokerError("camera DHCP service file is unavailable") from error
            if not stat.S_ISREG(metadata.st_mode) or actual != expected:
                raise BrokerError("camera DHCP service file is owned by another configuration")
        else:
            atomic_text(path, expected, mode)
    run_exec([SYSTEMCTL, "daemon-reload"], timeout=15)
    # Start for this live transaction only. The boot-restore service starts
    # DHCP after it has restored a confirmed bridge; do not enable autostart.
    run_exec([SYSTEMCTL, "start", CAMERA_DHCP_UNIT], timeout=20)
    return {"camera_dhcp_active": True}


def stop_camera_dhcp_service(config):
    """Stop only WallVision DHCP and remove only its exact generated files."""
    config_text, unit_text = camera_dhcp_file_contents(config)
    if CAMERA_DHCP_UNIT_PATH.exists():
        try:
            metadata = CAMERA_DHCP_UNIT_PATH.lstat()
            actual_unit = CAMERA_DHCP_UNIT_PATH.read_text(encoding="utf-8")
        except OSError as error:
            raise BrokerError("camera DHCP service unit is unavailable") from error
        if not stat.S_ISREG(metadata.st_mode) or actual_unit != unit_text:
            raise BrokerError("camera DHCP service unit was changed outside WallVision")
    run_exec([SYSTEMCTL, "stop", CAMERA_DHCP_UNIT], timeout=20, check=False)
    for path, expected in (
        (CAMERA_DHCP_CONFIG_PATH, config_text),
        (CAMERA_DHCP_UNIT_PATH, unit_text),
    ):
        try:
            metadata = path.lstat()
            if stat.S_ISREG(metadata.st_mode) and path.read_text(encoding="utf-8") == expected:
                path.unlink()
        except FileNotFoundError:
            pass
        except OSError as error:
            raise BrokerError("could not safely remove generated camera DHCP files") from error
    run_exec([SYSTEMCTL, "daemon-reload"], timeout=15, check=False)
    return {"camera_dhcp_active": False}


def profile_keyfile_path(profile_uuid):
    if not isinstance(profile_uuid, str) or not UUID_RE.fullmatch(profile_uuid):
        raise BrokerError("invalid NetworkManager profile UUID")
    return PROFILE_DIR / (profile_uuid.lower() + ".nmconnection")


def ensure_persistent_profile_file(profile_uuid):
    path = profile_keyfile_path(profile_uuid)
    try:
        metadata = path.lstat()
    except OSError as error:
        raise BrokerError("persistent NetworkManager profile file is missing") from error
    if not stat.S_ISREG(metadata.st_mode) or metadata.st_uid != os.geteuid() or stat.S_IMODE(metadata.st_mode) != 0o600:
        raise BrokerError("persistent NetworkManager profile file has unsafe ownership or permissions")
    return path


def transaction_path(transaction_id):
    if not isinstance(transaction_id, str) or not TXN_RE.fullmatch(transaction_id):
        raise BrokerError("invalid network transaction identifier")
    return STATE_DIR / (transaction_id + ".json")


def timer_unit(transaction_id):
    return "wallvision-network-rollback-" + transaction_id


def start_rollback_timer(transaction_id):
    run_exec([
        SYSTEMD_RUN, "--quiet", "--collect", "--unit=" + timer_unit(transaction_id),
        "--on-active=" + str(ROLLBACK_SECONDS) + "s",
        "/usr/bin/python3", HELPER, "--rollback", transaction_id,
    ], timeout=15)


def stop_rollback_timer(transaction_id):
    run_exec([SYSTEMCTL, "stop", timer_unit(transaction_id) + ".timer"], timeout=10, check=False)


def apply_profile(request):
    profile = validate_profile_request(request)
    device = device_snapshot(profile["interface"])
    if device["kind"] != profile["kind"]:
        raise BrokerError("selected adapter type changed")
    if not device["mac"] or device["mac"] != profile["expected_mac"]:
        raise BrokerError("selected adapter MAC address changed")
    ensure_interface_not_camera_bridge_reserved(profile["interface"])

    transaction_id = uuid.uuid4().hex
    candidate_uuid = str(uuid.uuid4())
    token = secrets.token_urlsafe(32)
    profile["candidate_uuid"] = candidate_uuid
    old_uuid = device["connection_uuid"]
    if old_uuid and (not isinstance(old_uuid, str) or not UUID_RE.fullmatch(old_uuid)):
        raise BrokerError("active NetworkManager profile UUID is invalid")
    state = {
        "id": transaction_id, "status": "preparing", "interface": profile["interface"],
        "old_uuid": old_uuid, "candidate_uuid": candidate_uuid,
        "autoconnect_priority": profile["autoconnect_priority"],
        "token_sha256": hashlib.sha256(token.encode("ascii")).hexdigest(),
    }
    state_file = transaction_path(transaction_id)
    atomic_json(state_file, state)
    keyfile = profile_keyfile_path(candidate_uuid)
    try:
        PROFILE_DIR.mkdir(mode=0o700, parents=True, exist_ok=True)
        fd = os.open(keyfile, os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_NOFOLLOW", 0), 0o600)
        with os.fdopen(fd, "w", encoding="utf-8") as stream:
            stream.write(build_keyfile(profile))
            stream.flush()
            os.fsync(stream.fileno())
        run_exec([NMCLI, "connection", "load", str(keyfile)], timeout=15)
        start_rollback_timer(transaction_id)
        run_exec([
            NMCLI, "connection", "up", "uuid", candidate_uuid,
            "ifname", profile["interface"],
        ], timeout=35)
        state["status"] = "pending"
        atomic_json(state_file, state)
    except Exception as error:
        stop_rollback_timer(transaction_id)
        run_exec([NMCLI, "connection", "delete", "uuid", candidate_uuid], timeout=10, check=False)
        try:
            keyfile.unlink()
        except FileNotFoundError:
            pass
        if old_uuid:
            run_exec([NMCLI, "connection", "up", "uuid", old_uuid, "ifname", profile["interface"]], timeout=25, check=False)
        try:
            state_file.unlink()
        except FileNotFoundError:
            pass
        if isinstance(error, BrokerError):
            raise
        raise BrokerError("network profile could not be activated; previous connection restored") from error
    return {
        "transaction_id": transaction_id, "token": token,
        "rollback_seconds": ROLLBACK_SECONDS, "interface": profile["interface"],
    }


def load_transaction(transaction_id):
    path = transaction_path(transaction_id)
    try:
        with path.open("r", encoding="utf-8") as stream:
            state = json.load(stream)
    except (OSError, ValueError) as error:
        raise BrokerError("network transaction is unavailable") from error
    required = ("id", "status", "interface", "candidate_uuid", "old_uuid",
                "autoconnect_priority", "token_sha256")
    if not isinstance(state, dict) or state.get("id") != transaction_id or any(key not in state for key in required):
        raise BrokerError("network transaction state is invalid")
    if not INTERFACE_RE.fullmatch(str(state["interface"])):
        raise BrokerError("network transaction interface is invalid")
    if not isinstance(state["candidate_uuid"], str) or not UUID_RE.fullmatch(state["candidate_uuid"]):
        raise BrokerError("network transaction candidate UUID is invalid")
    if state["old_uuid"] and (not isinstance(state["old_uuid"], str) or not UUID_RE.fullmatch(state["old_uuid"])):
        raise BrokerError("network transaction previous UUID is invalid")
    return path, state


def transaction_lock(transaction_id):
    STATE_DIR.mkdir(mode=0o700, parents=True, exist_ok=True)
    lock_path = STATE_DIR / (transaction_id + ".lock")
    stream = lock_path.open("a")
    fcntl.flock(stream, fcntl.LOCK_EX)
    return stream


def confirm_transaction(request):
    validate_keys(request, ("op", "transaction_id", "token"))
    transaction_id = request["transaction_id"]
    path = transaction_path(transaction_id)
    lock = transaction_lock(transaction_id)
    try:
        path, state = load_transaction(transaction_id)
        token = request["token"]
        if not isinstance(token, str) or len(token) > 256:
            raise BrokerError("invalid confirmation token")
        try:
            supplied = hashlib.sha256(token.encode("ascii")).hexdigest()
        except UnicodeEncodeError as error:
            raise BrokerError("invalid confirmation token") from error
        if not hmac.compare_digest(supplied, state.get("token_sha256", "")):
            raise BrokerError("network transaction confirmation failed")
        if state.get("status") != "pending":
            raise BrokerError("network transaction is not awaiting confirmation")
        ensure_interface_not_camera_bridge_reserved(state["interface"])
        ensure_persistent_profile_file(state["candidate_uuid"])
        run_exec([
            NMCLI, "connection", "modify", "uuid", state["candidate_uuid"],
            "connection.autoconnect", "yes",
            "connection.autoconnect-priority", str(state["autoconnect_priority"]),
        ], timeout=15)
        stop_rollback_timer(transaction_id)
        path.unlink()
        return {"confirmed": True, "interface": state["interface"]}
    finally:
        lock.close()


def rollback_transaction(transaction_id):
    path = transaction_path(transaction_id)
    lock = transaction_lock(transaction_id)
    try:
        try:
            path, state = load_transaction(transaction_id)
        except BrokerError:
            return {"rolled_back": False, "reason": "transaction no longer exists"}
        if state.get("status") not in ("preparing", "pending"):
            raise BrokerError("network transaction state cannot be rolled back")
        interface = state["interface"]
        candidate_uuid = state["candidate_uuid"]
        old_uuid = state.get("old_uuid")
        run_exec([NMCLI, "connection", "down", "uuid", candidate_uuid], timeout=15, check=False)
        if old_uuid:
            run_exec([NMCLI, "connection", "up", "uuid", old_uuid, "ifname", interface], timeout=30)
        run_exec([NMCLI, "connection", "delete", "uuid", candidate_uuid], timeout=15, check=False)
        try:
            profile_keyfile_path(candidate_uuid).unlink()
        except FileNotFoundError:
            pass
        stop_rollback_timer(transaction_id)
        path.unlink()
        return {"rolled_back": True, "interface": interface}
    finally:
        lock.close()



def list_profiles():
    output = run_exec([
        NMCLI, "--terse", "--escape", "yes", "--fields",
        "UUID,NAME,TYPE,DEVICE,AUTOCONNECT,AUTOCONNECT-PRIORITY",
        "connection", "show",
    ], timeout=10)
    profiles = []
    for line in output.splitlines():
        fields = split_nmcli(line)
        if len(fields) < 6:
            continue
        profile_uuid, name, kind, device, autoconnect, priority = fields[:6]
        if not name.startswith("WallVision-") or not UUID_RE.fullmatch(profile_uuid):
            continue
        if kind == "802-11-wireless":
            kind = "wifi"
        elif kind == "802-3-ethernet":
            kind = "ethernet"
        interface = run_exec([
            NMCLI, "--get-values", "connection.interface-name",
            "connection", "show", "uuid", profile_uuid,
        ], timeout=5, check=False).strip()
        if not interface and device not in ("", "--"):
            interface = device
        ssid = None
        if kind == "wifi":
            ssid = run_exec([
                NMCLI, "--get-values", "802-11-wireless.ssid",
                "connection", "show", "uuid", profile_uuid,
            ], timeout=5, check=False).strip() or None
        ipv4_method = run_exec([
            NMCLI, "--get-values", "ipv4.method",
            "connection", "show", "uuid", profile_uuid,
        ], timeout=5, check=False).strip() or "auto"
        ipv6_method = run_exec([
            NMCLI, "--get-values", "ipv6.method",
            "connection", "show", "uuid", profile_uuid,
        ], timeout=5, check=False).strip() or "auto"
        try:
            route_priority = int(priority)
        except ValueError:
            route_priority = 0
        profiles.append({
            "uuid": profile_uuid, "name": ssid or name, "kind": kind,
            "interface": interface or None, "active": device not in ("", "--"),
            "autoconnect": autoconnect.lower() == "yes",
            "priority": route_priority,
            "ipv4_method": ipv4_method, "ipv6_method": ipv6_method,
        })
    profiles.sort(key=lambda item: (item["interface"] or "", -item["priority"], item["name"]))
    return {"profiles": profiles}


def owned_profile(profile_uuid):
    if not isinstance(profile_uuid, str) or not UUID_RE.fullmatch(profile_uuid):
        raise BrokerError("invalid connection profile identifier")
    for profile in list_profiles()["profiles"]:
        if profile["uuid"].lower() == profile_uuid.lower():
            return profile
    raise BrokerError("connection profile is not managed by WallVision")


def wifi_profile(request):
    """Resolve a saved WallVision Wi-Fi profile and verify its adapter."""
    validate_keys(request, ("op", "uuid"))
    profile = owned_profile(request["uuid"])
    if profile["kind"] != "wifi":
        raise BrokerError("selected profile is not a Wi-Fi connection")
    interface = profile["interface"]
    if not isinstance(interface, str) or not INTERFACE_RE.fullmatch(interface):
        raise BrokerError("saved Wi-Fi profile has no valid adapter binding")
    ensure_interface_not_camera_bridge_reserved(interface)
    device = device_snapshot(interface)
    if device["kind"] not in ("wifi", "802-11-wireless"):
        raise BrokerError("selected adapter is not a Wi-Fi device")
    return profile, device


def connect_profile(request):
    profile, _device = wifi_profile(request)
    run_exec([
        NMCLI, "connection", "up", "uuid", profile["uuid"],
        "ifname", profile["interface"],
    ], timeout=30)
    return {"updated": True, "uuid": profile["uuid"]}


def disconnect_profile(request):
    profile, device = wifi_profile(request)
    if profile["active"]:
        if device["connection_uuid"].lower() != profile["uuid"].lower():
            raise BrokerError("saved Wi-Fi profile is not the active connection on its adapter")
        # Device disconnect suppresses automatic reconnection until the user
        # explicitly selects a saved profile again. The profile and password
        # remain untouched in NetworkManager.
        run_exec([NMCLI, "device", "disconnect", profile["interface"]], timeout=15)
    return {"updated": True, "uuid": profile["uuid"]}


def set_profile_priority(request):
    validate_keys(request, ("op", "uuid", "priority"))
    profile = owned_profile(request["uuid"])
    ensure_interface_not_camera_bridge_reserved(profile["interface"])
    priority = request["priority"]
    if not isinstance(priority, int) or isinstance(priority, bool) or not -999 <= priority <= 999:
        raise BrokerError("invalid autoconnect priority")
    run_exec([
        NMCLI, "connection", "modify", "uuid", profile["uuid"],
        "connection.autoconnect", "yes",
        "connection.autoconnect-priority", str(priority),
    ], timeout=10)
    return {"updated": True, "uuid": profile["uuid"], "priority": priority}


def delete_profile(request):
    validate_keys(request, ("op", "uuid"))
    profile = owned_profile(request["uuid"])
    ensure_interface_not_camera_bridge_reserved(profile["interface"])
    if profile["active"]:
        if profile["kind"] != "wifi":
            raise BrokerError("active non-Wi-Fi connection profile cannot be deleted")
        interface = profile["interface"]
        if not isinstance(interface, str) or not INTERFACE_RE.fullmatch(interface):
            raise BrokerError("active Wi-Fi profile has no valid adapter binding")
        device = device_snapshot(interface)
        if device["connection_uuid"].lower() != profile["uuid"].lower():
            raise BrokerError("saved Wi-Fi profile is not the active connection on its adapter")
        # Disconnect first so NetworkManager cannot silently rejoin the
        # forgotten network while the profile is being removed.
        run_exec([NMCLI, "device", "disconnect", interface], timeout=15)
    run_exec([NMCLI, "connection", "delete", "uuid", profile["uuid"]], timeout=10)
    try:
        profile_keyfile_path(profile["uuid"]).unlink()
    except FileNotFoundError:
        pass
    return {"deleted": True, "uuid": profile["uuid"]}



def validate_forwarding_request(request):
    validate_keys(request, (
        "op", "ingress_interface", "ingress_mac", "egress_interface",
        "egress_mac", "source_cidr", "protocol", "external_port", "destination_ip",
        "destination_port",
    ))
    if request["op"] != "add_forwarding":
        raise BrokerError("unsupported forwarding operation")
    ingress = validate_interface(request["ingress_interface"])
    egress = validate_interface(request["egress_interface"])
    if ingress == egress:
        raise BrokerError("ingress and egress adapters must be different")
    for field in ("ingress_mac", "egress_mac"):
        mac = request[field]
        if not isinstance(mac, str) or not MAC_RE.fullmatch(mac):
            raise BrokerError("invalid forwarding adapter MAC")
    try:
        source_network = ipaddress.ip_network(request["source_cidr"], strict=False)
    except (ValueError, TypeError) as error:
        raise BrokerError("invalid forwarding source CIDR") from error
    if source_network.version != 4:
        raise BrokerError("forwarding source CIDR must be IPv4")
    protocol = request["protocol"]
    if protocol not in ("tcp", "udp"):
        raise BrokerError("forwarding protocol must be TCP or UDP")
    external_port = request["external_port"]
    destination_port = request["destination_port"]
    for port in (external_port, destination_port):
        if not isinstance(port, int) or isinstance(port, bool) or not 1 <= port <= 65535:
            raise BrokerError("forwarding port must be between 1 and 65535")
    try:
        destination = ipaddress.ip_address(request["destination_ip"])
    except (ValueError, TypeError) as error:
        raise BrokerError("invalid forwarding destination address") from error
    if destination.version != 4 or not (destination.is_private or destination.is_link_local):
        raise BrokerError("forwarding destination must be a private IPv4 address")
    if destination.is_loopback or destination.is_unspecified or destination.is_multicast:
        raise BrokerError("invalid forwarding destination address")
    return {
        "ingress_interface": ingress, "ingress_mac": request["ingress_mac"].lower(),
        "egress_interface": egress, "egress_mac": request["egress_mac"].lower(),
        "source_cidr": str(source_network), "protocol": protocol, "external_port": external_port,
        "destination_ip": str(destination), "destination_port": destination_port,
    }


def read_forwarding_state():
    try:
        with FORWARDING_STATE_PATH.open("r", encoding="utf-8") as stream:
            state = json.load(stream)
    except FileNotFoundError:
        return {
            "ip_forward_original": None, "ip_forward_changed": False,
            "guard_created": False, "guard_active": False, "rules": [],
        }
    except (OSError, ValueError) as error:
        raise BrokerError("forwarding state is unavailable") from error
    if not isinstance(state, dict) or not isinstance(state.get("rules"), list):
        raise BrokerError("forwarding state is invalid")
    state.setdefault("guard_created", state.get("ip_forward_changed", False))
    state.setdefault("guard_active", state.get("ip_forward_original") == "0")
    if type(state["guard_created"]) is not bool or type(state["guard_active"]) is not bool:
        raise BrokerError("forwarding ownership state is invalid")
    return state


def current_ip_forward():
    try:
        value = IP_FORWARD_PATH.read_text(encoding="ascii").strip()
    except OSError as error:
        raise BrokerError("IPv4 forwarding sysctl is unavailable") from error
    if value not in ("0", "1"):
        raise BrokerError("IPv4 forwarding sysctl has an unexpected value")
    return value


def set_ip_forward(value):
    if value not in ("0", "1"):
        raise BrokerError("invalid IPv4 forwarding sysctl value")
    try:
        IP_FORWARD_PATH.write_text(value + "\n", encoding="ascii")
    except OSError as error:
        raise BrokerError("could not update IPv4 forwarding sysctl") from error


def ensure_nft_chains(guard_forwarding=False):
    run_exec([NFT, "add", "table", "ip", "wallvision"], timeout=10, check=False)
    run_exec([
        NFT, "add", "chain", "ip", "wallvision", "prerouting", "{",
        "type", "nat", "hook", "prerouting", "priority", "dstnat", ";", "}",
    ], timeout=10, check=False)
    run_exec([
        NFT, "add", "chain", "ip", "wallvision", "forward", "{",
        "type", "filter", "hook", "forward", "priority", "filter", ";",
        "policy", "accept", ";", "}",
    ], timeout=10, check=False)
    if guard_forwarding:
        run_exec([
            NFT, "add", "chain", "ip", "wallvision", "forward_guard", "{",
            "type", "filter", "hook", "forward", "priority", "-1", ";",
            "policy", "drop", ";", "}",
        ], timeout=10, check=False)
        guard = run_exec([
            NFT, "list", "chain", "ip", "wallvision", "forward_guard",
        ], timeout=10, check=False)
        if "policy drop" not in guard:
            raise BrokerError("could not establish a default-drop forwarding guard")
        if not nft_rule_handle("forward_guard", "wallvision:established"):
            run_exec([
                NFT, "add", "rule", "ip", "wallvision", "forward_guard",
                "ct", "state", "established,related", "accept",
                "comment", "wallvision:established",
            ], timeout=10)


def forwarding_guard_enabled(state):
    return state.get("guard_active", state.get("ip_forward_original") == "0")


def remove_forwarding_guard():
    delete_nft_rule("forward_guard", "wallvision:established")
    run_exec([NFT, "delete", "chain", "ip", "wallvision", "forward_guard"], timeout=10, check=False)


def cleanup_empty_forwarding_state(state):
    # A confirmed Camera Bridge may still depend on forwarding and the shared
    # default-drop guard after the final DNAT rule is removed. Keep the empty
    # ownership record until the bridge is deactivated.
    if CAMERA_BRIDGE_ACTIVE_PATH.exists():
        return False
    if state.get("guard_created", state.get("ip_forward_changed", False)):
        remove_forwarding_guard()
    if state.get("ip_forward_changed") and state.get("ip_forward_original") in ("0", "1"):
        if current_ip_forward() == "1":
            set_ip_forward(state["ip_forward_original"])
    try:
        FORWARDING_STATE_PATH.unlink()
    except FileNotFoundError:
        pass
    return True


def forwarding_comment(rule_id):
    return "wallvision:" + rule_id


def nft_rule_handle(chain, comment):
    output = run_exec([NFT, "-a", "list", "chain", "ip", "wallvision", chain], timeout=10, check=False)
    match = re.search(r'comment\s+"' + re.escape(comment) + r'".*?#\s*handle\s+(\d+)', output)
    return match.group(1) if match else None


def delete_nft_rule(chain, comment):
    handle = nft_rule_handle(chain, comment)
    if handle:
        run_exec([NFT, "delete", "rule", "ip", "wallvision", chain, "handle", handle], timeout=10, check=False)


def add_nft_prerouting_rule(rule):
    tag = forwarding_comment(rule["id"])
    run_exec([
        NFT, "add", "rule", "ip", "wallvision", "prerouting",
        "iifname", rule["ingress_interface"], "ip", "saddr", rule["source_cidr"], rule["protocol"], "dport",
        str(rule["external_port"]), "dnat", "to",
        rule["destination_ip"] + ":" + str(rule["destination_port"]),
        "comment", tag,
    ], timeout=10)


def nft_forward_match(rule):
    return [
        "iifname", rule["ingress_interface"], "oifname", rule["egress_interface"],
        "ip", "saddr", rule["source_cidr"], "ip", "daddr", rule["destination_ip"],
        rule["protocol"], "dport", str(rule["destination_port"]),
        "ct", "status", "dnat", "accept",
    ]


def add_nft_guard_rule(rule):
    run_exec([
        NFT, "add", "rule", "ip", "wallvision", "forward_guard",
        *nft_forward_match(rule), "comment", forwarding_comment(rule["id"]) + ":guard",
    ], timeout=10)


def add_nft_forward_rule(rule, guard_forwarding=False):
    run_exec([
        NFT, "add", "rule", "ip", "wallvision", "forward",
        *nft_forward_match(rule), "comment", forwarding_comment(rule["id"]),
    ], timeout=10)
    if guard_forwarding:
        add_nft_guard_rule(rule)


def add_nft_rules(rule, guard_forwarding=False):
    add_nft_prerouting_rule(rule)
    add_nft_forward_rule(rule, guard_forwarding)


def forwarding_timer_unit(rule_id):
    return "wallvision-nat-rollback-" + rule_id


def start_forwarding_timer(rule_id):
    run_exec([
        SYSTEMD_RUN, "--quiet", "--collect", "--unit=" + forwarding_timer_unit(rule_id),
        "--on-active=" + str(ROLLBACK_SECONDS) + "s",
        "/usr/bin/python3", HELPER, "--rollback-forwarding", rule_id,
    ], timeout=15)


def stop_forwarding_timer(rule_id):
    unit = forwarding_timer_unit(rule_id)
    run_exec([SYSTEMCTL, "stop", unit + ".timer", unit + ".service"], timeout=10, check=False)


def local_port_conflict(protocol, port, raw=None):
    """Detect an IPv4 TCP listener or bound UDP socket that DNAT would shadow."""
    if protocol not in ("tcp", "udp") or not isinstance(port, int) or isinstance(port, bool) or not 1 <= port <= 65535:
        raise BrokerError("invalid local port conflict query")
    if raw is None:
        try:
            raw = Path("/proc/net/" + protocol).read_text(encoding="ascii")
        except OSError as error:
            raise BrokerError("cannot inspect local socket ports safely") from error
    for line in raw.splitlines()[1:]:
        fields = line.split()
        if len(fields) < 4:
            continue
        try:
            address_hex, port_hex = fields[1].split(":")
            local_port = int(port_hex, 16)
            if local_port != port:
                continue
            if protocol == "tcp" and fields[3] != "0A":
                continue
            address = socket.inet_ntoa(struct.pack("<I", int(address_hex, 16)))
        except (ValueError, struct.error):
            continue
        parsed_address = ipaddress.ip_address(address)
        if address == "0.0.0.0" or not parsed_address.is_loopback:
            return True
    return False


def add_forwarding(request):
    config = validate_forwarding_request(request)
    ingress = device_snapshot(config["ingress_interface"])
    egress = device_snapshot(config["egress_interface"])
    if local_port_conflict(config["protocol"], config["external_port"]):
        raise BrokerError("external port is already used by a local service on this device")
    if not ingress["mac"] or ingress["mac"] != config["ingress_mac"]:
        raise BrokerError("ingress adapter MAC address changed")
    if not egress["mac"] or egress["mac"] != config["egress_mac"]:
        raise BrokerError("egress adapter MAC address changed")
    route = run_exec([IP, "-4", "route", "get", config["destination_ip"]], timeout=5)
    route_fields = route.split()
    if "dev" not in route_fields or route_fields[route_fields.index("dev") + 1] != config["egress_interface"]:
        raise BrokerError("selected egress adapter is not the active route to the destination")
    try:
        run_exec([NFT, "--version"], timeout=5)
    except BrokerError as error:
        raise BrokerError("nftables is unavailable; install nftables before enabling port forwarding") from error

    state = read_forwarding_state()
    for existing in state["rules"]:
        if (
            existing["ingress_interface"] == config["ingress_interface"]
            and existing["protocol"] == config["protocol"]
            and existing["external_port"] == config["external_port"]
        ):
            raise BrokerError("an inbound rule already uses this interface, protocol and port")
    original = state["ip_forward_original"]
    changed = state["ip_forward_changed"]
    guard_created = state.get("guard_created", False)
    guard_active = forwarding_guard_enabled(state)
    bridge_state = None
    if CAMERA_BRIDGE_ACTIVE_PATH.exists():
        bridge_state = load_active_camera_bridge()
    elif camera_bridge_reserved_interfaces():
        raise BrokerError("Camera Bridge activation is pending; wait for confirmation or rollback before adding port forwarding")
    if not state["rules"]:
        if bridge_state:
            original = bridge_state["original_ip_forward"]
            changed = original == "0"
            guard_active = changed or bridge_state["original_guard_present"]
            guard_created = changed and not bridge_state["original_guard_present"]
        else:
            original = current_ip_forward()
            changed = original == "0"
            guard_present = nft_chain_exists("forward_guard")
            # Record ownership before creating the shared guard chain. Never
            # delete a guard that pre-dated WallVision's forwarding features.
            guard_created = changed and not guard_present
            # A pre-existing guard may belong to another firewall owner.
            # Do not adopt it or add WallVision rules when IPv4 forwarding was
            # already enabled; the bridge-specific shared-guard path above
            # handles the guard only when WallVision owns that transaction.
            guard_active = changed or guard_present
    elif bridge_state:
        bridge_guard_active = (
            bridge_state["original_ip_forward"] == "0"
            or bridge_state["original_guard_present"]
        )
        guard_active = guard_active or bridge_guard_active
        if bridge_state["original_ip_forward"] == "0" and not bridge_state["original_guard_present"]:
            guard_created = True
    rule_id = uuid.uuid4().hex
    token = secrets.token_urlsafe(32)
    rule = {
        "id": rule_id, **config, "confirmed": False,
        "token_sha256": hashlib.sha256(token.encode("ascii")).hexdigest(),
    }
    original_rules = list(state["rules"])
    state["ip_forward_original"] = original
    state["ip_forward_changed"] = changed
    state["guard_created"] = guard_created
    state["guard_active"] = guard_active
    state["rules"] = original_rules + [rule]
    prerouting_added = False
    forward_added = False
    try:
        atomic_json(FORWARDING_STATE_PATH, state)
        if changed:
            set_ip_forward("1")
        start_forwarding_timer(rule_id)
        guard_forwarding = forwarding_guard_enabled(state)
        ensure_nft_chains(guard_forwarding)
        if guard_forwarding:
            for existing_rule in original_rules:
                guard_tag = forwarding_comment(existing_rule["id"]) + ":guard"
                if not nft_rule_handle("forward_guard", guard_tag):
                    add_nft_guard_rule(existing_rule)
        add_nft_prerouting_rule(rule)
        prerouting_added = True
        add_nft_forward_rule(rule, guard_forwarding)
        forward_added = True
    except Exception as error:
        cleanup_failed = False
        tag = forwarding_comment(rule_id)
        if prerouting_added:
            try:
                delete_nft_rule("prerouting", tag)
            except BrokerError:
                cleanup_failed = True
        for chain, comment in (
            ("forward", tag),
            ("forward_guard", tag + ":guard"),
        ):
            try:
                delete_nft_rule(chain, comment)
            except BrokerError:
                cleanup_failed = True
        if not cleanup_failed:
            try:
                stop_forwarding_timer(rule_id)
            except BrokerError:
                pass
            state["rules"] = original_rules
            if original_rules:
                atomic_json(FORWARDING_STATE_PATH, state)
            else:
                try:
                    if guard_created:
                        remove_forwarding_guard()
                except BrokerError:
                    cleanup_failed = True
                if not cleanup_failed:
                    try:
                        FORWARDING_STATE_PATH.unlink()
                    except FileNotFoundError:
                        pass
                    if changed and original == "0":
                        try:
                            set_ip_forward("0")
                        except BrokerError:
                            pass
        if isinstance(error, BrokerError):
            raise
        raise BrokerError("could not install the requested nftables forwarding rule") from error
    public_rule = {key: value for key, value in rule.items() if key != "token_sha256"}
    return {"rule": public_rule, "confirmation_token": token}


def list_forwarding():
    state = read_forwarding_state()
    rules = [
        {key: value for key, value in rule.items() if key != "token_sha256"}
        for rule in state["rules"]
    ]
    return {"rules": rules}


def confirm_forwarding(request):
    validate_keys(request, ("op", "rule_id", "token"))
    rule_id = request["rule_id"]
    token = request["token"]
    if not isinstance(rule_id, str) or not TXN_RE.fullmatch(rule_id):
        raise BrokerError("invalid forwarding rule identifier")
    if not isinstance(token, str) or not 1 <= len(token) <= 256:
        raise BrokerError("invalid forwarding confirmation token")
    try:
        supplied_hash = hashlib.sha256(token.encode("ascii")).hexdigest()
    except UnicodeEncodeError as error:
        raise BrokerError("invalid forwarding confirmation token") from error
    state = read_forwarding_state()
    rule = next((item for item in state["rules"] if item.get("id") == rule_id), None)
    if rule is None or rule.get("confirmed"):
        raise BrokerError("forwarding rule is not awaiting confirmation")
    if not hmac.compare_digest(supplied_hash, rule.get("token_sha256", "")):
        raise BrokerError("forwarding confirmation failed")
    rule["confirmed"] = True
    rule.pop("token_sha256", None)
    atomic_json(FORWARDING_STATE_PATH, state)
    stop_forwarding_timer(rule_id)
    return {"confirmed": True, "rule_id": rule_id}


def rollback_forwarding(rule_id):
    if not isinstance(rule_id, str) or not TXN_RE.fullmatch(rule_id):
        raise BrokerError("invalid forwarding rule identifier")
    state = read_forwarding_state()
    rule = next((item for item in state["rules"] if item.get("id") == rule_id), None)
    if rule is None or rule.get("confirmed"):
        return {"rolled_back": False, "rule_id": rule_id}
    return delete_forwarding({"op": "delete_forwarding", "rule_id": rule_id}, stop_timer=False)


def delete_forwarding(request, stop_timer=True):
    validate_keys(request, ("op", "rule_id"))
    rule_id = request["rule_id"]
    if not isinstance(rule_id, str) or not TXN_RE.fullmatch(rule_id):
        raise BrokerError("invalid forwarding rule identifier")
    state = read_forwarding_state()
    rule = next((item for item in state["rules"] if item.get("id") == rule_id), None)
    if rule is None:
        raise BrokerError("forwarding rule does not exist")
    tag = forwarding_comment(rule_id)
    guard_forwarding = forwarding_guard_enabled(state)
    delete_nft_rule("prerouting", tag)
    delete_nft_rule("forward", tag)
    if guard_forwarding:
        delete_nft_rule("forward_guard", tag + ":guard")
    if stop_timer:
        stop_forwarding_timer(rule_id)
    state["rules"] = [item for item in state["rules"] if item.get("id") != rule_id]
    if state["rules"]:
        atomic_json(FORWARDING_STATE_PATH, state)
    else:
        # Persist the empty rule set before cleanup so boot recovery cannot
        # recreate a rule that was already removed just before power loss.
        atomic_json(FORWARDING_STATE_PATH, state)
        cleanup_empty_forwarding_state(state)
    return {"deleted": True, "rule_id": rule_id}


def restore_forwarding():
    state = read_forwarding_state()
    pending = [rule["id"] for rule in state["rules"] if not rule.get("confirmed")]
    rolled_back = 0
    for rule_id in pending:
        rollback_forwarding(rule_id)
        rolled_back += 1
    state = read_forwarding_state()
    if not state["rules"]:
        if FORWARDING_STATE_PATH.exists():
            cleanup_empty_forwarding_state(state)
        return {"restored": 0, "rolled_back": rolled_back}
    guard_forwarding = forwarding_guard_enabled(state)
    set_ip_forward("1")
    ensure_nft_chains(guard_forwarding)
    restored = 0
    for rule in state["rules"]:
        tag = forwarding_comment(rule["id"])
        if not nft_rule_handle("prerouting", tag):
            add_nft_prerouting_rule(rule)
        if not nft_rule_handle("forward", tag):
            add_nft_forward_rule(rule, guard_forwarding)
        if guard_forwarding and not nft_rule_handle("forward_guard", tag + ":guard"):
            add_nft_guard_rule(rule)
        restored += 1
    return {"restored": restored, "rolled_back": rolled_back}


def rollback_pending_network_transactions():
    STATE_DIR.mkdir(mode=0o700, parents=True, exist_ok=True)
    rolled_back = 0
    for path in list(STATE_DIR.glob("*.json")):
        transaction_id = path.stem
        if not TXN_RE.fullmatch(transaction_id):
            continue
        try:
            with path.open("r", encoding="utf-8") as stream:
                state_kind = json.load(stream).get("kind")
        except (OSError, ValueError, AttributeError):
            state_kind = None
        if state_kind == "camera_bridge":
            rollback_camera_bridge_transaction(transaction_id)
        else:
            rollback_transaction(transaction_id)
        rolled_back += 1
    return rolled_back


def load_active_camera_bridge():
    try:
        with CAMERA_BRIDGE_ACTIVE_PATH.open("r", encoding="utf-8") as stream:
            state = json.load(stream)
        if not isinstance(state, dict) or state.get("status") != "active":
            raise ValueError("invalid active bridge status")
        config = camera_bridge.validate_bridge_request(state.get("config"))
        if state.get("config") != config:
            raise ValueError("non-canonical active bridge configuration")
        if not isinstance(state.get("original_addresses"), list) or len(state["original_addresses"]) > 32:
            raise ValueError("invalid original address snapshot")
        for address in state["original_addresses"]:
            if ipaddress.ip_interface(address).version != 4:
                raise ValueError("invalid original address family")
        if state.get("original_ip_forward") not in ("0", "1"):
            raise ValueError("invalid original forwarding state")
        if not isinstance(state.get("original_link_up"), bool):
            raise ValueError("invalid original link state")
        if not isinstance(state.get("original_guard_present"), bool):
            raise ValueError("invalid original firewall guard state")
        original_nm_managed = state.get("original_nm_managed", False)
        nm_unmanaged_created = state.get("camera_nm_unmanaged_config_created", False)
        original_connection_uuid = state.get("original_connection_uuid", "")
        if type(original_nm_managed) is not bool or type(nm_unmanaged_created) is not bool:
            raise ValueError("invalid NetworkManager ownership state")
        if original_nm_managed != nm_unmanaged_created:
            raise ValueError("inconsistent NetworkManager ownership snapshot")
        if not isinstance(original_connection_uuid, str) or (
            original_connection_uuid and not UUID_RE.fullmatch(original_connection_uuid)
        ):
            raise ValueError("invalid original NetworkManager connection UUID")
        if original_nm_managed and not original_connection_uuid:
            raise ValueError("managed camera interface has no original connection")
        if not isinstance(state.get("camera_forward_created"), bool) or not isinstance(state.get("camera_postrouting_created"), bool):
            raise ValueError("invalid firewall ownership state")
        state.setdefault("original_connection_uuid", "")
        state.setdefault("original_nm_managed", False)
        state.setdefault("camera_nm_unmanaged_config_created", False)
        return state
    except (OSError, ValueError, TypeError, camera_bridge.BridgeConfigError) as error:
        raise BrokerError("confirmed camera bridge state is unavailable or invalid") from error


def camera_bridge_reserved_interfaces():
    """Return both adapters reserved by active or pending Camera Bridge state."""
    reserved = set()
    if CAMERA_BRIDGE_ACTIVE_PATH.exists():
        active = load_active_camera_bridge()
        reserved.update((
            active["config"]["camera_interface"],
            active["config"]["uplink_interface"],
        ))
    for path in STATE_DIR.glob("*.json"):
        if path == CAMERA_BRIDGE_ACTIVE_PATH or path == FORWARDING_STATE_PATH:
            continue
        try:
            with path.open("r", encoding="utf-8") as stream:
                raw = json.load(stream)
        except (OSError, ValueError):
            continue
        if isinstance(raw, dict) and raw.get("kind") == "camera_bridge":
            try:
                pending = camera_bridge.validate_transaction_state(raw, path.stem)
            except camera_bridge.BridgeConfigError as error:
                raise BrokerError("pending camera bridge state is invalid") from error
            reserved.update((
                pending["config"]["camera_interface"],
                pending["config"]["uplink_interface"],
            ))
    return reserved


def pending_network_profile_interfaces():
    """Find adapters with an unconfirmed NetworkManager profile transaction."""
    pending = set()
    for path in STATE_DIR.glob("*.json"):
        if path in (CAMERA_BRIDGE_ACTIVE_PATH, FORWARDING_STATE_PATH):
            continue
        try:
            with path.open("r", encoding="utf-8") as stream:
                state = json.load(stream)
        except (OSError, ValueError):
            continue
        if isinstance(state, dict) and "candidate_uuid" in state and "interface" in state:
            interface = state["interface"]
            if not isinstance(interface, str) or not INTERFACE_RE.fullmatch(interface):
                raise BrokerError("pending NetworkManager profile state is invalid")
            pending.add(interface)
    return pending


def ensure_interface_not_camera_bridge_reserved(interface):
    if interface in camera_bridge_reserved_interfaces():
        raise BrokerError("network adapter is reserved by the active or pending Camera Bridge; deactivate it first")


def inspect_camera_bridge_policy_routes(config):
    """Parse only the dedicated table and reject routes outside bridge ownership."""
    output = run_exec([
        IP, "-4", "-j", "route", "show", "table", str(config["table"]),
    ], timeout=5)
    try:
        routes = json.loads(output or "[]")
    except json.JSONDecodeError as error:
        raise BrokerError("camera bridge policy route inventory is invalid") from error
    if not isinstance(routes, list) or len(routes) > 32:
        raise BrokerError("camera bridge policy route inventory is invalid or too large")
    camera_route_present = False
    default_gateway = None
    for route in routes:
        if not isinstance(route, dict):
            raise BrokerError("camera bridge policy route inventory is invalid")
        destination = route.get("dst", "default")
        if destination == config["camera_cidr"]:
            source = route.get("prefsrc", route.get("src"))
            if (
                route.get("dev") != config["camera_interface"]
                or route.get("gateway") is not None
                or source not in (None, config["camera_address"])
            ):
                raise BrokerError("camera bridge policy table contains a foreign camera-subnet route")
            if camera_route_present:
                raise BrokerError("camera bridge policy table contains duplicate camera-subnet routes")
            camera_route_present = True
        elif destination in ("default", "0.0.0.0/0"):
            gateway = route.get("gateway")
            if route.get("dev") != config["uplink_interface"] or gateway != config["uplink_gateway"]:
                raise BrokerError("camera bridge policy table contains a foreign default route")
            if default_gateway is not None:
                raise BrokerError("camera bridge policy table contains duplicate default routes")
            default_gateway = gateway
        else:
            raise BrokerError("camera bridge policy table contains a foreign route")
    return {"camera_route_present": camera_route_present, "default_gateway": default_gateway}


def camera_bridge_status():
    if not CAMERA_BRIDGE_ACTIVE_PATH.exists():
        return {"active": False}
    state = load_active_camera_bridge()
    config = state["config"]
    return {
        "active": True,
        "camera_interface": config["camera_interface"],
        "uplink_interface": config["uplink_interface"],
        "camera_cidr": config["camera_cidr"],
        "camera_address": config["camera_address"],
    }


def refresh_camera_uplink(interface, action):
    """Refresh the dedicated policy-table default route after NM link/DHCP events."""
    interface = validate_interface(interface)
    if action not in ("up", "dhcp4-change", "reapply", "down", "pre-down"):
        raise BrokerError("unsupported NetworkManager dispatcher action")
    if not CAMERA_BRIDGE_ACTIVE_PATH.exists():
        return {"camera_bridge_uplink_refreshed": False, "reason": "bridge is inactive"}
    state = load_active_camera_bridge()
    config = state["config"]
    if interface != config["uplink_interface"]:
        return {"camera_bridge_uplink_refreshed": False, "reason": "unrelated adapter"}
    device = device_snapshot(interface)
    if device.get("mac", "").lower() != config["uplink_mac"]:
        raise BrokerError("camera bridge uplink adapter identity changed")
    table = str(config["table"])
    old_gateway = config["uplink_gateway"]
    route_state = inspect_camera_bridge_policy_routes(config)
    if action in ("down", "pre-down"):
        if route_state["default_gateway"] == old_gateway:
            run_exec([
                IP, "-4", "route", "del", "default", "via", old_gateway,
                "dev", interface, "table", table,
            ], timeout=8, check=False)
        return {"camera_bridge_uplink_refreshed": True, "gateway": None}

    gateway_text = run_exec([
        NMCLI, "--get-values", "IP4.GATEWAY", "device", "show", interface,
    ], timeout=8).strip()
    if gateway_text in ("", "--"):
        if route_state["default_gateway"] == old_gateway:
            run_exec([
                IP, "-4", "route", "del", "default", "via", old_gateway,
                "dev", interface, "table", table,
            ], timeout=8, check=False)
        return {"camera_bridge_uplink_refreshed": True, "gateway": None}
    try:
        gateway = ipaddress.ip_address(gateway_text)
    except ValueError as error:
        raise BrokerError("NetworkManager returned an invalid uplink gateway") from error
    if gateway.version != 4 or gateway.is_unspecified or gateway.is_multicast or gateway.is_loopback:
        raise BrokerError("NetworkManager returned an unusable uplink gateway")
    if gateway in ipaddress.ip_network(config["camera_cidr"]):
        raise BrokerError("uplink gateway overlaps the camera subnet")
    gateway = str(gateway)
    gateway_route = run_exec([IP, "-4", "route", "get", gateway], timeout=5)
    gateway_fields = gateway_route.split()
    if "dev" not in gateway_fields or gateway_fields[gateway_fields.index("dev") + 1] != interface:
        raise BrokerError("updated uplink gateway is not reachable through the selected adapter")
    if route_state["default_gateway"] != gateway:
        run_exec([
            IP, "-4", "route", "replace", "default", "via", gateway,
            "dev", interface, "table", table,
        ], timeout=8)
    if gateway != old_gateway:
        previous_gateway = config["uplink_gateway"]
        config["uplink_gateway"] = gateway
        try:
            atomic_json(CAMERA_BRIDGE_ACTIVE_PATH, state)
        except Exception:
            run_exec([
                IP, "-4", "route", "replace", "default", "via", previous_gateway,
                "dev", interface, "table", table,
            ], timeout=8, check=False)
            raise
    return {"camera_bridge_uplink_refreshed": True, "gateway": gateway}


def restore_active_camera_bridge():
    if not CAMERA_BRIDGE_ACTIVE_PATH.exists():
        return {"camera_bridge_restored": False}
    state = load_active_camera_bridge()
    config = state["config"]
    camera = device_snapshot(config["camera_interface"])
    uplink = device_snapshot(config["uplink_interface"])
    if camera.get("mac", "").lower() != config["camera_mac"] or uplink.get("mac", "").lower() != config["uplink_mac"]:
        raise BrokerError("confirmed camera bridge adapter identity changed; refusing automatic network changes")
    if state.get("camera_nm_unmanaged_config_created"):
        ensure_camera_nm_unmanaged(config)
    rules = run_exec([IP, "-4", "rule", "show"], timeout=5)
    rule_match = re.search(r"^\s*" + str(config["rule_priority"]) + r":\s*(.*?)$", rules, re.MULTILINE)
    expected_rule = "from " + config["camera_cidr"] + " lookup " + str(config["table"])
    if rule_match and rule_match.group(1).strip() != expected_rule:
        raise BrokerError("confirmed camera bridge policy priority is now owned by another rule")
    inspect_camera_bridge_policy_routes(config)
    ensure_nft_chains(guard_forwarding=state["original_guard_present"] or state["original_ip_forward"] == "0")
    for command in camera_bridge.activation_plan(config):
        if command[1:4] == ["add", "chain", "ip"] and nft_chain_exists(command[4]):
            continue
        if command[1:4] == ["add", "rule", "ip"] and nft_rule_handle(command[4], command[-1]):
            continue
        if command[1:4] == ["-4", "rule", "add"] and rule_match:
            continue
        run_exec(command, timeout=10)
    if state["original_guard_present"] or state["original_ip_forward"] == "0":
        for command in camera_bridge.guard_activation_plan(config):
            if not nft_rule_handle("forward_guard", command[-1]):
                run_exec(command, timeout=10)
    set_ip_forward("1")
    ensure_camera_dhcp_service(config)
    return {"camera_bridge_restored": True, "camera_interface": config["camera_interface"], "camera_dhcp_active": True}


def deactivate_camera_bridge(preserve_shared=False):
    """Remove only the confirmed Camera Bridge resources and restore its snapshot."""
    if not CAMERA_BRIDGE_ACTIVE_PATH.exists():
        return {"camera_bridge_deactivated": False}
    state = load_active_camera_bridge()
    config = state["config"]
    camera = device_snapshot(config["camera_interface"])
    uplink = device_snapshot(config["uplink_interface"])
    if camera.get("mac", "").lower() != config["camera_mac"] or uplink.get("mac", "").lower() != config["uplink_mac"]:
        raise BrokerError("confirmed camera bridge adapter identity changed; refusing deactivation")
    rules = run_exec([IP, "-4", "rule", "show"], timeout=5)
    rule_match = re.search(r"^\s*" + str(config["rule_priority"]) + r":\s*(.*?)$", rules, re.MULTILINE)
    expected_rule = "from " + config["camera_cidr"] + " lookup " + str(config["table"])
    if rule_match and rule_match.group(1).strip() != expected_rule:
        raise BrokerError("camera bridge policy priority is now owned by another rule")
    route_state = inspect_camera_bridge_policy_routes(config)
    # Stop DHCP before removing the camera-facing address and routes.
    stop_camera_dhcp_service(config)
    # Delete only the dedicated chains created by this feature.
    for command in camera_bridge.rollback_plan(config):
        if command[1:4] == ["flush", "chain", "ip"] or command[1:4] == ["delete", "chain", "ip"]:
            chain = command[4]
            owned = state["camera_postrouting_created"] if chain == "camera_postrouting" else state["camera_forward_created"]
            if not owned or not nft_chain_exists(chain):
                continue
        elif command[1:4] == ["-4", "rule", "del"] and not rule_match:
            continue
        elif command[1:4] == ["-4", "route", "del"]:
            if command[4] == "default" and route_state["default_gateway"] != config["uplink_gateway"]:
                continue
            if command[4] != "default" and not route_state["camera_route_present"]:
                continue
        elif command[1:3] == ["addr", "del"]:
            pass
        run_exec(command, timeout=10, check=False)
    delete_nft_rule("forward_guard", "wallvision:camera-bridge:guard-forward")
    delete_nft_rule("forward_guard", "wallvision:camera-bridge:guard-return")
    forwarding = read_forwarding_state()
    has_forwarding_rules = bool(forwarding.get("rules"))
    if not preserve_shared and not has_forwarding_rules and not state["original_guard_present"]:
        remove_forwarding_guard()
    camera_address = config["camera_address"] + "/" + str(
        ipaddress.ip_network(config["camera_cidr"]).prefixlen
    )
    restored_by_nm = restore_camera_network_manager(config, state)
    if not restored_by_nm:
        run_exec([IP, "addr", "del", camera_address, "dev", config["camera_interface"]],
                 timeout=8, check=False)
        for address in state["original_addresses"]:
            run_exec([IP, "addr", "replace", address, "dev", config["camera_interface"]],
                     timeout=8, check=False)
        run_exec([IP, "link", "set", "dev", config["camera_interface"],
                  "up" if state["original_link_up"] else "down"], timeout=8, check=False)
    if not preserve_shared and not has_forwarding_rules and state["original_ip_forward"] == "0":
        set_ip_forward("0")
    CAMERA_BRIDGE_ACTIVE_PATH.unlink()
    # If DNAT rules were removed while the bridge was active, their empty
    # state was deliberately retained. Release that shared forwarding
    # ownership only after the bridge no longer depends on it.
    if FORWARDING_STATE_PATH.exists():
        forwarding_state = read_forwarding_state()
        if not forwarding_state.get("rules"):
            cleanup_empty_forwarding_state(forwarding_state)
    return {"camera_bridge_deactivated": True, "camera_interface": config["camera_interface"]}


def restore_network_state():
    rolled_back = rollback_pending_network_transactions()
    forwarding = restore_forwarding()
    camera_bridge_state = restore_active_camera_bridge()
    return {"transactions_rolled_back": rolled_back, **forwarding, **camera_bridge_state}


def remove_all_network_state():
    rollback_pending_network_transactions()
    active_state = load_active_camera_bridge() if CAMERA_BRIDGE_ACTIVE_PATH.exists() else None
    bridge = deactivate_camera_bridge(preserve_shared=True)
    forwarding = remove_all_forwarding()
    if active_state and active_state["original_ip_forward"] == "0":
        if not active_state["original_guard_present"]:
            remove_forwarding_guard()
        set_ip_forward("0")
    return {**forwarding, **bridge}


def remove_all_forwarding():
    state = read_forwarding_state()
    removed = 0
    for rule in list(state["rules"]):
        delete_forwarding({"op": "delete_forwarding", "rule_id": rule["id"]})
        removed += 1
    if not state["rules"] and FORWARDING_STATE_PATH.exists():
        cleanup_empty_forwarding_state(state)
    return {"removed": removed}


@contextlib.contextmanager
def forwarding_state_lock():
    """Serialize NetworkManager, Camera Bridge and NAT state transitions."""
    STATE_DIR.mkdir(mode=0o700, parents=True, exist_ok=True)
    lock_path = STATE_DIR / "forwarding.lock"
    with lock_path.open("a", encoding="ascii") as stream:
        fcntl.flock(stream, fcntl.LOCK_EX)
        try:
            yield
        finally:
            fcntl.flock(stream, fcntl.LOCK_UN)


def dispatch(request):
    operation = request.get("op")
    # Serialize every broker request that can touch NetworkManager or shared
    # forwarding state. A profile change must not race Camera Bridge activation.
    with forwarding_state_lock():
        return dispatch_forwarding(request) if operation in {
            "add_forwarding", "confirm_forwarding", "delete_forwarding", "list_forwarding"
        } else dispatch_non_forwarding(request)


def dispatch_forwarding(request):
    operation = request.get("op")
    if operation == "add_forwarding":
        return add_forwarding(request)
    if operation == "list_forwarding":
        validate_keys(request, ("op",))
        return list_forwarding()
    if operation == "delete_forwarding":
        return delete_forwarding(request)
    if operation == "confirm_forwarding":
        return confirm_forwarding(request)
    raise BrokerError("unsupported forwarding operation")


def validate_camera_bridge(request):
    """Validate bridge intent against live adapter identity and route state.

    This operation is deliberately read-only. It is the broker-side preflight
    used before a later transactional activation operation is allowed.
    """
    validate_keys(request, ("op", "camera_interface", "camera_mac",
                            "uplink_interface", "uplink_mac",
                            "uplink_gateway", "uplink_dns"),
                  ("camera_cidr", "camera_address", "pool_start", "pool_end",
                   "lease", "occupied_networks", "rule_priority", "table"))
    if request.get("op") != "validate_camera_bridge":
        raise BrokerError("unsupported camera bridge operation")
    intent = {key: value for key, value in request.items() if key != "op"}
    try:
        config = camera_bridge.validate_bridge_request(intent)
    except camera_bridge.BridgeConfigError as error:
        raise BrokerError(str(error)) from error

    camera_device = {"interface": config["camera_interface"],
                     **device_snapshot(config["camera_interface"])}
    uplink_device = {"interface": config["uplink_interface"],
                     **device_snapshot(config["uplink_interface"])}
    camera_kind = camera_device["kind"].lower()
    uplink_kind = uplink_device["kind"].lower()
    if camera_kind not in ("ethernet", "802-3-ethernet"):
        raise BrokerError("camera-facing adapter must be Ethernet")
    if uplink_kind not in ("wifi", "ethernet", "802-11-wireless", "802-3-ethernet"):
        raise BrokerError("uplink adapter must be Wi-Fi or Ethernet")
    if not camera_bridge.interfaces_are_distinct_and_bound(
        config, camera_device, uplink_device
    ):
        raise BrokerError("selected adapter identity or MAC address changed")

    routes_text = run_exec([IP, "-4", "-j", "route", "show", "table", "all"], timeout=8)
    try:
        routes = json.loads(routes_text or "[]")
    except json.JSONDecodeError as error:
        raise BrokerError("cannot safely inspect current IPv4 routes") from error
    if not isinstance(routes, list) or len(routes) > 512:
        raise BrokerError("current IPv4 route inventory is invalid or too large")
    occupied = []
    for route in routes:
        if not isinstance(route, dict):
            raise BrokerError("current IPv4 route inventory is invalid")
        destination = route.get("dst")
        if isinstance(destination, str) and destination not in ("default", "0.0.0.0/0"):
            occupied.append(destination)
    try:
        config = camera_bridge.validate_bridge_request({
            **{key: value for key, value in config.items()
               if key not in ("occupied_networks",)},
            "occupied_networks": occupied,
        })
    except camera_bridge.BridgeConfigError as error:
        raise BrokerError(str(error)) from error

    gateway_route = run_exec([IP, "-4", "route", "get", config["uplink_gateway"]], timeout=5)
    gateway_fields = gateway_route.split()
    if "dev" not in gateway_fields or gateway_fields[gateway_fields.index("dev") + 1] != config["uplink_interface"]:
        raise BrokerError("selected uplink is not the active route to its gateway")

    rules = run_exec([IP, "-4", "rule", "show"], timeout=5)
    if re.search(r"^\s*" + str(config["rule_priority"]) + r":", rules, re.MULTILINE):
        raise BrokerError("camera bridge policy rule priority is already occupied")
    table_routes = run_exec([IP, "-4", "route", "show", "table", str(config["table"])], timeout=5)
    if table_routes.strip():
        raise BrokerError("camera bridge policy routing table is already in use")

    return {"validated": True, "configuration": config,
            "camera_adapter": {"interface": config["camera_interface"], "mac": config["camera_mac"]},
            "uplink_adapter": {"interface": config["uplink_interface"], "mac": config["uplink_mac"]},
            "rollback_seconds": ROLLBACK_SECONDS}



def nft_chain_exists(chain):
    output = run_exec([NFT, "list", "chain", "ip", "wallvision", chain],
                      timeout=8, check=False)
    return bool(output.strip())


def camera_bridge_timer_unit(transaction_id):
    return "wallvision-camera-bridge-rollback-" + transaction_id


def start_camera_bridge_rollback_timer(transaction_id):
    run_exec([
        SYSTEMD_RUN, "--quiet", "--collect",
        "--unit=" + camera_bridge_timer_unit(transaction_id),
        "--on-active=" + str(ROLLBACK_SECONDS) + "s",
        "/usr/bin/python3", HELPER, "--rollback-camera-bridge", transaction_id,
    ], timeout=15)


def stop_camera_bridge_rollback_timer(transaction_id):
    run_exec([SYSTEMCTL, "stop", camera_bridge_timer_unit(transaction_id) + ".timer"],
             timeout=10, check=False)


def load_camera_bridge_transaction(transaction_id):
    path = transaction_path(transaction_id)
    try:
        with path.open("r", encoding="utf-8") as stream:
            raw = json.load(stream)
        state = camera_bridge.validate_transaction_state(raw, transaction_id)
    except (OSError, ValueError, camera_bridge.BridgeConfigError) as error:
        raise BrokerError("camera bridge transaction state is unavailable or invalid") from error
    return path, state


def camera_bridge_snapshot(interface):
    addresses = run_exec([IP, "-o", "-4", "addr", "show", "dev", interface], timeout=5)
    saved = []
    for line in addresses.splitlines():
        fields = line.split()
        if "inet" in fields:
            index = fields.index("inet")
            if index + 1 < len(fields):
                saved.append(fields[index + 1])
    if len(saved) > 32:
        raise BrokerError("camera interface has too many IPv4 addresses to snapshot safely")
    link = run_exec([IP, "-o", "link", "show", "dev", interface], timeout=5)
    match = re.search(r"<([^>]*)>", link)
    if not match:
        raise BrokerError("cannot determine camera interface link state")
    return "UP" in match.group(1).split(","), saved


def restore_camera_bridge_state(transaction_id, state):
    config = state["config"]
    stop_camera_dhcp_service(config)
    for command in camera_bridge.rollback_plan(config):
        if "camera_forward" in command and not state["camera_forward_created"]:
            continue
        if "camera_postrouting" in command and not state["camera_postrouting_created"]:
            continue
        run_exec(command, timeout=10, check=False)
    interface = config["camera_interface"]
    camera_address = config["camera_address"] + "/" + str(
        ipaddress.ip_network(config["camera_cidr"]).prefixlen
    )
    # Return ownership to NetworkManager when it managed this adapter before
    # the transaction; otherwise restore only the original kernel addresses.
    restored_by_nm = restore_camera_network_manager(config, state)
    if not restored_by_nm:
        run_exec([IP, "addr", "del", camera_address, "dev", interface],
                 timeout=8, check=False)
        for address in state["original_addresses"]:
            run_exec([IP, "addr", "replace", address, "dev", interface],
                     timeout=8, check=False)
        run_exec([IP, "link", "set", "dev", interface,
                  "up" if state["original_link_up"] else "down"],
                 timeout=8, check=False)
    delete_nft_rule("forward_guard", "wallvision:camera-bridge:guard-forward")
    delete_nft_rule("forward_guard", "wallvision:camera-bridge:guard-return")
    if state["original_ip_forward"] == "0":
        forwarding = read_forwarding_state()
        if not forwarding.get("rules"):
            if not state["original_guard_present"]:
                remove_forwarding_guard()
            set_ip_forward("0")
    stop_camera_bridge_rollback_timer(transaction_id)
    try:
        transaction_path(transaction_id).unlink()
    except FileNotFoundError:
        pass
    return {"rolled_back": True, "interface": interface}


def rollback_camera_bridge_transaction(transaction_id):
    lock = transaction_lock(transaction_id)
    try:
        try:
            _path, state = load_camera_bridge_transaction(transaction_id)
        except BrokerError:
            return {"rolled_back": False, "reason": "transaction no longer exists"}
        if state["status"] not in ("preparing", "pending"):
            raise BrokerError("camera bridge transaction cannot be rolled back")
        return restore_camera_bridge_state(transaction_id, state)
    finally:
        lock.close()


def apply_camera_bridge(request):
    validate_keys(request, ("op", "camera_interface", "camera_mac",
                            "uplink_interface", "uplink_mac",
                            "uplink_gateway", "uplink_dns"),
                  ("camera_cidr", "camera_address", "pool_start", "pool_end",
                   "lease", "occupied_networks", "rule_priority", "table"))
    if CAMERA_BRIDGE_ACTIVE_PATH.exists():
        raise BrokerError("camera bridge is already active; deactivate it before applying a new configuration")
    intent = {key: value for key, value in request.items() if key != "op"}
    preflight = validate_camera_bridge({"op": "validate_camera_bridge", **intent})
    config = preflight["configuration"]
    pending_profiles = pending_network_profile_interfaces()
    if {config["camera_interface"], config["uplink_interface"]} & pending_profiles:
        raise BrokerError("selected adapter has an unconfirmed NetworkManager profile transaction")
    camera_up, original_addresses = camera_bridge_snapshot(config["camera_interface"])
    camera_nm = device_snapshot(config["camera_interface"])
    if camera_nm.get("mac", "").lower() != config["camera_mac"]:
        raise BrokerError("camera adapter identity changed before activation")
    if not isinstance(camera_nm.get("managed"), bool):
        raise BrokerError("cannot determine NetworkManager ownership of the camera adapter")
    if camera_nm["managed"] and not camera_nm.get("connection_uuid"):
        raise BrokerError("managed camera adapter must have an active NetworkManager profile before bridging")
    try:
        original_ip_forward = current_ip_forward()
    except Exception as error:
        raise BrokerError("cannot snapshot IPv4 forwarding state") from error
    if nft_chain_exists("camera_forward") or nft_chain_exists("camera_postrouting"):
        raise BrokerError("camera bridge firewall chains are already present")
    # A pre-existing guard can be shared only when the persisted DNAT
    # state proves that WallVision owns it. Never adopt an unrelated chain
    # merely because it uses the same table/name.
    forwarding_state = read_forwarding_state()
    original_guard_present = nft_chain_exists("forward_guard")
    if original_guard_present and not forwarding_state.get("guard_active", False):
        raise BrokerError("pre-existing forwarding guard is not owned by WallVision")
    transaction_id = uuid.uuid4().hex
    token = secrets.token_urlsafe(32)
    state = camera_bridge.build_transaction_state(
        config, transaction_id, hashlib.sha256(token.encode("ascii")).hexdigest(),
        camera_up, original_addresses, original_ip_forward, original_guard_present,
        original_connection_uuid=camera_nm.get("connection_uuid", ""),
        original_nm_managed=camera_nm["managed"],
        camera_nm_unmanaged_config_created=camera_nm["managed"],
    )
    state["created_at"] = int(__import__("time").time())
    state_path = transaction_path(transaction_id)
    atomic_json(state_path, state)
    try:
        start_camera_bridge_rollback_timer(transaction_id)
        # Recheck both adapter identities immediately before the first change.
        camera_device = {"interface": config["camera_interface"],
                         **device_snapshot(config["camera_interface"])}
        uplink_device = {"interface": config["uplink_interface"],
                         **device_snapshot(config["uplink_interface"])}
        if not camera_bridge.interfaces_are_distinct_and_bound(
            config, camera_device, uplink_device
        ):
            raise BrokerError("selected adapter identity changed before activation")
        if state["camera_nm_unmanaged_config_created"]:
            ensure_camera_nm_unmanaged(config)
            atomic_json(state_path, state)
        guard_required = original_guard_present or original_ip_forward == "0"
        ensure_nft_chains(guard_forwarding=guard_required)
        for command in camera_bridge.activation_plan(config):
            if command[1:4] == ["add", "chain", "ip"] and "camera_forward" in command:
                state["camera_forward_created"] = True
                atomic_json(state_path, state)
            elif command[1:4] == ["add", "chain", "ip"] and "camera_postrouting" in command:
                state["camera_postrouting_created"] = True
                atomic_json(state_path, state)
            run_exec(command, timeout=10)
        if guard_required:
            for command in camera_bridge.guard_activation_plan(config):
                run_exec(command, timeout=10)
        set_ip_forward("1")
        ensure_camera_dhcp_service(config)
        state["status"] = "pending"
        atomic_json(state_path, state)
    except Exception as error:
        try:
            restore_camera_bridge_state(transaction_id, state)
        except Exception as rollback_error:
            raise BrokerError("camera bridge activation failed and automatic rollback needs recovery") from rollback_error
        if isinstance(error, BrokerError):
            raise
        raise BrokerError("camera bridge activation failed and was rolled back") from error
    return {
        "transaction_id": transaction_id, "token": token,
        "rollback_seconds": ROLLBACK_SECONDS,
        "camera_interface": config["camera_interface"],
        "uplink_interface": config["uplink_interface"],
        "pending_confirmation": True,
    }


def confirm_camera_bridge(request):
    validate_keys(request, ("op", "transaction_id", "token"))
    transaction_id = request["transaction_id"]
    lock = transaction_lock(transaction_id)
    try:
        path, state = load_camera_bridge_transaction(transaction_id)
        token = request["token"]
        if not isinstance(token, str) or len(token) > 256:
            raise BrokerError("invalid camera bridge confirmation token")
        try:
            digest = hashlib.sha256(token.encode("ascii")).hexdigest()
        except UnicodeEncodeError as error:
            raise BrokerError("invalid camera bridge confirmation token") from error
        if not hmac.compare_digest(digest, state["token_sha256"]):
            raise BrokerError("camera bridge confirmation failed")
        if state["status"] != "pending":
            raise BrokerError("camera bridge is not awaiting confirmation")
        active_state = {
            "status": "active",
            "config": state["config"],
            "original_link_up": state["original_link_up"],
            "original_addresses": state["original_addresses"],
            "original_ip_forward": state["original_ip_forward"],
            "original_guard_present": state["original_guard_present"],
            "camera_forward_created": state["camera_forward_created"],
            "camera_postrouting_created": state["camera_postrouting_created"],
            "original_connection_uuid": state.get("original_connection_uuid", ""),
            "original_nm_managed": state.get("original_nm_managed", False),
            "camera_nm_unmanaged_config_created": state.get("camera_nm_unmanaged_config_created", False),
        }
        atomic_json(CAMERA_BRIDGE_ACTIVE_PATH, active_state)
        stop_camera_bridge_rollback_timer(transaction_id)
        path.unlink()
        return {"confirmed": True, "camera_interface": state["config"]["camera_interface"]}
    finally:
        lock.close()


def dispatch_non_forwarding(request):
    operation = request.get("op")
    if operation == "camera_bridge_status":
        validate_keys(request, ("op",))
        return camera_bridge_status()
    if operation == "validate_camera_bridge":
        return validate_camera_bridge(request)
    if operation == "apply_camera_bridge":
        return apply_camera_bridge(request)
    if operation == "confirm_camera_bridge":
        return confirm_camera_bridge(request)
    if operation == "deactivate_camera_bridge":
        validate_keys(request, ("op",))
        return deactivate_camera_bridge()
    if operation == "rollback_camera_bridge":
        validate_keys(request, ("op", "transaction_id", "token"))
        _path, state = load_camera_bridge_transaction(request["transaction_id"])
        token = request["token"]
        if not isinstance(token, str):
            raise BrokerError("camera bridge confirmation failed")
        try:
            digest = hashlib.sha256(token.encode("ascii")).hexdigest()
        except UnicodeEncodeError as error:
            raise BrokerError("camera bridge confirmation failed") from error
        if not hmac.compare_digest(digest, state["token_sha256"]):
            raise BrokerError("camera bridge confirmation failed")
        return rollback_camera_bridge_transaction(request["transaction_id"])
    if operation == "apply_profile":
        return apply_profile(request)
    if operation == "confirm":
        return confirm_transaction(request)
    if operation == "list_profiles":
        validate_keys(request, ("op",))
        return list_profiles()
    if operation == "connect_profile":
        return connect_profile(request)
    if operation == "disconnect_profile":
        return disconnect_profile(request)
    if operation == "set_profile_priority":
        return set_profile_priority(request)
    if operation == "delete_profile":
        return delete_profile(request)
    if operation == "rollback":
        validate_keys(request, ("op", "transaction_id", "token"))
        _path, state = load_transaction(request["transaction_id"])
        supplied = request["token"]
        if not isinstance(supplied, str):
            raise BrokerError("network transaction confirmation failed")
        try:
            supplied_hash = hashlib.sha256(supplied.encode("ascii")).hexdigest()
        except UnicodeEncodeError as error:
            raise BrokerError("network transaction confirmation failed") from error
        if not hmac.compare_digest(supplied_hash, state.get("token_sha256", "")):
            raise BrokerError("network transaction confirmation failed")
        return rollback_transaction(request["transaction_id"])
    raise BrokerError("unsupported network broker operation")


def serve_connection(connection):
    peer_uid(connection)
    request = read_request(connection)
    result = dispatch(request)
    payload = json.dumps({"ok": True, **result}, separators=(",", ":")).encode("utf-8") + b"\n"
    if len(payload) > MAX_OUTPUT:
        raise BrokerError("response exceeds size limit")
    connection.sendall(payload)


def serve_forever(server):
    """Serve every queued socket-activated request until systemd stops us.

    With Accept=no, systemd passes the listening socket to one long-lived
    service process. Exiting after one accept makes every request restart the
    service and can exhaust systemd's start limit during a normal UI refresh.
    """
    while True:
        try:
            connection, _address = server.accept()
        except InterruptedError:
            continue
        with connection:
            try:
                serve_connection(connection)
            except BrokerError as error:
                print("wallvision-network: " + str(error), file=sys.stderr, flush=True)
                payload = json.dumps({"ok": False, "error": str(error)}).encode("utf-8") + b"\n"
                try:
                    connection.sendall(payload[:MAX_OUTPUT])
                except OSError:
                    pass
            except OSError:
                # A client that disconnects mid-request must not take down
                # the privileged broker for every other client.
                continue


def main():
    if os.geteuid() != 0:
        raise SystemExit("network broker must run as root")
    if sys.argv[1:] and len(sys.argv) == 3 and sys.argv[1] == "--rollback":
        with forwarding_state_lock():
            rollback_transaction(sys.argv[2])
        return 0
    if len(sys.argv) == 3 and sys.argv[1] == "--rollback-camera-bridge":
        with forwarding_state_lock():
            rollback_camera_bridge_transaction(sys.argv[2])
        return 0
    if len(sys.argv) == 4 and sys.argv[1] == "--refresh-camera-uplink":
        with forwarding_state_lock():
            refresh_camera_uplink(sys.argv[2], sys.argv[3])
        return 0
    if sys.argv[1:] == ["--restore-network-state"]:
        with forwarding_state_lock():
            restore_network_state()
        return 0
    if sys.argv[1:] == ["--remove-network-state"]:
        with forwarding_state_lock():
            remove_all_network_state()
        return 0
    if len(sys.argv) == 3 and sys.argv[1] == "--rollback-forwarding":
        with forwarding_state_lock():
            rollback_forwarding(sys.argv[2])
        return 0
    server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM, fileno=os.dup(3))
    serve_forever(server)
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except BrokerError as error:
        print("wallvision-network: " + str(error), file=sys.stderr)
        raise SystemExit(2)
