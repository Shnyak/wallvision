#!/usr/bin/python3
"""Pure validation and command planning for the optional camera LAN bridge.

This module deliberately performs no host mutations. The privileged broker
will consume these plans only after MAC-bound interface checks and a timed
transaction have been added.
"""
import ipaddress
import re

INTERFACE_RE = re.compile(r"^[A-Za-z0-9_.:-]{1,15}$")
MAC_RE = re.compile(r"^(?:[0-9a-fA-F]{2}:){5}[0-9a-fA-F]{2}$")
DEFAULT_CAMERA_CIDR = "192.168.50.0/24"
DEFAULT_CAMERA_ADDRESS = "192.168.50.1"
DEFAULT_POOL_START = "192.168.50.100"
DEFAULT_POOL_END = "192.168.50.150"
DEFAULT_LEASE = "7d"
POLICY_TABLE = 200
RULE_PRIORITY = 12000


class BridgeConfigError(ValueError):
    """Raised when a camera bridge request is unsafe or inconsistent."""


def _interface(value, field):
    if not isinstance(value, str) or not INTERFACE_RE.fullmatch(value):
        raise BridgeConfigError("invalid " + field)
    return value


def _mac(value, field):
    if not isinstance(value, str) or not MAC_RE.fullmatch(value):
        raise BridgeConfigError("invalid " + field)
    return value.lower()


