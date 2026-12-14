"""Static packaging checks for the clean-install WallVision identity."""
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


class DebianIdentityTests(unittest.TestCase):
    def read(self, path):
        return (ROOT / path).read_text(encoding="utf-8")

    def test_package_has_only_wallvision_identity(self):
        control = self.read("debian/control")
        self.assertIn("Source: wallvision", control)
        self.assertIn("Package: wallvision", control)
        self.assertIn("iproute2", control)
        self.assertIn("Recommends: network-manager", control)
        legacy_identity = "view" + "pie"
        self.assertNotIn(legacy_identity, control.lower())

    def test_service_and_socket_use_wallvision_account_and_paths(self):
        unit = self.read("debian/wallvision.service")
        socket = self.read("debian/wallvision-update.socket")
        self.assertIn("User=wallvision", unit)
        self.assertIn("Group=wallvision", unit)
        self.assertIn("ExecStart=/usr/bin/wallvision /etc/wallvision/wallvision.yaml", unit)
        self.assertNotIn("Alias=", unit)
        self.assertIn("SocketGroup=wallvision", socket)
        self.assertIn("ListenStream=/run/wallvision-update.sock", socket)
        legacy_identity = "view" + "pie"
        self.assertNotIn(legacy_identity, socket.lower())

    def test_clean_install_has_no_legacy_or_container_artifacts(self):
        legacy_identity = "view" + "pie"
        for path in (
            "debian/wallvision.service", "debian/wallvision-update.socket",
            "debian/wallvision-network.socket", "debian/wallvision-network.service",
            "debian/wallvision-network-restore.service", "debian/wallvision-update-helper.py",
            "README.md", "debian/changelog", "AI_GENERATED.md",
        ):
            self.assertNotIn(legacy_identity, self.read(path).lower())
        for path in (
            "Dockerfile", "Dockerfile.build", "compose.yaml",
            "scripts/build-image.sh", "scripts/bootstrap-update.sh",
            "debian/migrate-paths.py", "tests/test_path_migration.py",
        ):
            self.assertFalse((ROOT / path).exists(), path)

    def test_ci_package_builds_are_manual_only(self):
        workflow = self.read(".github/workflows/ci.yml")
        self.assertIn("inputs.build_packages == true", workflow)
        self.assertIn("workflow_dispatch:", workflow)

    def test_package_build_passes_source_date_into_minimal_chroot(self):
        script = self.read("scripts/build-deb.sh")
        self.assertIn('BUILD_DATE=$(git log -1 --format=%cI HEAD', script)
        self.assertIn('BUILD_DATE=$(date -u +%Y-%m-%dT%H:%M:%SZ)', script)
        self.assertIn('WALLVISION_BUILD_DATE="$BUILD_DATE"', script)
        self.assertNotIn('WALLVISION_BUILD_DATE="${WALLVISION_BUILD_DATE:-unknown}"', script)

    def test_postinst_creates_only_wallvision_system_account(self):
        postinst = self.read("debian/postinst")
        self.assertIn("WV_USER=wallvision", postinst)
        self.assertIn("/etc/wallvision/wallvision.yaml", postinst)
        self.assertNotIn("migrate-paths.py", postinst)
        legacy_identity = "view" + "pie"
        self.assertNotIn(legacy_identity, postinst.lower())

    def test_package_purge_removes_runtime_credentials_and_device_keys(self):
        postrm = self.read("debian/postrm")
        self.assertIn('purge)', postrm)
        self.assertIn('/etc/wallvision/auth.json', postrm)
        self.assertIn('/etc/wallvision/restart.env', postrm)
        self.assertIn('rm -rf /var/lib/wallvision', postrm)
        self.assertIn('remove|deconfigure', self.read("debian/prerm"))

    def test_camera_forwarding_is_opt_in_and_confirmed(self):
        helper = self.read("debian/wallvision-network-helper.py")
        handler = self.read("src/http_api/handlers/network.rs")
        routes = self.read("src/http_api/routes.rs")
        self.assertIn('"ip", "wallvision"', helper)
        self.assertNotIn('"flush", "ruleset"', helper)
        self.assertNotIn('"flush", "table"', helper)
        self.assertIn("confirmation_token", helper)
        self.assertIn("def confirm_forwarding", helper)
        self.assertIn("--rollback-forwarding", helper)
        self.assertIn("confirmation_token", handler)
        self.assertIn("/api/network/forwarding/:rule_id/confirm", routes)

    def test_boot_restore_service_rolls_back_pending_network_state(self):
        service = self.read("debian/wallvision-network-restore.service")
        self.assertIn("--restore-network-state", service)

    def test_remove_script_cleans_wallvision_owned_forwarding(self):
        prerm = self.read("debian/prerm")
        self.assertIn("--remove-network-state", prerm)
        self.assertIn("wallvision-network.socket", prerm)

    def test_network_broker_is_packaged_and_socket_activated(self):
        rules = self.read("debian/rules")
        service = self.read("debian/wallvision-network.service")
        socket = self.read("debian/wallvision-network.socket")
        helper = self.read("debian/wallvision-network-helper.py")
        restore = self.read("debian/wallvision-network-restore.service")
        postinst = self.read("debian/postinst")
        control = self.read("debian/control")
        dispatcher = self.read("debian/wallvision-network-dispatcher")
        self.assertIn("nftables", control.split("Recommends:", 1)[1].splitlines()[0])
        self.assertIn("network-helper.py", rules)
        self.assertIn("dispatcher.d/90-wallvision-camera-bridge", rules)
        self.assertIn("--refresh-camera-uplink", dispatcher)
        self.assertIn("dhcp4-change", dispatcher)
        self.assertIn("SO_PEERCRED", helper)
        self.assertIn(
            "ReadWritePaths=/etc/NetworkManager/system-connections /etc/NetworkManager/conf.d",
            service,
        )
        self.assertIn("Restart=on-failure", service)
        self.assertIn("RestartSec=1s", service)
        self.assertIn(
            "ReadWritePaths=/etc/NetworkManager/system-connections /etc/NetworkManager/conf.d",
            restore,
        )
        self.assertIn("/etc/NetworkManager/system-connections", postinst)
        self.assertIn("SocketGroup=wallvision", socket)

    def test_release_tagging_requires_manual_dispatch(self):
        workflow = self.read(".github/workflows/tag-versioned-release.yml")
        self.assertIn("workflow_dispatch:", workflow)
        self.assertNotIn("\n  push:", workflow)


