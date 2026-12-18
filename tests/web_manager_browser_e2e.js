"use strict";

const assert = require("node:assert/strict");
const fs = require("node:fs");
const net = require("node:net");
const os = require("node:os");
const path = require("node:path");
const { spawn } = require("node:child_process");
const { chromium } = require("playwright");

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function freePort() {
  const listener = net.createServer();
  await new Promise((resolve, reject) => {
    listener.once("error", reject);
    listener.listen(0, "127.0.0.1", resolve);
  });
  const port = listener.address().port;
  await new Promise((resolve) => listener.close(resolve));
  return port;
}

async function waitForApi(url, child, stderr) {
  const deadline = Date.now() + 15000;
  while (Date.now() < deadline) {
    if (child.exitCode !== null || child.signalCode !== null) {
      throw new Error("headless server exited before becoming ready:\n" + stderr());
    }
    try {
      const response = await fetch(url);
      if (response.ok) return;
    } catch (_) {
      // The listener has not bound yet.
    }
    await sleep(100);
  }
  throw new Error("headless server did not become ready:\n" + stderr());
}

async function waitFor(page, predicate, description, timeout = 12000) {
  try {
    await page.waitForFunction(predicate, null, { timeout });
  } catch (error) {
    throw new Error(description + ": " + error.message);
  }
}