def validate_bridge_request(request):
    """Validate a complete bridge intent without touching the live network."""
    if not isinstance(request, dict):
        raise BridgeConfigError("bridge request must be an object")
    required = {
        "camera_interface", "camera_mac", "uplink_interface", "uplink_mac",
        "uplink_gateway", "uplink_dns",
    }
    optional = {
        "camera_cidr", "camera_address", "pool_start", "pool_end",
        "lease", "occupied_networks", "rule_priority", "table",
    }
    if required - set(request) or set(request) - required - optional:
        raise BridgeConfigError("bridge request has missing or unknown fields")

    camera_if = _interface(request["camera_interface"], "camera interface")
    uplink_if = _interface(request["uplink_interface"], "uplink interface")
    if camera_if == uplink_if:
        raise BridgeConfigError("camera and uplink interfaces must differ")
    # wlan0 is the Raspberry Pi's built-in Wi-Fi and may carry the Manager
    # session/uplink. The camera bridge must never reconfigure it, even when
    # a caller explicitly submits its name; use a separately selected adapter.
    if uplink_if == "wlan0":
        raise BridgeConfigError("built-in wlan0 is protected; select a separate uplink adapter")
    camera_mac = _mac(request["camera_mac"], "camera interface MAC")
    uplink_mac = _mac(request["uplink_mac"], "uplink interface MAC")

    try:
        camera_net = ipaddress.ip_network(request.get("camera_cidr", DEFAULT_CAMERA_CIDR), strict=True)
        camera_ip = ipaddress.ip_address(request.get("camera_address", DEFAULT_CAMERA_ADDRESS))
        gateway = ipaddress.ip_address(request["uplink_gateway"])
    except (ValueError, TypeError) as error:
        raise BridgeConfigError("invalid bridge IPv4 address or subnet") from error
    if camera_net.version != 4 or camera_net.prefixlen > 29:
        raise BridgeConfigError("camera LAN must be an IPv4 subnet no smaller than /29")
    if camera_ip.version != 4 or camera_ip not in camera_net or camera_ip in (camera_net.network_address, camera_net.broadcast_address):
        raise BridgeConfigError("camera gateway must be a usable address inside the camera subnet")
    if gateway.version != 4 or gateway.is_unspecified or gateway.is_multicast or gateway.is_loopback:
        raise BridgeConfigError("uplink gateway must be a usable IPv4 address")
    if gateway in camera_net:
        raise BridgeConfigError("uplink gateway must not overlap the camera subnet")

    try:
        pool_start = ipaddress.ip_address(request.get("pool_start", DEFAULT_POOL_START))
        pool_end = ipaddress.ip_address(request.get("pool_end", DEFAULT_POOL_END))
    except (ValueError, TypeError) as error:
        raise BridgeConfigError("invalid DHCP pool") from error
    if pool_start.version != 4 or pool_end.version != 4 or pool_start not in camera_net or pool_end not in camera_net:
        raise BridgeConfigError("DHCP pool must be inside the camera subnet")
    if int(pool_start) > int(pool_end) or camera_ip in (pool_start, pool_end) or pool_start <= camera_ip <= pool_end:
        raise BridgeConfigError("DHCP pool overlaps the camera gateway or has reversed bounds")
    if pool_start in (camera_net.network_address, camera_net.broadcast_address) or pool_end in (camera_net.network_address, camera_net.broadcast_address):
        raise BridgeConfigError("DHCP pool contains a reserved subnet address")

    lease = request.get("lease", DEFAULT_LEASE)
    if not isinstance(lease, str) or not re.fullmatch(r"[1-9][0-9]{0,3}[smhdw]", lease):
        raise BridgeConfigError("invalid DHCP lease duration")
    dns = request["uplink_dns"]
    if not isinstance(dns, list) or not 1 <= len(dns) <= 4:
        raise BridgeConfigError("one to four uplink DNS servers are required")
    parsed_dns = []
    for value in dns:
        try:
            address = ipaddress.ip_address(value)
        except (ValueError, TypeError) as error:
            raise BridgeConfigError("invalid uplink DNS server") from error
        if address.version != 4 or address.is_unspecified or address.is_multicast:
            raise BridgeConfigError("uplink DNS servers must be usable IPv4 addresses")
        parsed_dns.append(str(address))

    occupied = request.get("occupied_networks", [])
    if not isinstance(occupied, list) or len(occupied) > 128:
        raise BridgeConfigError("invalid occupied network list")
    for value in occupied:
        try:
            network = ipaddress.ip_network(value, strict=False)
        except (ValueError, TypeError) as error:
            raise BridgeConfigError("invalid occupied network") from error
        if network.version == 4 and network.overlaps(camera_net):
            raise BridgeConfigError("camera subnet overlaps an existing network route")

    table = request.get("table", POLICY_TABLE)
    if table != POLICY_TABLE:
        raise BridgeConfigError("camera bridge must use its dedicated policy table")
    priority = request.get("rule_priority", RULE_PRIORITY)
    if not isinstance(priority, int) or isinstance(priority, bool) or not 1000 <= priority <= 30000:
        raise BridgeConfigError("policy rule priority is outside the reserved safe range")

    return {
        "camera_interface": camera_if, "camera_mac": camera_mac,
        "uplink_interface": uplink_if, "uplink_mac": uplink_mac,
        "uplink_gateway": str(gateway), "uplink_dns": parsed_dns,
        "camera_cidr": str(camera_net), "camera_address": str(camera_ip),
        "pool_start": str(pool_start), "pool_end": str(pool_end),
        "lease": lease, "rule_priority": priority, "table": table,
    }


def render_dnsmasq_config(config, lease_file="/var/lib/wallvision/network/camera-dhcp.leases"):
    """Generate an interface-scoped DHCP-only dnsmasq configuration."""
    config = validate_bridge_request(config)
    if not isinstance(lease_file, str) or not lease_file.startswith("/var/lib/wallvision/network/") or ".." in lease_file.split("/"):
        raise BridgeConfigError("unsafe DHCP lease file path")
    lines = [
        "port=0",
        "bind-interfaces",
        "interface=" + config["camera_interface"],
        "except-interface=lo",
        "dhcp-authoritative",
        "dhcp-range=" + config["pool_start"] + "," + config["pool_end"] + "," + config["lease"],
        "dhcp-option=option:router," + config["camera_address"],
        # port=0 disables dnsmasq DNS; advertise real upstream resolvers.
        "dhcp-option=option:dns-server," + ",".join(config["uplink_dns"]),
        "dhcp-leasefile=" + lease_file,
        "no-resolv",
    ]
    lines.extend("server=" + server for server in config["uplink_dns"])
    return "\n".join(lines) + "\n"


