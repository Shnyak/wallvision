#!/usr/bin/python3
"""Privileged, narrowly-scoped WallVision self-updater.

The socket-activated front end accepts one fixed operation from the WallVision
service account, then starts a separate transient systemd worker. The worker
survives package hooks restarting the API and updater socket units.
"""
import fcntl
import http.client
import hashlib
import json
import os
import platform
import re
import selectors
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import time
import traceback
import urllib.request
import uuid
from pathlib import Path

RELEASE_API = "https://api.github.com/repos/Shnyak/wallvision/releases/latest"
CACHE_DIR = Path("/var/cache/wallvision-update")
STATE_DIR = Path("/var/lib/wallvision-update")
STATUS_PATH = STATE_DIR / "update-status.json"
LOG_PATH = STATE_DIR / "update.log"
LOCK_PATH = Path("/run/lock/wallvision-update.lock")
USER_AGENT = "WallVision-updater"
CURRENT = {"status": "idle", "phase": "idle", "message": "Обновление ещё не запускалось"}


def _write_status(**changes):
    CURRENT.update(changes)
    CURRENT["updated_at"] = __import__("datetime").datetime.now(
        __import__("datetime").timezone.utc
    ).isoformat()
    STATE_DIR.mkdir(mode=0o755, parents=True, exist_ok=True)
    temp = STATUS_PATH.with_suffix(".tmp")
    temp.write_text(json.dumps(CURRENT, ensure_ascii=False) + "\n", encoding="utf-8")
    os.chmod(temp, 0o644)
    temp.replace(STATUS_PATH)


def log(message):
    safe = str(message).replace("\x00", "")
    timestamp = __import__("datetime").datetime.now(
        __import__("datetime").timezone.utc
    ).isoformat()
    entry = f"{timestamp} {safe}"
    print(entry, file=sys.stderr, flush=True)
    # Every worker message is also a heartbeat, including quiet package-manager
    # phases that do not advance the high-level stage.
    _write_status(heartbeat_at=timestamp)
    STATE_DIR.mkdir(mode=0o755, parents=True, exist_ok=True)
    with LOG_PATH.open("a", encoding="utf-8") as stream:
        stream.write(entry + "\n")
    os.chmod(LOG_PATH, 0o644)

def event(phase, message, status="running", **extra):
    _write_status(status=status, phase=phase, message=message, **extra)
    log(f"[{phase}] {message}")


