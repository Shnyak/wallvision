"""Security and transaction tests for the privileged NetworkManager broker.

Command failures are surfaced with bounded, secret-redacted diagnostics.

The socket-activated Accept=no broker must keep its listener alive across
multiple UI requests; see the persistent-accept regression test below.
"""
import contextlib
import hashlib
import importlib.util
import json
import socket
import struct
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location(
    "wallvision_network_helper", ROOT / "debian" / "wallvision-network-helper.py"
)
helper = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(helper)


class FakeConnection:
    def __init__(self, chunks, uid=1001):
        self.chunks = list(chunks)
        self.uid = uid

    def settimeout(self, value):
        self.timeout = value

    def recv(self, _size):
        return self.chunks.pop(0) if self.chunks else b""

    def getsockopt(self, _level, _option, _size):
        return struct.pack("3i", 123, self.uid, 1001)


class NetworkBrokerTests(unittest.TestCase):
    def test_run_exec_reports_bounded_stderr_and_redacts_credentials(self):
        result = SimpleNamespace(
            stdout=b"",
            stderr=b"Error: connection failed; psk=supersecret password: anothersecret",
            returncode=10,
        )
        with patch.object(helper.subprocess, "run", return_value=result):
            with self.assertRaises(helper.BrokerError) as caught:
                helper.run_exec([
                    helper.NMCLI, "connection", "up", "uuid",
                    "11111111-2222-3333-4444-555555555555",
                ])
        message = str(caught.exception)
        self.assertIn("nmcli connection up failed (exit 10)", message)
        self.assertIn("psk=[redacted]", message)
        self.assertIn("password:[redacted]", message)
        self.assertNotIn("supersecret", message)
        self.assertNotIn("anothersecret", message)

    def test_run_exec_reports_command_and_exit_code_when_stderr_is_empty(self):
        result = SimpleNamespace(stdout=b"", stderr=b"", returncode=4)
        with patch.object(helper.subprocess, "run", return_value=result):
            with self.assertRaisesRegex(
                helper.BrokerError, r"nmcli connection load failed \(exit 4\)"
            ):
                helper.run_exec([helper.NMCLI, "connection", "load", "/tmp/profile.nmconnection"])

    def test_broker_keeps_serving_multiple_socket_activated_requests(self):
        class StopServing(Exception):
            pass

        class FakeConnection:
            def __enter__(self):
                return self

            def __exit__(self, *_args):
                return False

        class FakeServer:
            def __init__(self):
                self.connections = [FakeConnection(), FakeConnection()]

            def accept(self):
                if self.connections:
                    return self.connections.pop(0), None
                raise StopServing

        server = FakeServer()
        with patch.object(helper, "serve_connection") as serve:
            with self.assertRaises(StopServing):
                helper.serve_forever(server)
        self.assertEqual(serve.call_count, 2)


    def test_privileged_network_state_is_separate_from_credential_vault(self):
        self.assertEqual(helper.STATE_DIR, Path("/var/lib/wallvision-network"))
        for unit_name in (
            "wallvision-network.service",
            "wallvision-network-restore.service",
        ):
            unit = (ROOT / "debian" / unit_name).read_text(encoding="utf-8")
            self.assertIn("StateDirectory=wallvision-network", unit)
            self.assertIn("StateDirectoryMode=0700", unit)
            self.assertNotIn("StateDirectory=wallvision\n", unit)

    def camera_bridge_request(self):
        return {
            "op": "validate_camera_bridge",
            "camera_interface": "eth0", "camera_mac": "02:00:00:00:00:01",
            "uplink_interface": "wlan1", "uplink_mac": "02:00:00:00:00:02",
            "uplink_gateway": "192.0.2.1", "uplink_dns": ["192.0.2.53"],
        }

    def test_camera_bridge_preflight_binds_explicit_interfaces_and_is_read_only(self):
        devices = {
            "eth0": {"kind": "ethernet", "mac": "02:00:00:00:00:01"},
            "wlan1": {"kind": "wifi", "mac": "02:00:00:00:00:02"},
        }
        def fake_run(command, **_kwargs):
            if command[1:5] == ["-4", "-j", "route", "show"]:
                return '[{"dst":"192.0.2.0/24","dev":"wlan1"},{"dst":"default","gateway":"192.0.2.1","dev":"wlan1"}]'
            if command[1:4] == ["-4", "route", "get"]:
                return "192.0.2.1 dev wlan1 src 192.0.2.10"
            if command[1:4] == ["-4", "rule", "show"]:
                return "0: from all lookup local\\n32766: from all lookup main\\n"
            if command[1:5] == ["-4", "route", "show", "table"]:
                return ""
            raise AssertionError("unexpected command: " + repr(command))
        with patch.object(helper, "device_snapshot", side_effect=lambda name: devices[name]), \
             patch.object(helper, "run_exec", side_effect=fake_run) as run:
            result = helper.validate_camera_bridge(self.camera_bridge_request())
        self.assertTrue(result["validated"])
        self.assertEqual(result["configuration"]["camera_cidr"], "192.168.50.0/24")
        self.assertEqual(result["uplink_adapter"]["interface"], "wlan1")
        self.assertEqual(run.call_count, 4)

    def test_camera_nm_unmanaged_is_mac_scoped_and_verified(self):
        config = helper.camera_bridge.validate_bridge_request({
            "camera_interface": "eth0", "camera_mac": "02:00:00:00:00:01",
            "uplink_interface": "wlan1", "uplink_mac": "02:00:00:00:00:02",
            "uplink_gateway": "192.0.2.1", "uplink_dns": ["192.0.2.53"],
        })
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "90-wallvision-camera-bridge.conf"
            commands = []
            with patch.object(helper, "CAMERA_NM_UNMANAGED_PATH", path), \
                 patch.object(helper, "run_exec", side_effect=lambda command, **_kw: commands.append(command)), \
                 patch.object(helper, "device_snapshot", return_value={
                     "mac": config["camera_mac"], "managed": False,
                 }):
                self.assertTrue(helper.ensure_camera_nm_unmanaged(config))
            self.assertEqual(
                path.read_text(encoding="utf-8"),
                "[device-wallvision-camera-bridge]\n"
                "match-device=mac:02:00:00:00:00:01\nmanaged=0\n",
            )
            self.assertEqual(commands, [
                [helper.NMCLI, "general", "reload"],
                [helper.NMCLI, "device", "set", "eth0", "managed", "no"],
            ])

    def test_camera_nm_unmanaged_refuses_to_replace_another_dropin(self):
        config = helper.camera_bridge.validate_bridge_request({
            "camera_interface": "eth0", "camera_mac": "02:00:00:00:00:01",
            "uplink_interface": "wlan1", "uplink_mac": "02:00:00:00:00:02",
            "uplink_gateway": "192.0.2.1", "uplink_dns": ["192.0.2.53"],
        })
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "90-wallvision-camera-bridge.conf"
            path.write_text("[device-other]\nmanaged=0\n", encoding="utf-8")
            with patch.object(helper, "CAMERA_NM_UNMANAGED_PATH", path), \
                 patch.object(helper, "run_exec") as run:
                with self.assertRaisesRegex(helper.BrokerError, "belongs to another configuration"):
                    helper.ensure_camera_nm_unmanaged(config)
            run.assert_not_called()

    def test_camera_nm_restore_removes_only_our_dropin_and_reactivates_previous_profile(self):
        config = helper.camera_bridge.validate_bridge_request({
            "camera_interface": "eth0", "camera_mac": "02:00:00:00:00:01",
            "uplink_interface": "wlan1", "uplink_mac": "02:00:00:00:00:02",
            "uplink_gateway": "192.0.2.1", "uplink_dns": ["192.0.2.53"],
        })
        state = {
            "camera_nm_unmanaged_config_created": True,
            "original_nm_managed": True,
            "original_connection_uuid": "11111111-2222-3333-4444-555555555555",
        }
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "90-wallvision-camera-bridge.conf"
            path.write_text(helper.camera_nm_unmanaged_contents(config), encoding="utf-8")
            commands = []
            with patch.object(helper, "CAMERA_NM_UNMANAGED_PATH", path), \
                 patch.object(helper, "run_exec", side_effect=lambda command, **_kw: commands.append(command)):
                self.assertTrue(helper.restore_camera_network_manager(config, state))
            self.assertFalse(path.exists())
            self.assertEqual(commands, [
                [helper.NMCLI, "general", "reload"],
                [helper.NMCLI, "device", "set", "eth0", "managed", "yes"],
                [helper.NMCLI, "connection", "up", "uuid",
                 "11111111-2222-3333-4444-555555555555", "ifname", "eth0"],
            ])

    def test_camera_bridge_reserves_both_adapters_from_network_profile_changes(self):
        config = helper.camera_bridge.validate_bridge_request({
            "camera_interface": "eth0", "camera_mac": "02:00:00:00:00:01",
            "uplink_interface": "wlan1", "uplink_mac": "02:00:00:00:00:02",
            "uplink_gateway": "192.0.2.1", "uplink_dns": ["192.0.2.53"],
        })
        active = {
            "status": "active", "config": config,
            "original_link_up": False, "original_addresses": [],
            "original_ip_forward": "0", "original_guard_present": False,
            "camera_forward_created": True, "camera_postrouting_created": True,
        }
        with tempfile.TemporaryDirectory() as temporary, \
             patch.object(helper, "STATE_DIR", Path(temporary)), \
             patch.object(helper, "CAMERA_BRIDGE_ACTIVE_PATH", Path(temporary) / "camera-bridge-active.json"), \
             patch.object(helper, "load_active_camera_bridge", return_value=active):
            helper.CAMERA_BRIDGE_ACTIVE_PATH.write_text("active", encoding="utf-8")
            self.assertEqual(helper.camera_bridge_reserved_interfaces(), {"eth0", "wlan1"})
            for interface in ("eth0", "wlan1"):
                with self.assertRaisesRegex(helper.BrokerError, "reserved"):
                    helper.ensure_interface_not_camera_bridge_reserved(interface)
            helper.ensure_interface_not_camera_bridge_reserved("wlan0")

    def test_camera_bridge_refuses_adapters_with_pending_network_profile_transactions(self):
        config = helper.camera_bridge.validate_bridge_request({
            "camera_interface": "eth0", "camera_mac": "02:00:00:00:00:01",
            "uplink_interface": "wlan1", "uplink_mac": "02:00:00:00:00:02",
            "uplink_gateway": "192.0.2.1", "uplink_dns": ["192.0.2.53"],
        })
        with tempfile.TemporaryDirectory() as temporary, \
             patch.object(helper, "CAMERA_BRIDGE_ACTIVE_PATH", Path(temporary) / "camera-bridge-active.json"), \
             patch.object(helper, "validate_camera_bridge", return_value={"configuration": config}), \
             patch.object(helper, "pending_network_profile_interfaces", return_value={"wlan1"}), \
             patch.object(helper, "camera_bridge_snapshot") as snapshot:
            with self.assertRaisesRegex(helper.BrokerError, "unconfirmed NetworkManager profile"):
                helper.apply_camera_bridge({
                    "op": "apply_camera_bridge", **{
                        key: value for key, value in config.items()
                    },
                })
            snapshot.assert_not_called()

    def test_network_dispatch_refreshes_policy_default_after_dhcp_gateway_change(self):
        config = helper.camera_bridge.validate_bridge_request({
            "camera_interface": "eth0", "camera_mac": "02:00:00:00:00:01",
            "uplink_interface": "wlan1", "uplink_mac": "02:00:00:00:00:02",
            "uplink_gateway": "192.0.2.1", "uplink_dns": ["192.0.2.53"],
        })
        state = {
            "status": "active", "config": config,
            "original_link_up": False, "original_addresses": [],
            "original_ip_forward": "0", "original_guard_present": False,
            "camera_forward_created": True, "camera_postrouting_created": True,
        }
        with tempfile.TemporaryDirectory() as temporary:
            active_path = Path(temporary) / "camera-bridge-active.json"
            helper.atomic_json(active_path, state)
            commands = []
            camera_route = "192.168.50.0/24 dev eth0 src 192.168.50.1"
            def fake_run(command, **_kwargs):
                commands.append(list(command))
                if command[1:5] == ["-4", "-j", "route", "show"]:
                    return json.dumps([
                        {"dst": "192.168.50.0/24", "dev": "eth0", "prefsrc": "192.168.50.1", "scope": "link"},
                        {"dst": "default", "gateway": "192.0.2.1", "dev": "wlan1"},
                    ])
                if command[1:4] == ["--get-values", "IP4.GATEWAY", "device"]:
                    return "192.0.2.254\n"
                if command[1:4] == ["-4", "route", "get"]:
                    return "192.0.2.254 dev wlan1 src 192.0.2.10"
                return ""
            with patch.object(helper, "CAMERA_BRIDGE_ACTIVE_PATH", active_path), \
                 patch.object(helper, "device_snapshot", return_value={"mac": config["uplink_mac"]}), \
                 patch.object(helper, "run_exec", side_effect=fake_run):
                result = helper.refresh_camera_uplink("wlan1", "dhcp4-change")
            updated = json.loads(active_path.read_text(encoding="utf-8"))
            self.assertTrue(result["camera_bridge_uplink_refreshed"])
            self.assertEqual(result["gateway"], "192.0.2.254")
            self.assertEqual(updated["config"]["uplink_gateway"], "192.0.2.254")
            self.assertIn([
                helper.IP, "-4", "route", "replace", "default", "via",
                "192.0.2.254", "dev", "wlan1", "table", "200",
            ], commands)

    def test_network_dispatch_down_removes_only_the_owned_policy_default(self):
        config = helper.camera_bridge.validate_bridge_request({
            "camera_interface": "eth0", "camera_mac": "02:00:00:00:00:01",
            "uplink_interface": "wlan1", "uplink_mac": "02:00:00:00:00:02",
            "uplink_gateway": "192.0.2.1", "uplink_dns": ["192.0.2.53"],
        })
        state = {
            "status": "active", "config": config,
            "original_link_up": False, "original_addresses": [],
            "original_ip_forward": "0", "original_guard_present": False,
            "camera_forward_created": True, "camera_postrouting_created": True,
        }
        with tempfile.TemporaryDirectory() as temporary:
            active_path = Path(temporary) / "camera-bridge-active.json"
            helper.atomic_json(active_path, state)
            commands = []
            def fake_run(command, **_kwargs):
                commands.append(list(command))
                if command[1:5] == ["-4", "-j", "route", "show"]:
                    return json.dumps([
                        {"dst": "192.168.50.0/24", "dev": "eth0", "prefsrc": "192.168.50.1", "scope": "link"},
                        {"dst": "default", "gateway": "192.0.2.1", "dev": "wlan1"},
                    ])
                return ""
            with patch.object(helper, "CAMERA_BRIDGE_ACTIVE_PATH", active_path), \
                 patch.object(helper, "device_snapshot", return_value={"mac": config["uplink_mac"]}), \
                 patch.object(helper, "run_exec", side_effect=fake_run):
                result = helper.refresh_camera_uplink("wlan1", "down")
            self.assertIsNone(result["gateway"])
            self.assertIn([
                helper.IP, "-4", "route", "del", "default", "via",
                "192.0.2.1", "dev", "wlan1", "table", "200",
            ], commands)

    def test_network_dispatch_ignores_unselected_adapters_and_refuses_foreign_routes(self):
        config = helper.camera_bridge.validate_bridge_request({
            "camera_interface": "eth0", "camera_mac": "02:00:00:00:00:01",
            "uplink_interface": "wlan1", "uplink_mac": "02:00:00:00:00:02",
            "uplink_gateway": "192.0.2.1", "uplink_dns": ["192.0.2.53"],
        })
        state = {
            "status": "active", "config": config,
            "original_link_up": False, "original_addresses": [],
            "original_ip_forward": "0", "original_guard_present": False,
            "camera_forward_created": True, "camera_postrouting_created": True,
        }
        with tempfile.TemporaryDirectory() as temporary:
            active_path = Path(temporary) / "camera-bridge-active.json"
            helper.atomic_json(active_path, state)
            with patch.object(helper, "CAMERA_BRIDGE_ACTIVE_PATH", active_path), \
                 patch.object(helper, "device_snapshot") as snapshot, \
                 patch.object(helper, "run_exec") as run:
                ignored = helper.refresh_camera_uplink("wlan0", "up")
                self.assertFalse(ignored["camera_bridge_uplink_refreshed"])
                snapshot.assert_not_called()
                run.assert_not_called()
                snapshot.return_value = {"mac": config["uplink_mac"]}
                run.return_value = json.dumps([
                    {"dst": "default", "gateway": "198.51.100.1", "dev": "wlan1"},
                ])
                with self.assertRaisesRegex(helper.BrokerError, "foreign default route"):
                    helper.refresh_camera_uplink("wlan1", "up")
                run.assert_called_once()

    def test_camera_bridge_refuses_to_adopt_foreign_forward_guard(self):
        config = helper.camera_bridge.validate_bridge_request({
            "camera_interface": "eth0", "camera_mac": "02:00:00:00:00:01",
            "uplink_interface": "wlan1", "uplink_mac": "02:00:00:00:00:02",
            "uplink_gateway": "192.0.2.1", "uplink_dns": ["192.0.2.53"],
        })
        with tempfile.TemporaryDirectory() as temporary, \
             patch.object(helper, "CAMERA_BRIDGE_ACTIVE_PATH", Path(temporary) / "active.json"), \
             patch.object(helper, "validate_camera_bridge", return_value={"configuration": config}), \
             patch.object(helper, "pending_network_profile_interfaces", return_value=set()), \
             patch.object(helper, "camera_bridge_snapshot", return_value=(False, [])), \
             patch.object(helper, "device_snapshot", return_value={
                 "mac": config["camera_mac"], "managed": False, "connection_uuid": ""
             }), patch.object(helper, "current_ip_forward", return_value="1"), \
             patch.object(helper, "read_forwarding_state", return_value={
                 "ip_forward_original": None, "ip_forward_changed": False,
                 "guard_created": False, "guard_active": False, "rules": [],
             }), patch.object(helper, "nft_chain_exists",
                              side_effect=lambda name: name == "forward_guard"), \
             patch.object(helper, "start_camera_bridge_rollback_timer") as timer:
            with self.assertRaisesRegex(helper.BrokerError, "not owned by WallVision"):
                helper.apply_camera_bridge({
                    "op": "apply_camera_bridge", **{
                        key: value for key, value in config.items()
                    },
                })
            timer.assert_not_called()

    def test_camera_bridge_apply_persists_token_digest_and_starts_rollback_before_mutation(self):
        config = helper.camera_bridge.validate_bridge_request({
            "camera_interface": "eth0", "camera_mac": "02:00:00:00:00:01",
            "uplink_interface": "wlan1", "uplink_mac": "02:00:00:00:00:02",
            "uplink_gateway": "192.0.2.1", "uplink_dns": ["192.0.2.53"],
        })
        preflight = {"validated": True, "configuration": config}
        events = []
        with tempfile.TemporaryDirectory() as temporary, \
             patch.object(helper, "STATE_DIR", Path(temporary)), \
             patch.object(helper, "validate_camera_bridge", return_value=preflight), \
             patch.object(helper, "camera_bridge_snapshot", return_value=(False, ["192.168.50.2/24"])), \
             patch.object(helper, "current_ip_forward", return_value="0"), \
             patch.object(helper, "start_camera_bridge_rollback_timer", side_effect=lambda _id: events.append("timer")), \
             patch.object(helper, "device_snapshot", side_effect=[
                 {"kind": "ethernet", "mac": "02:00:00:00:00:01",
                  "connection_uuid": "11111111-2222-3333-4444-555555555555", "managed": True},
                 {"kind": "ethernet", "mac": "02:00:00:00:00:01"},
                 {"kind": "wifi", "mac": "02:00:00:00:00:02"},
             ]), \
             patch.object(helper, "nft_chain_exists", return_value=False), \
             patch.object(helper, "ensure_nft_chains", side_effect=lambda guard_forwarding=False: events.append(("nft-base", guard_forwarding))), \
             patch.object(helper, "ensure_camera_nm_unmanaged", side_effect=lambda _config: events.append("nm-unmanaged")), \
             patch.object(helper, "run_exec", side_effect=lambda command, **_kw: events.append(command)), \
             patch.object(helper, "set_ip_forward", side_effect=lambda value: events.append("forward-" + value)), \
             patch.object(helper, "ensure_camera_dhcp_service", side_effect=lambda _config: events.append("dhcp-start")):
            result = helper.apply_camera_bridge({
                "op": "apply_camera_bridge", "camera_interface": "eth0",
                "camera_mac": "02:00:00:00:00:01", "uplink_interface": "wlan1",
                "uplink_mac": "02:00:00:00:00:02", "uplink_gateway": "192.0.2.1",
                "uplink_dns": ["192.0.2.53"],
            })
            state_path = helper.transaction_path(result["transaction_id"])
            state = json.loads(state_path.read_text(encoding="utf-8"))
            self.assertEqual(state["status"], "pending")
            self.assertEqual(state["kind"], "camera_bridge")
            self.assertNotIn("token", state)
            self.assertEqual(state["token_sha256"], hashlib.sha256(result["token"].encode("ascii")).hexdigest())
            self.assertEqual(state["original_connection_uuid"], "11111111-2222-3333-4444-555555555555")
            self.assertTrue(state["original_nm_managed"])
            self.assertTrue(state["camera_nm_unmanaged_config_created"])
            self.assertEqual(events[0], "timer")
            self.assertIn("nm-unmanaged", events)
            self.assertIn(("nft-base", True), events)
            self.assertEqual(events[-1], "dhcp-start")
            self.assertTrue(any(isinstance(item, list) and "wallvision:camera-bridge:guard-forward" in item for item in events))
            self.assertTrue(any(isinstance(item, list) and "wallvision:camera-bridge:guard-return" in item for item in events))
            self.assertTrue(result["pending_confirmation"])
            self.assertEqual(result["rollback_seconds"], 90)

    def test_camera_bridge_rollback_restores_only_owned_address_and_original_link_state(self):
        config = helper.camera_bridge.validate_bridge_request({
            "camera_interface": "eth0", "camera_mac": "02:00:00:00:00:01",
            "uplink_interface": "wlan1", "uplink_mac": "02:00:00:00:00:02",
            "uplink_gateway": "192.0.2.1", "uplink_dns": ["192.0.2.53"],
        })
        with tempfile.TemporaryDirectory() as temporary:
            with patch.object(helper, "STATE_DIR", Path(temporary)):
                transaction_id = "d" * 32
                state = helper.camera_bridge.build_transaction_state(
                    config, transaction_id, "e" * 64, False,
                    ["192.168.50.2/24"], "0",
                )
                state["status"] = "pending"
                helper.atomic_json(helper.transaction_path(transaction_id), state)
                commands = []
                with patch.object(helper.camera_bridge, "rollback_plan", return_value=[["nft", "delete", "owned-chain"]]), \
                     patch.object(helper, "run_exec", side_effect=lambda command, **_kw: commands.append(command)), \
                     patch.object(helper, "delete_nft_rule"), \
                     patch.object(helper, "read_forwarding_state", return_value={"rules": []}), \
                     patch.object(helper, "set_ip_forward") as set_forward, \
                     patch.object(helper, "stop_camera_bridge_rollback_timer"), \
                     patch.object(helper, "stop_camera_dhcp_service") as stop_dhcp:
                    result = helper.rollback_camera_bridge_transaction(transaction_id)
                self.assertTrue(result["rolled_back"])
                self.assertIn([helper.IP, "addr", "del", "192.168.50.1/24", "dev", "eth0"], commands)
                self.assertIn([helper.IP, "addr", "replace", "192.168.50.2/24", "dev", "eth0"], commands)
                self.assertIn([helper.IP, "link", "set", "dev", "eth0", "down"], commands)
                self.assertFalse(any("flush" in command or "wlan0" in command for command in commands))
                stop_dhcp.assert_called_once_with(config)
                set_forward.assert_called_once_with("0")
                self.assertFalse(helper.transaction_path(transaction_id).exists())

    def test_camera_bridge_preflight_rejects_stale_mac_before_route_queries(self):
        with patch.object(helper, "device_snapshot", side_effect=[
            {"kind": "ethernet", "mac": "02:00:00:00:00:01"},
            {"kind": "wifi", "mac": "02:00:00:00:00:99"},
        ]), patch.object(helper, "run_exec") as run:
            with self.assertRaises(helper.BrokerError):
                helper.validate_camera_bridge(self.camera_bridge_request())
            run.assert_not_called()

    def test_camera_bridge_preflight_rejects_policy_priority_collision(self):
        devices = {
            "eth0": {"kind": "ethernet", "mac": "02:00:00:00:00:01"},
            "wlan1": {"kind": "wifi", "mac": "02:00:00:00:00:02"},
        }
        def fake_run(command, **_kwargs):
            if command[1:5] == ["-4", "-j", "route", "show"]:
                return '[{"dst":"192.0.2.0/24","dev":"wlan1"}]'
            if command[1:4] == ["-4", "route", "get"]:
                return "192.0.2.1 dev wlan1 src 192.0.2.10"
            if command[1:4] == ["-4", "rule", "show"]:
                return "12000: from 10.0.0.0/8 lookup 100"
            if command[1:5] == ["-4", "route", "show", "table"]:
                return ""
            raise AssertionError("unexpected command: " + repr(command))
        with patch.object(helper, "device_snapshot", side_effect=lambda name: devices[name]), \
             patch.object(helper, "run_exec", side_effect=fake_run):
            with self.assertRaisesRegex(helper.BrokerError, "priority is already occupied"):
                helper.validate_camera_bridge(self.camera_bridge_request())

    def test_forwarding_state_lock_excludes_concurrent_timer_or_api_writer(self):
        with tempfile.TemporaryDirectory() as temporary:
            with patch.object(helper, "STATE_DIR", Path(temporary)):
                contender = (Path(temporary) / "forwarding.lock").open("a", encoding="ascii")
                try:
                    with helper.forwarding_state_lock():
                        with self.assertRaises(BlockingIOError):
                            helper.fcntl.flock(contender, helper.fcntl.LOCK_EX | helper.fcntl.LOCK_NB)
                    helper.fcntl.flock(contender, helper.fcntl.LOCK_EX | helper.fcntl.LOCK_NB)
                    helper.fcntl.flock(contender, helper.fcntl.LOCK_UN)
                finally:
                    contender.close()

    def test_forwarding_dispatch_runs_mutations_inside_shared_lock(self):
        request = {"op": "confirm_forwarding", "rule_id": "a" * 32, "token": "token"}
        with patch.object(helper, "forwarding_state_lock", return_value=contextlib.nullcontext()) as lock, \
             patch.object(helper, "confirm_forwarding", return_value={"confirmed": True}) as confirm:
            result = helper.dispatch(request)
        self.assertTrue(result["confirmed"])
        lock.assert_called_once_with()
        confirm.assert_called_once_with(request)

    def test_interface_validation_rejects_shell_metacharacters(self):
        self.assertEqual(helper.validate_interface("wlx001122334455"), "wlx001122334455")
        for value in ("", "eth0;reboot", "../eth0", "a" * 16, "eth0\n"):
            with self.assertRaises(helper.BrokerError):
                helper.validate_interface(value)

    def test_ip_settings_validate_family_and_manual_requirements(self):
        valid = helper.validate_ip_settings(
            {"method": "manual", "addresses": ["192.168.10.5/24"],
             "gateway": "192.168.10.1", "dns": ["1.1.1.1"], "route_metric": 50}, 4
        )
        self.assertEqual(valid["addresses"], ["192.168.10.5/24"])
        with self.assertRaises(helper.BrokerError):
            helper.validate_ip_settings({"method": "manual"}, 4)
        with self.assertRaises(helper.BrokerError):
            helper.validate_ip_settings({"method": "manual", "addresses": ["2001:db8::1/64"]}, 4)
        with self.assertRaises(helper.BrokerError):
            helper.validate_ip_settings({"method": "auto", "gateway": "192.168.1.1"}, 4)
        routes = helper.validate_ip_settings({
            "method": "auto",
            "routes": [{"destination": "10.20.0.0/16", "next_hop": "192.168.1.1", "metric": 200}],
        }, 4)
        self.assertEqual(routes["routes"][0]["metric"], 200)
        self.assertIn("route1=10.20.0.0/16,192.168.1.1,200", helper.ip_keyfile_section("ipv4", routes))
        with self.assertRaises(helper.BrokerError):
            helper.validate_ip_settings({
                "method": "auto",
                "routes": [{"destination": "2001:db8::/64", "next_hop": "192.168.1.1"}],
            }, 4)

    def test_keyfile_escaping_handles_glib_special_characters(self):
        self.assertEqual(helper.keyfile_escape(" office;west\\ap "), "\\soffice\\;west\\\\ap\\s")
        with self.assertRaises(helper.BrokerError):
            helper.keyfile_escape("bad\x00value")

    def test_request_schema_rejects_unknown_fields(self):
        with self.assertRaises(helper.BrokerError):
            helper.validate_keys({"op": "apply_profile", "shell": "true"}, ("op",), ())

    def test_request_reader_rejects_trailing_json(self):
        with self.assertRaises(helper.BrokerError):
            helper.read_request(FakeConnection([b'{"op":"confirm"} {"op":"rollback"}']))

    def test_request_reader_enforces_size_limit(self):
        with self.assertRaises(helper.BrokerError):
            helper.read_request(FakeConnection([b"x" * (helper.MAX_REQUEST + 1)]))

    def test_peer_credentials_require_wallvision_uid(self):
        connection = FakeConnection([])
        with patch.object(helper.pwd, "getpwnam", return_value=SimpleNamespace(pw_uid=1001)):
            self.assertEqual(helper.peer_uid(connection), 1001)
        with patch.object(helper.pwd, "getpwnam", return_value=SimpleNamespace(pw_uid=1002)):
            with self.assertRaises(helper.BrokerError):
                helper.peer_uid(connection)

    def test_device_snapshot_uses_supported_state_and_normalizes_escaped_mac(self):
        inventory = "wlan0:wifi\n"
        details = "wifi\nB8\\:27\\:EB\\:70\\:8A\\:D6\n\n30 (disconnected)\n"
        with patch.object(helper, "run_exec", side_effect=[inventory, details]) as run:
            snapshot = helper.device_snapshot("wlan0")
        self.assertEqual(snapshot["kind"], "wifi")
        self.assertEqual(snapshot["mac"], "b8:27:eb:70:8a:d6")
        self.assertEqual(snapshot["connection_uuid"], "")
        self.assertTrue(snapshot["managed"])
        command = run.call_args_list[1].args[0]
        self.assertIn("GENERAL.STATE", command[2])
        self.assertNotIn("GENERAL.MANAGED", command[2])

    def test_device_snapshot_marks_networkmanager_state_10_unmanaged(self):
        inventory = "eth0:ethernet\n"
        details = "ethernet\n02:00:00:00:00:01\n\n10 (unmanaged)\n"
        with patch.object(helper, "run_exec", side_effect=[inventory, details]):
            snapshot = helper.device_snapshot("eth0")
        self.assertFalse(snapshot["managed"])

    def test_wifi_secret_is_only_written_to_private_keyfile_not_command_argv(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            with patch.object(helper, "STATE_DIR", root / "state"), \
                 patch.object(helper, "PROFILE_DIR", root / "profiles"), \
                 patch.object(helper, "device_snapshot", return_value={
                     "kind": "wifi", "mac": "aa:bb:cc:dd:ee:ff", "connection_uuid": "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"
                 }), patch.object(helper, "start_rollback_timer"), \
                 patch.object(helper, "run_exec") as run:
                captured = {}
                def inspect_command(command, **_kwargs):
                    captured.setdefault("commands", []).append(list(command))
                    if command[1:3] == ["connection", "load"]:
                        keyfile = Path(command[3])
                        captured["contents"] = keyfile.read_text(encoding="utf-8")
                        captured["mode"] = keyfile.stat().st_mode & 0o777
                    return ""
                run.side_effect = inspect_command
                secret = "private passphrase 123"
                result = helper.apply_profile({
                    "op": "apply_profile", "interface": "wlan0",
                    "expected_mac": "AA:BB:CC:DD:EE:FF", "kind": "wifi",
                    "ssid": "Office", "security": "wpa-psk", "password": secret,
                    "ipv4": {"method": "auto"},
                })
                argv_text = repr(captured["commands"])
                state = json.loads((root / "state" / (result["transaction_id"] + ".json")).read_text())
                self.assertNotIn(secret, argv_text)
                self.assertIn("psk=" + secret, captured["contents"])
                self.assertEqual(captured["mode"], 0o600)
                self.assertTrue(Path(captured["commands"][0][3]).exists())
                self.assertNotIn(secret, json.dumps(state))
                self.assertEqual(state["token_sha256"], hashlib.sha256(result["token"].encode()).hexdigest())

    def test_wifi_profile_rejects_invalid_unicode_without_uncaught_exception(self):
        for field, value in (("ssid", "\ud800"), ("password", "\ud800")):
            request = {
                "op": "apply_profile", "interface": "wlan0", "expected_mac": "aa:bb:cc:dd:ee:ff",
                "kind": "wifi", "ssid": "Office", "security": "sae",
                "password": "sae-password", "ipv4": {"method": "auto"},
            }
            request[field] = value
            with self.assertRaises(helper.BrokerError):
                helper.validate_profile_request(request)

    def test_wpa3_sae_uses_sae_key_management(self):
        profile = helper.validate_profile_request({
            "op": "apply_profile", "interface": "wlan0", "expected_mac": "aa:bb:cc:dd:ee:ff",
            "kind": "wifi", "ssid": "WPA3-only", "security": "sae",
            "password": "sae-password", "ipv4": {"method": "auto"},
        })
        profile["candidate_uuid"] = "11111111-2222-3333-4444-555555555555"
        keyfile = helper.build_keyfile(profile)
        self.assertIn("key-mgmt=sae", keyfile)
        self.assertIn("pmf=3", keyfile)
        self.assertIn("psk=sae-password", keyfile)

    def test_network_profile_requires_a_valid_adapter_mac(self):
        request = {
            "op": "apply_profile", "interface": "eth0", "expected_mac": "",
            "kind": "ethernet", "ipv4": {"method": "auto"},
        }
        with self.assertRaises(helper.BrokerError):
            helper.validate_profile_request(request)

    def test_stale_adapter_mac_is_rejected_before_profile_write(self):
        with patch.object(helper, "device_snapshot", return_value={
            "kind": "ethernet", "mac": "00:11:22:33:44:55", "connection_uuid": "old"
        }), patch.object(helper, "run_exec") as run:
            with self.assertRaises(helper.BrokerError):
                helper.apply_profile({
                    "op": "apply_profile", "interface": "eth0",
                    "expected_mac": "aa:bb:cc:dd:ee:ff", "kind": "ethernet",
                    "ipv4": {"method": "auto"},
                })
            run.assert_not_called()

    def test_confirmation_requires_token_and_enables_autoconnect(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            token, txn = "one-time-token", "a" * 32
            candidate_uuid = "11111111-2222-3333-4444-555555555555"
            old_uuid = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"
            with patch.object(helper, "STATE_DIR", root), patch.object(helper, "PROFILE_DIR", root / "profiles"):
                helper.PROFILE_DIR.mkdir(mode=0o700)
                candidate_file = helper.profile_keyfile_path(candidate_uuid)
                candidate_file.write_text("[connection]\nuuid=" + candidate_uuid + "\n", encoding="utf-8")
                candidate_file.chmod(0o600)
                helper.atomic_json(root / (txn + ".json"), {
                    "id": txn, "status": "pending", "interface": "eth0",
                    "candidate_uuid": candidate_uuid, "old_uuid": old_uuid,
                    "autoconnect_priority": 10,
                    "token_sha256": hashlib.sha256(token.encode()).hexdigest(),
                })
                with patch.object(helper, "run_exec") as run, patch.object(helper, "stop_rollback_timer") as stop:
                    result = helper.confirm_transaction({"op": "confirm", "transaction_id": txn, "token": token})
                self.assertTrue(result["confirmed"])
                self.assertTrue(candidate_file.exists())
                self.assertFalse((root / (txn + ".json")).exists())
                stop.assert_called_once_with(txn)
                self.assertIn("connection.autoconnect", run.call_args.args[0])

    def test_saved_profile_listing_normalizes_networkmanager_types(self):
        uuid = "11111111-2222-3333-4444-555555555555"
        output = uuid + ":WallVision-wlan0-" + uuid + ":802-11-wireless:wlan0:yes:25"
        def fake_run(command, **_kwargs):
            if "connection.interface-name" in command:
                return "wlan0"
            if "802-11-wireless.ssid" in command:
                return "Office"
            if "ipv4.method" in command:
                return "manual"
            if "ipv6.method" in command:
                return "auto"
            return output
        with patch.object(helper, "run_exec", side_effect=fake_run):
            profiles = helper.list_profiles()["profiles"]
        self.assertEqual(len(profiles), 1)
        self.assertEqual(profiles[0]["kind"], "wifi")
        self.assertEqual(profiles[0]["name"], "Office")
        self.assertEqual(profiles[0]["priority"], 25)
        self.assertEqual(profiles[0]["ipv4_method"], "manual")
        self.assertEqual(profiles[0]["ipv6_method"], "auto")

    def test_profile_priority_only_accepts_wallvision_managed_uuid(self):
        profile = {
            "uuid": "11111111-2222-3333-4444-555555555555",
            "interface": "eth0", "active": False,
        }
        with patch.object(helper, "owned_profile", return_value=profile), patch.object(helper, "run_exec") as run:
            result = helper.set_profile_priority({
                "op": "set_profile_priority", "uuid": profile["uuid"], "priority": 50
            })
        self.assertTrue(result["updated"])
        self.assertIn("connection.autoconnect-priority", run.call_args.args[0])
        with patch.object(helper, "owned_profile", side_effect=helper.BrokerError("not owned")):
            with self.assertRaises(helper.BrokerError):
                helper.set_profile_priority({
                    "op": "set_profile_priority", "uuid": profile["uuid"], "priority": 50
                })

    def test_local_port_conflict_detects_wildcard_tcp_and_udp_sockets(self):
        tcp_listener = (
            "sl local_address rem_address st tx_queue rx_queue tr tm->when retrnsmt uid timeout inode\n"
            "0: 00000000:216A 00000000:0000 0A 00000000:00000000 00:00000000 00000000 1000 0 12345\n"
        )
        tcp_established = tcp_listener.replace(" 0A ", " 01 ")
        tcp_loopback = tcp_listener.replace("00000000:216A", "0100007F:216A")
        udp_bound = tcp_listener.replace(" 0A ", " 07 ")
        self.assertTrue(helper.local_port_conflict("tcp", 8554, tcp_listener))
        self.assertFalse(helper.local_port_conflict("tcp", 8554, tcp_established))
        self.assertFalse(helper.local_port_conflict("tcp", 8554, tcp_loopback))
        self.assertTrue(helper.local_port_conflict("udp", 8554, udp_bound))
        self.assertFalse(helper.local_port_conflict("udp", 8555, udp_bound))

    def test_add_forwarding_rejects_a_port_used_by_a_local_service(self):
        request = {
            "op": "add_forwarding", "ingress_interface": "eth0",
            "ingress_mac": "aa:bb:cc:dd:ee:01", "egress_interface": "eth1",
            "egress_mac": "aa:bb:cc:dd:ee:02", "source_cidr": "192.168.1.0/24",
            "protocol": "tcp", "external_port": 8554,
            "destination_ip": "192.168.1.50", "destination_port": 554,
        }
        with patch.object(helper, "device_snapshot", return_value={
            "kind": "ethernet", "mac": "aa:bb:cc:dd:ee:01", "connection_uuid": ""
        }), patch.object(helper, "local_port_conflict", return_value=True), \
             patch.object(helper, "run_exec") as run:
            with self.assertRaises(helper.BrokerError):
                helper.add_forwarding(request)
        run.assert_not_called()

    def test_forwarding_requires_mac_binding_for_both_adapters(self):
        base = {
            "op": "add_forwarding", "ingress_interface": "eth0",
            "ingress_mac": "aa:bb:cc:dd:ee:01", "egress_interface": "eth1",
            "egress_mac": "aa:bb:cc:dd:ee:02", "source_cidr": "192.168.1.0/24",
            "protocol": "tcp", "external_port": 8554,
            "destination_ip": "192.168.1.50", "destination_port": 554,
        }
        for field in ("ingress_mac", "egress_mac"):
            with self.subTest(field=field), self.assertRaises(helper.BrokerError):
                helper.validate_forwarding_request({**base, field: ""})

    def test_forwarding_validation_rejects_unsafe_targets_and_ports(self):
        base = {
            "op": "add_forwarding", "ingress_interface": "eth0", "ingress_mac": "aa:bb:cc:dd:ee:01",
            "egress_interface": "eth1", "egress_mac": "aa:bb:cc:dd:ee:02", "source_cidr": "192.168.1.0/24", "protocol": "tcp",
            "external_port": 8554, "destination_ip": "192.168.1.50", "destination_port": 554,
        }
        self.assertEqual(helper.validate_forwarding_request(base)["destination_ip"], "192.168.1.50")
        for patch_values in (
            {"external_port": 0}, {"destination_port": 65536},
            {"destination_ip": "8.8.8.8"}, {"source_cidr": "2001:db8::/64"}, {"protocol": "icmp"},
            {"ingress_interface": "eth1"},
        ):
            with self.assertRaises(helper.BrokerError):
                helper.validate_forwarding_request({**base, **patch_values})

    def test_nft_rule_handle_matches_only_wallvision_comment(self):
        comment = "wallvision:" + "a" * 32
        output = 'iifname "eth0" tcp dport 8554 comment "' + comment + '" # handle 47'
        with patch.object(helper, "run_exec", return_value=output):
            self.assertEqual(helper.nft_rule_handle("prerouting", comment), "47")
        with patch.object(helper, "run_exec", return_value='comment "other-service" # handle 12'):
            self.assertIsNone(helper.nft_rule_handle("prerouting", comment))

    def test_forwarding_confirmation_uses_hash_and_stops_timer(self):
        with tempfile.TemporaryDirectory() as temporary:
            state_path = Path(temporary) / "forwarding.json"
            rule_id = "e" * 32
            token = "single-use-forwarding-token"
            rule = {"id": rule_id, "confirmed": False, "token_sha256": hashlib.sha256(token.encode("ascii")).hexdigest()}
            helper.atomic_json(state_path, {
                "ip_forward_original": "1", "ip_forward_changed": False, "rules": [rule]
            })
            with patch.object(helper, "FORWARDING_STATE_PATH", state_path), patch.object(helper, "run_exec") as run:
                result = helper.confirm_forwarding({"op": "confirm_forwarding", "rule_id": rule_id, "token": token})
            state = json.loads(state_path.read_text(encoding="utf-8"))
            self.assertTrue(result["confirmed"])
            self.assertTrue(state["rules"][0]["confirmed"])
            self.assertNotIn("token_sha256", state["rules"][0])
            self.assertTrue(any(call.args[0][1] == "stop" for call in run.call_args_list))

    def test_pending_forwarding_rolls_back_without_stopping_its_firing_timer(self):
        rule_id = "f" * 32
        with patch.object(helper, "read_forwarding_state", return_value={
            "rules": [{"id": rule_id, "confirmed": False}]
        }), patch.object(helper, "delete_forwarding") as delete:
            result = helper.rollback_forwarding(rule_id)
        self.assertTrue(delete.called)
        self.assertFalse(delete.call_args.kwargs["stop_timer"])
        self.assertTrue(result)

    def test_disabling_last_forwarding_rule_restores_owned_sysctl_change(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            sysctl = root / "ip_forward"
            sysctl.write_text("1", encoding="ascii")
            state_path = root / "forwarding.json"
            rule_id = "c" * 32
            rule = {
                "id": rule_id, "ingress_interface": "eth0", "ingress_mac": "",
                "egress_interface": "eth1", "egress_mac": "", "source_cidr": "192.168.1.0/24",
                "protocol": "tcp", "external_port": 8554,
                "destination_ip": "192.168.1.50", "destination_port": 554,
            }
            with patch.object(helper, "FORWARDING_STATE_PATH", state_path), \
                 patch.object(helper, "IP_FORWARD_PATH", sysctl):
                helper.atomic_json(state_path, {
                    "ip_forward_original": "0", "ip_forward_changed": True, "rules": [rule]
                })
                comment = "wallvision:" + rule_id
                listing = 'comment "' + comment + '" # handle 47'
                with patch.object(helper, "run_exec", return_value=listing) as run:
                    result = helper.delete_forwarding({"op": "delete_forwarding", "rule_id": rule_id})
            self.assertTrue(result["deleted"])
            self.assertEqual(sysctl.read_text(encoding="ascii"), "0\n")
            self.assertFalse(state_path.exists())
            self.assertTrue(any(call.args[0][:6] == [helper.NFT, "delete", "chain", "ip", "wallvision", "forward_guard"]
                                for call in run.call_args_list))
            self.assertFalse(any("flush" in call.args[0] for call in run.call_args_list))

    def test_empty_forwarding_state_is_retained_while_camera_bridge_uses_shared_guard(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            state_path = root / "forwarding.json"
            active_path = root / "camera-bridge-active.json"
            sysctl = root / "ip_forward"
            sysctl.write_text("1", encoding="ascii")
            active_path.write_text('{"status":"active"}', encoding="utf-8")
            state = {
                "ip_forward_original": "0", "ip_forward_changed": True,
                "guard_created": True, "rules": [],
            }
            helper.atomic_json(state_path, state)
            commands = []
            def fake_run(command, **_kwargs):
                commands.append(list(command))
                return ""
            with patch.object(helper, "FORWARDING_STATE_PATH", state_path), \
                 patch.object(helper, "CAMERA_BRIDGE_ACTIVE_PATH", active_path), \
                 patch.object(helper, "IP_FORWARD_PATH", sysctl), \
                 patch.object(helper, "run_exec", side_effect=fake_run):
                self.assertFalse(helper.cleanup_empty_forwarding_state(state))
                self.assertTrue(state_path.exists())
                self.assertEqual(sysctl.read_text(encoding="ascii"), "1")
                self.assertFalse(any(command[:6] == [
                    helper.NFT, "delete", "chain", "ip", "wallvision", "forward_guard"
                ] for command in commands))
                active_path.unlink()
                self.assertTrue(helper.cleanup_empty_forwarding_state(state))
            self.assertFalse(state_path.exists())
            self.assertEqual(sysctl.read_text(encoding="ascii"), "0\n")
            self.assertTrue(any(command[:6] == [
                helper.NFT, "delete", "chain", "ip", "wallvision", "forward_guard"
            ] for command in commands))

    def test_empty_forwarding_cleanup_preserves_a_preexisting_guard_chain(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            state_path = root / "forwarding.json"
            sysctl = root / "ip_forward"
            sysctl.write_text("1", encoding="ascii")
            state = {
                "ip_forward_original": "0", "ip_forward_changed": True,
                "guard_created": False, "rules": [],
            }
            helper.atomic_json(state_path, state)
            with patch.object(helper, "FORWARDING_STATE_PATH", state_path), \
                 patch.object(helper, "CAMERA_BRIDGE_ACTIVE_PATH", root / "no-active-bridge.json"), \
                 patch.object(helper, "IP_FORWARD_PATH", sysctl), \
                 patch.object(helper, "remove_forwarding_guard") as remove_guard:
                self.assertTrue(helper.cleanup_empty_forwarding_state(state))
            remove_guard.assert_not_called()
            self.assertEqual(sysctl.read_text(encoding="ascii"), "0\n")
            self.assertFalse(state_path.exists())

    def test_nat_rollback_timer_cli_dispatches_rule_id(self):
        rule_id = "7" * 32
        with tempfile.TemporaryDirectory() as temporary, \
             patch.object(helper, "STATE_DIR", Path(temporary)), \
             patch.object(helper.os, "geteuid", return_value=0), \
             patch.object(helper.sys, "argv", ["network-helper.py", "--rollback-forwarding", rule_id]), \
             patch.object(helper, "rollback_forwarding") as rollback:
            self.assertEqual(helper.main(), 0)
        rollback.assert_called_once_with(rule_id)

    def test_camera_bridge_confirmation_persists_active_config_without_token(self):
        config = helper.camera_bridge.validate_bridge_request({
            "camera_interface": "eth0", "camera_mac": "02:00:00:00:00:01",
            "uplink_interface": "wlan1", "uplink_mac": "02:00:00:00:00:02",
            "uplink_gateway": "192.0.2.1", "uplink_dns": ["192.0.2.53"],
        })
        transaction_id = "a" * 32
        token = "camera-bridge-confirmation-token"
        state = helper.camera_bridge.build_transaction_state(
            config, transaction_id, hashlib.sha256(token.encode("ascii")).hexdigest(),
            False, ["192.168.50.2/24"], "0", False,
        )
        state["status"] = "pending"
        with tempfile.TemporaryDirectory() as temporary, \
             patch.object(helper, "STATE_DIR", Path(temporary)), \
             patch.object(helper, "CAMERA_BRIDGE_ACTIVE_PATH", Path(temporary) / "camera-bridge-active.json"), \
             patch.object(helper, "stop_camera_bridge_rollback_timer") as stop:
            helper.atomic_json(helper.transaction_path(transaction_id), state)
            result = helper.confirm_camera_bridge({
                "op": "confirm_camera_bridge", "transaction_id": transaction_id, "token": token,
            })
            active = json.loads(helper.CAMERA_BRIDGE_ACTIVE_PATH.read_text(encoding="utf-8"))
            self.assertTrue(result["confirmed"])
            self.assertEqual(active["status"], "active")
            self.assertEqual(active["config"], config)
            self.assertNotIn("token", active)
            self.assertNotIn("token_sha256", active)
            self.assertFalse(helper.transaction_path(transaction_id).exists())
            stop.assert_called_once_with(transaction_id)

    def test_deactivate_confirmed_camera_bridge_restores_only_owned_resources(self):
        config = helper.camera_bridge.validate_bridge_request({
            "camera_interface": "eth0", "camera_mac": "02:00:00:00:00:01",
            "uplink_interface": "wlan1", "uplink_mac": "02:00:00:00:00:02",
            "uplink_gateway": "192.0.2.1", "uplink_dns": ["192.0.2.53"],
        })
        state = {
            "status": "active", "config": config,
            "original_link_up": False, "original_addresses": ["192.168.50.2/24"],
            "original_ip_forward": "0", "original_guard_present": False,
            "camera_forward_created": True, "camera_postrouting_created": True,
        }
        devices = {
            "eth0": {"mac": config["camera_mac"]},
            "wlan1": {"mac": config["uplink_mac"]},
        }
        commands = []
        def fake_run(command, **_kwargs):
            commands.append(list(command))
            if command[1:4] == ["-4", "rule", "show"]:
                return "0: from all lookup local\n12000: from 192.168.50.0/24 lookup 200\n"
            if command[1:5] == ["-4", "-j", "route", "show"]:
                return json.dumps([
                    {"dst": "192.168.50.0/24", "dev": "eth0", "prefsrc": "192.168.50.1", "scope": "link"},
                    {"dst": "default", "gateway": "192.0.2.1", "dev": "wlan1"},
                ])
            return ""
        with tempfile.TemporaryDirectory() as temporary, \
             patch.object(helper, "CAMERA_BRIDGE_ACTIVE_PATH", Path(temporary) / "camera-bridge-active.json"), \
             patch.object(helper, "device_snapshot", side_effect=lambda name: devices[name]), \
             patch.object(helper, "run_exec", side_effect=fake_run), \
             patch.object(helper, "nft_chain_exists", return_value=True), \
             patch.object(helper, "nft_rule_handle", return_value="9"), \
             patch.object(helper, "read_forwarding_state", return_value={"rules": []}), \
             patch.object(helper, "remove_forwarding_guard") as remove_guard, \
             patch.object(helper, "set_ip_forward") as set_forward, \
             patch.object(helper, "ensure_camera_dhcp_service") as ensure_dhcp:
            helper.atomic_json(helper.CAMERA_BRIDGE_ACTIVE_PATH, state)
            result = helper.deactivate_camera_bridge()
        self.assertTrue(result["camera_bridge_deactivated"])
        self.assertFalse(helper.CAMERA_BRIDGE_ACTIVE_PATH.exists())
        self.assertIn([helper.IP, "addr", "replace", "192.168.50.2/24", "dev", "eth0"], commands)
        self.assertIn([helper.IP, "link", "set", "dev", "eth0", "down"], commands)
        self.assertTrue(any(command[1:4] == ["-4", "rule", "del"] for command in commands))
        self.assertTrue(any("camera_forward" in command and "flush" in command for command in commands))
        remove_guard.assert_called_once_with()
        set_forward.assert_called_once_with("0")

    def test_camera_dhcp_service_starts_without_enabling_boot_autostart(self):
        config = helper.camera_bridge.validate_bridge_request({
            "camera_interface": "eth0", "camera_mac": "02:00:00:00:00:01",
            "uplink_interface": "wlan1", "uplink_mac": "02:00:00:00:00:02",
            "uplink_gateway": "192.0.2.1", "uplink_dns": ["192.0.2.53"],
        })
        with tempfile.TemporaryDirectory() as temporary:
            with patch.object(helper, "CAMERA_DHCP_CONFIG_PATH", Path(temporary) / "camera-dhcp.conf"), \
                 patch.object(helper, "CAMERA_DHCP_UNIT_PATH", Path(temporary) / "wallvision-camera-dhcp.service"), \
                 patch.object(helper.camera_bridge, "render_dnsmasq_systemd_unit", return_value="unit contents\\n"), \
                 patch.object(helper, "run_exec") as run:
                result = helper.ensure_camera_dhcp_service(config)
        self.assertTrue(result["camera_dhcp_active"])
        commands = [call.args[0] for call in run.call_args_list]
        self.assertIn([helper.SYSTEMCTL, "start", helper.CAMERA_DHCP_UNIT], commands)
        self.assertFalse(any(command[1:2] == ["enable"] for command in commands))
    def test_camera_dhcp_service_stops_without_disabling_a_static_unit(self):
        config = helper.camera_bridge.validate_bridge_request({
            "camera_interface": "eth0", "camera_mac": "02:00:00:00:00:01",
            "uplink_interface": "wlan1", "uplink_mac": "02:00:00:00:00:02",
            "uplink_gateway": "192.0.2.1", "uplink_dns": ["192.0.2.53"],
        })
        with tempfile.TemporaryDirectory() as temporary:
            config_path = Path(temporary) / "camera-dhcp.conf"
            unit_path = Path(temporary) / "wallvision-camera-dhcp.service"
            with (
                patch.object(helper, "CAMERA_DHCP_CONFIG_PATH", config_path),
                patch.object(helper, "CAMERA_DHCP_UNIT_PATH", unit_path),
                patch.object(helper, "camera_dhcp_file_contents", return_value=("dhcp config\\n", "unit contents\\n")),
            ):
                config_path.write_text("dhcp config\\n", encoding="utf-8")
                unit_path.write_text("unit contents\\n", encoding="utf-8")
                with patch.object(helper, "run_exec") as run:
                    result = helper.stop_camera_dhcp_service(config)
        self.assertFalse(result["camera_dhcp_active"])
        commands = [call.args[0] for call in run.call_args_list]
        self.assertIn([helper.SYSTEMCTL, "stop", helper.CAMERA_DHCP_UNIT], commands)
        self.assertFalse(any(command[1:2] in (["disable"], ["enable"]) for command in commands))
        self.assertFalse(config_path.exists())
        self.assertFalse(unit_path.exists())

    def test_camera_bridge_status_exposes_only_confirmed_configuration(self):
        config = helper.camera_bridge.validate_bridge_request({
            "camera_interface": "eth0", "camera_mac": "02:00:00:00:00:01",
            "uplink_interface": "wlan1", "uplink_mac": "02:00:00:00:00:02",
            "uplink_gateway": "192.0.2.1", "uplink_dns": ["192.0.2.53"],
        })
        with tempfile.TemporaryDirectory() as temporary, \
             patch.object(helper, "CAMERA_BRIDGE_ACTIVE_PATH", Path(temporary) / "active.json"):
            self.assertEqual(helper.dispatch_non_forwarding({"op": "camera_bridge_status"}), {"active": False})
            state = helper.camera_bridge.build_transaction_state(
                config, "a" * 32, hashlib.sha256(b"never-return-this-token").hexdigest(),
                False, [], "0", False,
            )
            state["status"] = "active"
            helper.atomic_json(helper.CAMERA_BRIDGE_ACTIVE_PATH, state)
            status = helper.dispatch_non_forwarding({"op": "camera_bridge_status"})
        self.assertTrue(status["active"])
        self.assertEqual(status["camera_interface"], "eth0")
        self.assertEqual(status["uplink_interface"], "wlan1")
        self.assertNotIn("token", status)
        self.assertNotIn("token_sha256", status)

    def test_deactivate_refuses_when_camera_bridge_adapter_mac_changed(self):
        config = helper.camera_bridge.validate_bridge_request({
            "camera_interface": "eth0", "camera_mac": "02:00:00:00:00:01",
            "uplink_interface": "wlan1", "uplink_mac": "02:00:00:00:00:02",
            "uplink_gateway": "192.0.2.1", "uplink_dns": ["192.0.2.53"],
        })
        state = {
            "status": "active", "config": config,
            "original_link_up": False, "original_addresses": [],
            "original_ip_forward": "0", "original_guard_present": False,
            "camera_forward_created": True, "camera_postrouting_created": True,
        }
        with tempfile.TemporaryDirectory() as temporary:
            active_path = Path(temporary) / "camera-bridge-active.json"
            with patch.object(helper, "CAMERA_BRIDGE_ACTIVE_PATH", active_path), \
                 patch.object(helper, "device_snapshot", side_effect=[
                     {"mac": "02:00:00:00:00:99"}, {"mac": config["uplink_mac"]},
                 ]), patch.object(helper, "run_exec") as run:
                helper.atomic_json(active_path, state)
                with self.assertRaisesRegex(helper.BrokerError, "adapter identity changed"):
                    helper.deactivate_camera_bridge()
            run.assert_not_called()
            self.assertTrue(active_path.exists())

    def test_boot_restore_reapplies_confirmed_camera_bridge_idempotently(self):
        config = helper.camera_bridge.validate_bridge_request({
            "camera_interface": "eth0", "camera_mac": "02:00:00:00:00:01",
            "uplink_interface": "wlan1", "uplink_mac": "02:00:00:00:00:02",
            "uplink_gateway": "192.0.2.1", "uplink_dns": ["192.0.2.53"],
        })
        state = {
            "status": "active", "config": config,
            "original_link_up": False, "original_addresses": ["192.168.50.2/24"],
            "original_ip_forward": "0", "original_guard_present": False,
            "camera_forward_created": True, "camera_postrouting_created": True,
        }
        devices = {
            "eth0": {"mac": config["camera_mac"]},
            "wlan1": {"mac": config["uplink_mac"]},
        }
        commands = []
        def fake_run(command, **_kwargs):
            commands.append(command)
            if command[1:4] == ["-4", "rule", "show"]:
                return "0: from all lookup local\\n32766: from all lookup main\\n"
            if command[1:5] == ["-4", "route", "show", "table"]:
                return ""
            return ""
        with tempfile.TemporaryDirectory() as temporary, \
             patch.object(helper, "CAMERA_BRIDGE_ACTIVE_PATH", Path(temporary) / "camera-bridge-active.json"), \
             patch.object(helper, "device_snapshot", side_effect=lambda name: devices[name]), \
             patch.object(helper, "run_exec", side_effect=fake_run), \
             patch.object(helper, "ensure_nft_chains") as ensure, \
             patch.object(helper, "nft_chain_exists", return_value=False), \
             patch.object(helper, "nft_rule_handle", return_value=None), \
             patch.object(helper, "set_ip_forward") as set_forward, \
             patch.object(helper, "ensure_camera_dhcp_service") as ensure_dhcp:
            helper.atomic_json(helper.CAMERA_BRIDGE_ACTIVE_PATH, state)
            result = helper.restore_active_camera_bridge()
        self.assertTrue(result["camera_bridge_restored"])
        ensure.assert_called_once_with(guard_forwarding=True)
        set_forward.assert_called_once_with("1")
        ensure_dhcp.assert_called_once_with(config)
        self.assertIn([helper.IP, "addr", "replace", "192.168.50.1/24", "dev", "eth0"], commands)
        self.assertTrue(any(command[1:4] == ["-4", "rule", "add"] for command in commands))
        self.assertFalse(any("wlan0" in command for command in commands))

    def test_boot_restore_refuses_confirmed_camera_bridge_when_adapter_mac_changes(self):
        config = helper.camera_bridge.validate_bridge_request({
            "camera_interface": "eth0", "camera_mac": "02:00:00:00:00:01",
            "uplink_interface": "wlan1", "uplink_mac": "02:00:00:00:00:02",
            "uplink_gateway": "192.0.2.1", "uplink_dns": ["192.0.2.53"],
        })
        state = {
            "status": "active", "config": config,
            "original_link_up": False, "original_addresses": [],
            "original_ip_forward": "0", "original_guard_present": False,
            "camera_forward_created": True, "camera_postrouting_created": True,
        }
        with tempfile.TemporaryDirectory() as temporary, \
             patch.object(helper, "CAMERA_BRIDGE_ACTIVE_PATH", Path(temporary) / "camera-bridge-active.json"), \
             patch.object(helper, "device_snapshot", side_effect=[
                 {"mac": config["camera_mac"]}, {"mac": "02:00:00:00:00:99"},
             ]), patch.object(helper, "run_exec") as run:
            helper.atomic_json(helper.CAMERA_BRIDGE_ACTIVE_PATH, state)
            with self.assertRaisesRegex(helper.BrokerError, "identity changed"):
                helper.restore_active_camera_bridge()
            run.assert_not_called()

    def test_boot_restore_rolls_back_unconfirmed_forwarding_rules(self):
        pending = {
            "ip_forward_original": "0", "ip_forward_changed": True,
            "rules": [{"id": "9" * 32, "confirmed": False}],
        }
        empty = {"ip_forward_original": None, "ip_forward_changed": False, "rules": []}
        with patch.object(helper, "read_forwarding_state", side_effect=[pending, empty]), \
             patch.object(helper, "rollback_forwarding") as rollback, \
             patch.object(helper, "set_ip_forward") as set_forward, \
             patch.object(helper, "ensure_nft_chains") as ensure:
            result = helper.restore_forwarding()
        self.assertEqual(result["rolled_back"], 1)
        rollback.assert_called_once_with("9" * 32)
        set_forward.assert_not_called()
        ensure.assert_not_called()

    def test_boot_restore_dispatches_pending_profile_and_camera_bridge_transactions(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            profile_id = "8" * 32
            bridge_id = "9" * 32
            (root / (profile_id + ".json")).write_text('{"kind":"profile"}', encoding="utf-8")
            (root / (bridge_id + ".json")).write_text('{"kind":"camera_bridge"}', encoding="utf-8")
            (root / "forwarding.json").write_text("{}", encoding="utf-8")
            with patch.object(helper, "STATE_DIR", root), \
                 patch.object(helper, "rollback_transaction") as rollback_profile, \
                 patch.object(helper, "rollback_camera_bridge_transaction") as rollback_bridge, \
                 patch.object(helper, "restore_forwarding", return_value={"restored": 1, "rolled_back": 0}) as forwarding:
                result = helper.restore_network_state()
            rollback_profile.assert_called_once_with(profile_id)
            rollback_bridge.assert_called_once_with(bridge_id)
            forwarding.assert_called_once_with()
            self.assertEqual(result["transactions_rolled_back"], 2)
            self.assertEqual(result["restored"], 1)

    def test_remove_all_network_state_rolls_back_pending_transactions(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            transaction_id = "d" * 32
            (root / (transaction_id + ".json")).write_text("{}", encoding="utf-8")
            (root / "forwarding.json").write_text("{}", encoding="utf-8")
            with patch.object(helper, "STATE_DIR", root), \
                 patch.object(helper, "rollback_transaction") as rollback, \
                 patch.object(helper, "remove_all_forwarding", return_value={"removed": 0}):
                helper.remove_all_network_state()
            rollback.assert_called_once_with(transaction_id)

    def test_remove_all_forwarding_uses_individual_rule_deletion(self):
        with patch.object(helper, "read_forwarding_state", return_value={
            "rules": [{"id": "a" * 32}, {"id": "b" * 32}]
        }), patch.object(helper, "delete_forwarding") as delete:
            result = helper.remove_all_forwarding()
        self.assertEqual(result["removed"], 2)
        self.assertEqual(delete.call_count, 2)

    def test_active_saved_ethernet_profile_cannot_be_deleted(self):
        with patch.object(helper, "owned_profile", return_value={
            "uuid": "11111111-2222-3333-4444-555555555555",
            "kind": "ethernet", "interface": "eth0", "active": True,
        }), patch.object(helper, "run_exec") as run:
            with self.assertRaises(helper.BrokerError):
                helper.delete_profile({"op": "delete_profile", "uuid": "11111111-2222-3333-4444-555555555555"})
            run.assert_not_called()

    def test_add_forwarding_inherits_active_camera_bridge_sysctl_and_guard_ownership(self):
        bridge_config = helper.camera_bridge.validate_bridge_request({
            "camera_interface": "eth0", "camera_mac": "02:00:00:00:00:01",
            "uplink_interface": "wlan1", "uplink_mac": "02:00:00:00:00:02",
            "uplink_gateway": "192.0.2.1", "uplink_dns": ["192.0.2.53"],
        })
        bridge_state = {
            "status": "active", "config": bridge_config,
            "original_link_up": False, "original_addresses": [],
            "original_ip_forward": "0", "original_guard_present": False,
            "camera_forward_created": True, "camera_postrouting_created": True,
        }
        request = {
            "op": "add_forwarding", "ingress_interface": "eth0",
            "ingress_mac": "aa:bb:cc:dd:ee:01", "egress_interface": "eth1",
            "egress_mac": "aa:bb:cc:dd:ee:02", "source_cidr": "192.168.1.0/24",
            "protocol": "tcp", "external_port": 8554,
            "destination_ip": "192.168.1.50", "destination_port": 554,
        }
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            active_path = root / "camera-bridge-active.json"
            state_path = root / "forwarding.json"
            helper.atomic_json(active_path, bridge_state)
            def fake_run(command, **_kwargs):
                if command[1:4] == ["-4", "route", "get"]:
                    return "192.168.1.50 dev eth1 src 192.168.1.2"
                if command[1:] == ["--version"]:
                    return "nftables v1.0"
                return ""
            with patch.object(helper, "STATE_DIR", root), \
                 patch.object(helper, "CAMERA_BRIDGE_ACTIVE_PATH", active_path), \
                 patch.object(helper, "FORWARDING_STATE_PATH", state_path), \
                 patch.object(helper, "device_snapshot", side_effect=[
                     {"mac": request["ingress_mac"]}, {"mac": request["egress_mac"]},
                 ]), \
                 patch.object(helper, "local_port_conflict", return_value=False), \
                 patch.object(helper, "run_exec", side_effect=fake_run), \
                 patch.object(helper, "start_forwarding_timer"), \
                 patch.object(helper, "ensure_nft_chains") as ensure_chains, \
                 patch.object(helper, "nft_rule_handle", return_value=None), \
                 patch.object(helper, "add_nft_prerouting_rule"), \
                 patch.object(helper, "add_nft_forward_rule") as add_forward_rule, \
                 patch.object(helper, "set_ip_forward") as set_forward:
                result = helper.add_forwarding(request)
            saved = json.loads(state_path.read_text(encoding="utf-8"))
            self.assertTrue(result["rule"]["id"])
            self.assertEqual(saved["ip_forward_original"], "0")
            self.assertTrue(saved["ip_forward_changed"])
            self.assertTrue(saved["guard_created"])
            self.assertTrue(saved["guard_active"])
            ensure_chains.assert_called_once_with(True)
            add_forward_rule.assert_called_once()
            self.assertTrue(add_forward_rule.call_args.args[1])
            set_forward.assert_called_once_with("1")

    def test_add_forwarding_tracks_sysctl_and_does_not_flush_other_rules(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            sysctl = root / "ip_forward"
            sysctl.write_text("0", encoding="ascii")
            state_path = root / "forwarding.json"
            commands = []
            def fake_run(command, **_kwargs):
                commands.append(list(command))
                if command[1:4] == ["-4", "route", "get"]:
                    return "192.168.1.50 dev eth1 src 192.168.1.2"
                if command[:6] == [helper.NFT, "list", "chain", "ip", "wallvision", "forward_guard"]:
                    return "chain forward_guard { type filter hook forward priority -1; policy drop; }"
                return ""
            with patch.object(helper, "IP_FORWARD_PATH", sysctl), \
                 patch.object(helper, "FORWARDING_STATE_PATH", state_path), \
                 patch.object(helper, "device_snapshot", return_value={
                     "kind": "ethernet", "mac": "aa:bb:cc:dd:ee:ff", "connection_uuid": ""
                 }), patch.object(helper, "local_port_conflict", return_value=False), \
                 patch.object(helper, "run_exec", side_effect=fake_run):
                result = helper.add_forwarding({
                    "op": "add_forwarding", "ingress_interface": "eth0",
                    "ingress_mac": "aa:bb:cc:dd:ee:ff", "egress_interface": "eth1",
                    "egress_mac": "aa:bb:cc:dd:ee:ff", "source_cidr": "192.168.1.0/24", "protocol": "tcp",
                    "external_port": 8554, "destination_ip": "192.168.1.50",
                    "destination_port": 554,
                })
            self.assertTrue(result["rule"]["id"])
            self.assertFalse(result["rule"]["confirmed"])
            self.assertTrue(result["confirmation_token"])
            self.assertEqual(sysctl.read_text(encoding="ascii"), "1\n")
            state = json.loads(state_path.read_text(encoding="utf-8"))
            self.assertTrue(state["ip_forward_changed"])
            self.assertNotIn(result["confirmation_token"], state_path.read_text(encoding="utf-8"))
            self.assertFalse(any("flush" in command for command in commands))
            self.assertTrue(any(command[:4] == [helper.NFT, "add", "rule", "ip"] for command in commands))
            self.assertTrue(any(command[:6] == [helper.NFT, "add", "chain", "ip", "wallvision", "forward_guard"]
                                and "policy" in command and "drop" in command for command in commands))
            self.assertTrue(any(command[:6] == [helper.NFT, "add", "rule", "ip", "wallvision", "forward_guard"]
                                and "established,related" in command for command in commands))
            self.assertTrue(any(command[:6] == [helper.NFT, "add", "rule", "ip", "wallvision", "forward_guard"]
                                and "ct" in command and "dnat" in command for command in commands))

    def test_add_forwarding_uses_but_does_not_claim_a_preexisting_guard(self):
        request = {
            "op": "add_forwarding", "ingress_interface": "eth0",
            "ingress_mac": "aa:bb:cc:dd:ee:01", "egress_interface": "eth1",
            "egress_mac": "aa:bb:cc:dd:ee:02", "source_cidr": "192.168.1.0/24",
            "protocol": "tcp", "external_port": 8554,
            "destination_ip": "192.168.1.50", "destination_port": 554,
        }
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            state_path = root / "forwarding.json"
            sysctl_path = root / "ip_forward"
            sysctl_path.write_text("1", encoding="ascii")
            def fake_run(command, **_kwargs):
                if command[1:4] == ["-4", "route", "get"]:
                    return "192.168.1.50 dev eth1 src 192.168.1.2"
                if command[1:] == ["--version"]:
                    return "nftables v1.0"
                return ""
            with patch.object(helper, "STATE_DIR", root), \
                 patch.object(helper, "CAMERA_BRIDGE_ACTIVE_PATH", root / "camera-bridge-active.json"), \
                 patch.object(helper, "IP_FORWARD_PATH", sysctl_path), \
                 patch.object(helper, "FORWARDING_STATE_PATH", state_path), \
                 patch.object(helper, "device_snapshot", side_effect=[
                     {"mac": request["ingress_mac"]}, {"mac": request["egress_mac"]},
                 ]), \
                 patch.object(helper, "local_port_conflict", return_value=False), \
                 patch.object(helper, "run_exec", side_effect=fake_run), \
                 patch.object(helper, "nft_chain_exists", return_value=True), \
                 patch.object(helper, "start_forwarding_timer"), \
                 patch.object(helper, "ensure_nft_chains") as ensure_chains, \
                 patch.object(helper, "nft_rule_handle", return_value=None), \
                 patch.object(helper, "add_nft_prerouting_rule"), \
                 patch.object(helper, "add_nft_forward_rule") as add_forward_rule:
                result = helper.add_forwarding(request)
            saved = json.loads(state_path.read_text(encoding="utf-8"))
            self.assertTrue(result["rule"]["id"])
            self.assertEqual(saved["ip_forward_original"], "1")
            self.assertFalse(saved["ip_forward_changed"])
            self.assertFalse(saved["guard_created"])
            self.assertTrue(saved["guard_active"])
            ensure_chains.assert_called_once_with(True)
            self.assertTrue(add_forward_rule.call_args.args[1])
            with patch.object(helper, "FORWARDING_STATE_PATH", state_path), \
                 patch.object(helper, "CAMERA_BRIDGE_ACTIVE_PATH", root / "camera-bridge-active.json"), \
                 patch.object(helper, "remove_forwarding_guard") as remove_guard, \
                 patch.object(helper, "set_ip_forward") as set_forward:
                saved["rules"] = []
                helper.cleanup_empty_forwarding_state(saved)
            remove_guard.assert_not_called()
            set_forward.assert_not_called()
            self.assertFalse(state_path.exists())

    def test_missing_nftables_is_rejected_before_ipv4_forwarding_changes(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            sysctl = root / "ip_forward"
            sysctl.write_text("0", encoding="ascii")
            state_path = root / "forwarding.json"
            def fake_run(command, **_kwargs):
                if command[1:4] == ["-4", "route", "get"]:
                    return "192.168.1.50 dev eth1 src 192.168.1.2"
                if command == [helper.NFT, "--version"]:
                    raise helper.BrokerError("nft not found")
                return ""
            with patch.object(helper, "IP_FORWARD_PATH", sysctl), \
                 patch.object(helper, "FORWARDING_STATE_PATH", state_path), \
                 patch.object(helper, "device_snapshot", return_value={
                     "kind": "ethernet", "mac": "aa:bb:cc:dd:ee:ff", "connection_uuid": ""
                 }), patch.object(helper, "local_port_conflict", return_value=False), \
                 patch.object(helper, "run_exec", side_effect=fake_run), \
                 patch.object(helper, "start_forwarding_timer") as timer:
                with self.assertRaises(helper.BrokerError):
                    helper.add_forwarding({
                        "op": "add_forwarding", "ingress_interface": "eth0",
                        "ingress_mac": "aa:bb:cc:dd:ee:ff", "egress_interface": "eth1",
                        "egress_mac": "aa:bb:cc:dd:ee:ff", "source_cidr": "192.168.1.0/24",
                        "protocol": "tcp", "external_port": 8554,
                        "destination_ip": "192.168.1.50", "destination_port": 554,
                    })
            self.assertEqual(sysctl.read_text(encoding="ascii"), "0")
            self.assertFalse(state_path.exists())
            timer.assert_not_called()

    def test_preexisting_ipv4_forwarding_is_not_restricted_by_wallvision_guard(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            sysctl = root / "ip_forward"
            sysctl.write_text("1", encoding="ascii")
            state_path = root / "forwarding.json"
            commands = []
            def fake_run(command, **_kwargs):
                commands.append(list(command))
                if command[1:4] == ["-4", "route", "get"]:
                    return "192.168.1.50 dev eth1 src 192.168.1.2"
                return ""
            with patch.object(helper, "IP_FORWARD_PATH", sysctl), \
                 patch.object(helper, "FORWARDING_STATE_PATH", state_path), \
                 patch.object(helper, "device_snapshot", return_value={
                     "kind": "ethernet", "mac": "aa:bb:cc:dd:ee:ff", "connection_uuid": ""
                 }), patch.object(helper, "local_port_conflict", return_value=False), \
                 patch.object(helper, "run_exec", side_effect=fake_run):
                result = helper.add_forwarding({
                    "op": "add_forwarding", "ingress_interface": "eth0",
                    "ingress_mac": "aa:bb:cc:dd:ee:ff", "egress_interface": "eth1",
                    "egress_mac": "aa:bb:cc:dd:ee:ff", "source_cidr": "192.168.1.0/24",
                    "protocol": "tcp", "external_port": 8554,
                    "destination_ip": "192.168.1.50", "destination_port": 554,
                })
            self.assertTrue(result["rule"]["id"])
            self.assertEqual(sysctl.read_text(encoding="ascii"), "1")
            state = json.loads(state_path.read_text(encoding="utf-8"))
            self.assertFalse(state["ip_forward_changed"])
            self.assertFalse(any(
                "forward_guard" in command and command[1] in ("add", "delete", "flush", "insert", "replace")
                for command in commands
            ))
            self.assertFalse(state["guard_active"])

    def test_boot_restore_installs_drop_guard_for_confirmed_rules_when_forwarding_was_disabled(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            state_path = root / "forwarding.json"
            sysctl = root / "ip_forward"
            sysctl.write_text("0", encoding="ascii")
            rule = {
                "id": "e" * 32, "ingress_interface": "eth0", "ingress_mac": "aa:bb:cc:dd:ee:01",
                "egress_interface": "eth1", "egress_mac": "aa:bb:cc:dd:ee:02",
                "source_cidr": "192.168.1.0/24", "protocol": "tcp",
                "external_port": 8554, "destination_ip": "192.168.1.50",
                "destination_port": 554, "confirmed": True,
            }
            helper.atomic_json(state_path, {
                "ip_forward_original": "0", "ip_forward_changed": True, "rules": [rule]
            })
            commands = []
            def fake_run(command, **_kwargs):
                commands.append(list(command))
                if command[:6] == [helper.NFT, "list", "chain", "ip", "wallvision", "forward_guard"]:
                    return "chain forward_guard { type filter hook forward priority -1; policy drop; }"
                if command[:7] == [helper.NFT, "-a", "list", "chain", "ip", "wallvision", "forward_guard"]:
                    return 'comment "wallvision:eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee:guard" # handle 77'
                return ""
            with patch.object(helper, "FORWARDING_STATE_PATH", state_path), \
                 patch.object(helper, "IP_FORWARD_PATH", sysctl), \
                 patch.object(helper, "run_exec", side_effect=fake_run):
                result = helper.restore_forwarding()
            self.assertEqual(result["restored"], 1)
            self.assertEqual(sysctl.read_text(encoding="ascii"), "1\n")
            self.assertTrue(any(command[:6] == [helper.NFT, "add", "rule", "ip", "wallvision", "forward_guard"]
                                and "dnat" in command for command in commands))

    def test_rollback_restores_previous_profile_and_removes_candidate(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            txn = "b" * 32
            candidate_uuid = "11111111-2222-3333-4444-555555555555"
            old_uuid = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"
            with patch.object(helper, "STATE_DIR", root / "state"), patch.object(helper, "PROFILE_DIR", root / "profiles"):
                helper.PROFILE_DIR.mkdir(mode=0o700)
                candidate_file = helper.profile_keyfile_path(candidate_uuid)
                candidate_file.write_text("[connection]\nuuid=" + candidate_uuid + "\n", encoding="utf-8")
                candidate_file.chmod(0o600)
                helper.atomic_json(helper.STATE_DIR / (txn + ".json"), {
                    "id": txn, "status": "pending", "interface": "eth0",
                    "candidate_uuid": candidate_uuid, "old_uuid": old_uuid,
                    "autoconnect_priority": 0, "token_sha256": "0" * 64,
                })
                with patch.object(helper, "run_exec") as run:
                    result = helper.rollback_transaction(txn)
                self.assertTrue(result["rolled_back"])
                commands = [call.args[0] for call in run.call_args_list]
                self.assertIn([helper.NMCLI, "connection", "up", "uuid", old_uuid, "ifname", "eth0"], commands)
                self.assertIn([helper.NMCLI, "connection", "delete", "uuid", candidate_uuid], commands)
                self.assertFalse(candidate_file.exists())
                self.assertFalse((helper.STATE_DIR / (txn + ".json")).exists())


if __name__ == "__main__":
    unittest.main()


class CameraBridgePlannerTests(unittest.TestCase):
    def setUp(self):
        self.request = {
            "camera_interface": "eth0", "camera_mac": "aa:bb:cc:dd:ee:01",
            "uplink_interface": "wlan1", "uplink_mac": "aa:bb:cc:dd:ee:02",
            "uplink_gateway": "172.20.23.1", "uplink_dns": ["172.20.23.1", "1.1.1.1"],
            "occupied_networks": ["172.20.23.0/24"],
        }

    def load_planner(self):
        import importlib.util
        spec = importlib.util.spec_from_file_location(
            "wallvision_camera_bridge", ROOT / "debian" / "wallvision-camera-bridge.py"
        )
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        return module

    def test_default_camera_lan_and_dhcp_pool_are_seven_day_lease(self):
        planner = self.load_planner()
        config = planner.validate_bridge_request(self.request)
        self.assertEqual(config["camera_cidr"], "192.168.50.0/24")
        self.assertEqual(config["camera_address"], "192.168.50.1")
        self.assertEqual(config["pool_start"], "192.168.50.100")
        self.assertEqual(config["pool_end"], "192.168.50.150")
        self.assertEqual(config["lease"], "7d")

    def test_bridge_rejects_same_adapter_bad_mac_and_wlan0_inference(self):
        planner = self.load_planner()
        invalid = dict(self.request, uplink_interface="eth0")
        with self.assertRaises(planner.BridgeConfigError):
            planner.validate_bridge_request(invalid)
        invalid = dict(self.request, camera_mac="not-a-mac")
        with self.assertRaises(planner.BridgeConfigError):
            planner.validate_bridge_request(invalid)
        # No default interface is inferred: both names and MACs are mandatory.
        invalid = dict(self.request)
        del invalid["uplink_interface"]
        with self.assertRaises(planner.BridgeConfigError):
            planner.validate_bridge_request(invalid)
        # The built-in Pi radio must remain untouched; only a separate
        # explicitly selected adapter may serve as the camera bridge uplink.
        invalid = dict(self.request, uplink_interface="wlan0")
        with self.assertRaisesRegex(planner.BridgeConfigError, "built-in wlan0 is protected"):
            planner.validate_bridge_request(invalid)

    def test_bridge_rejects_subnet_overlap_and_bad_dhcp_ranges(self):
        planner = self.load_planner()
        with self.assertRaisesRegex(planner.BridgeConfigError, "overlaps"):
            planner.validate_bridge_request(dict(self.request, occupied_networks=["192.168.50.0/24"]))
        with self.assertRaises(planner.BridgeConfigError):
            planner.validate_bridge_request(dict(self.request, pool_start="192.168.50.1"))
        with self.assertRaises(planner.BridgeConfigError):
            planner.validate_bridge_request(dict(self.request, pool_start="192.168.50.140", pool_end="192.168.50.110"))

    def test_dnsmasq_is_dhcp_only_and_bound_to_camera_interface(self):
        planner = self.load_planner()
        config = planner.validate_bridge_request(self.request)
        rendered = planner.render_dnsmasq_config(config)
        self.assertIn("port=0\nbind-interfaces\ninterface=eth0", rendered)
        self.assertIn("dhcp-range=192.168.50.100,192.168.50.150,7d", rendered)
        self.assertIn("dhcp-option=option:router,192.168.50.1", rendered)
        # DHCP-only mode disables dnsmasq's DNS listener; advertise the
        # upstream resolver instead of the Pi address.
        self.assertIn("dhcp-option=option:dns-server,172.20.23.1", rendered)
        self.assertIn("server=172.20.23.1", rendered)
        self.assertNotIn("interface=wlan1", rendered)
        with self.assertRaises(planner.BridgeConfigError):
            planner.render_dnsmasq_config(config, "/etc/dnsmasq.conf")

    def test_dhcp_systemd_unit_is_dedicated_hardened_and_path_scoped(self):
        planner = self.load_planner()
        unit = planner.render_dnsmasq_systemd_unit()
        self.assertIn("Description=WallVision camera LAN DHCP service", unit)
        self.assertIn("--keep-in-foreground --conf-file=/var/lib/wallvision-network/camera-dhcp.conf", unit)
        self.assertIn("NoNewPrivileges=true", unit)
        self.assertIn("ProtectSystem=strict", unit)
        self.assertIn("ReadWritePaths=/var/lib/wallvision/network", unit)
        self.assertIn("CAP_NET_ADMIN", unit)
        self.assertIn("CAP_NET_RAW", unit)
        self.assertNotIn("dnsmasq.service", unit)
        self.assertNotIn("[Install]", unit)
        self.assertNotIn("WantedBy=", unit)
        self.assertIn("\n[Service]\n", unit)
        self.assertTrue(unit.endswith("\n"))
        self.assertEqual(unit.count("\n"), len(unit.splitlines()))
        with self.assertRaises(planner.BridgeConfigError):
            planner.render_dnsmasq_systemd_unit("/etc/dnsmasq.conf")
        with self.assertRaises(planner.BridgeConfigError):
            planner.render_dnsmasq_systemd_unit("/var/lib/wallvision-network/../dnsmasq.conf")
        with self.assertRaises(planner.BridgeConfigError):
            planner.render_dnsmasq_systemd_unit("/var/lib/wallvision-network/bad\nExecStart=/bin/sh")
        with self.assertRaises(planner.BridgeConfigError):
            planner.render_dnsmasq_systemd_unit("/var/lib/wallvision-network/bad\x00.conf")

    def test_policy_routing_and_masquerade_are_scoped_to_camera_subnet(self):
        planner = self.load_planner()
        config = planner.validate_bridge_request(self.request)
        commands = planner.policy_route_plan(config)
        self.assertIn(["/usr/sbin/ip", "-4", "rule", "add", "priority", "12000",
                       "from", "192.168.50.0/24", "table", "200"], commands)
        self.assertIn("wlan1", commands[1])
        self.assertNotIn("wlan0", str(commands))
        nft = planner.masquerade_plan(config)
        self.assertIn("oifname", nft)
        self.assertIn("wlan1", nft)
        self.assertIn("192.168.50.0/24", nft)
        self.assertNotIn("flush", nft)

    def test_activation_and_rollback_plans_are_scoped_and_do_not_flush_global_state(self):
        planner = self.load_planner()
        config = planner.validate_bridge_request(self.request)
        activate = planner.activation_plan(config)
        rollback = planner.rollback_plan(config)
        self.assertIn(
            ["/usr/sbin/ip", "addr", "replace", "192.168.50.1/24", "dev", "eth0"],
            activate,
        )
        self.assertIn(
            ["/usr/sbin/ip", "-4", "rule", "add", "priority", "12000",
             "from", "192.168.50.0/24", "table", "200"],
            activate,
        )
        self.assertTrue(any("masquerade" in command for command in activate))
        self.assertTrue(any("camera_forward" in command for command in activate))
        self.assertTrue(any("camera_postrouting" in command for command in activate))
        self.assertTrue(any(command[1:3] == ["flush", "chain"] for command in rollback))
        self.assertFalse(any(command[1:2] == ["flush"] and "table" in command for command in rollback))
        self.assertFalse(any(command[1:2] == ["flush"] and "chain" not in command for command in rollback))
        self.assertFalse(any("wlan0" in command for command in activate + rollback))
        self.assertTrue(all(isinstance(command, list) for command in activate + rollback))

    def test_guard_plan_is_scoped_to_camera_bridge_forward_and_return_flows(self):
        planner = self.load_planner()
        config = planner.validate_bridge_request(self.request)
        plan = planner.guard_activation_plan(config)
        self.assertEqual(len(plan), 2)
        self.assertTrue(all("forward_guard" in command for command in plan))
        self.assertTrue(any("wallvision:camera-bridge:guard-forward" in command for command in plan))
        self.assertTrue(any("wallvision:camera-bridge:guard-return" in command for command in plan))
        self.assertFalse(any("wlan0" in command for command in plan))

    def test_bridge_transaction_state_is_secret_free_and_strictly_validated(self):
        planner = self.load_planner()
        config = planner.validate_bridge_request(self.request)
        state = planner.build_transaction_state(
            config, "a" * 32, "b" * 64, False,
            ["192.168.50.2/24"], "0",
        )
        self.assertEqual(state["kind"], "camera_bridge")
        self.assertEqual(state["status"], "preparing")
        self.assertNotIn("token", state)
        self.assertEqual(state["original_addresses"], ["192.168.50.2/24"])
        self.assertFalse(state["original_guard_present"])
        state["status"] = "pending"
        checked = planner.validate_transaction_state(state, "a" * 32)
        self.assertEqual(checked["status"], "pending")
        for invalid in (
            dict(state, id="c" * 32),
            dict(state, token_sha256="not-a-digest"),
            dict(state, original_ip_forward="2"),
            dict(state, original_addresses=["not-an-address"]),
            dict(state, status="confirmed"),
        ):
            with self.assertRaises(planner.BridgeConfigError):
                planner.validate_transaction_state(invalid, "a" * 32)

    def test_runtime_interface_identity_requires_exact_mac_binding(self):
        planner = self.load_planner()
        config = planner.validate_bridge_request(self.request)
        camera = {"interface": "eth0", "mac": "aa:bb:cc:dd:ee:01"}
        uplink = {"interface": "wlan1", "mac": "aa:bb:cc:dd:ee:02"}
        self.assertTrue(planner.interfaces_are_distinct_and_bound(config, camera, uplink))
        uplink["mac"] = "aa:bb:cc:dd:ee:03"
        self.assertFalse(planner.interfaces_are_distinct_and_bound(config, camera, uplink))


class WifiProfileLifecycleTests(unittest.TestCase):
    UUID = "11111111-2222-3333-4444-555555555555"

    def wifi_profile(self, active=False):
        return {
            "uuid": self.UUID,
            "kind": "wifi",
            "interface": "wlan0",
            "active": active,
        }

    def test_connect_saved_wifi_profile_uses_exact_uuid_and_bound_adapter(self):
        profile = self.wifi_profile()
        with patch.object(helper, "owned_profile", return_value=profile), \
             patch.object(helper, "ensure_interface_not_camera_bridge_reserved"), \
             patch.object(helper, "device_snapshot", return_value={"kind": "wifi", "mac": "aa:bb:cc:dd:ee:ff"}), \
             patch.object(helper, "run_exec") as run:
            result = helper.connect_profile({"op": "connect_profile", "uuid": self.UUID})
        self.assertTrue(result["updated"])
        self.assertEqual(result["uuid"], self.UUID)
        run.assert_called_once_with([
            helper.NMCLI, "connection", "up", "uuid", self.UUID, "ifname", "wlan0",
        ], timeout=30)

    def test_disconnect_preserves_inactive_saved_profile_without_network_commands(self):
        profile = self.wifi_profile(active=False)
        with patch.object(helper, "owned_profile", return_value=profile), \
             patch.object(helper, "ensure_interface_not_camera_bridge_reserved"), \
             patch.object(helper, "device_snapshot", return_value={"kind": "wifi", "mac": "aa:bb:cc:dd:ee:ff"}), \
             patch.object(helper, "run_exec") as run:
            result = helper.disconnect_profile({"op": "disconnect_profile", "uuid": self.UUID})
        self.assertTrue(result["updated"])
        run.assert_not_called()

    def test_disconnect_active_wifi_uses_device_disconnect_and_keeps_profile(self):
        profile = self.wifi_profile(active=True)
        device = {"kind": "wifi", "mac": "aa:bb:cc:dd:ee:ff", "connection_uuid": self.UUID}
        with patch.object(helper, "owned_profile", return_value=profile), \
             patch.object(helper, "ensure_interface_not_camera_bridge_reserved"), \
             patch.object(helper, "device_snapshot", return_value=device), \
             patch.object(helper, "run_exec") as run:
            result = helper.disconnect_profile({"op": "disconnect_profile", "uuid": self.UUID})
        self.assertTrue(result["updated"])
        run.assert_called_once_with([helper.NMCLI, "device", "disconnect", "wlan0"], timeout=15)

    def test_forget_active_wifi_disconnects_before_deleting_profile_and_keyfile(self):
        profile = self.wifi_profile(active=True)
        device = {"kind": "wifi", "mac": "aa:bb:cc:dd:ee:ff", "connection_uuid": self.UUID}
        with tempfile.TemporaryDirectory() as temporary:
            keyfile = Path(temporary) / (self.UUID + ".nmconnection")
            keyfile.write_text("[connection]\nuuid=" + self.UUID + "\n", encoding="utf-8")
            with patch.object(helper, "owned_profile", return_value=profile), \
                 patch.object(helper, "ensure_interface_not_camera_bridge_reserved"), \
                 patch.object(helper, "device_snapshot", return_value=device), \
                 patch.object(helper, "profile_keyfile_path", return_value=keyfile), \
                 patch.object(helper, "run_exec") as run:
                result = helper.delete_profile({"op": "delete_profile", "uuid": self.UUID})
            self.assertTrue(result["deleted"])
            self.assertFalse(keyfile.exists())
            commands = [call.args[0] for call in run.call_args_list]
            self.assertEqual(commands, [
                [helper.NMCLI, "device", "disconnect", "wlan0"],
                [helper.NMCLI, "connection", "delete", "uuid", self.UUID],
            ])

    def test_forget_refuses_to_disconnect_an_active_ethernet_profile(self):
        profile = {
            "uuid": self.UUID, "kind": "ethernet", "interface": "eth0", "active": True,
        }
        with patch.object(helper, "owned_profile", return_value=profile), \
             patch.object(helper, "ensure_interface_not_camera_bridge_reserved"), \
             patch.object(helper, "run_exec") as run:
            with self.assertRaisesRegex(helper.BrokerError, "active non-Wi-Fi"):
                helper.delete_profile({"op": "delete_profile", "uuid": self.UUID})
        run.assert_not_called()

    def test_connect_rejects_non_wifi_profile(self):
        profile = {"uuid": self.UUID, "kind": "ethernet", "interface": "eth0", "active": False}
        with patch.object(helper, "owned_profile", return_value=profile), \
             patch.object(helper, "device_snapshot") as snapshot:
            with self.assertRaisesRegex(helper.BrokerError, "not a Wi-Fi"):
                helper.connect_profile({"op": "connect_profile", "uuid": self.UUID})
        snapshot.assert_not_called()