def render_dnsmasq_systemd_unit(config_path="/var/lib/wallvision/network/camera-dhcp.conf"):
    """Return a dedicated foreground dnsmasq unit, not the host-wide service.

    The broker starts this static unit only while a Camera Bridge transaction
    is active. It is deliberately not enabled at boot: the boot-restore job
    starts it only after restoring a confirmed bridge.
    """
    if (
        not isinstance(config_path, str)
        or not config_path.startswith("/var/lib/wallvision/network/")
        or ".." in config_path.split("/")
        or "\n" in config_path
        or "\x00" in config_path
    ):
        raise BridgeConfigError("unsafe DHCP configuration path")
    return "\n".join([
        "[Unit]",
        "Description=WallVision camera LAN DHCP service",
        "After=network.target",
        "ConditionPathExists=" + config_path,
        "",
        "[Service]",
        "Type=simple",
        "ExecStart=/usr/sbin/dnsmasq --keep-in-foreground --conf-file=" + config_path,
        "Restart=on-failure",
        "RestartSec=2s",
        "NoNewPrivileges=true",
        "ProtectSystem=strict",
        "ProtectHome=true",
        "ReadWritePaths=/var/lib/wallvision/network",
        "CapabilityBoundingSet=CAP_NET_BIND_SERVICE CAP_NET_ADMIN CAP_NET_RAW",
        "AmbientCapabilities=CAP_NET_BIND_SERVICE CAP_NET_ADMIN CAP_NET_RAW",
        "",
    ])

def policy_route_plan(config):
    """Return argv arrays; caller must resolve and verify both interface MACs."""
    config = validate_bridge_request(config)
    table = str(config["table"])
    priority = str(config["rule_priority"])
    return [
        ["/usr/sbin/ip", "-4", "route", "replace", config["camera_cidr"], "dev", config["camera_interface"], "src", config["camera_address"], "table", table],
        ["/usr/sbin/ip", "-4", "route", "replace", "default", "via", config["uplink_gateway"], "dev", config["uplink_interface"], "table", table],
        ["/usr/sbin/ip", "-4", "rule", "add", "priority", priority, "from", config["camera_cidr"], "table", table],
    ]


def masquerade_plan(config):
    """Return a narrowly scoped nft command for the camera subnet only."""
    config = validate_bridge_request(config)
    return [
        "/usr/sbin/nft", "add", "rule", "ip", "wallvision", "postrouting",
        "oifname", config["uplink_interface"], "ip", "saddr", config["camera_cidr"],
        "masquerade", "comment", "wallvision:camera-bridge",
    ]



def activation_plan(config):
    """Return ordered, narrowly scoped host commands for bridge activation.

    The privileged broker must execute this only inside a persisted timed
    transaction after rechecking interface MACs and reserving the policy
    table/rule priority. No command flushes an interface or global firewall.
    """
    config = validate_bridge_request(config)
    camera_if = config["camera_interface"]
    uplink_if = config["uplink_interface"]
    camera_cidr = config["camera_cidr"]
    camera_address = config["camera_address"] + "/" + str(
        ipaddress.ip_network(camera_cidr).prefixlen
    )
    table = str(config["table"])
    priority = str(config["rule_priority"])
    return [
        ["/usr/sbin/ip", "link", "set", "dev", camera_if, "up"],
        ["/usr/sbin/ip", "addr", "replace", camera_address, "dev", camera_if],
        ["/usr/sbin/ip", "-4", "route", "replace", camera_cidr, "dev", camera_if,
         "src", config["camera_address"], "table", table],
        ["/usr/sbin/ip", "-4", "route", "replace", "default", "via",
         config["uplink_gateway"], "dev", uplink_if, "table", table],
        ["/usr/sbin/ip", "-4", "rule", "add", "priority", priority,
         "from", camera_cidr, "table", table],
        ["/usr/sbin/nft", "add", "chain", "ip", "wallvision", "camera_forward",
         "{", "type", "filter", "hook", "forward", "priority", "-5", ";", "policy",
         "accept", ";", "}"],
        ["/usr/sbin/nft", "add", "rule", "ip", "wallvision", "camera_forward",
         "iifname", camera_if, "oifname", uplink_if, "ip", "saddr", camera_cidr,
         "accept", "comment", "wallvision:camera-bridge:forward"],
        ["/usr/sbin/nft", "add", "rule", "ip", "wallvision", "camera_forward",
         "iifname", uplink_if, "oifname", camera_if, "ip", "daddr", camera_cidr,
         "ct", "state", "established,related", "accept",
         "comment", "wallvision:camera-bridge:return"],
        ["/usr/sbin/nft", "add", "chain", "ip", "wallvision", "camera_postrouting",
         "{", "type", "nat", "hook", "postrouting", "priority", "srcnat", ";",
         "policy", "accept", ";", "}"],
        ["/usr/sbin/nft", "add", "rule", "ip", "wallvision", "camera_postrouting",
         "oifname", uplink_if, "ip", "saddr", camera_cidr, "masquerade",
         "comment", "wallvision:camera-bridge:masquerade"],
    ]