async function main() {
  const tempDir = fs.mkdtempSync(path.join(os.tmpdir(), "wallvision-browser-e2e-"));
  const configPath = path.join(tempDir, "wallvision.yaml");
  const authPath = path.join(tempDir, "auth.json");
  const backupPath = path.join(tempDir, "wallvision-backup.wvb");
  const port = await freePort();
  const baseUrl = "http://127.0.0.1:" + port;
  const serviceToken = "browser-e2e-service-token";
  let masterPassword = "browser-e2e-master-password-2026";
  const backupPassphrase = "browser-e2e-backup-passphrase-2026";

  fs.copyFileSync(path.join(__dirname, "fixtures", "web_manager_browser.yaml"), configPath);

  let serverStderr = "";
  const server = spawn(
    path.resolve("target/debug/wallvision-headless"),
    [configPath],
    {
      env: {
        ...process.env,
        WALLVISION_API_BIND: "127.0.0.1:" + port,
        WALLVISION_RESTART_TOKEN: serviceToken,
        WALLVISION_AUTH_FILE: authPath,
        RUST_LOG: "warn"
      },
      stdio: ["ignore", "ignore", "pipe"]
    }
  );
  server.stderr.on("data", (chunk) => {
    serverStderr = (serverStderr + chunk.toString()).slice(-12000);
  });

  let browser;
  try {
    await waitForApi(baseUrl + "/api/auth/status", server, () => serverStderr);
    browser = await chromium.launch({
      headless: true,
      args: ["--no-sandbox", "--disable-dev-shm-usage"]
    });
    const context = await browser.newContext({
      acceptDownloads: true,
      viewport: { width: 1280, height: 900 }
    });
    const page = await context.newPage();
    const pageErrors = [];
    const browserLifecycle = [];
    browser.on("disconnected", () => browserLifecycle.push("browser disconnected"));
    page.on("close", () => browserLifecycle.push("page closed"));
    page.on("crash", () => browserLifecycle.push("page crashed"));
    page.on("pageerror", (error) => browserLifecycle.push("page error: " + error.message));
    const networkApplyRequests = [];
    const rtspDiscoveryRequests = [];
    const rtspVerificationRequests = [];
    const cameraBridgeValidationRequests = [];
    const cameraBridgeApplyRequests = [];
    const cameraBridgeConfirmRequests = [];
    const cameraBridgeDeactivateRequests = [];
    const updateInstallRequests = [];
    let cameraBridgeActive = false;
    let updateInstallStarted = false;
    let updateStatusPollsAfterStart = 0;
    let networkHasSecondUplink = false;
    page.on("pageerror", (error) => pageErrors.push(error.message));
    page.on("dialog", (dialog) => dialog.accept());
    // Exercise the browser update flow without invoking the privileged package installer.
    await page.route("**/api/update/**", async (route) => {
      const request = route.request();
      const url = new URL(request.url());
      if (url.pathname === "/api/update/releases" && request.method() === "GET") {
        return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({
          installed_version: "0.4.2",
          installed_date: "2026-11-30T00:00:00Z",
          architecture: "arm64",
          os_codename: "trixie",
          releases: [
            { version: "0.4.3", published_at: "2026-12-08T00:00:00Z", html_url: "https://github.com/Shnyak/wallvision/releases/tag/v0.4.3", body: "Browser update simulation", can_install: true, package_available: true, checksum_available: true },
            { version: "0.4.2", published_at: "2026-11-30T00:00:00Z", html_url: "https://github.com/Shnyak/wallvision/releases/tag/v0.4.2", body: "Installed release", can_install: true, package_available: true, checksum_available: true },
            { version: "0.4.1", published_at: "2026-11-20T00:00:00Z", html_url: "https://github.com/Shnyak/wallvision/releases/tag/v0.4.1", body: "Older release", can_install: true, package_available: true, checksum_available: true }
          ]
        }) });
      }
      if (url.pathname === "/api/update/install" && request.method() === "POST") {
        updateInstallRequests.push({ method: request.method(), pathname: url.pathname, body: request.postDataJSON() });
        updateInstallStarted = true;
        return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({
          ok: true,
          status: "started",
          message: "Тестовый установщик подтвердил запуск."
        }) });
      }
      if (url.pathname === "/api/update/status" && request.method() === "GET") {
        if (updateInstallStarted) {
          updateStatusPollsAfterStart += 1;
          const running = updateStatusPollsAfterStart === 1;
          return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(running
            ? {
                status: "running", phase: "install", message: "Установка пакета через APT/DPKG",
                started_at: "2026-12-08T12:00:00Z",
                log: "2026-12-08T12:00:01Z [install] dpkg начал распаковку пакета"
              }
            : {
                status: "complete", phase: "complete", message: "Установка обновления смоделирована",
                version: "0.4.1", previous_version: "0.4.2", installed_version: "0.4.1-1", package_version: "0.4.1-1",
                started_at: "2026-12-08T12:00:00Z",
                log: "2026-12-08T12:00:01Z [install] dpkg начал распаковку пакета"
              }) });
        }
        return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({
          status: "idle", phase: "idle", message: "Обновление ещё не запускалось", log: ""
        }) });
      }
      return route.continue();
    });
    await page.route("**/api/network**", async (route) => {
      const request = route.request();
      const url = new URL(request.url());
      if (url.pathname === "/api/network" && request.method() === "GET") {
        return route.fulfill({
          status: 200,
          contentType: "application/json",
          body: JSON.stringify({
            available: true,
            message: null,
            devices: [{
              interface: "wlan0", kind: "wifi", state: "connected",
              connection: "Office", mac: "aa:bb:cc:dd:ee:ff", driver: "test",
              ssid: "Office", wifi_signal: 90, wifi_security: "WPA3", ipv4_method: "auto",
              addresses: ["192.168.1.20/24"], gateway: "192.168.1.1", routes: []
            }, {
              interface: "eth0", kind: "ethernet", state: "connected",
              connection: null, mac: "02:00:00:00:50:01", driver: "test",
              ssid: null, wifi_signal: null, wifi_security: null,
              addresses: [], gateway: null, routes: [], ipv4_method: null
            }, {
              interface: "lo", kind: "loopback", state: "connected",
              connection: null, mac: null, driver: null, ssid: null, wifi_signal: null, wifi_security: null,
              addresses: ["127.0.0.1/8"], gateway: null, routes: []
            }].concat(networkHasSecondUplink ? [{
              interface: "wlan1", kind: "wifi", state: "connected",
              connection: "Guest", mac: "02:00:00:00:50:02", driver: "test",
              ssid: "Guest", wifi_signal: 75, wifi_security: "WPA2",
              addresses: ["192.168.2.20/24"], gateway: "192.168.2.1", routes: []
            }] : [])
          })
        });
      }
      if (url.pathname === "/api/network/profiles" && request.method() === "GET") {
        return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ profiles: [{
          uuid: "11111111-2222-3333-4444-555555555555", name: "Office", kind: "wifi",
          interface: "wlan0", active: true, autoconnect: true, priority: 100,
          ipv4_method: "auto", ipv6_method: "auto"
        }, {
          uuid: "66666666-7777-8888-9999-000000000000", name: "Guest", kind: "wifi",
          interface: "wlan1", active: false, autoconnect: false, priority: 0,
          ipv4_method: "auto", ipv6_method: "auto"
        }] }) });
      }
      if (url.pathname === "/api/network/wifi/scan" && request.method() === "POST") {
        return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({
          interface: "wlan0",
          networks: [
            { ssid: "NewNet", bssid: "aa:bb:cc:dd:ee:11", channel: "36", rate: "866 Mbit/s", signal: 88, security: "WPA2", in_use: false },
            { ssid: "Guest", bssid: "aa:bb:cc:dd:ee:22", channel: "1", rate: "144 Mbit/s", signal: 54, security: "WPA2", in_use: false }
          ]
        }) });
      }
      if (url.pathname === "/api/network/forwarding" && request.method() === "GET") {
        return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ rules: [] }) });
      }
      if (url.pathname === "/api/network/camera-bridge" && request.method() === "GET") {
        return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({
          active: cameraBridgeActive,
          camera_interface: cameraBridgeActive ? "eth0" : null,
          uplink_interface: cameraBridgeActive ? "wlan1" : null,
          camera_cidr: cameraBridgeActive ? "192.168.50.0/24" : null,
          camera_address: cameraBridgeActive ? "192.168.50.1" : null
        }) });
      }
      if (url.pathname === "/api/network/camera-bridge/validate" && request.method() === "POST") {
        cameraBridgeValidationRequests.push(request.postDataJSON());
        return route.fulfill({
          status: 200,
          contentType: "application/json",
          body: JSON.stringify({ valid: true, checks: ["interfaces", "mac_binding", "gateway", "subnet_overlap", "policy_rule", "routing_table"] })
        });
      }
      if (url.pathname === "/api/network/camera-bridge/apply" && request.method() === "POST") {
        cameraBridgeApplyRequests.push(request.postDataJSON());
        return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({
          transaction_id: "browser-camera-bridge-transaction",
          token: "browser-camera-bridge-token",
          rollback_seconds: 90, camera_interface: "eth0", uplink_interface: "wlan1",
          pending_confirmation: true
        }) });
      }
      if (url.pathname === "/api/network/camera-bridge/confirm" && request.method() === "POST") {
        cameraBridgeConfirmRequests.push(request.postDataJSON());
        cameraBridgeActive = true;
        return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ confirmed: true, camera_interface: "eth0" }) });
      }
      if (url.pathname === "/api/network/camera-bridge" && request.method() === "DELETE") {
        cameraBridgeDeactivateRequests.push(true);
        cameraBridgeActive = false;
        return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ camera_bridge_deactivated: true }) });
      }
      if (url.pathname === "/api/network/apply" && request.method() === "POST") {
        // Network configuration is intentionally outside the camera-password
        // gate. Return the broker's successful transaction response directly.
        const applyPayload = request.postDataJSON();
        networkApplyRequests.push(applyPayload);
        if (applyPayload.password === "wrong-password") {
          return route.fulfill({ status: 400, contentType: "application/json", body: JSON.stringify({
            error: "invalid Wi-Fi credentials", error_ru: "Неверный пароль Wi-Fi."
          }) });
        }
        return route.fulfill({
          status: 200,
          contentType: "application/json",
          body: JSON.stringify({
            transaction_id: "browser-network-transaction",
            token: "browser-network-confirmation-token",
            rollback_seconds: 90,
            interface: "wlan0"
          })
        });
      }
      return route.continue();
    });

    let monitorDisplayPowered = true;
    await page.route("**/api/monitor/display", async (route) => {
      if (route.request().method() === "PUT") {
        monitorDisplayPowered = !!route.request().postDataJSON().powered;
      }
      return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({
        available: true, backlight_device: "test-backlight", brightness_percent: 100,
        brightness: 255, max_brightness: 255, brightness_supported: true,
        powered: monitorDisplayPowered, power_supported: true,
        framebuffer_blank_supported: true, message: "Физический дисплей обнаружен."
      }) });
    });

    await page.route("**/api/cameras/*/metadata", (route) => route.fulfill({
      status: 200, contentType: "application/json",
      body: JSON.stringify({ main: { width: 2560, height: 1440, fps: 25 }, secondary: { width: 640, height: 360, fps: 15 } })
    }));
    await page.route("**/api/discovery/onvif", async (route) => {
      if (route.request().method() === "POST") {
        return route.fulfill({
          status: 200, contentType: "application/json",
          body: JSON.stringify({ elapsed_ms: 80, method: "WS-Discovery", devices: [{
            host: "192.168.1.30", xaddrs: ["http://192.168.1.30/onvif/device_service"],
            types: "NetworkVideoTransmitter", scopes: "onvif://www.onvif.org/name/Hikvision Camera"
          }] })
        });
      }
      return route.continue();
    });
    await page.route("**/api/discovery/onvif/device-info", async (route) => route.fulfill({
      status: 401, contentType: "application/json", body: JSON.stringify({ error: "ONVIF auth unavailable in this test" })
    }));
    await page.route("**/api/discovery/nvr/channels", async (route) => {
      if (route.request().method() === "POST"
          && route.request().postDataJSON()?.host === "192.168.50.20") {
        return route.fulfill({
          status: 200, contentType: "application/json",
          body: JSON.stringify({
            vendor: "Hikvision", model: "DS-7608",
            channels: [{
              channel: 2, name: "8-2", online: true, source_ip: "192.168.1.82",
              main_stream_path: "/Streaming/Channels/201",
              sub_stream_path: "/Streaming/Channels/202"
            }]
          })
        });
      }
      return route.continue();
    });
    await page.route("**/api/discovery/rtsp", async (route) => {
      if (route.request().method() === "POST") {
        rtspDiscoveryRequests.push(route.request().postDataJSON());
        return route.fulfill({
          status: 200, contentType: "application/json",
          body: JSON.stringify({
            scanned_hosts: 254, scanned_ports: 3, scanned_targets: 762, elapsed_ms: 320,
            devices: [{
              host: "192.168.1.30", port: 554, status_code: 401, server: "Generic RTSP",
              vendor: null, requires_auth: true,
              candidates: [
                { label: "Основной поток", path: "/stream1",
                  uri: "rtsp://192.168.1.30:554/stream1" },
                { label: "Дополнительный поток", path: "/stream2",
                  uri: "rtsp://192.168.1.30:554/stream2" }
              ]
            }]
          })
        });
      }
      return route.continue();
    });
    await page.route("**/api/discovery/rtsp/verify", async (route) => {
      if (route.request().method() === "POST") {
        const request = route.request().postDataJSON();
        rtspVerificationRequests.push(request);
        return route.fulfill({
          status: 200, contentType: "application/json",
          body: JSON.stringify({
            // Mirror the backend's deterministic label sort before the UI
            // chooses main/sub; priority prefixes must survive this ordering.
            valid_candidates: (request.candidates || []).slice()
              .sort((left, right) => left.label < right.label ? -1 : left.label > right.label ? 1 : 0)
              .map((candidate) => ({ ...candidate, label: candidate.label, uri: candidate.uri }))
          })
        });
      }
      return route.continue();
    });
    await page.goto(baseUrl + "/", { waitUntil: "domcontentloaded" });
    assert(page.url().endsWith("/manager/"), "root URL did not redirect to Web Manager");
    await waitFor(page, () => document.querySelector("#manager") && !document.querySelector("#manager").hidden,
      "Read-only Manager did not open without a master password");
    assert.equal(await page.locator("#login").evaluate((dialog) => dialog.open), false,
      "First-run password setup must not block dashboard viewing");
    assert.equal(await page.locator("#reset-panel").isVisible(), false,
      "factory reset must remain hidden before camera authorization");
    assert.equal(await page.locator("#manager-nav").isVisible(), true);
    assert.equal(await page.locator("#manager-nav").evaluate((node) => node.parentElement.tagName), "HEADER");
    await waitFor(
      page,
      () => document.querySelector("#camera-list")?.textContent.includes("yard"),
      "Initial camera list did not load"
    );
    await waitFor(page, () => document.querySelector("#camera-list")?.textContent.includes("2560×1440 · 25 FPS"),
      "Camera list did not render independently probed main/secondary stream metadata");
    const buildDateValue = await page.locator("#status-grid .stat")
      .filter({ hasText: "Сборка по коммиту" }).locator("strong").textContent();
    assert.match(buildDateValue, /^\d{2}\.\d{2}\.\d{2} \d{2}:\d{2}:\d{2} [+-]\d{2}:\d{2}$/,
      "Overview must show the source commit time instead of an unknown build value");
    assert.deepEqual((await page.locator("#overview-camera-buttons button[data-camera-id]").allTextContents()).sort(), ["Porch", "yard"]);
    assert.deepEqual((await page.locator("#overview-panel-buttons button[data-panel-id]").allTextContents()).sort(), ["Entrance", "Outside"]);

    await page.locator('#overview-camera-buttons button[data-camera-id="porch"]').click();
    await waitFor(page, async () => {
      const status = await (await fetch("/api/status")).json();
      return status.fullscreen_camera === "porch";
    }, "Overview camera button did not select its main stream");
    await waitFor(page, () => document.querySelector('#overview-camera-buttons button[data-camera-id="porch"]')?.getAttribute("aria-pressed") === "true",
      "Overview did not mark the selected camera as active");
    assert.equal(await page.locator("#overview-camera-buttons button[aria-pressed='true'], #overview-panel-buttons button[aria-pressed='true']").count(), 1,
      "Only the selected camera may be active");

    await page.locator('#overview-panel-buttons button[data-panel-id="outside"]').click();
    await waitFor(page, async () => {
      const status = await (await fetch("/api/status")).json();
      return status.active_panel === "outside" && status.fullscreen_camera == null;
    }, "Overview panel button did not leave fullscreen and activate the panel");
    await waitFor(page, () => document.querySelector('#overview-panel-buttons button[data-panel-id="outside"]')?.getAttribute("aria-pressed") === "true",
      "Overview did not mark the selected panel as active");
    assert.equal(await page.locator("#overview-camera-buttons button[aria-pressed='true'], #overview-panel-buttons button[aria-pressed='true']").count(), 1,
      "Only the selected panel may be active");

    await page.locator("#overview-screen-toggle").click();
    await waitFor(page, async () => (await (await fetch("/api/status")).json()).paused,
      "Overview screen button did not turn the display off");
    await page.locator('#overview-camera-buttons button[data-camera-id="yard"]').click();
    await waitFor(page, async () => {
      const status = await (await fetch("/api/status")).json();
      return !status.paused && status.fullscreen_camera === "yard";
    }, "Selecting a camera while the screen was off did not resume the display");

    await page.locator('[data-tab="cameras"]').click();
    await page.locator("#credential-name").fill("Test camera profile");
    await page.locator("#credential-username").fill("operator");
    await page.locator("#credential-password").fill("camera-profile-secret");
    await page.locator("#camera-credential-form button[type='submit']").click();
    await waitFor(page, () => document.querySelector("#login")?.open === true,
      "Creating a camera credential profile did not request the master password");
    assert.equal(await page.locator("#master-password").getAttribute("autocomplete"), "new-password");
    await page.locator("#master-password").fill(masterPassword);
    await page.locator("#auth-submit").click();
    await waitFor(page, () => document.querySelector("#login")?.open === false,
      "First-run camera password setup dialog did not close");
    await waitFor(page, () => document.querySelector("#camera-credential-list")?.textContent.includes("Test camera profile"),
      "Reusable camera credential profile was not saved");
    assert.equal((await page.locator("#camera-credential-list").textContent()).includes("camera-profile-secret"), false);
    await page.locator('[data-tab="admin"]').click();
    await waitFor(page, () => document.querySelector("#logs-output")?.textContent !== "Загрузка журнала…",
      "Web Manager log page did not load");
    await page.locator("#logs-refresh").click();
    assert.equal(await page.locator("#logs-refresh").isVisible(), true);
    networkHasSecondUplink = true;
    await page.locator('[data-admin-page="updates"]').click();
    assert.equal(await page.locator("#update-open").isVisible(), true);
    await page.locator("#update-open").click();
    await waitFor(page, () => document.querySelector("#update-version-select option[value='0.4.3']") !== null,
      "Web Manager did not load the available release list");
    assert.match(await page.locator("#update-version-select").textContent(), /0\.4\.3 · Новая/);
    assert.match(await page.locator("#update-version-select").textContent(), /0\.4\.2 · Установлена/);
    assert.equal(await page.locator("#update-dialog-install").isEnabled(), true);
    assert.match(await page.locator("#update-release-notes").textContent(), /Browser update simulation/);
    await page.locator("#update-version-select").selectOption("0.4.1");
    assert.match(await page.locator("#update-release-notes").textContent(), /Older release/);
    assert.equal(await page.locator("#update-dialog-install").isEnabled(), true,
      "An older compatible release must remain installable for rollback");
    await page.locator("#update-dialog-install").click();
    await waitFor(page, () => document.querySelector("#update-interface-dialog")?.open === true,
      "Updater did not open the network-interface confirmation dialog");
    await waitFor(page, () => document.querySelector("#update-interface option[value='wlan1']") !== null,
      "Updater did not load the eligible network interfaces");
    assert.match(await page.locator("#update-interface option[value='wlan1']").textContent(), /Guest.*192\.168\.2\.20.*шлюз 192\.168\.2\.1/);
    await page.locator("#update-interface").selectOption("wlan1");
    await page.locator("#update-interface-confirm").click();
    await waitFor(page, () => document.querySelector("#update-message")?.textContent.includes("ВЫПОЛНЯЕТСЯ"),
      "Web Manager did not show the active installation state");
    assert.equal(await page.locator("#update-progress").count(), 0,
      "The animated indeterminate progress bar must not be rendered");
    await waitFor(page, () => document.querySelector("#update-message")?.textContent.includes("Установка обновления смоделирована"),
      "Web Manager did not automatically refresh to the completed installation state", 10000);
    assert.match(await page.locator("#update-log").textContent(), /dpkg начал распаковку/);
    assert.doesNotMatch(await page.locator("#update-log").textContent(), /2026-12-08T12:00:01Z/,
      "Updater journal timestamps must be rendered in the browser local time zone");
    assert.equal(await page.locator("#update-steps .update-step.done").count() > 0, true,
      "Web Manager did not mark completed updater stages in the timeline");
    assert(updateStatusPollsAfterStart >= 2, "Web Manager did not poll updater status automatically");
    assert.deepEqual(updateInstallRequests, [{ method: "POST", pathname: "/api/update/install", body: { version: "0.4.1", interface: "wlan1" } }]);
    assert.match(await page.locator("#update-result").textContent(), /Версия до обновления: 0.4.2 · Установлена версия: 0.4.1-1/);
    assert.equal(await page.locator("#update-meta").count(), 0);
    await page.locator('[data-admin-page="logs"]').click();
    await page.locator('[data-tab="overview"]').click();
    assert.equal(await page.locator("#logs-output").isVisible(), false);
    await page.locator('[data-tab="settings"]').click();
    await page.locator("#screen-toggle").click();
    await waitFor(page, () => document.querySelector("#screen-toggle")?.getAttribute("aria-pressed") === "true", "Screen toggle did not reflect the paused state");
    await page.locator("#screen-toggle").click();
    await waitFor(page, () => document.querySelector("#screen-toggle")?.getAttribute("aria-pressed") === "false", "Screen toggle did not return to the original state");
    await page.locator('[data-tab="overview"]').click();


    // In the headless E2E runtime no physical CEC adapter exists: the controls
    // must report that honestly and re-enable instead of claiming success.
    await page.locator('[data-tab="settings"]').click();
    await page.locator("#tv-show").click();
    await waitFor(page, () => document.querySelector("#toast")?.textContent.includes("native HDMI-CEC renderer is not enabled"),
      "Unavailable HDMI-CEC command was reported as successful");
    assert.equal(await page.locator("#tv-show").isEnabled(), true);
    await page.locator("#tv-return").click();
    await waitFor(page, () => document.querySelector("#toast")?.textContent.includes("native HDMI-CEC renderer is not enabled"),
      "Unavailable HDMI-CEC return was reported as successful");
    await page.locator('[data-tab="overview"]').click();

    // WPA3-SAE must expose the password field and submit the secret to the
    // transactional NetworkManager API just like WPA2-PSK.
    // Network and system controls must remain usable after the camera session ends.
    await page.locator("#logout").click();
    assert.equal(await page.locator("#login").evaluate((dialog) => dialog.open), false);
    await page.locator('[data-tab="admin"]').click();
    await page.locator('[data-admin-page="network"]').click();
    assert.equal(await page.locator('#manager-nav [data-tab="network"]').count(), 0,
      "Network must not remain in the main navigation");
    assert.equal(await page.locator("#admin-page-network").isVisible(), true,
      "Network page must be inside Administration");
    await page.locator('[data-network-view="tools"]').click();
    assert.equal(await page.locator("#network-view-tools").isVisible(), true,
      "NAT and Camera Bridge sub-view did not open");
    assert.equal(await page.locator("#network-view-connections").isVisible(), false,
      "Connection cards remained visible in the tools sub-view");
    await page.locator('[data-network-view="connections"]').click();
    await waitFor(
      page,
      () => document.querySelector("#network-devices")?.textContent.includes("Ethernet · eth0") &&
        document.querySelector("#network-devices")?.textContent.includes("Wi-Fi · Office") &&
        document.querySelector("#network-saved-profiles")?.textContent.includes("Guest"),
      "Active Ethernet/Wi-Fi connections and inactive saved Wi-Fi profiles did not load"
    );
    await page.locator('[data-network-interface="wlan0"]').click();
    await page.locator("#network-config-security").selectOption("wpa-psk");
    await page.locator("#network-config-security").selectOption("sae");
    assert.equal(await page.locator("#network-password-wrap").isVisible(), true);
    await page.locator("#network-config-password").fill("browser-wpa3-secret");
    await page.locator("#network-config-submit").click();
    await waitFor(
      page,
      () => document.querySelector("#network-transaction-id")?.value === "browser-network-transaction",
      "WPA3 network profile could not be applied without camera authorization"
    );
    assert.equal(await page.locator("#login").evaluate((dialog) => dialog.open), false,
      "Network configuration unexpectedly opened the camera-password dialog");
    assert.equal(networkApplyRequests.length, 1);
    assert.equal(networkApplyRequests[0].security, "sae");
    assert.equal(networkApplyRequests[0].password, "browser-wpa3-secret");
    assert.equal(await page.locator("#network-config-dialog").evaluate((dialog) => dialog.open), false,
      "Connection parameters dialog remained open after temporary apply");

    // Wi-Fi scan results are displayed below saved connections. New networks
    // use a focused password prompt; a rejected password must leave it open.
    await page.locator("#wifi-scan").click();
    await waitFor(page, () => document.querySelector("#wifi-networks")?.textContent.includes("NewNet"),
      "Wi-Fi scan results did not render");
    assert.equal(await page.locator("#wifi-networks .list-item").count(), 2,
      "Wi-Fi scan should show one row per SSID");
    await page.locator('[data-wifi-ssid="NewNet"]').click();
    assert.equal(await page.locator("#wifi-connect-dialog").evaluate((dialog) => dialog.open), true);
    await page.locator("#wifi-connect-password").fill("wrong-password");
    await page.locator("#wifi-connect-submit").click();
    await waitFor(page, () => document.querySelector("#wifi-connect-error")?.textContent.includes("Неверный пароль"),
      "Wi-Fi authentication error was not shown");
    assert.equal(await page.locator("#wifi-connect-dialog").evaluate((dialog) => dialog.open), true,
      "Wi-Fi password dialog closed after rejected credentials");
    await page.locator("#wifi-connect-password").fill("correct-network-secret");
    await page.locator("#wifi-connect-visibility").click();
    assert.equal(await page.locator("#wifi-connect-password").getAttribute("type"), "text",
      "Wi-Fi password visibility toggle did not reveal the password");
    await page.locator("#wifi-connect-visibility").click();
    assert.equal(await page.locator("#wifi-connect-password").getAttribute("type"), "password",
      "Wi-Fi password visibility toggle did not hide the password");
    await page.locator("#wifi-connect-submit").click();
    await waitFor(page, () => document.querySelector("#wifi-connect-dialog")?.open === false,
      "Wi-Fi password dialog did not close after successful connection");
    assert.equal(networkApplyRequests.length, 3);
    assert.equal(networkApplyRequests[2].ssid, "NewNet");
    assert.equal(networkApplyRequests[2].password, "correct-network-secret");

    // Physical display power remains available without the camera configuration session.
    await page.locator('[data-tab="settings"]').click();
    assert.equal(await page.locator("#monitor-power-toggle").textContent(), "Выключить дисплей");
    await page.locator("#monitor-power-toggle").click();
    await waitFor(page, () => document.querySelector("#monitor-power-toggle")?.textContent === "Включить дисплей",
      "Physical display toggle did not show the off state");
    assert.equal(await page.locator("#monitor-power-toggle").getAttribute("aria-pressed"), "true");
    await page.locator("#monitor-power-toggle").click();
    await waitFor(page, () => document.querySelector("#monitor-power-toggle")?.textContent === "Выключить дисплей",
      "Physical display toggle did not return to the on state");

    // Camera Bridge preflight is explicit, MAC-bound and read-only. It must not
    // silently select wlan0 or mutate any NetworkManager profile.
    // Expose the second connected uplink before opening the Network tab so the
    // bridge selector receives the same inventory as the updater multi-uplink test.
    networkHasSecondUplink = true;
    await page.locator('[data-tab="admin"]').click();
    await page.locator('[data-admin-page="network"]').click();
    await page.locator('[data-network-view="tools"]').click();
    await page.locator("#bridge-camera-interface").selectOption("eth0");
    await page.locator("#bridge-uplink-interface").selectOption("wlan1");
    assert.equal(await page.locator("#bridge-camera-mac").inputValue(), "02:00:00:00:50:01");
    assert.equal(await page.locator("#bridge-uplink-mac").inputValue(), "02:00:00:00:50:02");
    await page.locator("#bridge-uplink-gateway").fill("192.168.1.1");
    await page.locator("#camera-bridge-form").locator("button[type='submit']").click();
    await waitFor(
      page,
      () => document.querySelector("#bridge-result")?.textContent.includes("Проверка пройдена"),
      "Camera Bridge preflight did not report success"
    );
    assert.equal(cameraBridgeValidationRequests.length, 1);
    assert.equal(cameraBridgeValidationRequests[0].camera_interface, "eth0");
    assert.equal(cameraBridgeValidationRequests[0].camera_mac, "02:00:00:00:50:01");
    assert.equal(cameraBridgeValidationRequests[0].uplink_interface, "wlan1");
    assert.equal(cameraBridgeValidationRequests[0].uplink_mac, "02:00:00:00:50:02");
    assert.equal(cameraBridgeValidationRequests[0].camera_address, "192.168.50.1");
    assert.equal(cameraBridgeValidationRequests[0].pool_start, "192.168.50.100");
    assert.equal(cameraBridgeValidationRequests[0].pool_end, "192.168.50.150");
    assert.equal(await page.locator("#bridge-apply").isEnabled(), true);
    await page.locator("#bridge-apply").click();
    await waitFor(page, () => document.querySelector("#bridge-transaction")?.hidden === false,
      "Camera Bridge activation did not expose confirmation details");
    assert.equal(cameraBridgeApplyRequests.length, 1);
    assert.equal(cameraBridgeApplyRequests[0].camera_interface, "eth0");
    assert.equal(await page.locator("#bridge-transaction-id").inputValue(), "browser-camera-bridge-transaction");
    await page.locator("#bridge-confirm").click();
    await waitFor(page, () => document.querySelector("#bridge-transaction")?.hidden === true,
      "Camera Bridge confirmation did not complete");
    assert.equal(cameraBridgeConfirmRequests.length, 1);
    assert.equal(cameraBridgeConfirmRequests[0].transaction_id, "browser-camera-bridge-transaction");
    assert.equal(cameraBridgeConfirmRequests[0].token, "browser-camera-bridge-token");
    assert.equal(await page.locator("#bridge-deactivate").isVisible(), true);
    assert.equal(await page.locator("#network-transaction-id").inputValue(), "browser-network-transaction");

    // Confirmed bridge state must survive a Manager reload and remain deactivatable.
    await page.reload({ waitUntil: "domcontentloaded" });
    await waitFor(page, () => document.querySelector("#connection")?.textContent === "Подключено",
      "Manager did not reconnect after reload");
    await page.locator('[data-tab="admin"]').click();
    await page.locator('[data-admin-page="network"]').click();
    await page.locator('[data-network-view="tools"]').click();
    await waitFor(page, () => document.querySelector("#network-devices")?.textContent.includes("192.168.1.20"),
      "Active Wi-Fi connection IP address was not displayed");
    const networkPresentation = await page.evaluate(() => ({
      devices: document.querySelector("#network-devices").textContent,
      savedProfiles: document.querySelector("#network-saved-profiles").textContent,
      discoveryOptions: Array.from(document.querySelectorAll("#discovery-interface option"))
        .map((option) => ({ value: option.value, label: option.textContent }))
    }));
    assert(!(networkPresentation.devices + networkPresentation.savedProfiles).includes("/24"),
      "Network device IP should not expose the subnet mask");
    assert(!networkPresentation.devices.includes("lo"),
      "Loopback must not appear in the user-facing network inventory");
    assert(!networkPresentation.discoveryOptions.some((option) => option.value === "lo"),
      "Loopback must not be selectable for camera discovery");
    assert(!networkPresentation.discoveryOptions.some((option) => option.label.includes("/24")),
      "Discovery interface labels should display plain IP addresses");
    await waitFor(page, () => document.querySelector("#bridge-deactivate")?.hidden === false,
      "Confirmed Camera Bridge state was not restored in Manager");
    await page.locator("#bridge-deactivate").click();
    await waitFor(page, () => document.querySelector("#bridge-deactivate")?.hidden === true,
      "Camera Bridge deactivation did not complete");
    assert.equal(cameraBridgeDeactivateRequests.length, 1);

    // After first-run login, the wall and Manager remain available without repeated password prompts.
    await page.locator('[data-tab="cameras"]').click();
    await page.locator("#camera-add-toggle").click();
    assert.equal(await page.locator("#camera-id").isEditable(), false, "camera ID must be read-only");
    assert.equal(await page.locator("#camera-name").isEditable(), true, "camera display name must be editable");
    const generatedCameraId = await page.locator("#camera-id").inputValue();
    assert.match(generatedCameraId, /^cam_[0-9a-f]{32}$/, "camera ID must be generated before saving");
    await page.locator("#camera-name").fill("browser_cam");
    await page.locator("#camera-url").fill(
      "rtsp://127.0.0.1:8554/e2e?username=viewer&password=browser-secret&channel=1"
    );
    await page.locator("#camera-submit").click();
    await waitFor(page, () => document.querySelector("#login")?.open === true,
      "Camera creation did not request the master password after session logout");
    await page.locator("#master-password").fill(masterPassword);
    await page.locator("#auth-submit").click();
    await waitFor(
      page,
      () => document.querySelector("#camera-list")?.textContent.includes("browser_cam")
        && document.querySelector("#camera-form").hidden,
      "Camera creation did not complete after camera-specific authorization"
    );
    assert.equal(await page.locator("#login").isVisible(), false);
    const browserCamera = await page.evaluate(async () =>
      (await (await fetch("/api/cameras")).json()).find((camera) => camera.name === "browser_cam"));
    const browserCameraId = browserCamera.id;
    assert.equal(browserCameraId, generatedCameraId,
      "the generated camera ID shown in the form must be the persisted ID");

    // The camera card exposes a persistent enable/disable control and the
    // action releases/restarts the stream through the existing API handler.
    const cameraToggle = page.locator('button.camera-toggle[data-id="' + browserCameraId + '"]');
    assert.equal(await cameraToggle.textContent(), "Отключить");
    await cameraToggle.click();
    await waitFor(page, async () => {
      const current = (await (await fetch("/api/cameras")).json()).find((camera) => camera.id === browserCameraId);
      return current && current.enabled === false
        && document.querySelector('button.camera-toggle[data-id="' + browserCameraId + '"]')?.textContent === "Включить";
    }, "Camera disable action did not persist or update its button");
    await page.locator('button.camera-toggle[data-id="' + browserCameraId + '"]').click();
    await waitFor(page, async () => {
      const current = (await (await fetch("/api/cameras")).json()).find((camera) => camera.id === browserCameraId);
      return current && current.enabled !== false
        && document.querySelector('button.camera-toggle[data-id="' + browserCameraId + '"]')?.textContent === "Отключить";
    }, "Camera enable action did not persist or update its button");

    // Password changes must work from the Manager UI and preserve the current session.
    await page.locator('[data-tab="admin"]').click();
    await page.locator("#settings-open").click();
    await waitFor(page, () => document.querySelector("#settings-dialog")?.open === true,
      "Settings dialog did not open from the admin navigation");
    await page.locator("#password-change-open").click();
    await waitFor(page, () => document.querySelector("#password-change-dialog")?.open === true,
      "Password change dialog did not open from Settings");
    assert.equal(await page.locator("#password-change-dialog h2").textContent(), "Смена пароля WEB");
    assert.equal(await page.locator("#admin-page-logs > .panel").count(), 1,
      "The WallVision log page must contain only the log panel");
    const passwordInputWidths = await page.locator("#password-change-dialog input").evaluateAll((nodes) =>
      nodes.map((node) => node.getBoundingClientRect().width));
    assert(passwordInputWidths.every((width) => width <= 190),
      "Password fields must be no wider than 5 cm");
    const rotatedMasterPassword = "browser-e2e-rotated-master-password-2026";
    await page.locator("#master-password-current").fill(masterPassword);
    await page.locator("#master-password-new").fill(rotatedMasterPassword);
    await page.locator("#master-password-confirm").fill(rotatedMasterPassword);
    await page.locator("#master-password-change-form button[type=submit]").click();
    await waitFor(page, () =>
      document.querySelector("#master-password-change-message")?.textContent.includes("Пароль WEB изменён"),
      "Web Manager did not complete the master-password change");
    await waitFor(page, () => document.querySelector("#password-change-dialog")?.open === false,
      "Password change dialog did not close after a successful password update");
    masterPassword = rotatedMasterPassword;
    assert.equal(await page.locator("#logout").textContent(), "Завершить сеанс настройки",
      "password change must preserve the current camera-configuration session");
    await page.locator('[data-tab="cameras"]').click();

    // Snapshot responses must render an image in the camera card, not only a toast.
    const snapshotPng = Buffer.from(
      "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+/rZ8AAAAASUVORK5CYII=",
      "base64"
    );
    await page.route("**/api/cameras/yard/snapshot", (route) => route.fulfill({
      status: 200,
      contentType: "image/png",
      body: snapshotPng
    }));
    await page.locator('button.camera-snapshot[data-name="yard"]').click();
    await waitFor(page, () => {
      const image = document.querySelector('.camera-preview[data-camera="yard"] img');
      return image && image.complete && image.naturalWidth === 1;
    }, "Camera snapshot was acknowledged but no visible image was rendered");
    assert.equal(await page.locator('.camera-preview[data-camera="yard"] img').getAttribute("title"),
      "Нажмите, чтобы открыть снимок в полном размере");
    await page.unroute("**/api/cameras/yard/snapshot");

    // The panel editor is visual: technical ID is generated, layout is selected,
    // and each cell is assigned directly from the existing camera list.
    await page.locator('[data-tab="panels"]').click();
    assert.equal(await page.locator("#panel-list-view").isVisible(), true);
    assert.equal(await page.locator("#panel-editor-view").count(), 1);
    assert.equal(await page.locator("#panel-editor-view").evaluate((dialog) => dialog.open), false);
    await page.locator("#panel-add-toggle").click();
    assert.equal(await page.locator("#panel-editor-view").evaluate((dialog) => dialog.open), true,
      "adding a panel must open a separate modal window");
    assert.equal(await page.locator("#panel-list-view").isVisible(), true,
      "the panel list must remain on the page behind the creation dialog");
    const generatedPanelId = await page.locator("#panel-id").inputValue();
    await page.route("**/api/cameras/*/snapshot", (route) => route.fulfill({
      status: 200,
      contentType: "image/jpeg",
      body: snapshotPng
    }));
    assert.match(generatedPanelId, /^panel_[a-z0-9]+$/);
    assert.equal(await page.locator("#panel-id").isEditable(), false);
    await page.locator("#panel-name").fill("Панель первого этажа");
    assert.equal(await page.locator("#panel-layout-presets button").count(), 16);
    assert.equal(await page.locator("#panel-layout-presets").getByRole("button", { name: "1×2", exact: true }).count(), 0);
    await page.locator("#panel-layout-presets").getByRole("button", { name: "2×2", exact: true }).click();
    await page.locator("#panel-visual-grid .panel-camera-cell").nth(0).click();
    await waitFor(page, () => {
      const images = Array.from(document.querySelectorAll("dialog.camera-picker .camera-picker-preview img"));
      return images.length === 3 && images.every((image) => {
        const previewWidth = image.getBoundingClientRect().width;
        const buttonWidth = image.parentElement.getBoundingClientRect().width;
        const ratio = previewWidth / buttonWidth;
        return image.complete && image.naturalWidth === 1 && buttonWidth > 0 && ratio >= 0.22 && ratio <= 0.28;
      });
    }, "Camera picker did not load and lay out its preview images");
    const pickerPreviewRatios = await page.locator("dialog.camera-picker .camera-picker-preview img").evaluateAll((images) =>
      images.map((image) => image.getBoundingClientRect().width / image.parentElement.getBoundingClientRect().width));
    assert.ok(pickerPreviewRatios.length > 0 && pickerPreviewRatios.every((ratio) => ratio >= 0.22 && ratio <= 0.28),
      `Camera picker thumbnails should be one quarter of their previous width; got ${pickerPreviewRatios.map((ratio) => `${(ratio * 100).toFixed(1)}%`).join(", ")}`);
    await page.locator("dialog.camera-picker tbody tr").filter({ hasText: "yard" }).locator("td").nth(1).click();
    await page.getByRole("button", { name: "1 ячейка · 1×1" }).click();
    await page.locator("#panel-visual-grid .panel-camera-cell").nth(1).click();
    await page.locator("dialog.camera-picker tbody tr").filter({ hasText: "browser_cam" }).locator("td").nth(1).click();
    await page.getByRole("button", { name: "1 ячейка · 1×1" }).click();
    await page.unroute("**/api/cameras/*/snapshot");
    await page.locator("#panel-submit").click();
    await waitFor(
      page,
      () => !document.querySelector("#panel-editor-view").open
        && document.querySelector("#panel-list")?.textContent.includes("Панель первого этажа"),
      "Visual panel with selected cameras was not saved"
    );
    const savedPanel = await page.evaluate(async (id) => {
      const response = await fetch("/api/panels/" + encodeURIComponent(id));
      return response.json();
    }, generatedPanelId);
    assert.equal(savedPanel.name, "Панель первого этажа");
    assert.equal(savedPanel.viewports.length, 2);
    assert.deepEqual(savedPanel.viewports.map((viewport) => viewport.feeds[0]).sort(), [browserCameraId, "yard"]);
    await page.locator("button.panel-edit[data-id='" + generatedPanelId + "']").click();
    await waitFor(page, () => document.querySelector("#panel-editor-view").open,
      "Panel edit dialog did not open");
    assert.equal(await page.locator("#panel-name").inputValue(), "Панель первого этажа");
    assert.equal(await page.locator("#panel-layout-presets .panel-preset.active").textContent(), "2×2");
    // Editing a legacy viewport with multiple rotation feeds must not discard
    // its secondary feeds when the visual editor is saved.
    await page.evaluate(async ({ id, cameraId }) => {
      const response = await fetch("/api/panels/" + encodeURIComponent(id));
      const panel = await response.json();
      panel.viewports[0].feeds = ["yard", cameraId];
      const update = await fetch("/api/panels/" + encodeURIComponent(id), {
        method: "PUT",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(panel)
      });
      if (!update.ok) throw new Error("Could not prepare multi-feed panel fixture");
    }, { id: generatedPanelId, cameraId: browserCameraId });
    // Return to the panel list before reopening the editor with the updated legacy fixture.
    await page.locator("#panel-cancel").click();
    await page.locator("button.panel-edit[data-id='" + generatedPanelId + "']").click();
    await waitFor(page, () => document.querySelector("#panel-editor-view").open);
    await page.locator("#panel-submit").click();
    await waitFor(page, () => !document.querySelector("#panel-editor-view").open,
      "Visual editor did not save edited multi-feed panel");
    const preservedPanel = await page.evaluate(async (id) => {
      const response = await fetch("/api/panels/" + encodeURIComponent(id));
      return response.json();
    }, generatedPanelId);
    assert.deepEqual(preservedPanel.viewports[0].feeds, ["yard", browserCameraId],
      "Visual editor discarded secondary rotation feeds");

    // Release browser_cam from the panel before testing camera deletion; the API
    // correctly protects cameras that are still referenced by a panel.
    await page.evaluate(async ({ id, cameraId }) => {
      const response = await fetch("/api/panels/" + encodeURIComponent(id));
      const panel = await response.json();
      const releasedSlots = panel.viewports
        .filter((viewport) => (viewport.feeds || []).includes(cameraId))
        .filter((viewport) => (viewport.feeds || []).filter((camera) => camera !== cameraId).length === 0)
        .map((viewport) => viewport.slot);
      panel.viewports = panel.viewports
        .map((viewport) => ({
          ...viewport,
          feeds: (viewport.feeds || []).filter((camera) => camera !== cameraId)
        }))
        .filter((viewport) => viewport.feeds.length > 0);
      panel.layout = panel.layout.split("\n").map((row) =>
        row.split(/\s+/).map((slot) => releasedSlots.includes(slot) ? "." : slot).join(" ")
      ).join("\n");
      const update = await fetch("/api/panels/" + encodeURIComponent(id), {
        method: "PUT",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(panel)
      });
      if (!update.ok) throw new Error("Could not release camera from panel fixture: " +
        update.status + " " + await update.text());
    }, { id: generatedPanelId, cameraId: browserCameraId });

    // Query-string credentials are masked in the editor and retained on an unchanged edit.
    // The panel editor is a separate tab, so return to Cameras before opening its edit control.
    await page.locator('[data-tab="cameras"]').click();
    await page.locator('button.camera-edit[data-name="' + browserCameraId + '"]').click();
    await waitFor(
      page,
      () => !document.querySelector("#camera-form").hidden
        && document.querySelector("#camera-url").value.includes("rtsp://"),
      "Camera edit form did not load"
    );
    assert.equal(await page.locator("#camera-id").inputValue(), browserCameraId);
    assert.equal(await page.locator("#camera-id").isEditable(), false);
    assert.equal(await page.locator("#camera-name").isEditable(), true);
    let maskedUrl = await page.locator("#camera-url").inputValue();
    assert(maskedUrl.includes("username=••••••"), "query username was not masked: " + maskedUrl);
    assert(maskedUrl.includes("password=••••••"), "query password was not masked: " + maskedUrl);
    assert(!maskedUrl.includes("browser-secret"));
    await page.locator("#camera-url").fill(maskedUrl.replace("channel=1", "channel=2"));
    await page.locator("#camera-submit").click();
    await waitFor(page, () => document.querySelector("#camera-form").hidden, "Camera edit did not complete");
    await page.locator('button.camera-edit[data-name="' + browserCameraId + '"]').click();
    await waitFor(
      page,
      () => !document.querySelector("#camera-form").hidden
        && document.querySelector("#camera-url").value.includes("rtsp://"),
      "Edited camera form did not reload"
    );
    maskedUrl = await page.locator("#camera-url").inputValue();
    assert(maskedUrl.includes("channel=2"));
    assert(maskedUrl.includes("password=••••••"));
    await page.locator("#camera-cancel").click();

    // The session survives a browser reload; ending it does not hide the read-only Manager.
    await page.reload({ waitUntil: "domcontentloaded" });
    await waitFor(
      page,
      () => document.querySelector("#connection")?.textContent === "Подключено",
      "Manager did not reconnect after reload"
    );
    assert.equal(await page.locator("#login").evaluate((dialog) => dialog.open), false);
    await page.locator("#logout").click();
    assert.equal(await page.locator("#manager").isVisible(), true,
      "Ending the camera session must not hide the Manager");
    assert.equal(await page.locator("#login").evaluate((dialog) => dialog.open), false);
    await page.locator("#logout").click();
    await waitFor(page, () => document.querySelector("#login")?.open === true,
      "Camera configuration action did not reopen the password dialog");
    await page.locator("#master-password").fill(masterPassword);
    assert.equal(await page.locator("#master-password").getAttribute("autocomplete"), "current-password");
    await page.locator("#auth-submit").click();
    await waitFor(page, () => document.querySelector("#login")?.open === false,
      "Login after logout did not restore the camera session");

    // Backup export is available inside the authenticated Web Manager session.
    await page.locator('[data-tab="settings"]').click();
    await page.locator("#backup-export-passphrase").fill(backupPassphrase);
    const downloadPromise = page.waitForEvent("download");
    await page.locator("#backup-export-form button[type='submit']").click();
    const download = await downloadPromise;
    await download.saveAs(backupPath);
    const archive = fs.readFileSync(backupPath);
    assert(archive.subarray(0, 8).equals(Buffer.from("WVBACK1\0")));
    assert.equal(await page.locator("#backup-export-passphrase").inputValue(), "");

    // Panel configuration is available without the camera password. Remove the test panel,
    // then end the session and verify that deleting a camera requests the password.
    await page.locator('[data-tab="panels"]').click();
    const panelRemoval = await page.evaluate(async (id) => {
      const response = await fetch("/api/panels/" + encodeURIComponent(id), { method: "DELETE" });
      return { status: response.status, body: await response.text() };
    }, generatedPanelId);
    assert.equal(panelRemoval.status, 200,
      "Test panel could not be removed without camera login: " + panelRemoval.body);

    await page.locator("#logout").click();
    await page.locator('[data-tab="cameras"]').click();
    await page.locator('button.camera-delete[data-name="' + browserCameraId + '"]').click();
    await waitFor(page, () => document.querySelector("#login")?.open === true,
      "Deleting a camera did not request the master password");
    await page.locator("#master-password").fill(masterPassword);
    await page.locator("#auth-submit").click();
    await waitFor(
      page,
      () => !document.querySelector("#camera-list")?.textContent.includes("browser_cam"),
      "Camera deletion did not complete after camera-specific authorization"
    );

    // Restore is also authenticated and writes encrypted camera credentials back to disk.
    await page.locator('[data-tab="settings"]').click();
    await page.locator("#backup-file").setInputFiles(backupPath);
    await page.locator("#backup-restore-passphrase").fill(backupPassphrase);
    await page.locator("#backup-restore-form button[type='submit']").click();
    await waitFor(
      page,
      () => document.querySelector("#backup-message")?.textContent.includes("Конфигурация восстановлена"),
      "Backup restore did not complete",
      20000
    );
    assert.equal(await page.locator("#login").isVisible(), false);
    assert.equal(await page.locator("#backup-restore-passphrase").inputValue(), "");
    const restoredConfig = fs.readFileSync(configPath, "utf8");
    assert(restoredConfig.includes("browser_cam"));
    assert(restoredConfig.includes("wv1:"));
    assert(!restoredConfig.includes("browser-secret"));

    // The NVR discovery endpoint rejects public targets before making any network request.
    await page.locator('[data-tab="discovery"]').click();
    await page.locator("#nvr-host").fill("8.8.8.8");
    await page.locator("#nvr-discover").click();
    await waitFor(
      page,
      () => document.querySelector("#nvr-status")?.textContent.includes("private or link-local"),
      "Public NVR target was not rejected"
    );

    // Manual Hikvision and Dahua RTSP templates encode credentials before camera creation.
    await page.locator(".nvr-panel details summary").click();
    await page.locator("#nvr-host").fill("192.168.50.10");
    await page.locator("#nvr-rtsp-port").fill("554");
    await page.locator("#nvr-username").fill("admin");
    await page.locator("#nvr-password").fill("p@ss:word");
    await page.locator("#nvr-manual-vendor").selectOption("dahua");
    await page.locator("#nvr-manual-channel").fill("2");
    await page.locator("#nvr-manual-add").click();
    await page.locator('[data-tab="cameras"]').click();
    await waitFor(
      page,
      () => !document.querySelector("#camera-form").hidden
        && document.querySelector("#camera-url").value.startsWith("rtsp://"),
      "Dahua manual RTSP URL was not inserted"
    );
    assert.equal(
      await page.locator("#camera-url").inputValue(),
      "rtsp://admin:p%40ss%3Aword@192.168.50.10:554/cam/realmonitor?channel=2&subtype=1"
    );
    assert.equal(
      await page.locator("#camera-fullscreen").inputValue(),
      "rtsp://admin:p%40ss%3Aword@192.168.50.10:554/cam/realmonitor?channel=2&subtype=0",
      "Manual NVR import must attach the main stream for fullscreen"
    );
    await page.locator("#camera-cancel").click();
    await page.locator('[data-tab="discovery"]').click();
    await page.locator("#nvr-manual-vendor").selectOption("hikvision");
    await page.locator("#nvr-manual-channel").fill("1");
    await page.locator("#nvr-manual-add").click();
    await page.locator('[data-tab="cameras"]').click();
    await waitFor(
      page,
      () => !document.querySelector("#camera-form").hidden
        && document.querySelector("#camera-url").value.startsWith("rtsp://"),
      "Hikvision manual RTSP URL was not inserted"
    );
    assert.equal(
      await page.locator("#camera-url").inputValue(),
      "rtsp://admin:p%40ss%3Aword@192.168.50.10:554/Streaming/Channels/102"
    );
    assert.equal(
      await page.locator("#camera-fullscreen").inputValue(),
      "rtsp://admin:p%40ss%3Aword@192.168.50.10:554/Streaming/Channels/101",
      "Manual Hikvision import must attach the main stream for fullscreen"
    );
    await page.locator("#camera-cancel").click();

    // Discovered NVR channels retain their recorder-provided name and both stream paths.
    await page.locator('[data-tab="discovery"]').click();
    await page.locator("#nvr-host").fill("192.168.50.20");
    await page.locator("#nvr-username").fill("admin");
    await page.locator("#nvr-password").fill("nvr-secret");
    await page.locator("#nvr-discover").click();
    await waitFor(page, () => document.querySelector("#nvr-channel-list")?.textContent.includes("8-2"),
      "NVR discovery did not render the recorder channel name");
    assert.match(await page.locator("#nvr-status").textContent(), /оба доступных потока/,
      "NVR discovery status still asks users to choose one stream");
    await page.locator(".nvr-add-stream").click();
    await page.locator('[data-tab="cameras"]').click();
    await waitFor(page, () => !document.querySelector("#camera-form").hidden
      && document.querySelector("#camera-name").value === "8-2",
      "NVR channel name was not prefilled into the camera name");
    assert.equal(await page.locator("#camera-url").inputValue(),
      "rtsp://admin:nvr-secret@192.168.50.20:554/Streaming/Channels/202");
    assert.equal(await page.locator("#camera-fullscreen").inputValue(),
      "rtsp://admin:nvr-secret@192.168.50.20:554/Streaming/Channels/201");
    await page.locator("#camera-submit").click();
    await waitFor(page, () => document.querySelector("#camera-list")?.textContent.includes("8-2"),
      "NVR channel was not saved with its source name");
    const savedNvrCamera = await page.evaluate(async () =>
      (await (await fetch("/api/cameras")).json()).find((camera) => camera.name === "8-2"));
    assert.equal(savedNvrCamera.url, "rtsp://••••••@192.168.50.20:554/Streaming/Channels/202",
      "Camera API must redact RTSP credentials in the grid stream URL");
    assert.equal(savedNvrCamera.fullscreen_url, "rtsp://••••••@192.168.50.20:554/Streaming/Channels/201",
      "Camera API must redact RTSP credentials in the fullscreen stream URL");

    // RTSP scan results transfer a suggested path into the camera editor
    // without guessing credentials or embedding a password in the URI.
    await page.locator('[data-tab="discovery"]').click();
    await waitFor(page, () => document.querySelector('#discovery-interface option[value="wlan0"]') !== null,
      "Discovery did not load the connected Wi-Fi adapter");
    await page.locator("#discovery-interface").selectOption("wlan0");
    await waitFor(page, () => document.querySelector("#discovery-subnet")?.value === "192.168.1.0/24",
      "Primary discovery subnet was not derived from the selected network adapter");
    assert.equal(await page.locator("#discovery-interface option").first().textContent(), "Все");
    assert.equal(await page.locator("#discovery-additional-cidrs").inputValue(), "");
    await page.locator("#discover-all").click();
    await waitFor(page, () => document.querySelector("#discovery-rtsp-pending")?.textContent.includes("192.168.1.30")
      || document.querySelector("#discovery-status")?.textContent.startsWith("Поиск не выполнен"),
      "Combined discovery did not finish: " + await page.locator("#discovery-status").textContent() +
        " · RTSP requests: " + rtspDiscoveryRequests.length);
    assert((await page.locator("#discovery-rtsp-pending").textContent()).includes("192.168.1.30"),
      "RTSP result table did not contain the discovered camera");
    assert.equal(await page.locator(".discovery-row-status").first().textContent(), "Ожидает добавления",
      "Newly discovered camera must be marked as not added");
    await waitFor(page, () => document.querySelector("#discovery-status")?.textContent.includes("Готово"),
      "Discovery did not finish with an explicit Готово status");
    const discoveryProgressText = await page.locator("#discovery-progress").textContent();
    assert.match(discoveryProgressText, /ONVIF: 1\/1 интерфейсов/);
    assert.match(discoveryProgressText, /RTSP: завершён/);
    assert.match(discoveryProgressText, /прошло \d{2}:\d{2}/);
    assert.equal(rtspDiscoveryRequests.length, 1);
    assert.equal(rtspDiscoveryRequests[0].timeout_ms, 900);
    await page.locator(".discovery-row-profile").first().selectOption({ label: "Test camera profile · operator" });
    await page.locator(".discovery-device-select").first().check();
    assert.equal(await page.locator(".discovery-row-vendor").first().inputValue(), "hikvision",
      "ONVIF vendor discovery must preselect the Hikvision preset for the matching RTSP device");
    await page.locator("#discovery-add-selected").click();
    await waitFor(page, () => document.querySelector("#discovery-rtsp-added")?.textContent.includes("Камера 192.168.1.30"),
      "RTSP credential verification and camera import did not complete");
    assert.equal(rtspVerificationRequests.length, 1, "RTSP credential verification must run exactly once");
    const verifiedPaths = rtspVerificationRequests[0].candidates.map((candidate) => candidate.path);
    assert(verifiedPaths.includes("/Streaming/Channels/101"),
      "Hikvision main-stream preset was not added to verification candidates");
    assert(verifiedPaths.includes("/Streaming/Channels/102"),
      "Hikvision sub-stream preset was not added to verification candidates");
    await waitFor(page, () => document.querySelector("#camera-list")?.textContent.includes("Камера 192.168.1.30"),
      "Bulk camera import did not create the selected camera");
    await waitFor(page, () => document.querySelector("#discovery-rtsp-added")?.textContent.includes("Камера 192.168.1.30"),
      "Discovery result did not move the imported camera into the added-cameras table");
    assert.match(await page.locator("#discovery-rtsp-added").textContent(), /Добавлена/, 
      "Imported camera must be marked as added in the discovery table");
    const importedDiscoveryCamera = await page.evaluate(async () =>
      (await (await fetch("/api/cameras")).json()).find((camera) => camera.name === "Камера 192.168.1.30"));
    assert(importedDiscoveryCamera, "Bulk import must persist the discovered camera");
    assert.match(importedDiscoveryCamera.id, /^cam_[0-9a-f]{32}$/,
      "Newly imported cameras must receive a generated stable camera ID");
    assert.equal(importedDiscoveryCamera.url, "rtsp://••••••@192.168.1.30:554/Streaming/Channels/102",
      "Bulk import must use the detected secondary stream for grid view and keep credentials masked");
    assert.equal(importedDiscoveryCamera.fullscreen_url, "rtsp://••••••@192.168.1.30:554/Streaming/Channels/101",
      "Bulk import must use the detected main stream for fullscreen and keep credentials masked");
    const persistedWithProfile = fs.readFileSync(configPath, "utf8");
    assert(!persistedWithProfile.includes("camera-profile-secret"), "camera profile secret was stored as plaintext");

    // The added-camera table must expose an editor for the imported camera.
    // Editing must load the persisted streams without exposing saved credentials.
    await page.locator(".discovery-edit-camera").first().click();
    await page.waitForFunction((cameraId) => !document.querySelector("#camera-form").hidden
      && document.querySelector("#camera-id").value === cameraId, importedDiscoveryCamera.id,
      { timeout: 10000 }).catch(() => {
        throw new Error("Edit action did not open the imported camera in the camera editor");
      });
    assert.equal(await page.locator("#camera-url").inputValue(),
      "rtsp://••••••@192.168.1.30:554/Streaming/Channels/102");
    assert.equal(await page.locator("#camera-fullscreen").inputValue(),
      "rtsp://••••••@192.168.1.30:554/Streaming/Channels/101");
    assert.equal(page.isClosed(), false, "browser page closed after editing an imported RTSP camera: " + browserLifecycle.join("; "));

    // Mobile viewport smoke check: the navigation and Manager remain available.
    await page.setViewportSize({ width: 390, height: 844 });
    assert.equal(await page.locator("#manager").isVisible(), true);
    assert.equal(await page.locator('[data-tab="cameras"]').isVisible(), true);
    // Full factory reset is not exposed in the public login dialog. It is
    // available only in the administrator area during an active camera session.
    await page.locator("#logout").click();
    await waitFor(page, () => document.querySelector("#logout")?.textContent === "Настройка камер",
      "Camera configuration session did not finish logging out");
    assert.equal(await page.locator("#reset-panel").isVisible(), false,
      "factory reset panel remained visible after camera-session logout");
    await page.locator("#logout").click();
    await waitFor(page, () => document.querySelector("#login")?.open === true,
      "Camera password dialog did not open on demand");
    assert.equal(await page.locator("#reset-show").count(), 0,
      "factory reset must not be offered in the public login dialog");
    await page.locator("#master-password").fill(masterPassword);
    await page.locator("#auth-submit").click();
    await waitFor(page, () => document.querySelector("#login")?.open === false
      && document.querySelector("#reset-panel")?.hidden === false,
      "Factory reset panel did not become available after authentication");
    const staleSessionCookie = (await context.cookies()).find((cookie) => cookie.name === "wallvision_session");
    assert(staleSessionCookie, "authenticated browser session cookie was not created");

    await page.locator('[data-tab="admin"]').click();
    await page.locator('[data-admin-page="logs"]').click();
    await page.locator("#settings-open").click();
    await waitFor(page, () => document.querySelector("#settings-dialog")?.open === true,
      "Settings dialog did not open for administrator-only factory reset");
    assert.equal(await page.locator("#reset-panel").isVisible(), true,
      "factory reset must be visible in Settings after authentication");
    await page.locator("#reset-confirmation").fill("reset");
    await page.locator("#reset-submit").click();
    await waitFor(page, () => document.querySelector("#reset-message")?.textContent.includes("Сброс не выполнен"),
      "Factory reset accepted an incorrect confirmation phrase");
    const rejectedResetStatus = await page.evaluate(async () => (await fetch("/api/auth/status")).json());
    assert.equal(rejectedResetStatus.configured, true, "incorrect confirmation removed the master password");
    assert(fs.readFileSync(configPath, "utf8").includes("yard"),
      "incorrect confirmation changed application configuration");

    await page.locator("#reset-confirmation").fill("WV");
    await page.locator("#reset-submit").click();
    await waitFor(page, () => document.querySelector("#auth-title")?.textContent === "Создание пароля WallVision",
      "Factory reset did not return Web Manager to first-run password setup");
    const resetAuthStatus = await page.evaluate(async () => (await fetch("/api/auth/status")).json());
    assert.equal(resetAuthStatus.configured, false, "factory reset left the master password configured");
    assert.equal(resetAuthStatus.session_valid, false, "factory reset did not invalidate the old browser session");
    const staleSessionResponse = await fetch(baseUrl + "/api/cameras", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Origin: baseUrl,
        Cookie: staleSessionCookie.name + "=" + staleSessionCookie.value
      },
      body: JSON.stringify({})
    });
    assert.equal(staleSessionResponse.status, 401,
      "factory reset left the previous camera-configuration session authorized");
    const publicStatusResponse = await fetch(baseUrl + "/api/status");
    assert.equal(publicStatusResponse.status, 200,
      "factory reset incorrectly blocked read-only status without a camera session");
    assert.equal(fs.existsSync(authPath), false, "factory reset did not remove the password record");
    const resetConfig = fs.readFileSync(configPath, "utf8");
    assert(!resetConfig.includes("yard"), "factory reset retained camera/panel configuration");
    assert(!resetConfig.includes("credential_profiles"), "factory reset retained saved credential profiles");
    await page.locator("#master-password").fill("browser-e2e-after-reset-password");
    await page.locator("#auth-submit").click();
    await waitFor(page, () => document.querySelector("#connection")?.textContent === "Подключено",
      "Web Manager did not accept a new password after factory reset");
    await waitFor(page, () => document.querySelector("#camera-list")?.textContent.includes("Камеры ещё не добавлены."),
      "Factory reset did not clear the live camera list");
    assert.deepEqual(pageErrors, [], "browser reported uncaught JavaScript errors");

    console.log("Web Manager browser E2E passed");
  } finally {
    if (browser) await browser.close();
    if (server.exitCode === null && server.signalCode === null) {
      server.kill("SIGTERM");
      await Promise.race([
        new Promise((resolve) => server.once("exit", resolve)),
        sleep(3000)
      ]);
    }
    fs.rmSync(tempDir, { recursive: true, force: true });
  }
}

main().catch((error) => {
  console.error(error);
  process.exitCode = 1;
});