class NetworkLifecyclePackagingTests(unittest.TestCase):
    def read(self, path):
        return (ROOT / path).read_text(encoding="utf-8")

    def test_network_socket_starts_without_restore_target_ordering_cycle(self):
        socket = self.read("debian/wallvision-network.socket")
        restore = self.read("debian/wallvision-network-restore.service")
        postinst = self.read("debian/postinst")
        wallvision = self.read("debian/wallvision.service")
        self.assertIn("WantedBy=sockets.target", socket)
        self.assertNotIn("After=wallvision-network-restore.service", socket)
        self.assertIn("Before=wallvision.service", socket)
        self.assertIn("WantedBy=multi-user.target", restore)
        self.assertIn("systemctl enable --now wallvision-network.socket", postinst)
        self.assertIn("After=network-online.target wallvision-network-restore.service", wallvision)

    def test_web_manager_exposes_saved_wifi_connect_disconnect_and_forget(self):
        app = self.read("web/manager/app.js")
        handler = self.read("src/http_api/handlers/network.rs")
        routes = self.read("src/http_api/routes.rs")
        helper = self.read("debian/wallvision-network-helper.py")
        for action in ("data-wifi-profile-connect", "data-wifi-profile-disconnect", "data-wifi-profile-forget"):
            self.assertIn(action, app)
        self.assertIn("connect_saved_profile", handler)
        self.assertIn("disconnect_saved_profile", handler)
        self.assertIn("/api/network/profiles/:uuid/connect", routes)
        self.assertIn("/api/network/profiles/:uuid/disconnect", routes)
        self.assertIn('if operation == "connect_profile":', helper)
        self.assertIn('if operation == "disconnect_profile":', helper)
        self.assertIn('NMCLI, "connection", "delete", "uuid", profile["uuid"]', helper)


if __name__ == "__main__":
    unittest.main()