def guard_activation_plan(config):
    """Permit only the camera bridge flow through an existing default-drop guard."""
    config = validate_bridge_request(config)
    camera_if = config["camera_interface"]
    uplink_if = config["uplink_interface"]
    camera_cidr = config["camera_cidr"]
    return [
        ["/usr/sbin/nft", "add", "rule", "ip", "wallvision", "forward_guard",
         "iifname", camera_if, "oifname", uplink_if, "ip", "saddr", camera_cidr,
         "accept", "comment", "wallvision:camera-bridge:guard-forward"],
        ["/usr/sbin/nft", "add", "rule", "ip", "wallvision", "forward_guard",
         "iifname", uplink_if, "oifname", camera_if, "ip", "daddr", camera_cidr,
         "ct", "state", "established,related", "accept",
         "comment", "wallvision:camera-bridge:guard-return"],
    ]


def rollback_plan(config):
    """Return inverse operations, scoped to resources owned by Camera Bridge."""
    config = validate_bridge_request(config)
    camera_if = config["camera_interface"]
    camera_address = config["camera_address"] + "/" + str(
        ipaddress.ip_network(config["camera_cidr"]).prefixlen
    )
    return [
        # These chains are dedicated to this feature, so flushing them cannot
        # remove rules owned by NetworkManager, the user, or NAT port mapping.
        ["/usr/sbin/nft", "flush", "chain", "ip", "wallvision", "camera_postrouting"],
        ["/usr/sbin/nft", "flush", "chain", "ip", "wallvision", "camera_forward"],
        ["/usr/sbin/nft", "delete", "chain", "ip", "wallvision", "camera_postrouting"],
        ["/usr/sbin/nft", "delete", "chain", "ip", "wallvision", "camera_forward"],
        ["/usr/sbin/ip", "-4", "rule", "del", "priority", str(config["rule_priority"]),
         "from", config["camera_cidr"], "table", str(config["table"])],
        ["/usr/sbin/ip", "-4", "route", "del", "default", "table", str(config["table"])],
        ["/usr/sbin/ip", "-4", "route", "del", config["camera_cidr"],
         "table", str(config["table"])],
        ["/usr/sbin/ip", "addr", "del", camera_address, "dev", camera_if],
    ]