def run_logged(command, *, timeout_seconds, phase):
    printable = " ".join(str(part) for part in command)
    event(phase, f"$ {printable}")
    environment = os.environ.copy()
    environment.update({
        "DEBIAN_FRONTEND": "noninteractive",
        "DEBIAN_PRIORITY": "critical",
        "APT_LISTCHANGES_FRONTEND": "none",
    })
    process = subprocess.Popen(
        command,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        env=environment,
        bufsize=0,
        start_new_session=True,
    )
    assert process.stdout is not None
    descriptor = process.stdout.fileno()
    os.set_blocking(descriptor, False)
    selector = selectors.DefaultSelector()
    selector.register(descriptor, selectors.EVENT_READ)
    pending = bytearray()
    deadline = time.monotonic() + timeout_seconds
    try:
        # Drain output incrementally, but keep the deadline active while either
        # the process runs or a child keeps the pipe open after its parent exits.
        while selector.get_map():
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError(f"{phase} exceeded its {timeout_seconds}s deadline")
            for _key, _mask in selector.select(min(remaining, 1.0)):
                chunk = os.read(descriptor, 65536)
                if not chunk:
                    selector.unregister(descriptor)
                    break
                pending.extend(chunk)
                while True:
                    newline = pending.find(b"\n")
                    if newline < 0:
                        break
                    line = bytes(pending[:newline]).decode("utf-8", errors="replace").rstrip("\r")
                    del pending[:newline + 1]
                    log(line)
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError(f"{phase} exceeded its {timeout_seconds}s deadline")
        code = process.wait(timeout=remaining)
    except BaseException:
        # apt-get may have spawned dpkg/debconf children. Terminate the whole
        # process group so a timed-out update cannot leave package locks held.
        try:
            os.killpg(process.pid, signal.SIGTERM)
        except ProcessLookupError:
            pass
        try:
            process.wait(timeout=10)
        except subprocess.TimeoutExpired:
            try:
                os.killpg(process.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            process.wait()
        raise
    finally:
        selector.close()
        process.stdout.close()
    if pending:
        log(bytes(pending).decode("utf-8", errors="replace").rstrip("\\r"))
    log(f"[{phase}] exit code: {code}")
    if code:
        raise subprocess.CalledProcessError(code, command)
    return code


def is_package_installed(name):
    """Return true only when dpkg reports the package fully installed."""
    try:
        status = subprocess.check_output(
            ["dpkg-query", "-W", "-f=${db:Status-Status}", name],
            text=True,
            timeout=10,
        ).strip()
    except subprocess.CalledProcessError:
        return False
    return status == "installed"


def missing_runtime_packages():
    """Only request runtime packages that are genuinely absent."""
    return [name for name in ("fonts-dejavu-core", "ffmpeg") if not is_package_installed(name)]


def get_installed_package_version(name):
    if not is_package_installed(name):
        return "not installed"
    return subprocess.check_output(
        ["dpkg-query", "-W", "-f=${Version}", name],
        text=True,
        timeout=10,
    ).strip()


def verify_installed_release(version, package_name):
    """Confirm dpkg installed the requested release and systemd started it."""
    installed_version = get_installed_package_version(package_name)
    installed_release = installed_version.rsplit("-", 1)[0]
    if installed_release != version:
        raise RuntimeError(
            "Installed package version mismatch: expected "
            + version + ", found " + installed_version
        )
    run_logged(
        ["systemctl", "is-active", "wallvision.service"],
        timeout_seconds=30,
        phase="service-check",
    )
    return installed_version


def installed_package_name():
    """Return the sole supported package identity."""
    return "wallvision" if is_package_installed("wallvision") else None


def release_package_assets(release, version, architecture, codename="bookworm"):
    """Prefer a distro-matched package; only Bookworm may use legacy asset names."""
    prefixes = ("wallvision_" + version + "-",)
    assets = release.get("assets", [])
    suffix = "_" + codename + "_" + architecture + ".deb"
    matched = [
        asset for asset in assets
        if str(asset.get("name", "")).startswith(prefixes)
        and str(asset.get("name", "")).endswith(suffix)
    ]
    if matched or codename != "bookworm":
        return matched

    # Releases published before distro-specific package naming contain only
    # *_armhf.deb / *_arm64.deb assets, built against Bookworm libraries.
    legacy_suffix = "_" + architecture + ".deb"
    return [
        asset for asset in assets
        if str(asset.get("name", "")).startswith(prefixes)
        and str(asset.get("name", "")).endswith(legacy_suffix)
        and "_trixie_" not in str(asset.get("name", ""))
        and "_bookworm_" not in str(asset.get("name", ""))
    ]


def package_install_command(package, ffmpeg_version):
    """Upgrade WallVision while pinning FFmpeg to its currently installed build."""
    if ffmpeg_version == "not installed":
        raise RuntimeError("FFmpeg must be installed before updating WallVision")
    return [
        "apt-get", "install", "-y", "--allow-downgrades", "--no-install-recommends",
        "-o", "Dpkg::Options::=--force-confdef",
        "-o", "Dpkg::Options::=--force-confold",
        str(package),
        "ffmpeg=" + ffmpeg_version,
    ]


def _interface_ipv4_address(interface):
    """Require the selected device to exist and own a usable IPv4 address."""
    if not re.fullmatch(r"[A-Za-z0-9_.:-]{1,15}", interface):
        raise OSError("Invalid network interface name")
    try:
        socket.if_nametoindex(interface)
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as probe:
            request = struct.pack("256s", interface.encode("ascii")[:15])
            response = fcntl.ioctl(probe.fileno(), 0x8915, request)
        address = socket.inet_ntoa(response[20:24])
    except OSError as error:
        raise OSError("Selected network interface is unavailable or has no IPv4 address: " + interface) from error
    if address == "0.0.0.0" or address.startswith("127."):
        raise OSError("Selected network interface has no usable IPv4 address: " + interface)
    return address


def _bound_socket(host, port, timeout_seconds, interface):
    """Create a TCP socket pinned to one Linux network device."""
    _interface_ipv4_address(interface)
    last_error = None
    for family, socktype, proto, _canonname, address in socket.getaddrinfo(
        host, port, 0, socket.SOCK_STREAM
    ):
        sock = socket.socket(family, socktype, proto)
        try:
            sock.settimeout(timeout_seconds)
            sock.setsockopt(socket.SOL_SOCKET, socket.SO_BINDTODEVICE,
                            interface.encode("ascii") + b"\0")
            sock.connect(address)
            return sock
        except OSError as error:
            last_error = error
            sock.close()
    raise OSError("Could not connect through interface " + interface + ": " + str(last_error))


class _InterfaceHTTPConnection(http.client.HTTPConnection):
    def __init__(self, host, interface, **kwargs):
        self.interface = interface
        super().__init__(host, **kwargs)

    def connect(self):
        self.sock = _bound_socket(self.host, self.port, self.timeout, self.interface)
        if self._tunnel_host:
            self._tunnel()


class _InterfaceHTTPSConnection(http.client.HTTPSConnection):
    def __init__(self, host, interface, **kwargs):
        self.interface = interface
        super().__init__(host, **kwargs)

    def connect(self):
        self.sock = _bound_socket(self.host, self.port, self.timeout, self.interface)
        if self._tunnel_host:
            self._tunnel()
        server_hostname = self._tunnel_host or self.host
        self.sock = self._context.wrap_socket(self.sock, server_hostname=server_hostname)


class _InterfaceHTTPHandler(urllib.request.HTTPHandler):
    def __init__(self, interface):
        super().__init__()
        self.interface = interface

    def http_open(self, request):
        return self.do_open(
            lambda host, **kwargs: _InterfaceHTTPConnection(
                host, interface=self.interface, **kwargs
            ), request
        )


class _InterfaceHTTPSHandler(urllib.request.HTTPSHandler):
    def __init__(self, interface):
        super().__init__()
        self.interface = interface

    def https_open(self, request):
        return self.do_open(
            lambda host, **kwargs: _InterfaceHTTPSConnection(
                host, interface=self.interface, **kwargs
            ), request, context=self._context
        )


def open_update_url(request, timeout_seconds, interface=None):
    if not interface:
        return urllib.request.urlopen(request, timeout=timeout_seconds)
    if not re.fullmatch(r"[A-Za-z0-9_.:-]{1,15}", interface):
        raise RuntimeError("Invalid network interface name")
    opener = urllib.request.build_opener(
        _InterfaceHTTPHandler(interface), _InterfaceHTTPSHandler(interface)
    )
    return opener.open(request, timeout=timeout_seconds)


def request_json(url, interface=None):
    req = urllib.request.Request(
        url, headers={"Accept": "application/vnd.github+json", "User-Agent": USER_AGENT}
    )
    with open_update_url(req, 20, interface) as response:
        return json.load(response)


def read_deb_field(package, field):
    """Read one control field without relying on multi-field dpkg-deb formatting."""
    event("metadata", f"$ dpkg-deb -f {package.name} {field}")
    output = subprocess.check_output(
        ["dpkg-deb", "-f", str(package), field],
        text=True,
        timeout=10,
    ).strip()
    # dpkg-deb versions/platforms may print either the bare value or
    # "Field: value". Accept both, but never silently accept multiple lines.
    lines = output.splitlines()
    if len(lines) != 1:
        raise RuntimeError("Downloaded package metadata is incomplete")
    value = lines[0].strip()
    prefix = field + ":"
    if value.startswith(prefix):
        value = value[len(prefix):].strip()
    if not value:
        raise RuntimeError("Downloaded package metadata is incomplete")
    return value


def install_latest_release(preserve_log=False, selected_version=None):
    LOCK_PATH.parent.mkdir(parents=True, exist_ok=True)
    reboot_required = False
    with LOCK_PATH.open("w") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            log("Another WallVision update is already running; duplicate worker skipped")
            return 0

        _write_status(
            status="running", phase="starting", message="Запуск установщика",
            worker_unit=os.environ.get("WALLVISION_UPDATE_UNIT"),
            started_at=__import__("datetime").datetime.now(
                __import__("datetime").timezone.utc
            ).isoformat(),
            finished_at=None, exit_code=None,
        )
        if not preserve_log:
            LOG_PATH.write_text("", encoding="utf-8")
            os.chmod(LOG_PATH, 0o644)
        interface = os.environ.get("WALLVISION_UPDATE_INTERFACE", "").strip() or None
        if interface and not re.fullmatch(r"[A-Za-z0-9_.:-]{1,15}", interface):
            raise RuntimeError("Invalid selected network interface")
        network_address = _interface_ipv4_address(interface) if interface else None
        _write_status(network_interface=interface or "automatic", network_address=network_address)
        if selected_version is not None:
            if not re.fullmatch(r"\d+\.\d+\.\d+(?:-[A-Za-z0-9.]+)?", selected_version):
                raise RuntimeError("Invalid selected release version")
            release_url = "https://api.github.com/repos/Shnyak/wallvision/releases/tags/v" + selected_version
        else:
            release_url = RELEASE_API
        event("release", "$ GET " + release_url)
        release = request_json(release_url, interface)
        tag = str(release.get("tag_name", ""))
        version = tag[1:] if tag.startswith("v") else tag
        if not re.fullmatch(r"\d+\.\d+\.\d+(?:-[A-Za-z0-9.]+)?", version):
            raise RuntimeError("GitHub returned an invalid release tag")
        if selected_version is not None and version != selected_version:
            raise RuntimeError("GitHub release tag does not match the selected version")

        event("prepare", "$ dpkg --print-architecture")
        arch = subprocess.check_output(
            ["dpkg", "--print-architecture"], text=True, timeout=10
        ).strip()
        codename = str(platform.freedesktop_os_release().get("VERSION_CODENAME", "")).strip().lower()
        if codename not in ("bookworm", "trixie"):
            raise RuntimeError("Unsupported Debian release: " + (codename or "unknown"))
        _write_status(version=version, architecture=arch, os_codename=codename)
        event("prepare", f"Выбран релиз {version}, ОС {codename}, архитектура {arch}")
        installed_package = installed_package_name()
        if installed_package is None:
            raise RuntimeError("WallVision package is not installed")
        event("prepare", "$ dpkg-query -W -f=${Version} " + installed_package)
        current_package_version = get_installed_package_version(installed_package)
        _write_status(previous_version=current_package_version)
        installed_release_version = current_package_version.rsplit("-", 1)[0]
        if installed_release_version == version:
            event("complete", "Уже установлена последняя версия " + version, "success",
                  exit_code=0, finished_at=__import__("datetime").datetime.now(
                      __import__("datetime").timezone.utc
                  ).isoformat())
            return 0
        if arch not in ("armhf", "arm64"):
            raise RuntimeError("Unsupported Debian architecture: " + arch)

        candidates = release_package_assets(release, version, arch, codename)
        if len(candidates) != 1:
            raise RuntimeError("The latest release has no unique package for " + codename + "/" + arch)

        asset = candidates[0]
        digest = str(asset.get("digest") or "")
        if not digest.startswith("sha256:") or not re.fullmatch(r"sha256:[0-9a-fA-F]{64}", digest):
            raise RuntimeError("GitHub release asset has no verifiable SHA-256 digest")

        event("download", "$ GET " + str(asset["browser_download_url"]) + " -> " + str(asset.get("name", "")))
        CACHE_DIR.mkdir(mode=0o700, parents=True, exist_ok=True)
        fd, temp_name = tempfile.mkstemp(prefix="wallvision-", suffix=".deb", dir=CACHE_DIR)
        os.fchmod(fd, 0o600)
        os.close(fd)
        package = Path(temp_name)
        try:
            req = urllib.request.Request(
                asset["browser_download_url"], headers={"User-Agent": USER_AGENT}
            )
            hasher = hashlib.sha256()
            with open_update_url(req, 60, interface) as response, package.open("wb") as out:
                total = int(response.headers.get("Content-Length", "0") or 0)
                downloaded = 0
                last_reported = -10
                while True:
                    chunk = response.read(1024 * 1024)
                    if not chunk:
                        break
                    hasher.update(chunk)
                    out.write(chunk)
                    downloaded += len(chunk)
                    if total:
                        percent = min(100, downloaded * 100 // total)
                        if percent >= last_reported + 10 or percent == 100:
                            _write_status(progress_percent=percent, downloaded_bytes=downloaded, total_bytes=total)
                            log(f"[download] {percent}% ({downloaded}/{total} bytes)")
                            last_reported = percent // 10 * 10
                    elif downloaded // (5 * 1024 * 1024) > (downloaded - len(chunk)) // (5 * 1024 * 1024):
                        log(f"[download] downloaded {downloaded} bytes")
            event("verify", "$ SHA-256 проверка загруженного пакета")
            if hasher.hexdigest().lower() != digest.split(":", 1)[1].lower():
                raise RuntimeError("Downloaded package SHA-256 does not match GitHub release metadata")

            package_name = read_deb_field(package, "Package")
            package_version = read_deb_field(package, "Version")
            package_arch = read_deb_field(package, "Architecture")
            expected_package_name = "wallvision"
            if (
                package_name != expected_package_name
                or package_version.rsplit("-", 1)[0] != version
                or package_arch != arch
            ):
                raise RuntimeError("Downloaded package identity does not match the selected release")

            event("verify", "SHA-256 и метаданные пакета подтверждены")
            _write_status(package_version=package_version)
            _write_status(progress_percent=None)
            # Install runtime prerequisites only when absent. In particular,
            # never upgrade an already-installed FFmpeg as a side effect of a
            # WallVision update: decoder behavior depends on the distro build.
            missing = missing_runtime_packages()
            event("dependencies", "Refreshing apt metadata before resolving package dependencies")
            run_logged(["apt-get", "update"], timeout_seconds=900, phase="apt-update")
            if missing:
                event("dependencies", "Missing runtime packages: " + ", ".join(missing))
                run_logged(
                    ["apt-get", "install", "-y", "--no-install-recommends", "--no-upgrade", *missing],
                    timeout_seconds=900,
                    phase="dependencies",
                )
            else:
                event("dependencies", "FFmpeg and diagnostics fonts are already installed; leaving their versions unchanged")
            ffmpeg_version = get_installed_package_version("ffmpeg")
            _write_status(ffmpeg_version=ffmpeg_version)
            event("dependencies", "Using FFmpeg " + ffmpeg_version + "; no FFmpeg upgrade requested")

            # Let apt resolve the local package's dependencies and configure
            # the transaction as a whole. FFmpeg is explicitly pinned to the
            # installed distro build; apt may update other dependencies if needed.
            event("install", "$ apt-get install local package " + package.name + " — " + package_version)
            run_logged(
                package_install_command(package, ffmpeg_version),
                timeout_seconds=900,
                phase="install",
            )
            event("verify-install", "Проверяю установленную версию пакета и запуск службы WallVision")
            verified_version = verify_installed_release(version, installed_package)
            _write_status(installed_version=verified_version)
            event("complete", "Установка и проверка WallVision завершены: " + version,
                  reboot_pending=True, exit_code=0)
            event("reboot", "Перезагрузка Raspberry Pi после успешного обновления",
                  "success", reboot_pending=True, exit_code=0,
                  finished_at=__import__("datetime").datetime.now(
                      __import__("datetime").timezone.utc
                  ).isoformat())
            reboot_required = True
        finally:
            try:
                package.unlink()
            except FileNotFoundError:
                pass
    if reboot_required:
        # Give Home Assistant a short window to read the successful update
        # journal before the host goes down. Reboot only after dpkg completed.
        import time
        time.sleep(3)
        log("[reboot] Requesting a full Raspberry Pi reboot after successful installation")
        subprocess.run(["systemctl", "reboot"], check=True, timeout=10)
    return 0


def main():
    if sys.argv[1:] == ["--apply", "--preserve-log"]:
        return install_latest_release(
            preserve_log=True,
            selected_version=os.environ.get("WALLVISION_UPDATE_VERSION") or None,
        )
    if sys.argv[1:] == ["--apply"]:
        return install_latest_release()

    server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM, fileno=os.dup(3))
    connection, _ = server.accept()
    with connection:
        command = connection.makefile("rb").readline(64).decode("ascii", "replace").strip()
        parts = command.split(" ")
        if len(parts) != 3 or parts[0] != "INSTALL":
            connection.sendall(b"0")
            return 2
        selected_version = parts[1]
        interface = "" if parts[2] == "auto" else parts[2]
        if not re.fullmatch(r"\d+\.\d+\.\d+(?:-[A-Za-z0-9.]+)?", selected_version):
            connection.sendall(b"0")
            return 2
        if interface and not re.fullmatch(r"[A-Za-z0-9_.:-]{1,15}", interface):
            connection.sendall(b"0")
            return 2

        try:
            existing = json.loads(STATUS_PATH.read_text(encoding="utf-8"))
        except (FileNotFoundError, json.JSONDecodeError, OSError):
            existing = {}
        if existing.get("status") == "running":
            active_unit = str(existing.get("worker_unit") or "")
            unit_state = ""
            if active_unit:
                try:
                    check = subprocess.run(
                        ["systemctl", "is-active", active_unit],
                        capture_output=True, text=True, timeout=5,
                    )
                    unit_state = check.stdout.strip()
                except Exception as error:
                    log("Could not inspect previous updater worker: " + str(error))
            if unit_state in ("active", "activating", "reloading"):
                log("Update already running; reusing worker " + active_unit)
                connection.sendall(b"1")
                return 0
            log("Previous updater state is stale; its systemd worker is not active")

        # Run the actual dpkg transaction in a transient systemd unit. Debian's
        # package hooks may restart WallVision and the socket listener, but must
        # not kill the worker that is performing the upgrade.
        unit = "wallvision-update-worker-" + uuid.uuid4().hex
        STATE_DIR.mkdir(mode=0o755, parents=True, exist_ok=True)
        LOG_PATH.write_text("", encoding="utf-8")
        os.chmod(LOG_PATH, 0o644)
        event("queue", "$ systemd-run --unit=" + unit + " /usr/bin/python3 update-helper.py --apply --preserve-log", worker_unit=unit)
        try:
            subprocess.run(
                [
                    "systemd-run",
                    "--quiet",
                    "--collect",
                    "--unit=" + unit,
                    "--setenv=WALLVISION_UPDATE_UNIT=" + unit,
                    "--setenv=WALLVISION_UPDATE_VERSION=" + selected_version,
                    *(["--setenv=WALLVISION_UPDATE_INTERFACE=" + interface] if interface else []),
                    "/usr/bin/python3",
                    __file__,
                    "--apply",
                    "--preserve-log",
                ],
                check=True,
                timeout=15,
            )
        except Exception:
            connection.sendall(b"0")
            raise
        connection.sendall(b"1")
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except Exception as exc:
        message = "WallVision update failed: " + str(exc)
        diagnostic_traceback = traceback.format_exc()
        try:
            log("[traceback] " + diagnostic_traceback.rstrip())
            event("failed", message, "failed", error=str(exc),
                  traceback=diagnostic_traceback, exit_code=1,
                  finished_at=__import__("datetime").datetime.now(
                      __import__("datetime").timezone.utc
                  ).isoformat())
        except Exception:
            log(message)
        raise SystemExit(1)
