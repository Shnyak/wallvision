"""Regression tests for the privileged self-update helper."""
import ast
import importlib.util
import inspect
import subprocess
import ssl
import urllib.request
import sys
import time
import unittest
from pathlib import Path
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location(
    "wallvision_update_helper", ROOT / "debian" / "wallvision-update-helper.py"
)
helper = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(helper)


class UpdateHelperTests(unittest.TestCase):
    def test_run_logged_streams_output_and_returns_success(self):
        lines = []
        with patch.object(helper, "event"), patch.object(helper, "log", side_effect=lines.append):
            result = helper.run_logged(
                [sys.executable, "-c", "print('installer output')"],
                timeout_seconds=5,
                phase="test",
            )
        self.assertEqual(result, 0)
        self.assertIn("installer output", lines)

    def test_run_logged_enforces_deadline_while_process_is_running(self):
        started = time.monotonic()
        with patch.object(helper, "event"), patch.object(helper, "log"):
            with self.assertRaises(TimeoutError):
                helper.run_logged(
                    [sys.executable, "-c", "import time; time.sleep(5)"],
                    timeout_seconds=0.2,
                    phase="test-timeout",
                )
        self.assertLess(time.monotonic() - started, 3)

    def test_run_logged_uses_noninteractive_package_environment(self):
        original = helper.subprocess.Popen
        captured = {}

        def capture(command, **kwargs):
            captured.update(kwargs.get("env", {}))
            return original(command, **kwargs)

        with patch.object(helper, "event"), patch.object(helper, "log"), patch.object(helper.subprocess, "Popen", side_effect=capture):
            helper.run_logged(
                [sys.executable, "-c", "pass"],
                timeout_seconds=5,
                phase="test-environment",
            )
        self.assertEqual(captured["DEBIAN_FRONTEND"], "noninteractive")
        self.assertEqual(captured["APT_LISTCHANGES_FRONTEND"], "none")

    def test_local_package_install_pins_ffmpeg_for_wallvision(self):
        command = helper.package_install_command(
            Path("/tmp/wallvision-new.deb"), "7:5.1.8-0+deb12u1+rpt1"
        )
        self.assertIn("/tmp/wallvision-new.deb", command)
        self.assertEqual(command[-1], "ffmpeg=7:5.1.8-0+deb12u1+rpt1")
        self.assertNotIn("--no-upgrade", command)

    def test_install_latest_release_does_not_shadow_package_version_helper(self):
        tree = ast.parse(inspect.getsource(helper.install_latest_release))
        assigned_names = {
            node.id
            for node in ast.walk(tree)
            if isinstance(node, ast.Name) and isinstance(node.ctx, ast.Store)
        }
        helper_names = {
            node.name for node in ast.walk(ast.parse(inspect.getsource(helper)))
            if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef))
        }
        self.assertTrue(helper_names.isdisjoint(assigned_names),
                        "install_latest_release shadows a module-level helper")

    def test_only_missing_runtime_packages_are_requested(self):
        with patch.object(helper, "is_package_installed", side_effect=lambda name: name == "ffmpeg"):
            self.assertEqual(helper.missing_runtime_packages(), ["fonts-dejavu-core"])

    def test_verify_installed_release_checks_package_version_and_service(self):
        with patch.object(helper, "get_installed_package_version", return_value="0.4.5-1"), \
             patch.object(helper, "run_logged") as run_logged:
            self.assertEqual(helper.verify_installed_release("0.4.5", "wallvision"), "0.4.5-1")
        run_logged.assert_called_once_with(
            ["systemctl", "is-active", "wallvision.service"],
            timeout_seconds=30,
            phase="service-check",
        )

    def test_verify_installed_release_rejects_wrong_package_version(self):
        with patch.object(helper, "get_installed_package_version", return_value="0.4.4-1"), \
             patch.object(helper, "run_logged") as run_logged:
            with self.assertRaisesRegex(RuntimeError, "version mismatch"):
                helper.verify_installed_release("0.4.5", "wallvision")
        run_logged.assert_not_called()


    def test_installed_package_accepts_only_wallvision(self):
        with patch.object(helper, "is_package_installed", side_effect=lambda name: name == "wallvision"):
            self.assertEqual(helper.installed_package_name(), "wallvision")
        with patch.object(helper, "is_package_installed", return_value=False):
            self.assertIsNone(helper.installed_package_name())

    def test_release_asset_selection_accepts_only_wallvision_package(self):
        release = {"assets": [
            {"name": "wallvision_0.3.7-1_armhf.deb"},
            {"name": "wallvision_0.3.7-1_arm64.deb"},
            {"name": "wallvision_0.3.7-1_bookworm_armhf.deb"},
            {"name": "wallvision_0.3.7-1_trixie_arm64.deb"},
        ]}
        self.assertEqual(
            [x["name"] for x in helper.release_package_assets(release, "0.3.7", "armhf", "bookworm")],
            ["wallvision_0.3.7-1_bookworm_armhf.deb"],
        )
        self.assertEqual(
            [x["name"] for x in helper.release_package_assets(release, "0.3.7", "arm64", "trixie")],
            ["wallvision_0.3.7-1_trixie_arm64.deb"],
        )
        self.assertEqual(
            helper.release_package_assets({"assets": [{"name": "oldpkg_0.3.7-1_armhf.deb"}]}, "0.3.7", "armhf", "bookworm"),
            [],
        )


    def test_selected_interface_name_is_validated_before_network_access(self):
        request = urllib.request.Request("https://example.invalid/release")
        with self.assertRaisesRegex(RuntimeError, "Invalid network interface"):
            helper.open_update_url(request, 1, "wlan 0")

    def test_interface_https_handler_keeps_certificate_verification_enabled(self):
        handler = helper._InterfaceHTTPSHandler("wlan0")
        self.assertTrue(handler._context.check_hostname)
        self.assertEqual(handler._context.verify_mode, ssl.CERT_REQUIRED)

    def test_updater_state_is_separate_from_credential_vault(self):
        self.assertEqual(helper.STATE_DIR, Path("/var/lib/wallvision-update"))
        self.assertNotEqual(helper.STATE_DIR, Path("/var/lib/wallvision"))
        self.assertEqual(helper.STATUS_PATH.parent, helper.STATE_DIR)
        self.assertEqual(helper.LOG_PATH.parent, helper.STATE_DIR)


if __name__ == "__main__":
    unittest.main()