def build_transaction_state(config, transaction_id, token_sha256, original_link_up, original_addresses, original_ip_forward, original_guard_present=False, camera_forward_created=False, camera_postrouting_created=False, original_connection_uuid="", original_nm_managed=False, camera_nm_unmanaged_config_created=False):
    """Build the durable, secret-free state for a pending bridge activation."""
    config = validate_bridge_request(config)
    if not isinstance(transaction_id, str) or not re.fullmatch(r"[0-9a-f]{32}", transaction_id):
        raise BridgeConfigError("invalid bridge transaction identifier")
    if not isinstance(token_sha256, str) or not re.fullmatch(r"[0-9a-f]{64}", token_sha256):
        raise BridgeConfigError("invalid bridge confirmation digest")
    if not isinstance(original_link_up, bool):
        raise BridgeConfigError("invalid original camera link state")
    if not isinstance(original_addresses, list) or len(original_addresses) > 32:
        raise BridgeConfigError("invalid original camera address snapshot")
    normalized_addresses = []
    for item in original_addresses:
        if not isinstance(item, str) or len(item) > 64:
            raise BridgeConfigError("invalid original camera address")
        try:
            normalized_addresses.append(str(ipaddress.ip_interface(item)))
        except ValueError as error:
            raise BridgeConfigError("invalid original camera address") from error
    if original_ip_forward not in ("0", "1"):
        raise BridgeConfigError("invalid original IPv4 forwarding state")
    if not isinstance(original_guard_present, bool):
        raise BridgeConfigError("invalid original forwarding guard state")
    if not isinstance(camera_forward_created, bool) or not isinstance(camera_postrouting_created, bool):
        raise BridgeConfigError("invalid camera firewall ownership state")
    if (
        not isinstance(original_connection_uuid, str)
        or (original_connection_uuid and not re.fullmatch(
            r"[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}",
            original_connection_uuid,
        ))
    ):
        raise BridgeConfigError("invalid original NetworkManager connection UUID")
    if type(original_nm_managed) is not bool or type(camera_nm_unmanaged_config_created) is not bool:
        raise BridgeConfigError("invalid NetworkManager ownership state")
    if original_nm_managed != camera_nm_unmanaged_config_created:
        raise BridgeConfigError("inconsistent NetworkManager ownership snapshot")
    if original_nm_managed and not original_connection_uuid:
        raise BridgeConfigError("managed camera interface must have an active connection profile")
    return {
        "id": transaction_id, "kind": "camera_bridge", "status": "preparing",
        "config": config, "token_sha256": token_sha256,
        "original_link_up": original_link_up,
        "original_addresses": normalized_addresses,
        "original_ip_forward": original_ip_forward,
        "original_guard_present": original_guard_present,
        "camera_forward_created": camera_forward_created,
        "camera_postrouting_created": camera_postrouting_created,
        "original_connection_uuid": original_connection_uuid,
        "original_nm_managed": original_nm_managed,
        "camera_nm_unmanaged_config_created": camera_nm_unmanaged_config_created,
        "created_at": None,
    }


def validate_transaction_state(state, transaction_id):
    """Validate persisted state before any rollback or confirmation action."""
    if not isinstance(state, dict) or state.get("id") != transaction_id:
        raise BridgeConfigError("bridge transaction state is invalid")
    if state.get("kind") != "camera_bridge" or state.get("status") not in ("preparing", "pending"):
        raise BridgeConfigError("bridge transaction status is invalid")
    required = ("config", "token_sha256", "original_link_up",
                "original_addresses", "original_ip_forward", "original_guard_present",
                "camera_forward_created", "camera_postrouting_created")
    if any(key not in state for key in required):
        raise BridgeConfigError("bridge transaction state is incomplete")
    rebuilt = build_transaction_state(
        state["config"], transaction_id, state["token_sha256"],
        state["original_link_up"], state["original_addresses"],
        state["original_ip_forward"], state["original_guard_present"],
        state["camera_forward_created"], state["camera_postrouting_created"],
        state.get("original_connection_uuid", ""), state.get("original_nm_managed", False),
        state.get("camera_nm_unmanaged_config_created", False),
    )
    return {**rebuilt, "status": state["status"], "created_at": state.get("created_at")}


def interfaces_are_distinct_and_bound(config, camera_device, uplink_device):
    """Fail closed if runtime names or MACs no longer match the saved intent."""
    config = validate_bridge_request(config)
    return (
        camera_device.get("interface") == config["camera_interface"]
        and str(camera_device.get("mac", "")).lower() == config["camera_mac"]
        and uplink_device.get("interface") == config["uplink_interface"]
        and str(uplink_device.get("mac", "")).lower() == config["uplink_mac"]
        and config["camera_interface"] != config["uplink_interface"]
    )
