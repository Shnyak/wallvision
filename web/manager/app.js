(function () {
  "use strict";
  var authConfigured = false;
  var cameraSession = false;
  var screenPaused = false;
  var pendingCameraAuthorization = null;
  var editingCamera = null;
  var editingCameraEnabled = true;
  var editingPanel = null;
  var networkDevices = [];
  var panelViewports = [];
  var panelCameraNames = [];
  var panelCameraLabels = {};
  var overviewCameras = [];
  var overviewPanels = [];
  var overviewStatus = null;
  var cameraCredentialProfiles = [];
  var idleLogoutTimer = null;
  var $ = function (id) { return document.getElementById(id); };
  var api = async function (path, options) {
    options = options || {};
    options.headers = Object.assign({}, options.headers || {});
    if (options.body && !options.headers["Content-Type"]) options.headers["Content-Type"] = "application/json";
    options.credentials = "same-origin";
    var sendRequest = async function () {
      try {
        return await fetch(path, options);
      } catch (error) {
        throw new Error("Не удалось связаться с WallVision. Проверьте подключение к устройству.\nEnglish: " + (error.message || String(error)));
      }
    };
    var response = await sendRequest();
    if (response.status === 401) {
      var method = String(options.method || "GET").toUpperCase();
      var cameraPath = path.indexOf("/api/cameras/") === 0 && path.slice("/api/cameras/".length).indexOf("/") < 0;
      var credentialPath = path.indexOf("/api/camera-credentials/") === 0
        && path.slice("/api/camera-credentials/".length).indexOf("/") < 0;
      var cameraMutation = (method === "POST" && (path === "/api/cameras" || path === "/api/cameras/bulk" || path === "/api/camera-credentials"))
        || ((method === "PUT" || method === "DELETE") && (cameraPath || credentialPath))
        || (method === "POST" && (path === "/api/backup/export" || path === "/api/backup/restore"));
      if (cameraMutation) {
        cameraSession = false;
        if (!(await ensureCameraAuthorization())) throw new Error("Для изменения камер требуется пароль.");
        response = await sendRequest();
      }
    }
    var type = response.headers.get("content-type") || "";
    var body = type.indexOf("application/json") >= 0 ? await response.json() : await response.text();
    if (!response.ok) {
      var englishError = (body && body.error) || (body && body.message) || ("HTTP " + response.status);
      var russianError = body && body.error_ru;
      throw new Error(russianError ? russianError + "\nEnglish: " + englishError : "Ошибка запроса. Подробности (English): " + englishError);
    }
    return body;
  };
  var toast = function (message, isError) {
    var host = $("toast");
    host.replaceChildren();
    var text = document.createElement("span");
    text.textContent = message;
    host.appendChild(text);
    if (isError) {
      var copy = document.createElement("button");
      copy.type = "button";
      copy.className = "toast-copy secondary";
      copy.textContent = "Копировать";
      copy.addEventListener("click", async function () {
        try {
          await navigator.clipboard.writeText(message);
          copy.textContent = "Скопировано";
        } catch (_) {
          var area = document.createElement("textarea");
          area.value = message;
          area.style.position = "fixed";
          area.style.opacity = "0";
          document.body.appendChild(area);
          area.select();
          try { document.execCommand("copy"); copy.textContent = "Скопировано"; }
          finally { area.remove(); }
        }
      });
      host.appendChild(copy);
    }
    host.className = "toast show" + (isError ? " error-toast" : "");
    window.setTimeout(function () { host.className = "toast"; }, isError ? 15000 : 3500);
  };
  var showError = function (id, error) { $(id).textContent = error.message || String(error); };
  var formatNetworkAddress = function (value) { return String(value || "").replace(/\/\d{1,3}$/, ""); };
  var applyRtspCredentials = function (rawUrl, username, password) {
    if (!username && !password) return rawUrl;
    var parsed = new URL(rawUrl);
    if (parsed.protocol !== "rtsp:" && parsed.protocol !== "rtspt:") throw new Error("Укажите корректный RTSP URL.");
    parsed.username = username;
    parsed.password = password;
    return parsed.toString();
  };
  var connect = async function () {
    $("manager").hidden = false;
    $("manager-nav").hidden = false;
    $("logout").hidden = false;
    $("logout").textContent = cameraSession ? "Завершить сеанс настройки" : "Настройка камер";
    $("reset-panel").hidden = !cameraSession;
    $("connection").textContent = "Подключено";
    $("connection").classList.add("online");
    armIdleLogout();
    await refreshAll();
  };
  var configureCameraAuthPrompt = function () {
    $("master-password").value = "";
    $("master-password").type = "password";
    $("password-visibility").classList.add("is-hidden");
    $("password-visibility").setAttribute("aria-label", "Показать пароль");
    $("password-visibility").setAttribute("aria-pressed", "false");
    $("login-form").hidden = false;
    $("login-error").textContent = "";
    $("master-password").autocomplete = authConfigured ? "current-password" : "new-password";
    $("master-password").minLength = authConfigured ? 6 : 12;
    $("auth-title").textContent = authConfigured ? "Вход в WallVision" : "Создание пароля WallVision";
    $("auth-description").textContent = authConfigured
      ? "Введите пароль"
      : "Придумайте пароль длиной не менее 12 символов. Используйте английскую раскладку. Браузер сможет сохранить его для следующих входов.";
    $("auth-submit").textContent = authConfigured ? "Войти" : "Создать пароль";
    if (!$("login").open) $("login").showModal();
  };
  var ensureCameraAuthorization = function () {
    if (cameraSession) return Promise.resolve(true);
    if (pendingCameraAuthorization) return pendingCameraAuthorization;
    configureCameraAuthPrompt();
    pendingCameraAuthorization = new Promise(function (resolve) {
      window.resolveCameraAuthorization = resolve;
    });
    return pendingCameraAuthorization;
  };
  var initializeAuth = async function () {
    try {
      var response = await fetch("/api/auth/status", { credentials: "same-origin" });
      var status = await response.json();
      authConfigured = !!status.configured;
      cameraSession = !!status.session_valid;
      await connect();
    } catch (error) {
      $("manager").hidden = true;
      $("connection").textContent = "Нет связи";
      showError("login-error", new Error("Не удалось проверить авторизацию WallVision. Проверьте подключение к устройству.\nEnglish: " + (error.message || String(error))));
    }
  };
  $("password-visibility").addEventListener("click", function () {
    var visible = $("master-password").type === "password";
    $("master-password").type = visible ? "text" : "password";
    $("password-visibility").classList.toggle("is-hidden", !visible);
    $("password-visibility").setAttribute("aria-label", visible ? "Скрыть пароль" : "Показать пароль");
    $("password-visibility").setAttribute("aria-pressed", visible ? "true" : "false");
    $("master-password").focus();
  });
  $("reset-form").addEventListener("submit", async function (event) {
    event.preventDefault();
    if (!cameraSession) {
      $("reset-message").textContent = "Для полного сброса требуется активный сеанс настройки камер.";
      return;
    }
    var button = $("reset-submit");
    button.disabled = true;
    $("reset-message").textContent = "";
    try {
      var response = await fetch("/api/auth/reset", {
        method: "POST",
        credentials: "same-origin",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ confirmation: $("reset-confirmation").value })
      });
      var result = await response.json();
      if (!response.ok) throw new Error(result.error_ru || result.error || ("HTTP " + response.status));
      cameraSession = false;
      authConfigured = false;
      if (idleLogoutTimer) window.clearTimeout(idleLogoutTimer);
      idleLogoutTimer = null;
      $("reset-panel").hidden = true;
      configureCameraAuthPrompt();
      $("login-error").textContent = "Настройки WallVision сброшены. Создайте новый пароль.";
    } catch (error) {
      $("reset-message").textContent = "Сброс не выполнен: " + (error.message || String(error));
    } finally {
      button.disabled = false;
    }
  });
  var armIdleLogout = function () {
    if (idleLogoutTimer) window.clearTimeout(idleLogoutTimer);
    if (!cameraSession) return;
    idleLogoutTimer = window.setTimeout(function () { logout(true); }, 60 * 60 * 1000);
  };
  var logout = async function (automatic) {
    if (idleLogoutTimer) window.clearTimeout(idleLogoutTimer);
    idleLogoutTimer = null;
    try { await fetch("/api/auth/logout", { method: "POST", credentials: "same-origin" }); } catch (_) {}
    cameraSession = false;
    $("logout").hidden = false;
    $("logout").textContent = "Настройка камер";
    $("reset-panel").hidden = true;
    if (automatic) toast("Сеанс настройки камер завершён. Просмотр и управление WallVision продолжают работать.");
    else toast("Сеанс настройки камер завершён.");
  };
  var loadCameraCredentials = async function () {
    var profiles = await api("/api/camera-credentials");
    cameraCredentialProfiles = profiles || [];
    var options = '<option value="">Не использовать набор</option>' + cameraCredentialProfiles.map(function (profile) {
      return '<option value="' + escapeAttr(profile.id) + '">' + escapeHtml(profile.name + (profile.username ? " · " + profile.username : "")) + '</option>';
    }).join("");
    ["camera-credential-profile", "nvr-credential-profile", "discovery-credential-profile"].forEach(function (id) {
      var select = $(id);
      if (!select) return;
      var previous = select.value;
      select.innerHTML = options;
      if (cameraCredentialProfiles.some(function (profile) { return profile.id === previous; })) select.value = previous;
    });
    $("camera-credential-list").innerHTML = cameraCredentialProfiles.map(function (profile) {
      return '<article class="list-item"><div><strong>' + escapeHtml(profile.name) + '</strong><small>Логин: ' +
        escapeHtml(profile.username || "не задан") + ' · пароль хранится зашифрованным</small></div><div class="actions">' +
        '<button type="button" class="secondary credential-use" data-id="' + escapeAttr(profile.id) + '">Использовать</button>' +
        '<button type="button" class="danger credential-delete" data-id="' + escapeAttr(profile.id) + '">Удалить</button></div></article>';
    }).join("") || '<p class="muted">Сохранённых наборов пока нет.</p>';
    return cameraCredentialProfiles;
  };
  var applyCredentialProfile = async function (id, target) {
    if (!id) return;
    try {
      var profile = cameraCredentialProfiles.find(function (item) { return item.id === id; });
      if (!profile) profile = await api("/api/camera-credentials/" + encodeURIComponent(id));
      var usernameId = target === "nvr" ? "nvr-username" : "camera-username";
      var passwordId = target === "nvr" ? "nvr-password" : "camera-password";
      $(usernameId).value = profile.username || "";
      $(passwordId).value = "";
      toast("Выбран набор «" + profile.name + "». Пароль останется на сервере и будет применён при поиске NVR и сохранении камеры.");
    } catch (error) {
      toast("Не удалось выбрать набор учётных данных: " + error.message, true);
    }
  };
  var refreshAll = async function () {
    await loadCameras();
    await Promise.all([loadStatus(), loadPanels(), loadSettings(), loadMonitorDisplay(), loadMatterSettings(), loadMatterAdmin(), loadCameraCredentials()]);
  };
  var updateScreenToggle = function (button) {
    if (!button) return;
    button.textContent = screenPaused ? "Включить экран" : "Выключить экран";
    button.classList.toggle("screen-state-off", screenPaused);
    button.classList.toggle("screen-state-on", !screenPaused);
    button.setAttribute("aria-pressed", screenPaused ? "true" : "false");
  };
  var renderOverviewSources = function () {
    var activeCamera = overviewStatus && overviewStatus.fullscreen_camera;
    var activePanel = activeCamera ? null : (overviewStatus && overviewStatus.active_panel);
    $("overview-camera-buttons").innerHTML = overviewCameras.map(function (camera) {
      var active = activeCamera === camera.id;
      return '<button type="button" class="secondary overview-source-button' + (active ? ' active' : '') + '" data-camera-id="' +
        escapeAttr(camera.id) + '" aria-pressed="' + (active ? 'true' : 'false') + '">' + escapeHtml(camera.name || camera.id) + '</button>';
    }).join("") || '<p class="muted">Камеры ещё не добавлены.</p>';
    $("overview-panel-buttons").innerHTML = overviewPanels.map(function (panel) {
      var active = activePanel === panel.id;
      return '<button type="button" class="secondary overview-source-button' + (active ? ' active' : '') + '" data-panel-id="' +
        escapeAttr(panel.id) + '" aria-pressed="' + (active ? 'true' : 'false') + '">' + escapeHtml(panel.name || panel.id) + '</button>';
    }).join("") || '<p class="muted">Панели ещё не созданы.</p>';
  };
  var selectOverviewSource = async function (kind, id, button) {
    var sourceButtons = document.querySelectorAll(".overview-source-button");
    Array.prototype.forEach.call(sourceButtons, function (item) { item.disabled = true; });
    if (button) button.classList.add("pending");
    try {
      if (screenPaused) await api("/api/resume", { method: "POST" });
      if (kind === "camera") {
        await api("/api/fullscreen", { method: "POST", body: JSON.stringify({ camera: id }) });
      } else {
        await api("/api/panels/" + encodeURIComponent(id) + "/activate", { method: "POST" });
      }
      await Promise.all([loadStatus(), loadPanels()]);
      overviewStatus = Object.assign({}, overviewStatus || {}, kind === "camera"
        ? { fullscreen_camera: id }
        : { active_panel: id, fullscreen_camera: null });
      renderOverviewSources();
      toast(kind === "camera" ? "Основной поток камеры открыт." : "Панель переключена.");
    } catch (error) {
      toast(error.message || String(error), true);
      await loadStatus().catch(function () {});
    } finally {
      Array.prototype.forEach.call(document.querySelectorAll(".overview-source-button"), function (item) {
        item.disabled = false;
        item.classList.remove("pending");
      });
    }
  };
  var loadStatus = async function () {
    var s = await api("/api/status");
    overviewStatus = s;
    screenPaused = !!s.paused;
    updateScreenToggle($("screen-toggle"));
    updateScreenToggle($("overview-screen-toggle"));
    $("host-restart").hidden = !s.restart_available;
    var items = [
      ["Версия", s.software_version], ["Сборка по коммиту", s.software_build_date && s.software_build_date !== "unknown" && s.software_build_date !== "unavailable" ? s.software_build_date : "Не указана"],
      ["Активная панель", s.active_panel_name || s.active_panel],
      ["Камеры", (s.cameras || []).length], ["Активные потоки", s.active_streams],
      ["Панелей", s.panels_count], ["Экран", s.screen_off ? "Выключен" : "Включён"],
      ["CPU", s.cpu_load_percent == null ? "—" : Math.round(s.cpu_load_percent) + "%"],
      ["Load average", s.load_average_1m == null ? "—" : Number(s.load_average_1m).toFixed(2)],
      ["Температура", s.cpu_temp_c == null ? "—" : s.cpu_temp_c.toFixed(1) + " °C"],
      ["Свободная RAM", s.memory_available_bytes == null || s.memory_total_bytes == null ? "—" :
        (s.memory_available_bytes / 1048576).toFixed(0) + " / " + (s.memory_total_bytes / 1048576).toFixed(0) + " MB"],
      ["Свободно на /", s.root_storage_available_bytes == null || s.root_storage_total_bytes == null ? "—" :
        (s.root_storage_available_bytes / 1073741824).toFixed(2) + " / " + (s.root_storage_total_bytes / 1073741824).toFixed(2) + " GB"],
      ["Время работы", s.uptime]
    ];
    $("status-grid").innerHTML = items.map(function (item) {
      return '<article class="stat"><span>' + escapeHtml(item[0]) + '</span><strong>' + escapeHtml(String(item[1] == null ? "—" : item[1])) + '</strong></article>';
    }).join("");
    var decoderRows = Array.isArray(s.decoder_status) ? s.decoder_status : [];
    $("decoder-status-rows").innerHTML = decoderRows.map(function (item) {
      var sourceSize = item.width && item.height ? item.width + "×" + item.height : "—";
      var outputSize = item.output_width && item.output_height ? item.output_width + "×" + item.output_height : sourceSize;
      var resolution = sourceSize === outputSize ? sourceSize : sourceSize + " → " + outputSize;
      var fps = Number.isFinite(Number(item.fps)) && item.fps != null ? Number(item.fps).toFixed(1) : "—";
      return "<tr><td>" + escapeHtml(panelCameraLabels[item.camera] || item.camera || "—") + "</td><td>" + escapeHtml(item.decoder || "—") +
        "</td><td>" + escapeHtml(item.mode || "—") + "</td><td>" + escapeHtml(resolution) +
        "</td><td>" + escapeHtml(fps) + "</td><td>" + escapeHtml(item.state || "—") +
        "</td><td>" + escapeHtml(item.fallback_reason || "—") + "</td></tr>";
    }).join("");
    $("decoder-status-empty").hidden = decoderRows.length > 0;
    renderOverviewSources();
  };
  var formatLocalTimestamp = function (value) {
    var date = new Date(value);
    return Number.isNaN(date.getTime()) ? value : date.toLocaleString("ru-RU");
  };
  var formatLogEntry = function (line) {
    var clean = String(line).replace(/\u001b\[[0-?]*[ -/]*[@-~]/g, "").trim();
    var level = /\bERROR\b/.test(clean) ? "ОШИБКА" :
      (/\bWARN\b/.test(clean) ? "ВНИМАНИЕ" : (/\bDEBUG\b/.test(clean) ? "ОТЛАДКА" : "ИНФО"));
    var timestamp = clean.match(/20\d\d-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?(?:Z|[+-]\d\d:\d\d)?/);
    var message = clean.replace(/^.*?\b(?:INFO|WARN|ERROR|DEBUG)\b\s*/, "");
    return (timestamp ? formatLocalTimestamp(timestamp[0]) + " · " : "") + "[" + level + "] " + message;
  };
  var formatUpdateLog = function (value) {
    return String(value || "").split("\n").map(function (line) {
      return line.replace(/^(20\d\d-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?(?:Z|[+-]\d\d:\d\d)?)/,
        function (timestamp) { return formatLocalTimestamp(timestamp); });
    }).join("\n");
  };
  var loadLogs = async function () {
    var limit = Number($("logs-limit").value || 200);
    var result = await api("/api/logs?limit=" + encodeURIComponent(limit));
    $("logs-output").textContent = (result.entries || []).map(formatLogEntry).join("\n") || "Журнал пока пуст.";
  };
  var updatePollTimer = null;
  var updateStatusRequestActive = false;
  var updateReleases = [];
  var selectedUpdateRelease = null;
  var updatePhaseLabels = {
    queue: "Подготовка установщика",
    release: "Получение информации о выпуске", prepare: "Проверка платформы и текущей версии",
    download: "Загрузка пакета", verify: "Проверка SHA-256",
    metadata: "Проверка метаданных пакета", dependencies: "Проверка системных зависимостей",
    install: "Установка WallVision через APT/DPKG",
    "verify-install": "Проверка установленного пакета и службы WallVision",
    complete: "Обновление завершено", reboot: "Перезагрузка Raspberry Pi", failed: "Ошибка обновления"
  };
  var updateStepOrder = ["queue","release","prepare","download","verify","metadata","dependencies","install","verify-install","complete","reboot"];
  var compareReleaseVersions = function (left, right) {
    var a = String(left || "").split(/[.+-]/).map(function (part) { return Number(part) || 0; });
    var b = String(right || "").split(/[.+-]/).map(function (part) { return Number(part) || 0; });
    for (var i = 0; i < Math.max(a.length, b.length); i++) { var delta = (a[i] || 0) - (b[i] || 0); if (delta) return delta; }
    return 0;
  };
  var formatReleaseDate = function (value) {
    var date = value ? new Date(value) : null;
    return date && !Number.isNaN(date.getTime()) ? date.toLocaleDateString("ru-RU") : "дата выпуска не указана";
  };
  var renderSelectedUpdateRelease = function () {
    var release = selectedUpdateRelease;
    if (!release) return;
    $("update-release-notes").textContent = release.body || "Описание изменений для этого выпуска не опубликовано.";
    $("update-release-link").hidden = !release.html_url;
    if (release.html_url) $("update-release-link").href = release.html_url;
    $("update-dialog-install").disabled = !release.can_install || release.version === $("update-version-select").dataset.installed;
    $("update-version-error").textContent = release.can_install ? "" : "Для этой версии нет подходящего пакета с проверяемой контрольной суммой для данной платформы.";
  };
  var openUpdateDialog = async function () {
    $("update-open").disabled = true;
    $("update-current-version").textContent = "Проверяю GitHub и загружаю список выпусков…";
    $("update-version-error").textContent = "";
    $("update-release-notes").textContent = "Загрузка описания выпуска…";
    $("update-version-dialog").showModal();
    try {
      var results = await Promise.all([api("/api/update/releases"), loadNetwork()]);
      var data = results[0];
      updateReleases = data.releases || [];
      $("update-current-version").textContent = "Установлена версия " + data.installed_version + " · " +
        formatReleaseDate(data.installed_date) + " · " + (data.os_codename || "ОС") + " / " + (data.architecture || "архитектура");
      var select = $("update-version-select");
      select.dataset.installed = data.installed_version || "";
      var newest = updateReleases.length ? updateReleases[0].version : "";
      var hasNew = newest && compareReleaseVersions(newest, data.installed_version) > 0;
      select.innerHTML = updateReleases.map(function (release) {
        var status = release.version === data.installed_version ? " · Установлена" : (release.version === newest && hasNew ? " · Новая" : "");
        return '<option value="' + escapeAttr(release.version) + '">' + escapeHtml(release.version + status) + '</option>';
      }).join("");
      if (!updateReleases.length) {
        $("update-version-error").textContent = "GitHub не вернул доступных стабильных выпусков.";
        $("update-dialog-install").disabled = true;
        $("update-release-notes").textContent = "Нет данных для отображения.";
        return;
      }
      var chosen = hasNew ? updateReleases[0] : (updateReleases.find(function (item) { return item.version === data.installed_version; }) || updateReleases[0]);
      select.value = chosen.version;
      selectedUpdateRelease = chosen;
      renderSelectedUpdateRelease();
    } catch (error) {
      $("update-current-version").textContent = "Не удалось получить сведения о выпусках.";
      $("update-version-error").textContent = error.message || String(error);
      $("update-dialog-install").disabled = true;
    } finally { $("update-open").disabled = false; }
  };
  var startUpdatePolling = function () {
    if (updatePollTimer !== null) return;
    updatePollTimer = window.setInterval(function () { loadUpdateStatus(); }, 1500);
  };
  var stopUpdatePolling = function () {
    if (updatePollTimer !== null) window.clearInterval(updatePollTimer);
    updatePollTimer = null;
  };
  var loadUpdateStatus = async function () {
    if (updateStatusRequestActive) return;
    updateStatusRequestActive = true;
    try {
      var status = await api("/api/update/status");
      var phase = status.phase ? (updatePhaseLabels[status.phase] || status.phase) : "Состояние неизвестно";
      var stateLabel = status.status === "running" ? "ВЫПОЛНЯЕТСЯ" : (["success","complete"].indexOf(status.status) >= 0 ? "ЗАВЕРШЕНО" : (status.status === "failed" ? "ОШИБКА" : "ОЖИДАНИЕ"));
      $("update-message").textContent = stateLabel + " · " + phase + " · " + (status.message || "Нет дополнительной информации");
      var logText = status.log || "", logLines = logText.split("\n").filter(Boolean), seenPhases = {};
      logLines.forEach(function (line) { var match = line.match(/^\S+ \[([^\]]+)\]/); if (match) seenPhases[match[1]] = true; });
      var currentIndex = updateStepOrder.indexOf(status.phase), terminalSuccess = ["success","complete"].indexOf(status.status) >= 0;
      var steps = updateStepOrder.map(function (step, index) {
        var current = step === status.phase;
        var complete = terminalSuccess || !!seenPhases[step] || (currentIndex >= 0 && index < currentIndex);
        if (current && !terminalSuccess) complete = false;
        var active = current && status.status === "running";
        var stateClass = active ? "active" : (complete ? "done" : "pending");
        return '<li class="update-step ' + stateClass + '">' + escapeHtml(updatePhaseLabels[step] || step) + '</li>';
      });
      if (status.status === "failed") steps.push('<li class="update-step failed">' + escapeHtml(updatePhaseLabels.failed) + '</li>');
      $("update-steps").innerHTML = steps.join("");
      $("update-steps").hidden = status.status === "idle" && !logLines.length;
      var result = $("update-result");
      result.replaceChildren(); result.hidden = true;
      if (terminalSuccess) {
        var before = document.createElement("span");
        before.textContent = "Версия до обновления: " + (status.previous_version || "—") + " · Установлена версия: " + (status.installed_version || status.package_version || status.version || "—") + " · ";
        var link = document.createElement("a");
        link.href = "https://github.com/Shnyak/wallvision/releases/tag/v" + encodeURIComponent(status.version || "");
        link.target = "_blank"; link.rel = "noopener noreferrer";
        link.textContent = "Выпуск: " + (status.version || "GitHub");
        result.append(before, link); result.hidden = false;
      } else if (status.status === "failed") {
        result.textContent = "Ошибка обновления: " + (status.error || status.message || "неизвестная ошибка"); result.hidden = false;
      }
      var logElement = $("update-log");
      var wasAtBottom = logElement.scrollHeight - logElement.scrollTop - logElement.clientHeight < 28;
      logElement.textContent = logText ? formatUpdateLog(logText) : "Журнал пока пуст. Ожидаю первые сообщения установщика…";
      logElement.hidden = !logText && status.status !== "running";
      if (wasAtBottom) logElement.scrollTop = logElement.scrollHeight;
      $("update-open").disabled = status.status === "running";
      if (status.status === "running") {
        $("update-version-dialog").close(); $("update-interface-dialog").close(); startUpdatePolling();
      } else stopUpdatePolling();
    } catch (error) {
      $("update-message").textContent = "Нет связи со службой обновления: " + (error.message || String(error));
      startUpdatePolling();
    } finally { updateStatusRequestActive = false; }
  };
  var normalizeRtspIdentity = function (raw) {
    try {
      var parsed = new URL(raw);
      return [parsed.protocol.toLowerCase(), parsed.hostname.toLowerCase(), parsed.port || "554", parsed.pathname, parsed.search].join("|");
    } catch (_) { return ""; }
  };
  var refreshDiscoveryCameraStates = function (cameras) {
    var devices = window.wallvisionDiscoveryDevices || [];
    var pending = $("discovery-rtsp-pending");
    var added = $("discovery-rtsp-added");
    var addedRows = [];
    var pendingRows = [];
    var matchedCameraIds = [];
    devices.forEach(function (device, deviceIndex) {
      var identities = (device.allCandidates || []).map(function (candidate) {
        return normalizeRtspIdentity(candidate.uri);
      }).filter(Boolean);
      var existing = (cameras || []).find(function (camera) {
        var cameraHost = cameraHostAddress(camera.url);
        var cameraIdentities = [camera.url, camera.fullscreen_url].filter(Boolean).map(normalizeRtspIdentity);
        return cameraHost === device.host || cameraIdentities.some(function (identity) {
          return identity && identities.indexOf(identity) >= 0;
        });
      });
      if (existing) {
        matchedCameraIds.push(existing.id);
        addedRows.push('<tr><td>' + escapeHtml(device.host) + '</td><td>' +
          escapeHtml(existing.name || existing.id) + '</td><td>' +
          escapeHtml(device.username || "—") + '</td><td><span class="status-pill active-pill">Добавлена</span></td>' +
          '<td><button type="button" class="secondary discovery-edit-camera" data-camera-id="' +
          escapeAttr(existing.id) + '">Изменить</button></td></tr>');
      } else {
        var profiles = cameraCredentialProfiles.map(function (profile) {
          return '<option value="' + escapeAttr(profile.id) + '">' +
            escapeHtml(profile.name + (profile.username ? " · " + profile.username : "")) + '</option>';
        }).join("");
        pendingRows.push('<tr data-discovery-device-index="' + deviceIndex + '"><td><input type="checkbox" class="discovery-device-select" aria-label="Добавить ' +
          escapeAttr(device.host) + '"></td><td>' + escapeHtml(device.host) + '</td><td><input class="discovery-row-username" autocomplete="username" placeholder="Логин"></td>' +
          '<td><input class="discovery-row-password" type="password" autocomplete="new-password" placeholder="Пароль"></td>' +
          '<td><select class="discovery-row-profile"><option value="">Ввести вручную</option>' + profiles + '</select></td>' +
          '<td><select class="discovery-row-vendor" aria-label="Производитель камеры">' +
          cameraVendorOptions.map(function (option) { return '<option value="' + option[0] + '"' +
            (option[0] === cameraVendorKey(device.vendor) ? ' selected' : '') + '>' + escapeHtml(option[1]) + '</option>'; }).join("") +
          '</select></td><td class="discovery-row-status muted">Ожидает добавления</td></tr>');
      }
    });
    (cameras || []).forEach(function (camera) {
      if (matchedCameraIds.indexOf(camera.id) >= 0) return;
      var host = cameraHostAddress(camera.url);
      addedRows.push('<tr><td>' + escapeHtml(host) + '</td><td>' +
        escapeHtml(camera.name || camera.id) + '</td><td>—</td><td><span class="status-pill active-pill">Добавлена</span></td>' +
        '<td><button type="button" class="secondary discovery-edit-camera" data-camera-id="' +
        escapeAttr(camera.id) + '">Изменить</button></td></tr>');
    });
    if (pending) pending.innerHTML = pendingRows.join("") || '<tr><td colspan="6" class="muted">Новых RTSP-устройств нет.</td></tr>';
    if (added) added.innerHTML = addedRows.join("") || '<tr><td colspan="5" class="muted">Камеры ещё не добавлены.</td></tr>';
    var bulkButton = $("discovery-add-selected");
    if (bulkButton) bulkButton.disabled = true;
    Array.prototype.forEach.call(document.querySelectorAll(".discovery-device-select"), function (checkbox) {
      checkbox.addEventListener("change", function () {
        bulkButton.disabled = !document.querySelector(".discovery-device-select:checked");
      });
    });
    Array.prototype.forEach.call(document.querySelectorAll(".discovery-row-profile"), function (select) {
      select.addEventListener("change", function () {
        var profile = cameraCredentialProfiles.find(function (item) { return item.id === select.value; });
        var row = select.closest("tr");
        if (profile) row.querySelector(".discovery-row-username").value = profile.username || "";
      });
    });
    Array.prototype.forEach.call(document.querySelectorAll(".discovery-edit-camera"), function (button) {
      button.addEventListener("click", function () {
        var camera = (cameras || []).find(function (item) { return item.id === button.dataset.cameraId; });
        if (!camera) return;
        editingCamera = camera.id;
        editingCameraEnabled = camera.enabled !== false;
        $("camera-id").value = camera.id;
        $("camera-name").value = camera.name || camera.id;
        $("camera-name").readOnly = false;
        $("camera-url").value = camera.url || "";
        $("camera-fullscreen").value = camera.fullscreen_url || "";
        $("camera-decoder").value = camera.decoder || "auto";
        $("camera-username").value = "";
        $("camera-password").value = "";
        $("camera-credential-profile").value = "";
        $("camera-submit").textContent = "Сохранить изменения";
        $("camera-form").hidden = false;
        document.querySelector('#manager-nav [data-tab="cameras"]').click();
        $("camera-form").scrollIntoView({ behavior: "smooth", block: "start" });
      });
    });
  };
  var cameraStreamLabel = function (rawUrl) {
    if (!rawUrl) return "Отсутствует";
    try {
      var parsed = new URL(rawUrl);
      return parsed.protocol.replace(":", "").toUpperCase() + " · " +
        parsed.hostname + (parsed.port ? ":" + parsed.port : "") +
        (parsed.pathname || "/") + (parsed.search || "");
    } catch (_) {
      return "Адрес потока недоступен для разбора";
    }
  };
  var cameraHostAddress = function (rawUrl) {
    try { return new URL(rawUrl).hostname; } catch (_) { return "не определён"; }
  };
  var loadCameras = async function () {
    var cameras = await api("/api/cameras");
    overviewCameras = cameras;
    refreshDiscoveryCameraStates(cameras);
    panelCameraNames = cameras.map(function (camera) { return camera.id; });
    panelCameraLabels = {};
    cameras.forEach(function (camera) { panelCameraLabels[camera.id] = camera.name; });
    renderOverviewSources();
    if ($("panel-editor-view").open) renderVisualPanelGrid();
    cameraPanelReferencesById = {};
    try {
      var panelList = await api("/api/panels");
      var panelDetails = await Promise.all((panelList.panels || []).map(function (item) {
        return api("/api/panels/" + encodeURIComponent(item.id));
      }));
      panelDetails.forEach(function (panel) {
        (panel.viewports || []).forEach(function (viewport) {
          (viewport.feeds || []).forEach(function (cameraName) {
            if (!cameraPanelReferencesById[cameraName]) cameraPanelReferencesById[cameraName] = [];
            var label = panel.name || panel.id;
            if (cameraPanelReferencesById[cameraName].indexOf(label) < 0) cameraPanelReferencesById[cameraName].push(label);
          });
        });
      });
    } catch (_) { /* camera CRUD remains available if panel references cannot be loaded */ }
    $("camera-list").innerHTML = cameras.map(function (camera) {
      return '<article class="list-item"><div><strong>' + escapeHtml(camera.name) + '</strong><small>ID: ' + escapeHtml(camera.id) + '</small><small>IP-адрес: ' + escapeHtml(cameraHostAddress(camera.url)) + '</small><small>' +
        (camera.running ? "Поток активен" : "Ожидает") + " · используется панелями: " + camera.ref_count +
        (cameraPanelReferencesById[camera.id] && cameraPanelReferencesById[camera.id].length
          ? " · " + cameraPanelReferencesById[camera.id].join(", ")
          : "") +
        '</small><small>Основной поток: ' + escapeHtml(cameraStreamLabel(camera.fullscreen_url || camera.url)) + '</small><small>Дополнительный поток: ' +
        escapeHtml(camera.fullscreen_url ? cameraStreamLabel(camera.url) : "Отсутствует") + '</small><small class="camera-stream-metadata" data-camera-id="' + escapeAttr(camera.id) + '" data-has-secondary="' + (camera.fullscreen_url ? "true" : "false") + '">Основной поток: проверка метаданных… · Дополнительный поток: ' + (camera.fullscreen_url ? "проверка метаданных…" : "Отсутствует") + '</small>' +
        '<div class="camera-preview" data-camera="' + escapeAttr(camera.id) + '"></div></div><div class="actions"><span class="status-pill">' + escapeHtml(camera.enabled === false ? "Отключена" : (camera.decoder || "auto")) +
        '</span><button type="button" class="secondary camera-toggle" data-id="' + escapeAttr(camera.id) + '" aria-pressed="' + (camera.enabled === false ? "false" : "true") + '">' +
        (camera.enabled === false ? "Включить" : "Отключить") + '</button><button class="secondary camera-snapshot" data-name="' + escapeAttr(camera.id) + '" data-id="' + escapeAttr(camera.id) + '">Снимок</button>' +
        '<button class="secondary camera-test" data-name="' + escapeAttr(camera.id) + '" data-id="' + escapeAttr(camera.id) + '"' + (camera.enabled === false ? " disabled" : "") + '>Проверить</button>' +
        '<button class="secondary camera-edit" data-name="' + escapeAttr(camera.id) + '" data-id="' + escapeAttr(camera.id) + '" data-label="' + escapeAttr(camera.name) + '">Изменить</button>' +
        '<button class="danger camera-delete" data-name="' + escapeAttr(camera.id) + '" data-id="' + escapeAttr(camera.id) + '" data-label="' + escapeAttr(camera.name) + '">Удалить</button></div></article>';
    }).join("") || '<p class="muted">Камеры ещё не добавлены.</p>';
    Array.prototype.forEach.call(document.querySelectorAll(".camera-stream-metadata"), function (node) {
      var cameraId = node.dataset.cameraId;
      var cameraForMetadata = cameras.find(function (item) { return item.id === cameraId; });
      if (cameraForMetadata && cameraForMetadata.enabled === false) { node.textContent = "Камера отключена"; return; }
      api("/api/cameras/" + encodeURIComponent(cameraId) + "/metadata").then(function (metadata) {
        var describe = function (stream) {
          return stream ? stream.width + "×" + stream.height + " · " + stream.fps + " FPS" : "не удалось определить";
        };
        node.textContent = "Основной поток: " + describe(metadata.main) +
          " · Дополнительный поток: " + (metadata.secondary ? describe(metadata.secondary) :
            (node.dataset.hasSecondary === "true" ? "не удалось определить" : "Отсутствует"));
      }).catch(function () { node.textContent = "Метаданные потоков временно недоступны"; });
    });
    Array.prototype.forEach.call(document.querySelectorAll(".camera-toggle"), function (button) {
      button.addEventListener("click", async function () {
        button.disabled = true;
        try {
          if (!await ensureCameraAuthorization()) return;
          var camera = (await api("/api/cameras")).find(function (item) { return item.id === button.dataset.id; });
          if (!camera) throw new Error("Камера не найдена.");
          camera.enabled = camera.enabled === false;
          await api("/api/cameras/" + encodeURIComponent(camera.id), {
            method: "PUT",
            body: JSON.stringify(camera)
          });
          await loadCameras();
          await loadStatus();
          toast(camera.enabled ? "Камера включена." : "Камера отключена, декодер освобождён.");
        } catch (error) { toast(error.message, true); }
        finally { button.disabled = false; }
      });
    });
    Array.prototype.forEach.call(document.querySelectorAll(".camera-edit"), function (button) {
      button.addEventListener("click", async function () {
        try {
          var camera = (await api("/api/cameras")).find(function (item) { return item.id === button.dataset.id; });
          if (!camera) throw new Error("Камера не найдена.");
          editingCamera = camera.id;
          editingCameraEnabled = camera.enabled !== false;
          $("camera-id").value = camera.id;
          $("camera-name").value = camera.name;
          $("camera-name").readOnly = false;
          $("camera-url").value = camera.url;
          $("camera-username").value = "";
          $("camera-password").value = "";
          $("camera-fullscreen").value = camera.fullscreen_url || "";
          $("camera-decoder").value = camera.decoder || "auto";
          $("camera-submit").textContent = "Сохранить изменения";
          $("camera-form").hidden = false;
          $("camera-error").textContent = "";
        } catch (error) { toast(error.message, true); }
      });
    });
    Array.prototype.forEach.call(document.querySelectorAll(".camera-delete"), function (button) {
      button.addEventListener("click", async function () {
        var id = button.dataset.id;
        var label = button.dataset.label || id;
        if (!window.confirm("Удалить камеру «" + label + "»? Камера, используемая панелями, не будет удалена.")) return;
        try {
          if (!await ensureCameraAuthorization()) return;
          await api("/api/cameras/" + encodeURIComponent(id), { method: "DELETE" });
          if (cameraPreviewUrls.has(id)) { URL.revokeObjectURL(cameraPreviewUrls.get(id)); cameraPreviewUrls.delete(id); }
          await loadCameras(); await loadPanels(); await loadStatus(); toast("Камера удалена.");
        } catch (error) { toast(error.message, true); }
      });
    });
    Array.prototype.forEach.call(document.querySelectorAll(".camera-snapshot"), function (button) {
      button.addEventListener("click", async function () {
        button.disabled = true;
        var card = button.closest(".list-item");
        var preview = card && card.querySelector(".camera-preview");
        try {
          var response = await fetch("/api/cameras/" + encodeURIComponent(button.dataset.id) + "/snapshot", { credentials: "same-origin" });
          if (!response.ok) {
            var snapshotError = {};
            try { snapshotError = await response.json(); } catch (_) {}
            var englishSnapshotError = snapshotError.error || snapshotError.message || ("HTTP " + response.status);
            throw new Error(snapshotError.error_ru
              ? snapshotError.error_ru + "\nEnglish: " + englishSnapshotError
              : "Не удалось получить снимок камеры. Подробности: " + englishSnapshotError + "\nEnglish: " + englishSnapshotError);
          }
          var imageUrl = URL.createObjectURL(await response.blob());
          var image = document.createElement("img");
          image.className = "camera-snapshot-image";
          image.alt = "Снимок камеры " + (button.dataset.label || button.dataset.id);
          image.title = "Нажмите, чтобы открыть снимок в полном размере";
          image.src = imageUrl;
          image.addEventListener("click", function () {
            window.open(imageUrl, "_blank", "noopener,noreferrer");
          });
          if (!preview && card) {
            preview = document.createElement("div");
            preview.className = "camera-preview";
            preview.dataset.camera = button.dataset.id;
            var actions = card.querySelector(".actions");
            card.insertBefore(preview, actions || null);
          }
          if (preview) {
            var oldImage = preview.querySelector("img");
            if (oldImage && oldImage.dataset.objectUrl) URL.revokeObjectURL(oldImage.dataset.objectUrl);
            image.dataset.objectUrl = imageUrl;
            preview.replaceChildren(image);
            preview.scrollIntoView({ behavior: "smooth", block: "nearest" });
          } else {
            URL.revokeObjectURL(imageUrl);
          }
          toast("Снимок получен: " + (button.dataset.label || button.dataset.id));
        } catch (error) {
          toast("Не удалось получить снимок: " + (error.message || String(error)), true);
        } finally {
          button.disabled = false;
        }
      });
    });
    Array.prototype.forEach.call(document.querySelectorAll(".camera-test"), function (button) {
      button.addEventListener("click", async function () {
        button.disabled = true;
        try {
          var result = await api("/api/cameras/" + encodeURIComponent(button.dataset.id) + "/test", { method: "POST" });
          toast(result.ok ? "RTSP доступен" + (result.latency_ms == null ? "." : " · " + result.latency_ms + " мс") : (result.error || "Проверка не пройдена"), !result.ok);
        } catch (error) { toast(error.message, true); }
        finally { button.disabled = false; }
      });
    });
  };
  var loadPanels = async function () {
    var data = await api("/api/panels");
    overviewPanels = data.panels || [];
    renderOverviewSources();
    $("panel-list").innerHTML = (data.panels || []).map(function (panel) {
      var active = data.active === panel.id;
      return '<article class="list-item"><div><strong>' + escapeHtml(panel.name) + '</strong><small>' +
        "ID: " + escapeHtml(panel.id) + " · камер: " + panel.camera_count + '</small></div><div class="actions">' +
        '<button class="secondary panel-move" data-id="' + escapeAttr(panel.id) + '" data-direction="-1" aria-label="Переместить вверх">↑</button>' +
        '<button class="secondary panel-move" data-id="' + escapeAttr(panel.id) + '" data-direction="1" aria-label="Переместить вниз">↓</button>' +
        (active ? '<span class="status-pill active-pill">Активна</span>' :
        '<button class="secondary activate-panel" data-id="' + escapeAttr(panel.id) + '">Показать</button>') +
        '<button class="secondary panel-edit" data-id="' + escapeAttr(panel.id) + '">Изменить</button>' +
        '<button class="secondary panel-duplicate" data-id="' + escapeAttr(panel.id) + '">Копировать</button>' +
        '<button class="danger panel-delete" data-id="' + escapeAttr(panel.id) + '">Удалить</button></div></article>';
    }).join("") || '<p class="muted">Панели ещё не созданы.</p>';
    Array.prototype.forEach.call(document.querySelectorAll(".panel-move"), function (button) {
      button.addEventListener("click", async function () {
        var order = (data.panels || []).map(function (item) { return item.id; });
        var index = order.indexOf(button.dataset.id);
        var target = index + Number(button.dataset.direction);
        if (index < 0 || target < 0 || target >= order.length) return;
        var moved = order.splice(index, 1)[0];
        order.splice(target, 0, moved);
        button.disabled = true;
        try {
          await api("/api/panels/order", { method: "PUT", body: JSON.stringify({ order: order }) });
          await loadPanels();
          toast("Порядок панелей сохранён.");
        } catch (error) { toast(error.message, true); }
        finally { button.disabled = false; }
      });
    });
    Array.prototype.forEach.call(document.querySelectorAll(".activate-panel"), function (button) {
      button.addEventListener("click", async function () {
        try { await api("/api/panels/" + encodeURIComponent(button.dataset.id) + "/activate", { method: "POST" }); await loadPanels(); await loadStatus(); toast("Панель переключена."); }
        catch (error) { toast(error.message, true); }
      });
    });
    Array.prototype.forEach.call(document.querySelectorAll(".panel-edit"), function (button) {
      button.addEventListener("click", async function () {
        try {
          var panel = await api("/api/panels/" + encodeURIComponent(button.dataset.id));
          editingPanel = button.dataset.id;
          $("panel-id").value = editingPanel;
          $("panel-name").value = panel.name || "";
          $("panel-editor-title").textContent = "Изменить панель";
          $("panel-submit").textContent = "Сохранить изменения";
          $("panel-editor-view").showModal();
          $("panel-error").textContent = "";
          loadPanelIntoEditor(panel);
          $("panel-name").focus();

        } catch (error) { toast(error.message, true); }
      });
    });
    Array.prototype.forEach.call(document.querySelectorAll(".panel-duplicate"), function (button) {
      button.addEventListener("click", async function () {
        button.disabled = true;
        try {
          var source = await api("/api/panels/" + encodeURIComponent(button.dataset.id));
          var baseId = button.dataset.id.slice(0, 38) + "_copy";
          var newId = baseId;
          var suffix = 2;
          while ((data.panels || []).some(function (item) { return item.id === newId; })) {
            newId = baseId + "_" + suffix;
            suffix += 1;
          }
          await api("/api/panels", {
            method: "POST",
            body: JSON.stringify({
              id: newId,
              name: (source.name || button.dataset.id).slice(0, 70) + " (копия)",
              layout: source.layout || "",
              viewports: source.viewports || []
            })
          });
          await loadPanels();
          await loadStatus();
          toast("Создана копия панели: " + newId);
        } catch (error) {
          toast("Не удалось скопировать панель: " + (error.message || String(error)), true);
        } finally {
          button.disabled = false;
        }
      });
    });
    Array.prototype.forEach.call(document.querySelectorAll(".panel-delete"), function (button) {
      button.addEventListener("click", async function () {
        var id = button.dataset.id;
        if (!window.confirm("Удалить панель «" + id + "»?")) return;
        try {
          await api("/api/panels/" + encodeURIComponent(id), { method: "DELETE" });
          await loadPanels(); await loadStatus(); toast("Панель удалена.");
        } catch (error) { toast(error.message, true); }
      });
    });
  };
  var panelGridRows = 1;
  var panelGridCols = 1;
  var panelGridCameras = [[null]];
  var panelGridSlots = [[null]];
  var panelExtraFeedsBySlot = {};
  var cameraPreviewUrls = new Map();
  var cameraPanelReferencesById = {};
  var makeCameraId = function () {
    var random = window.crypto && window.crypto.randomUUID
      ? window.crypto.randomUUID().replace(/-/g, "")
      : Date.now().toString(36) + Math.random().toString(36).slice(2, 12);
    return "cam_" + random.toLowerCase();
  };
  var makePanelId = function () {
    var random = window.crypto && window.crypto.randomUUID
      ? window.crypto.randomUUID().replace(/-/g, "").slice(0, 16)
      : Date.now().toString(36) + Math.random().toString(36).slice(2, 10);
    return "panel_" + random.toLowerCase();
  };
  var makePanelSlotId = function (row, col) { return "cell_" + (row + 1) + "_" + (col + 1); };
  var getPanelCameraRegions = function () {
    var groups = {};
    panelGridCameras.forEach(function (line, rowIndex) {
      line.forEach(function (cameraId, colIndex) {
        if (!cameraId) return;
        var slot = panelGridSlots[rowIndex][colIndex] || makePanelSlotId(rowIndex, colIndex);
        if (!groups[slot]) groups[slot] = { slot: slot, camera: cameraId, cells: [], rows: [], cols: [] };
        if (groups[slot].camera !== cameraId) throw new Error("Одна область панели не может содержать разные камеры.");
        groups[slot].cells.push(rowIndex + "," + colIndex);
        groups[slot].rows.push(rowIndex);
        groups[slot].cols.push(colIndex);
      });
    });
    return Object.keys(groups).map(function (slot) {
      var region = groups[slot];
      region.top = Math.min.apply(null, region.rows);
      region.bottom = Math.max.apply(null, region.rows);
      region.left = Math.min.apply(null, region.cols);
      region.right = Math.max.apply(null, region.cols);
      var height = region.bottom - region.top + 1;
      var width = region.right - region.left + 1;
      if (region.cells.length !== height * width) {
        throw new Error("Ячейки камеры «" + (panelCameraLabels[region.camera] || region.camera) + "» должны образовывать сплошную прямоугольную область.");
      }
      if (height !== width && region.cells.length > 1) {
        throw new Error("Область камеры «" + (panelCameraLabels[region.camera] || region.camera) + "» должна быть квадратной.");
      }
      return region;
    });
  };
  var clearPanelCameraRegion = function (row, col) {
    var key = row + "," + col;
    var region = getPanelCameraRegions().find(function (item) { return item.cells.indexOf(key) >= 0; });
    (region ? region.cells : [key]).forEach(function (position) {
      var parts = position.split(",").map(Number);
      panelGridCameras[parts[0]][parts[1]] = null;
      panelGridSlots[parts[0]][parts[1]] = null;
    });
    if (region) delete panelExtraFeedsBySlot[region.slot];
  };
  var syncPanelPayloadFields = function () {
    var layout = [];
    var viewports = [];
    var viewportBySlot = {};
    panelGridCameras.forEach(function (line, rowIndex) {
      var tokens = [];
      line.forEach(function (cameraId, colIndex) {
        if (!cameraId) { panelGridSlots[rowIndex][colIndex] = null; tokens.push("."); return; }
        var slot = panelGridSlots[rowIndex][colIndex] || makePanelSlotId(rowIndex, colIndex);
        panelGridSlots[rowIndex][colIndex] = slot;
        tokens.push(slot);
        if (!viewportBySlot[slot]) {
          var viewport = { slot: slot, feeds: [cameraId].concat(panelExtraFeedsBySlot[slot] || []) };
          viewportBySlot[slot] = viewport;
          viewports.push(viewport);
        }
      });
      layout.push(tokens.join(" "));
    });
    $("panel-layout").value = layout.join("\n");
    $("panel-viewports").value = JSON.stringify(viewports);
  };
  var renderPanelPresets = function () {
    var root = $("panel-layout-presets");
    root.textContent = "";
    for (var size = 1; size <= 16; size += 1) {
      var button = document.createElement("button");
      button.type = "button";
      button.className = "panel-preset" + (size === panelGridRows && size === panelGridCols ? " active" : "");
      button.textContent = size + "×" + size;
      button.setAttribute("aria-pressed", String(size === panelGridRows && size === panelGridCols));
      button.addEventListener("click", function (dimension) {
        return function () {
          var previousRegions = [];
          try { previousRegions = getPanelCameraRegions(); } catch (_) {}
          panelGridRows = dimension;
          panelGridCols = dimension;
          panelGridCameras = Array.from({ length: dimension }, function () { return Array(dimension).fill(null); });
          panelGridSlots = Array.from({ length: dimension }, function () { return Array(dimension).fill(null); });
          previousRegions.forEach(function (region) {
            if (region.bottom >= dimension || region.right >= dimension) {
              delete panelExtraFeedsBySlot[region.slot];
              return;
            }
            region.cells.forEach(function (position) {
              var parts = position.split(",").map(Number);
              panelGridCameras[parts[0]][parts[1]] = region.camera;
              panelGridSlots[parts[0]][parts[1]] = region.slot;
            });
          });
          renderPanelPresets(); renderVisualPanelGrid(); syncPanelPayloadFields();
        };
      }(size));
      root.appendChild(button);
    }
  };
  var renderVisualPanelGrid = function () {
    var root = $("panel-visual-grid");
    root.textContent = "";
    root.style.gridTemplateColumns = "repeat(" + panelGridCols + ", minmax(0, 1fr))";
    root.style.gridTemplateRows = "repeat(" + panelGridRows + ", minmax(0, 1fr))";
    root.style.aspectRatio = (panelGridCols * 16) + " / " + (panelGridRows * 9);
    root.style.width = "min(100%, 640px)";
    var covered = new Set();
    var regions = [];
    try { regions = getPanelCameraRegions(); } catch (error) { $("panel-error").textContent = error.message || String(error); }
    var addCell = function (rowIndex, colIndex, region) {
      var cameraId = region ? region.camera : null;
      var cameraLabel = cameraId ? (panelCameraLabels[cameraId] || cameraId) : "";
      var cell = document.createElement("button");
      cell.type = "button";
      cell.className = "panel-camera-cell" + (cameraId ? " assigned" : " unassigned");
      cell.textContent = cameraLabel || "+ Камера";
      cell.title = cameraLabel
        ? "Камера: " + cameraLabel + (region.cells.length > 1 ? " · область " + (region.bottom - region.top + 1) + "×" + (region.right - region.left + 1) : "")
        : "Ячейка " + (rowIndex + 1) + " × " + (colIndex + 1) + ": выбрать камеру";
      cell.setAttribute("aria-label", cell.title);
      cell.style.gridRow = region ? (region.top + 1) + " / " + (region.bottom + 2) : String(rowIndex + 1);
      cell.style.gridColumn = region ? (region.left + 1) + " / " + (region.right + 2) : String(colIndex + 1);
      cell.addEventListener("click", function () { openCameraPicker(region ? region.top : rowIndex, region ? region.left : colIndex); });
      root.appendChild(cell);
    };
    regions.forEach(function (region) {
      region.cells.forEach(function (position) { covered.add(position); });
      addCell(region.top, region.left, region);
    });
    panelGridCameras.forEach(function (line, rowIndex) {
      line.forEach(function (_cameraId, colIndex) {
        if (!covered.has(rowIndex + "," + colIndex)) addCell(rowIndex, colIndex, null);
      });
    });
    if (!panelCameraNames.length) {
      var note = document.createElement("p");
      note.className = "muted";
      note.textContent = "Сначала добавьте камеры в разделе «Камеры».";
      root.appendChild(note);
    }
  };
  var loadCameraPreview = async function (cameraId) {
    if (cameraPreviewUrls.has(cameraId)) return cameraPreviewUrls.get(cameraId);
    var response = await fetch("/api/cameras/" + encodeURIComponent(cameraId) + "/snapshot", {
      method: "GET", credentials: "same-origin", cache: "no-store"
    });
    if (response.status === 401 && await ensureCameraAuthorization()) {
      response = await fetch("/api/cameras/" + encodeURIComponent(cameraId) + "/snapshot", {
        method: "GET", credentials: "same-origin", cache: "no-store"
      });
    }
    if (!response.ok) throw new Error("HTTP " + response.status);
    var blob = await response.blob();
    if (!blob.type.toLowerCase().includes("image/jpeg")) throw new Error("Ответ не JPEG");
    var url = URL.createObjectURL(blob);
    var previous = cameraPreviewUrls.get(cameraId);
    if (previous) URL.revokeObjectURL(previous);
    cameraPreviewUrls.set(cameraId, url);
    return url;
  };
  var openCameraPicker = function (row, col) {
    if (!panelCameraNames.length) { toast("Сначала добавьте камеры в разделе «Камеры».", true); return; }
    var dialog = document.createElement("dialog");
    dialog.className = "camera-picker";
    document.body.appendChild(dialog);
    dialog.addEventListener("close", function () { dialog.remove(); });
    renderCameraPicker(dialog, row, col);
    dialog.showModal();
    (async function () {
      for (var i = 0; i < panelCameraNames.length; i += 1) {
        var cameraId = panelCameraNames[i];
        if (cameraPreviewUrls.has(cameraId)) continue;
        try {
          await loadCameraPreview(cameraId);
          if (dialog.open && dialog.dataset.view === "list") renderCameraPicker(dialog, row, col);
        } catch (_) {}
      }
    })();
  };
  var renderCameraPicker = function (dialog, row, col) {
    dialog.dataset.view = "list";
    dialog.replaceChildren();
    var title = document.createElement("h2");
    title.textContent = "Выбор камеры для ячейки " + (row + 1) + " × " + (col + 1);
    dialog.appendChild(title);
    var hint = document.createElement("p");
    hint.className = "muted";
    hint.textContent = "Выберите камеру. В списке показаны снимок и панели, где камера уже используется.";
    dialog.appendChild(hint);
    var actions = document.createElement("div");
    actions.className = "camera-picker-actions";
    var clear = document.createElement("button");
    clear.type = "button"; clear.className = "secondary"; clear.textContent = "Очистить область";
    clear.addEventListener("click", function () {
      clearPanelCameraRegion(row, col); dialog.close(); renderVisualPanelGrid(); syncPanelPayloadFields();
    });
    var cancel = document.createElement("button");
    cancel.type = "button"; cancel.className = "secondary"; cancel.textContent = "Отмена";
    cancel.addEventListener("click", function () { dialog.close(); });
    actions.append(clear, cancel); dialog.appendChild(actions);
    var table = document.createElement("table"); table.className = "camera-picker-table";
    var thead = document.createElement("thead"); var header = document.createElement("tr");
    ["Превью", "Имя камеры", "Уже используется"].forEach(function (label) {
      var th = document.createElement("th"); th.textContent = label; header.appendChild(th);
    });
    thead.appendChild(header); table.appendChild(thead);
    var tbody = document.createElement("tbody");
    panelCameraNames.forEach(function (cameraId) {
      var cameraName = panelCameraLabels[cameraId] || cameraId;
      var tr = document.createElement("tr"); var previewCell = document.createElement("td");
      var previewButton = document.createElement("button"); previewButton.type = "button"; previewButton.className = "camera-picker-preview";
      var previewUrl = cameraPreviewUrls.get(cameraId);
      if (previewUrl) {
        var image = document.createElement("img"); image.alt = "Превью " + cameraName; image.src = previewUrl; previewButton.appendChild(image);
      } else {
        var placeholder = document.createElement("span"); placeholder.className = "camera-picker-placeholder";
        placeholder.textContent = "Загружаю снимок…"; previewButton.appendChild(placeholder);
      }
      var openSize = function () { renderCameraSizePicker(dialog, row, col, cameraId); };
      previewButton.addEventListener("click", openSize); previewCell.appendChild(previewButton);
      var nameCell = document.createElement("td"); nameCell.className = "camera-picker-name"; nameCell.textContent = cameraName;
      nameCell.addEventListener("click", openSize);
      var usageCell = document.createElement("td"); usageCell.className = "muted";
      usageCell.textContent = (cameraPanelReferencesById[cameraId] || []).join(", ") || "—";
      tr.append(previewCell, nameCell, usageCell); tbody.appendChild(tr);
    });
    table.appendChild(tbody); dialog.appendChild(table);
  };
  var allowedCameraSpans = function (row, col, cameraId) {
    var originalCameras = panelGridCameras.map(function (line) { return line.slice(); });
    var originalSlots = panelGridSlots.map(function (line) { return line.slice(); });
    var regions = getPanelCameraRegions(); var allowed = [];
    [1, 2, 3, 4].forEach(function (side) {
      if (row + side > panelGridRows || col + side > panelGridCols) return;
      var candidateCells = [];
      for (var y = row; y < row + side; y += 1) for (var x = col; x < col + side; x += 1) candidateCells.push(y + "," + x);
      var candidateSet = new Set(candidateCells);
      var overlaps = regions.filter(function (region) { return region.cells.some(function (cell) { return candidateSet.has(cell); }); });
      panelGridCameras = originalCameras.map(function (line) { return line.slice(); });
      panelGridSlots = originalSlots.map(function (line) { return line.slice(); });
      overlaps.forEach(function (region) {
        region.cells.forEach(function (position) {
          var parts = position.split(",").map(Number); panelGridCameras[parts[0]][parts[1]] = null; panelGridSlots[parts[0]][parts[1]] = null;
        });
      });
      candidateCells.forEach(function (position) {
        var parts = position.split(",").map(Number); panelGridCameras[parts[0]][parts[1]] = cameraId; panelGridSlots[parts[0]][parts[1]] = "__candidate__";
      });
      try { getPanelCameraRegions(); allowed.push(side); } catch (_) {}
    });
    panelGridCameras = originalCameras; panelGridSlots = originalSlots;
    return allowed;
  };
  var renderCameraSizePicker = function (dialog, row, col, cameraId) {
    dialog.dataset.view = "size"; dialog.replaceChildren();
    var cameraName = panelCameraLabels[cameraId] || cameraId;
    var title = document.createElement("h2"); title.textContent = "Размер области камеры"; dialog.appendChild(title);
    var name = document.createElement("p"); name.textContent = "Камера: " + cameraName; dialog.appendChild(name);
    var preview = document.createElement("section"); preview.className = "camera-picker-large-preview";
    var previewTitle = document.createElement("strong"); previewTitle.textContent = "Предпросмотр камеры"; preview.appendChild(previewTitle);
    var previewUrl = cameraPreviewUrls.get(cameraId);
    if (previewUrl) {
      var image = document.createElement("img"); image.alt = "Кадр камеры " + cameraName; image.src = previewUrl; preview.appendChild(image);
    } else {
      var noPreview = document.createElement("p"); noPreview.className = "muted";
      noPreview.textContent = "Кадр пока недоступен. Можно выбрать камеру без превью."; preview.appendChild(noPreview);
    }
    dialog.appendChild(preview);
    var info = document.createElement("p"); info.className = "muted";
    info.textContent = "Стартовая ячейка: " + (row + 1) + " × " + (col + 1) + ". Выберите размер области: 1×1, 2×2, 3×3 или 4×4.";
    dialog.appendChild(info);
    var choices = document.createElement("div"); choices.className = "camera-picker-actions";
    var labels = { 1: "1 ячейка · 1×1", 2: "4 ячейки · 2×2", 3: "9 ячеек · 3×3", 4: "16 ячеек · 4×4" };
    var allowed = allowedCameraSpans(row, col, cameraId);
    allowed.forEach(function (side) {
      var button = document.createElement("button"); button.type = "button"; button.className = "camera-picker-size"; button.textContent = labels[side];
      button.addEventListener("click", function () {
        var candidateCells = [];
        for (var y = row; y < row + side; y += 1) for (var x = col; x < col + side; x += 1) candidateCells.push(y + "," + x);
        var candidateSet = new Set(candidateCells); var regions = getPanelCameraRegions();
        var overlaps = regions.filter(function (region) { return region.cells.some(function (cell) { return candidateSet.has(cell); }); });
        var current = regions.find(function (region) { return region.cells.indexOf(row + "," + col) >= 0; });
        var slot = current && current.camera === cameraId ? current.slot : makePanelSlotId(row, col);
        var apply = function () {
          overlaps.forEach(function (region) {
            region.cells.forEach(function (position) {
              var parts = position.split(",").map(Number); panelGridCameras[parts[0]][parts[1]] = null; panelGridSlots[parts[0]][parts[1]] = null;
            });
            if (region.slot !== slot) delete panelExtraFeedsBySlot[region.slot];
          });
          candidateCells.forEach(function (position) {
            var parts = position.split(",").map(Number); panelGridCameras[parts[0]][parts[1]] = cameraId; panelGridSlots[parts[0]][parts[1]] = slot;
          });
          dialog.close(); renderVisualPanelGrid(); syncPanelPayloadFields();
        };
        if (!overlaps.length) { apply(); return; }
        dialog.replaceChildren();
        var confirmTitle = document.createElement("h2"); confirmTitle.textContent = "Область уже занята";
        var confirmText = document.createElement("p"); confirmText.className = "muted";
        confirmText.textContent = "Новая область " + side + "×" + side + " затронет камеры: " +
          Array.from(new Set(overlaps.map(function (region) { return panelCameraLabels[region.camera] || region.camera; }))).join(", ") +
          ". Их области будут удалены целиком. Продолжить?";
        var confirmActions = document.createElement("div"); confirmActions.className = "camera-picker-actions";
        var overwrite = document.createElement("button"); overwrite.type = "button"; overwrite.className = "danger"; overwrite.textContent = "Заменить области";
        overwrite.addEventListener("click", apply);
        var back = document.createElement("button"); back.type = "button"; back.className = "secondary"; back.textContent = "Назад";
        back.addEventListener("click", function () { renderCameraSizePicker(dialog, row, col, cameraId); });
        confirmActions.append(overwrite, back); dialog.append(confirmTitle, confirmText, confirmActions);
      });
      choices.appendChild(button);
    });
    if (!allowed.length) {
      var unavailable = document.createElement("p"); unavailable.className = "muted error";
      unavailable.textContent = "Из этой ячейки нет свободной области подходящего размера."; dialog.appendChild(unavailable);
    } else dialog.appendChild(choices);
    var actions = document.createElement("div"); actions.className = "camera-picker-actions";
    var clear = document.createElement("button"); clear.type = "button"; clear.className = "secondary"; clear.textContent = "Очистить ячейку";
    clear.addEventListener("click", function () { clearPanelCameraRegion(row, col); dialog.close(); renderVisualPanelGrid(); syncPanelPayloadFields(); });
    var backToList = document.createElement("button"); backToList.type = "button"; backToList.className = "secondary"; backToList.textContent = "Назад к списку камер";
    backToList.addEventListener("click", function () { renderCameraPicker(dialog, row, col); });
    var cancel = document.createElement("button"); cancel.type = "button"; cancel.className = "secondary"; cancel.textContent = "Отмена";
    cancel.addEventListener("click", function () { dialog.close(); });
    actions.append(clear, backToList, cancel); dialog.appendChild(actions);
  };
  var loadPanelIntoEditor = function (panel) {
    var rows = String(panel.layout || "").split(/\r?\n/).map(function (line) {
      return line.trim().split(/\s+/).filter(Boolean);
    }).filter(function (row) { return row.length; });
    var dimension = Math.max(1, Math.min(16, Math.max(rows.length || 1, rows.length ? Math.max.apply(null, rows.map(function (row) { return row.length; })) : 1)));
    panelGridRows = dimension; panelGridCols = dimension;
    var cameraBySlot = {}; panelExtraFeedsBySlot = {};
    (panel.viewports || []).forEach(function (viewport) {
      var feeds = Array.isArray(viewport.feeds) ? viewport.feeds : [];
      cameraBySlot[viewport.slot] = feeds.length ? feeds[0] : null;
      if (feeds.length > 1) panelExtraFeedsBySlot[viewport.slot] = feeds.slice(1);
    });
    panelGridCameras = Array.from({ length: dimension }, function (_, rowIndex) {
      return Array.from({ length: dimension }, function (_, colIndex) {
        var token = rows[rowIndex] && rows[rowIndex][colIndex];
        return token && token !== "." ? (cameraBySlot[token] || null) : null;
      });
    });
    panelGridSlots = Array.from({ length: dimension }, function (_, rowIndex) {
      return Array.from({ length: dimension }, function (_, colIndex) {
        var token = rows[rowIndex] && rows[rowIndex][colIndex];
        return token && token !== "." && cameraBySlot[token] ? token : null;
      });
    });
    renderPanelPresets(); renderVisualPanelGrid(); syncPanelPayloadFields();
  };
  var renderPanelPreview = function () { renderVisualPanelGrid(); syncPanelPayloadFields(); };
  var networkStateLabel = function (state) {
    var labels = {
      connected: "Подключено",
      disconnected: "Отключено",
      connecting: "Подключение…",
      disconnecting: "Отключение…",
      unavailable: "Недоступен",
      unmanaged: "Не управляется",
      "не обнаружен": "Не обнаружен"
    };
    return labels[state] || state || "Неизвестно";
  };
  var loadNetwork = async function () {
    var data = await api("/api/network");
    $("network-message").textContent = data.message || (data.available ? "NetworkManager доступен. Показаны все обнаруженные адаптеры." : "NetworkManager недоступен.");
    networkDevices = (data.devices || []).filter(function (device) { return device.interface !== "lo"; });
    var savedProfiles = await api("/api/network/profiles").catch(function (error) {
      $("network-saved-profiles").innerHTML = '<p class="muted">' + escapeHtml(error.message || String(error)) + '</p>';
      return { profiles: [] };
    });
    var savedWifiProfiles = (savedProfiles.profiles || []).filter(function (profile) {
      return profile.kind === "wifi";
    }).sort(function (left, right) {
      return Number(right.active) - Number(left.active) ||
        String(left.name).localeCompare(String(right.name));
    });
    var activeNetworkDevices = networkDevices.filter(function (device) {
      return (device.kind === "ethernet" || device.kind === "802-3-ethernet" || device.kind === "wifi") &&
        device.state === "connected";
    }).sort(function (left, right) {
      var leftRank = left.interface === "eth0" ? 0 : left.interface === "wlan0" ? 1 : 2;
      var rightRank = right.interface === "eth0" ? 0 : right.interface === "wlan0" ? 1 : 2;
      return leftRank - rightRank || left.interface.localeCompare(right.interface);
    });
    var renderNetworkDetails = function (device) {
      var ipv4 = (device.addresses || []).find(function (address) { return /^\d+\.\d+\.\d+\.\d+\//.test(address); }) || "";
      var method = device.ipv4_method === "manual" ? "Статика" :
        device.ipv4_method === "auto" ? "DHCP" : "не определён";
      var gateway = device.gateway || "—";
      var mac = device.mac || "—";
      var signal = device.kind === "wifi" && device.wifi_signal != null ? device.wifi_signal + "%" : "—";
      return "IP: " + (ipv4 ? formatNetworkAddress(ipv4) : "—") +
        " · шлюз: " + gateway + " · " + method + " · MAC: " + mac + " · сигнал: " + signal;
    };
    $("network-devices").innerHTML = activeNetworkDevices.map(function (device) {
      var isWifi = device.kind === "wifi";
      var title = isWifi
        ? "Wi-Fi · " + (device.ssid || device.interface)
        : "Ethernet · " + device.interface;
      return '<article class="list-item network-connection-card"><div class="network-card-info">' +
        '<div class="network-card-title"><strong>' + escapeHtml(title) + '</strong>' +
        '<span class="status-pill active-pill">' + escapeHtml(networkStateLabel(device.state)) + '</span></div>' +
        '<small>' + escapeHtml(device.connection || "Нет активного подключения") + '</small>' +
        '<small class="network-connection-details">' + escapeHtml(renderNetworkDetails(device)) + '</small>' +
        '</div><div class="actions network-card-actions">' +
        (device.mac ? '<button type="button" class="secondary" data-network-interface="' + escapeAttr(device.interface) + '">Настроить</button>' : '') +
        '</div></article>';
    }).join("") || '<p class="muted">Активных сетевых подключений нет.</p>';
    var inactiveWifiProfiles = savedWifiProfiles.filter(function (profile) { return !profile.active; });
    $("network-saved-profiles").innerHTML = inactiveWifiProfiles.map(function (profile) {
      var device = networkDevices.find(function (item) { return item.interface === profile.interface; });
      var method = profile.ipv4_method === "manual" ? "Статика" :
        profile.ipv4_method === "auto" ? "DHCP" : "не определён";
      var lifecycleActions =
        '<button type="button" data-profile-connect="' + escapeAttr(profile.uuid) + '">Подключить</button>' +
        '<button type="button" class="secondary" data-profile-forget="' + escapeAttr(profile.uuid) + '" data-profile-name="' + escapeAttr(profile.name) + '">Забыть</button>';
      return '<article class="list-item network-connection-card"><div class="network-card-info">' +
        '<div class="network-card-title"><strong>' + escapeHtml(profile.name) + '</strong>' +
        '<span class="status-pill">Сохранена</span></div>' +
        '<small>Wi-Fi · ' + escapeHtml(profile.interface || "адаптер не указан") +
        (profile.autoconnect ? ' · автоподключение' : ' · автоподключение выключено') + '</small>' +
        '<small class="network-connection-details">IP: — · шлюз: — · ' + escapeHtml(method) +
        ' · MAC: ' + escapeHtml(device && device.mac ? device.mac : "—") + ' · сигнал: —</small>' +
        '</div><div class="actions network-card-actions">' + lifecycleActions + '</div></article>';
    }).join("") || '<p class="muted">Сохранённых неактивных Wi-Fi профилей нет.</p>';
    var configurable = networkDevices.filter(function (device) {
      return (device.kind === "wifi" || device.kind === "ethernet") && device.state !== "не обнаружен" && !!device.mac;
    });
    var discoverySelect = $("discovery-interface");
    var previousDiscovery = discoverySelect.value || "all";
    var discoveryInterfaces = networkDevices.filter(function (device) {
      return (device.addresses || []).some(function (address) { return /^\d+\.\d+\.\d+\.\d+\/\d+$/.test(address); });
    });
    discoverySelect.innerHTML = '<option value="all">Все</option>' + discoveryInterfaces.map(function (device) {
      var ips = (device.addresses || []).filter(function (address) { return /^\d+\.\d+\.\d+\.\d+\//.test(address); }).join(", ");
      return '<option value="' + escapeAttr(device.interface) + '">' +
        escapeHtml(device.interface + " · " + ips.split(", ").map(formatNetworkAddress).join(", ")) + '</option>';
    }).join("");
    if (previousDiscovery === "all" || discoveryInterfaces.some(function (device) { return device.interface === previousDiscovery; })) {
      discoverySelect.value = previousDiscovery;
    } else {
      discoverySelect.value = "all";
    }
    var updateInterface = $("update-interface");
    if (updateInterface) {
      var eligible = networkDevices.filter(function (device) {
        return device.state === "connected" && !!device.gateway &&
          (device.addresses || []).some(function (address) { return /^\d+\.\d+\.\d+\.\d+\//.test(address); });
      });
      var previousUpdateInterface = updateInterface.value || "auto";
      updateInterface.innerHTML = '<option value="auto">Автоматически (маршрут по умолчанию)</option>' +
        eligible.map(function (device) {
          var ip = (device.addresses || []).find(function (address) { return /^\d+\.\d+\.\d+\.\d+\//.test(address); }) || "";
          var kind = device.kind === "wifi" ? "Wi-Fi" : "Ethernet";
          var defaultRoute = (device.routes || []).some(function (route) { return route.is_default; });
          return '<option value="' + escapeAttr(device.interface) + '">' +
            escapeHtml((defaultRoute ? "Маршрут по умолчанию · " : "") + device.interface + " · " + kind +
              (device.connection ? " · " + device.connection : "") + " · " + formatNetworkAddress(ip) +
              " · шлюз " + device.gateway) + '</option>';
        }).join("");
      if (previousUpdateInterface === "auto" || eligible.some(function (device) { return device.interface === previousUpdateInterface; })) {
        updateInterface.value = previousUpdateInterface;
      } else updateInterface.value = "auto";
    }
    updateDiscoverySubnet();
    ["nat-ingress", "nat-egress"].forEach(function (id) {
      var select = $(id);
      var previous = select.value;
      select.innerHTML = configurable.map(function (device) {
        return '<option value="' + escapeAttr(device.interface) + '">' +
          escapeHtml(device.interface + " · " + device.kind) + '</option>';
      }).join("");
      if (configurable.some(function (device) { return device.interface === previous; })) select.value = previous;
    });
    var forwarding = await api("/api/network/forwarding").catch(function (error) {
      $("network-forwarding-list").innerHTML = '<p class="muted">' + escapeHtml(error.message || String(error)) + '</p>';
      return { rules: [] };
    });
    $("network-forwarding-list").innerHTML = (forwarding.rules || []).map(function (rule) {
      return '<article class="list-item"><div><strong>' +
        escapeHtml(rule.ingress_interface + " · " + rule.protocol.toUpperCase() + "/" + rule.external_port) +
        '</strong><small>Источник: ' + escapeHtml(rule.source_cidr) + '</small><small>→ ' + escapeHtml(rule.destination_ip + ":" + rule.destination_port) +
        ' через ' + escapeHtml(rule.egress_interface) + '</small><small>' +
        (rule.confirmed ? "Подтверждено" : "Ожидает подтверждения · откат через 90 секунд") +
        '</small></div>' +
        '<button type="button" class="secondary" data-forwarding-delete="' + escapeAttr(rule.id) + '">Отключить</button></article>';
    }).join("") || '<p class="muted">Переадресация отключена. Правил WallVision нет.</p>';
    var cameraInterfaces = configurable.filter(function (device) { return device.kind === "ethernet"; });
    var bridgeCamera = $("bridge-camera-interface");
    var previousBridgeCamera = bridgeCamera.value;
    bridgeCamera.innerHTML = '<option value="">Выберите Ethernet</option>' + cameraInterfaces.map(function (device) {
      return '<option value="' + escapeAttr(device.interface) + '">' +
        escapeHtml(device.interface + " · " + device.mac) + '</option>';
    }).join("");
    if (cameraInterfaces.some(function (device) { return device.interface === previousBridgeCamera; })) {
      bridgeCamera.value = previousBridgeCamera;
    }
    var bridgeUplink = $("bridge-uplink-interface");
    var previousBridgeUplink = bridgeUplink.value;
    bridgeUplink.innerHTML = '<option value="">Выберите uplink</option>' + configurable.map(function (device) {
      return '<option value="' + escapeAttr(device.interface) + '">' +
        escapeHtml(device.interface + " · " + device.kind + " · " + device.mac) + '</option>';
    }).join("");
    if (configurable.some(function (device) { return device.interface === previousBridgeUplink; })) {
      bridgeUplink.value = previousBridgeUplink;
    }
    updateBridgeInterfaceFields();
    var wifiDevices = configurable.filter(function (device) { return device.kind === "wifi"; });
    var wifiSelect = $("wifi-interface");
    var previousWifi = wifiSelect.value;
    wifiSelect.innerHTML = wifiDevices.map(function (device) {
      return '<option value="' + escapeAttr(device.interface) + '">' +
        escapeHtml(device.interface + (device.mac ? " · " + device.mac : "")) + '</option>';
    }).join("");
    if (wifiDevices.some(function (device) { return device.interface === previousWifi; })) wifiSelect.value = previousWifi;
    $("wifi-scan").disabled = wifiDevices.length === 0;
        // Ethernet cards are rendered once above; Wi-Fi cards live in saved profiles.

    if (!wifiDevices.length) $("wifi-networks").innerHTML = '<p class="muted">Wi-Fi адаптеры не обнаружены.</p>';
    await refreshCameraBridgeStatus();
  };
  var refreshCameraBridgeStatus = async function () {
    try {
      var status = await api("/api/network/camera-bridge");
      var active = !!status.active;
      $("bridge-deactivate").hidden = !active;
      $("bridge-apply").disabled = active || !cameraBridgeValidated;
      if (active) {
        $("bridge-result").textContent = "Camera Bridge подтверждён: камера " + status.camera_interface +
          " · uplink " + status.uplink_interface + " · " + status.camera_cidr + ".";
      }
      return status;
    } catch (error) {
      $("bridge-deactivate").hidden = true;
      return { active: false, error: error.message || String(error) };
    }
  };

  var openNetworkConfig = function (device, ssid, security) {
    if (!device) return;
    $("network-config-form").reset();
    $("network-config-interface").value = device.interface;
    $("network-config-kind").value = device.kind;
    $("network-config-mac").value = device.mac || "";
    $("network-config-ssid").value = ssid || device.ssid || "";
    var deviceSecurity = device.wifi_security || "";
    $("network-config-security").value = security || (deviceSecurity
      ? (/WPA3|SAE/i.test(deviceSecurity) ? "sae" : "wpa-psk")
      : "open");
    $("network-ipv4-method").value = "auto";
    $("network-ipv6-method").value = "auto";
    $("network-ipv4-metric").value = "100";
    $("network-ipv6-metric").value = "100";
    $("network-config-error").textContent = "";
    var isWifi = device.kind === "wifi";
    $("network-ssid-wrap").hidden = !isWifi;
    $("network-security-wrap").hidden = !isWifi;
    $("network-password-wrap").hidden = !isWifi || $("network-config-security").value === "open";
    updateNetworkIpFields();
    var configDialog = $("network-config-dialog");
    if (!configDialog.open) configDialog.showModal();
  };
  var parseNetworkList = function (value) {
    return value.split(/[,\n]/).map(function (item) { return item.trim(); }).filter(Boolean);
  };
  var cidrFromAddress = function (address) {
    var match = String(address || "").match(/^(\d{1,3}\.\d{1,3}\.\d{1,3}\.\d{1,3})\/(\d{1,2})$/);
    if (!match) return null;
    var octets = match[1].split(".").map(Number);
    var prefix = Number(match[2]);
    if (octets.some(function (part) { return part < 0 || part > 255; }) || prefix < 1 || prefix > 32) return null;
    var value = (((octets[0] << 24) >>> 0) | (octets[1] << 16) | (octets[2] << 8) | octets[3]) >>> 0;
    var mask = prefix === 0 ? 0 : (0xffffffff << (32 - prefix)) >>> 0;
    var network = (value & mask) >>> 0;
    return [network >>> 24, (network >>> 16) & 255, (network >>> 8) & 255, network & 255].join(".") + "/" + prefix;
  };
  var updateDiscoverySubnet = function () {
    var selected = $("discovery-interface").value || "all";
    var devices = networkDevices.filter(function (device) {
      return (device.addresses || []).some(function (address) { return /^\d+\.\d+\.\d+\.\d+\/\d+$/.test(address); });
    });
    if (selected !== "all") devices = devices.filter(function (device) { return device.interface === selected; });
    var cidrs = [];
    devices.forEach(function (device) {
      (device.addresses || []).forEach(function (address) {
        var cidr = cidrFromAddress(address);
        if (cidr && cidrs.indexOf(cidr) < 0) cidrs.push(cidr);
      });
    });
    $("discovery-subnet").value = cidrs.join(", ");
  };
  var parseNetworkRoutes = function (value) {
    return value.split(/[\n;]/).map(function (line) { return line.trim(); }).filter(Boolean).map(function (line) {
      var match = line.match(/^(\S+)\s+via\s+(\S+)(?:\s+metric\s+(\d+))?$/i);
      if (!match) throw new Error("Неверный формат маршрута: " + line + ". Используйте: CIDR via GATEWAY metric N");
      return { destination: match[1], next_hop: match[2], metric: match[3] ? Number(match[3]) : 100 };
    });
  };
  var updateNetworkIpFields = function () {
    var v4 = $("network-ipv4-method").value === "manual";
    var v6 = $("network-ipv6-method").value === "manual";
    $("network-ipv4-addresses").disabled = !v4;
    $("network-ipv4-gateway").disabled = !v4;
    $("network-ipv4-dns").disabled = !v4;
    $("network-ipv4-metric").disabled = $("network-ipv4-method").value === "disabled";
    $("network-ipv4-routes").disabled = $("network-ipv4-method").value === "disabled";
    $("network-ipv6-addresses").disabled = !v6;
    $("network-ipv6-gateway").disabled = !v6;
    $("network-ipv6-dns").disabled = !v6;
    $("network-ipv6-metric").disabled = $("network-ipv6-method").value === "ignore";
    $("network-ipv6-routes").disabled = $("network-ipv6-method").value === "ignore";
  };
  var submitNetworkConfig = async function (event) {
    event.preventDefault();
    $("network-config-error").textContent = "";
    var kind = $("network-config-kind").value;
    var ipv4Method = $("network-ipv4-method").value;
    var ipv6Method = $("network-ipv6-method").value;
    var ipv4 = { method: ipv4Method };
    var ipv6 = { method: ipv6Method };
    if (ipv4Method === "manual") {
      ipv4.addresses = parseNetworkList($("network-ipv4-addresses").value);
      ipv4.gateway = $("network-ipv4-gateway").value.trim() || undefined;
      ipv4.dns = parseNetworkList($("network-ipv4-dns").value);
    }
    try {
      if (ipv4Method !== "disabled") {
        if ($("network-ipv4-metric").value !== "") ipv4.route_metric = Number($("network-ipv4-metric").value);
        ipv4.routes = parseNetworkRoutes($("network-ipv4-routes").value);
      }
      if (ipv6Method !== "ignore") ipv6.routes = parseNetworkRoutes($("network-ipv6-routes").value);
    } catch (error) {
      $("network-config-error").textContent = error.message || String(error);
      return;
    }
    if (ipv6Method === "manual") {
      ipv6.addresses = parseNetworkList($("network-ipv6-addresses").value);
      ipv6.gateway = $("network-ipv6-gateway").value.trim() || undefined;
      ipv6.dns = parseNetworkList($("network-ipv6-dns").value);
    }
    if (ipv6Method !== "ignore") {
      if ($("network-ipv6-metric").value !== "") ipv6.route_metric = Number($("network-ipv6-metric").value);
    }
    var payload = {
      interface: $("network-config-interface").value,
      expected_mac: $("network-config-mac").value,
      kind: kind,
      ipv4: ipv4,
      ipv6: ipv6,
      autoconnect_priority: 100
    };
    if (kind === "wifi") {
      payload.ssid = $("network-config-ssid").value.trim();
      payload.security = $("network-config-security").value;
      if (payload.security !== "open") payload.password = $("network-config-password").value;
    }
    $("network-config-submit").disabled = true;
    try {
      var result = await api("/api/network/apply", { method: "POST", body: JSON.stringify(payload) });
      $("network-transaction-id").value = result.transaction_id;
      $("network-transaction-token").value = result.token;
      $("network-transaction-message").textContent =
        "Профиль на " + result.interface + " применён временно. На подтверждение осталось " +
        result.rollback_seconds + " секунд. Скопируйте ID и код до перехода на новый адрес.";
      $("network-config-password").value = "";
      $("network-config-dialog").close();
      $("network-transaction").scrollIntoView({ behavior: "smooth", block: "start" });
      toast("Новое соединение активно временно. Подтвердите его до истечения таймера.");
      loadNetwork().catch(function () {});
    } catch (error) {
      $("network-config-error").textContent = error.message || String(error);
    } finally {
      $("network-config-submit").disabled = false;
    }
  };
  var confirmNetworkChange = async function () {
    var transactionId = $("network-transaction-id").value.trim();
    var confirmationToken = $("network-transaction-token").value.trim();
    if (!transactionId || !confirmationToken) {
      $("network-transaction-message").textContent = "Введите ID транзакции и одноразовый код.";
      return;
    }
    try {
      var result = await api("/api/network/confirm", {
        method: "POST", body: JSON.stringify({ transaction_id: transactionId, token: confirmationToken })
      });
      $("network-transaction-message").textContent = "Новое подключение " + result.interface + " подтверждено и сохранено.";
      $("network-transaction-id").value = "";
      $("network-transaction-token").value = "";
      await loadNetwork();
      toast("Сетевое подключение подтверждено.");
    } catch (error) {
      $("network-transaction-message").textContent = error.message || String(error);
    }
  };
  var rollbackNetworkChange = async function () {
    var transactionId = $("network-transaction-id").value.trim();
    var confirmationToken = $("network-transaction-token").value.trim();
    if (!transactionId || !confirmationToken) {
      $("network-transaction-message").textContent = "Введите ID транзакции и одноразовый код.";
      return;
    }
    try {
      var result = await api("/api/network/rollback", {
        method: "POST", body: JSON.stringify({ transaction_id: transactionId, token: confirmationToken })
      });
      $("network-transaction-message").textContent = result.rolled_back
        ? "Прежнее сетевое подключение восстановлено."
        : (result.reason || "Транзакция уже завершена.");
      $("network-transaction-id").value = "";
      $("network-transaction-token").value = "";
      await loadNetwork();
    } catch (error) {
      $("network-transaction-message").textContent = error.message || String(error);
    }
  };
  var addNetworkForwarding = async function (event) {
    event.preventDefault();
    $("network-forwarding-error").textContent = "";
    var ingress = networkDevices.find(function (device) { return device.interface === $("nat-ingress").value; });
    var egress = networkDevices.find(function (device) { return device.interface === $("nat-egress").value; });
    if (!ingress || !egress) {
      $("network-forwarding-error").textContent = "Выберите два обнаруженных сетевых адаптера.";
      return;
    }
    if (!window.confirm("Создать входящее DNAT-правило? Оно может открыть доступ к камере через выбранный входящий интерфейс.")) return;
    var payload = {
      ingress_interface: ingress.interface, ingress_mac: ingress.mac || "",
      egress_interface: egress.interface, egress_mac: egress.mac || "",
      source_cidr: $("nat-source-cidr").value.trim(),
      protocol: $("nat-protocol").value,
      external_port: Number($("nat-external-port").value),
      destination_ip: $("nat-destination-ip").value.trim(),
      destination_port: Number($("nat-destination-port").value)
    };
    $("network-forwarding-submit").disabled = true;
    try {
      var created = await api("/api/network/forwarding", { method: "POST", body: JSON.stringify(payload) });
      $("network-forwarding-form").reset();
      $("nat-confirm-rule-id").value = created.rule.id;
      $("nat-confirm-token").value = created.confirmation_token;
      $("network-forwarding-confirm-error").textContent = "";
      $("network-forwarding-confirmation").hidden = false;
      await loadNetwork();
      toast("Правило создано временно. Проверьте доступность и подтвердите в течение 90 секунд.");
    } catch (error) {
      $("network-forwarding-error").textContent = error.message || String(error);
    } finally { $("network-forwarding-submit").disabled = false; }
  };
  var confirmNetworkForwarding = async function (event) {
    event.preventDefault();
    $("network-forwarding-confirm-error").textContent = "";
    var ruleId = $("nat-confirm-rule-id").value.trim();
    var token = $("nat-confirm-token").value.trim();
    try {
      await api("/api/network/forwarding/" + encodeURIComponent(ruleId) + "/confirm", {
        method: "POST", body: JSON.stringify({ token: token })
      });
      $("nat-confirm-token").value = "";
      $("network-forwarding-confirmation").hidden = true;
      await loadNetwork();
      toast("Правило DNAT подтверждено и сохранено.");
    } catch (error) {
      $("network-forwarding-confirm-error").textContent = error.message || String(error);
    }
  };
  var deleteNetworkForwarding = async function (ruleId) {
    if (!window.confirm("Отключить выбранное правило переадресации?")) return;
    try {
      await api("/api/network/forwarding/" + encodeURIComponent(ruleId), { method: "DELETE" });
      if ($("nat-confirm-rule-id").value === ruleId) {
        $("network-forwarding-confirmation").hidden = true;
        $("nat-confirm-token").value = "";
      }
      await loadNetwork();
      toast("Правило DNAT отключено.");
    } catch (error) { toast(error.message || String(error), true); }
  };
  var connectNetworkProfile = async function (uuid) {
    try {
      await api("/api/network/profiles/" + encodeURIComponent(uuid) + "/connect", { method: "POST" });
      toast("Подключение к сохранённой Wi-Fi-сети запущено.");
      await loadNetwork();
      await scanWifi();
    } catch (error) { toast(error.message || String(error), true); }
  };
  var disconnectNetworkProfile = async function (uuid) {
    try {
      await api("/api/network/profiles/" + encodeURIComponent(uuid) + "/disconnect", { method: "POST" });
      toast("Wi-Fi отключён. Профиль и пароль сохранены.");
      await loadNetwork();
      await scanWifi();
    } catch (error) { toast(error.message || String(error), true); }
  };
  var deleteNetworkProfile = async function (uuid, name) {
    var isWifi = typeof name === "string" && name.length > 0;
    var networkName = isWifi ? " «" + name + "»" : "";
    var confirmation = isWifi
      ? "Забыть Wi-Fi-сеть" + networkName + "? Активное соединение будет отключено, сохранённый профиль и пароль удалены. Ethernet и его настройки не изменяются."
      : "Удалить сохранённый профиль WallVision?";
    if (!window.confirm(confirmation)) return;
    try {
      await api("/api/network/profiles/" + encodeURIComponent(uuid), { method: "DELETE" });
      toast(isWifi ? "Сеть забыта. Сохранённый профиль и пароль удалены." : "Профиль удалён.");
      await loadNetwork();
      if (isWifi) await scanWifi();
    } catch (error) { toast(error.message || String(error), true); }
  };
  var copyNetworkConfirmation = async function () {
    var value = $("network-transaction-id").value.trim() + "\n" + $("network-transaction-token").value.trim();
    if (!value.trim()) return;
    try {
      await navigator.clipboard.writeText(value);
      toast("ID и одноразовый код скопированы.");
    } catch (_) {
      var temporary = document.createElement("textarea");
      temporary.value = value;
      temporary.setAttribute("readonly", "");
      temporary.style.position = "absolute";
      temporary.style.left = "-9999px";
      document.body.appendChild(temporary);
      temporary.select();
      var copied = document.execCommand("copy");
      temporary.remove();
      toast(copied ? "ID и одноразовый код скопированы." : "Скопируйте ID и код вручную.");
    }
  };
  var pendingWifiConnection = null;
  var openWifiConnectDialog = function (ssid, security) {
    var device = networkDevices.find(function (item) { return item.interface === $("wifi-interface").value; });
    if (!device || !device.mac) {
      toast("Выбранный Wi-Fi адаптер недоступен или его MAC-адрес не определён.", true);
      return;
    }
    pendingWifiConnection = { ssid: ssid, security: security || "open", device: device };
    $("wifi-connect-ssid").textContent = ssid + " · " + device.interface;
    $("wifi-connect-password").value = "";
    $("wifi-connect-password").required = pendingWifiConnection.security !== "open";
    $("wifi-connect-password-wrap").hidden = pendingWifiConnection.security === "open";
    $("wifi-connect-error").textContent = "";
    $("wifi-connect-password").type = "password";
    $("wifi-connect-visibility").setAttribute("aria-pressed", "false");
    $("wifi-connect-visibility").setAttribute("aria-label", "Показать пароль");
    if (!$("wifi-connect-dialog").open) $("wifi-connect-dialog").showModal();
    if (pendingWifiConnection.security !== "open") $("wifi-connect-password").focus();
    else $("wifi-connect-submit").focus();
  };
  var submitWifiConnect = async function (event) {
    event.preventDefault();
    if (!pendingWifiConnection) return;
    var password = $("wifi-connect-password").value;
    if (pendingWifiConnection.security !== "open" && !password) {
      $("wifi-connect-error").textContent = "Введите пароль Wi-Fi.";
      return;
    }
    var device = pendingWifiConnection.device;
    var payload = {
      interface: device.interface,
      expected_mac: device.mac,
      kind: "wifi",
      ssid: pendingWifiConnection.ssid,
      security: pendingWifiConnection.security,
      ipv4: { method: "auto" },
      ipv6: { method: "auto" },
      autoconnect_priority: 100
    };
    if (pendingWifiConnection.security !== "open") payload.password = password;
    $("wifi-connect-submit").disabled = true;
    $("wifi-connect-error").textContent = "Проверка пароля и подключение…";
    try {
      var result = await api("/api/network/apply", { method: "POST", body: JSON.stringify(payload) });
      $("network-transaction-id").value = result.transaction_id;
      $("network-transaction-token").value = result.token;
      $("network-transaction-message").textContent =
        "Сеть «" + pendingWifiConnection.ssid + "» подключена временно. Проверьте доступ и подтвердите новое соединение в течение " +
        result.rollback_seconds + " секунд. Если не подтвердить, прежняя конфигурация восстановится автоматически.";
      $("wifi-connect-dialog").close();
      $("wifi-connect-password").value = "";
      pendingWifiConnection = null;
      toast("Wi-Fi подключён. Подтвердите новое соединение.");
      await loadNetwork();
      $("network-transaction").scrollIntoView({ behavior: "smooth", block: "start" });
    } catch (error) {
      $("wifi-connect-error").textContent = error.message || String(error);
    } finally {
      $("wifi-connect-submit").disabled = false;
    }
  };
  var scanWifi = async function () {
    var interfaceName = $("wifi-interface").value;
    if (!interfaceName) return;
    $("wifi-scan").disabled = true;
    $("network-message").textContent = "Сканирование Wi-Fi на " + interfaceName + "…";
    try {
      var data = await api("/api/network/wifi/scan", {
        method: "POST",
        body: JSON.stringify({ interface: interfaceName })
      });
      var savedProfiles = await api("/api/network/profiles").catch(function () { return { profiles: [] }; });
      $("wifi-networks").innerHTML = (data.networks || []).map(function (network) {
        var safeSsid = escapeAttr(network.ssid);
        var networkSecurity = network.security || "";
        var secured = !!(networkSecurity && networkSecurity !== "--");
        var securityMode = /WPA3|SAE/i.test(networkSecurity) ? "sae" : "wpa-psk";
        var savedProfile = (savedProfiles.profiles || []).find(function (profile) {
          return profile.kind === "wifi" && profile.interface === interfaceName && profile.name === network.ssid;
        });
        var lifecycle = savedProfile
          ? '<span class="status-pill">Сохранена</span>'
          : (!network.in_use
            ? '<button type="button" data-wifi-ssid="' + safeSsid + '" data-wifi-security="' + (secured ? securityMode : "open") + '">Подключить</button>'
            : '');
        return '<article class="list-item"><div class="network-card-info"><strong>' + escapeHtml(network.ssid) + '</strong><small>' +
          escapeHtml(network.bssid) + (network.channel ? " · канал " + escapeHtml(network.channel) : "") +
          (network.rate ? " · " + escapeHtml(network.rate) : "") + '</small></div><div class="actions network-card-actions">' +
          '<span class="status-pill">' + escapeHtml(network.signal == null ? "—" : network.signal + "%") + '</span>' +
          '<span class="muted">' + escapeHtml(network.security || "Открытая сеть") + '</span>' +
          (network.in_use ? '<span class="status-pill active-pill">Подключено</span>' : '') +
          lifecycle + '</div></article>';
      }).join("") || '<p class="muted">Wi-Fi сети не найдены.</p>';
      $("wifi-networks").hidden = false;
      $("network-message").textContent = "Сканирование " + data.interface + " завершено. Найдено уникальных сетей: " + data.networks.length + ".";
    } catch (error) {
      $("network-message").textContent = error.message || String(error);
    } finally { $("wifi-scan").disabled = !$("wifi-interface").value; }
  };
  var loadSettings = async function () {
    var s = await api("/api/settings");
    $("hdmi-brightness").value = s.hdmi_brightness_percent == null ? 100 : s.hdmi_brightness_percent;
    $("hdmi-brightness-value").textContent = $("hdmi-brightness").value + "%";
    $("rotation").value = s.rotation_interval;
    $("fullscreen-timeout").value = s.fullscreen_timeout;
    $("monitor-idle-timeout").value = s.monitor_idle_timeout_seconds == null ? 300 : s.monitor_idle_timeout_seconds;
    $("spacing").value = s.spacing;
    $("hardware-decoder-limit").value = s.hardware_decoder_limit;
    $("screen-boot-mode").value = s.screen_boot_mode || "restore";
    $("pause-off-screen").checked = !!s.pause_off_screen;
    $("debug-overlay").checked = !!s.debug_overlay;
  };
  var loadMonitorDisplay = async function () {
    var display = await api("/api/monitor/display");
    var status = display.message || "Состояние дисплея получено.";
    if (display.backlight_device) status += " Устройство подсветки: " + display.backlight_device + ".";
    if (!display.available) status = display.message || "Физический дисплей не обнаружен.";
    $("monitor-display-status").textContent = status;
    $("monitor-brightness").disabled = !display.brightness_supported;
    $("monitor-brightness-save").disabled = !display.brightness_supported;
    $("monitor-brightness").value = display.brightness_percent == null ? 100 : display.brightness_percent;
    $("monitor-brightness-value").textContent = display.brightness_percent == null ? "не поддерживается" : display.brightness_percent + "%";
    var powerToggle = $("monitor-power-toggle");
    powerToggle.disabled = !display.power_supported || display.powered == null;
    powerToggle.textContent = display.powered === false ? "Включить дисплей" : "Выключить дисплей";
    powerToggle.classList.toggle("screen-state-off", display.powered === false);
    powerToggle.classList.toggle("screen-state-on", display.powered === true);
    powerToggle.setAttribute("aria-pressed", display.powered === false ? "true" : "false");
    if (!display.power_supported) $("monitor-display-status").textContent += " Переключение питания этим драйвером не поддерживается.";
    else if (display.powered === false) $("monitor-display-status").textContent += " Подсветка выключена.";
  };
  var setMonitorDisplay = async function (patch) {
    try {
      var result = await api("/api/monitor/display", { method: "PUT", body: JSON.stringify(patch) });
      if (result && typeof result.powered === "boolean") {
        $("monitor-power-toggle").textContent = result.powered ? "Выключить дисплей" : "Включить дисплей";
        $("monitor-power-toggle").classList.toggle("screen-state-off", !result.powered);
        $("monitor-power-toggle").classList.toggle("screen-state-on", result.powered);
        $("monitor-power-toggle").setAttribute("aria-pressed", result.powered ? "false" : "true");
      }
      await loadMonitorDisplay();
      if (patch.powered != null && result.powered !== patch.powered) {
        toast("Драйвер не подтвердил переключение физического дисплея.", true);
      } else {
        toast(patch.powered == null ? "Яркость физического дисплея применена." : (patch.powered ? "Дисплей включён." : "Дисплей выключен."));
      }
    } catch (error) { toast(error.message || String(error), true); }
  };
  var loadMatterSettings = async function () {
    var results = await Promise.all([
      api("/api/matter/settings"),
      api("/api/matter/status")
    ]);
    var settings = results[0];
    var status = results[1];
    $("matter-enabled").checked = !!settings.enabled;
    $("matter-development-credentials").checked = !!settings.development_credentials;
    $("matter-network-interface").value = settings.network_interface || "";
    $("matter-unavailable").hidden = !!status.available;
    $("matter-save").disabled = !status.available;
    $("matter-enabled").disabled = !status.available;
    $("matter-development-credentials").disabled = !status.available;
    $("matter-network-interface").disabled = !status.available;
    $("matter-restart").hidden = !status.restart_required || !status.restart_available;
    var labels = {
      disabled: "Выключен",
      unavailable: "Нет Matter в сборке",
      starting: "Запускается",
      running: "Работает",
      restart_required: "Нужен перезапуск",
      stopped: "Остановлен"
    };
    var runtime = String(status.runtime || "unknown");
    $("matter-open-window").disabled = runtime !== "running";
    $("matter-status").textContent = labels[runtime] || (runtime.indexOf("failed:") === 0 ? "Ошибка запуска" : runtime);
    $("matter-status").className = "status-pill " + (runtime === "running" ? "active-pill" : (runtime.indexOf("failed:") === 0 ? "error-pill" : "pending"));
    if (!status.available) {
      $("matter-message").textContent = "Установлен пакет без Matter runtime. Поддержка Matter включается в ARM64-сборках.";
    } else if (runtime.indexOf("failed:") === 0) {
      $("matter-message").textContent = runtime.slice(7);
    } else if (status.restart_required && !status.restart_available) {
      $("matter-message").textContent = "Настройки сохранены. Перезапуск из Web Manager недоступен в этой системной конфигурации.";
    } else if (status.restart_required) {
      $("matter-message").textContent = "Настройки сохранены. Перезапустите Raspberry Pi для применения.";
    } else {
      $("matter-message").textContent = "";
    }
  };
  var loadMatterAdmin = async function () {
    var statusNode = $("matter-admin-status");
    var listNode = $("matter-fabrics-list");
    try {
      var status = await api("/api/matter/admin/status");
      statusNode.textContent = status.ready ? "Локальный администратор готов" : String(status.status || "Ожидание");
      statusNode.className = "status-pill " + (status.ready ? "active-pill" : (String(status.status || "").indexOf("failed:") === 0 ? "error-pill" : "pending"));
      $("matter-reset-fabrics").disabled = !status.ready;
      var result = await api("/api/matter/admin/fabrics");
      listNode.textContent = "";
      (result.fabrics || []).forEach(function (fabric) {
        var card = document.createElement("div");
        card.className = "matter-fabric-row";
        var details = document.createElement("div");
        var title = document.createElement("strong");
        title.textContent = fabric.label || ("Fabric " + fabric.fabric_index);
        var meta = document.createElement("p");
        meta.className = "muted";
        meta.textContent = "Index " + fabric.fabric_index + " · VID 0x" + Number(fabric.vendor_id).toString(16).toUpperCase() + " · Fabric ID " + fabric.fabric_id;
        details.appendChild(title);
        details.appendChild(meta);
        card.appendChild(details);
        if (fabric.is_local_admin) {
          var own = document.createElement("span");
          own.className = "status-pill active-pill";
          own.textContent = "WallVision";
          card.appendChild(own);
        } else {
          var remove = document.createElement("button");
          remove.type = "button";
          remove.className = "secondary";
          remove.dataset.removeFabric = String(fabric.fabric_index);
          remove.textContent = "Отозвать доступ";
          card.appendChild(remove);
        }
        listNode.appendChild(card);
      });
      if (!(result.fabrics || []).length) listNode.textContent = "Таблица Fabric пуста.";
    } catch (error) {
      statusNode.textContent = "Нет связи с администратором";
      statusNode.className = "status-pill error-pill";
      listNode.textContent = error.message || String(error);
      $("matter-reset-fabrics").disabled = true;
    }
  };
  var escapeHtml = function (value) {
    return String(value).replace(/[&<>"']/g, function (ch) {
      return ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[ch];
    });
  };
  var escapeAttr = escapeHtml;

  $("login-form").addEventListener("submit", async function (event) {
    event.preventDefault();
    $("login-error").textContent = "";
    var password = $("master-password").value;
    var isSetup = !authConfigured;
    if (password.length < (isSetup ? 12 : 6) || !/^[\x20-\x7E]+$/.test(password)) {
      showError("login-error", new Error((isSetup ? "Новый пароль должен содержать не менее 12 символов в английской раскладке." : "Пароль должен содержать не менее 6 символов в английской раскладке.")));
      return;
    }
    try {
      var path = isSetup ? "/api/auth/setup" : "/api/auth/login";
      var response = await fetch(path, {
        method: "POST", credentials: "same-origin",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ password: password })
      });
      var result = await response.json();
      if (!response.ok) {
        var englishError = result.error || result.message || ("HTTP " + response.status);
        throw new Error(result.error_ru
          ? result.error_ru + "\nEnglish: " + englishError
          : "Не удалось выполнить вход в Web Manager. Подробности: " + englishError + "\nEnglish: " + englishError);
      }
      authConfigured = true;
      cameraSession = true;
      $("master-password").value = "";
      if ($("login").open) $("login").close();
      if (window.resolveCameraAuthorization) {
        window.resolveCameraAuthorization(true);
        window.resolveCameraAuthorization = null;
        pendingCameraAuthorization = null;
      }
      $("logout").textContent = "Завершить сеанс настройки";
      $("reset-panel").hidden = false;
      armIdleLogout();
      if (isSetup) await refreshAll();
    } catch (error) { showError("login-error", new Error("Ошибка входа в Web Manager.\nEnglish: " + (error.message || String(error)))); }
  });
  $("refresh").addEventListener("click", function () { refreshAll().then(function () { toast("Данные обновлены."); }).catch(function (e) { toast(e.message, true); }); });
  $("network-refresh").addEventListener("click", function () { loadNetwork().catch(function (e) { toast(e.message, true); }); });
  $("logs-refresh").addEventListener("click", function () { loadLogs().catch(function (e) { toast(e.message, true); }); });
  $("logs-limit").addEventListener("change", function () { loadLogs().catch(function (e) { toast(e.message, true); }); });
  $("wifi-scan").addEventListener("click", scanWifi);
  $("wifi-connect-form").addEventListener("submit", submitWifiConnect);
  $("wifi-connect-cancel").addEventListener("click", function () {
    $("wifi-connect-password").value = "";
    pendingWifiConnection = null;
    $("wifi-connect-dialog").close();
  });
  $("wifi-connect-visibility").addEventListener("click", function () {
    var input = $("wifi-connect-password");
    var visible = input.type === "password";
    input.type = visible ? "text" : "password";
    this.setAttribute("aria-pressed", visible ? "true" : "false");
    this.setAttribute("aria-label", visible ? "Скрыть пароль" : "Показать пароль");
  });
  document.querySelectorAll("[data-network-view]").forEach(function (button) {
    button.addEventListener("click", function () {
      var selected = this.dataset.networkView;
      document.querySelectorAll("[data-network-view]").forEach(function (item) {
        item.classList.toggle("active", item.dataset.networkView === selected);
      });
      $("network-view-connections").hidden = selected !== "connections";
      $("network-view-tools").hidden = selected !== "tools";
    });
  });
  $("network-forwarding-form").addEventListener("submit", addNetworkForwarding);
  $("network-forwarding-confirm-form").addEventListener("submit", confirmNetworkForwarding);
  $("network-forwarding-list").addEventListener("click", function (event) {
    var button = event.target.closest("[data-forwarding-delete]");
    if (button) deleteNetworkForwarding(button.dataset.forwardingDelete);
  });
  $("network-saved-profiles").addEventListener("click", function (event) {
    var settingsButton = event.target.closest("[data-network-interface]");
    if (settingsButton) {
      var settingsDevice = networkDevices.find(function (item) { return item.interface === settingsButton.dataset.networkInterface; });
      openNetworkConfig(settingsDevice);
      return;
    }
    var connectButton = event.target.closest("[data-profile-connect]");
    if (connectButton) { connectNetworkProfile(connectButton.dataset.profileConnect); return; }
    var disconnectButton = event.target.closest("[data-profile-disconnect]");
    if (disconnectButton) { disconnectNetworkProfile(disconnectButton.dataset.profileDisconnect); return; }
    var forgetButton = event.target.closest("[data-profile-forget]");
    if (forgetButton) { deleteNetworkProfile(forgetButton.dataset.profileForget, forgetButton.dataset.profileName); return; }
    var deleteButton = event.target.closest("[data-profile-delete]");
    if (deleteButton) deleteNetworkProfile(deleteButton.dataset.profileDelete);
  });
  $("network-devices").addEventListener("click", function (event) {
    var button = event.target.closest("[data-network-interface]");
    if (!button) return;
    var device = networkDevices.find(function (item) { return item.interface === button.dataset.networkInterface; });
    openNetworkConfig(device);
  });
  $("wifi-networks").addEventListener("click", function (event) {
    var connectButton = event.target.closest("[data-wifi-profile-connect]");
    if (connectButton) { connectNetworkProfile(connectButton.dataset.wifiProfileConnect); return; }
    var disconnectButton = event.target.closest("[data-wifi-profile-disconnect]");
    if (disconnectButton) { disconnectNetworkProfile(disconnectButton.dataset.wifiProfileDisconnect); return; }
    var forgetButton = event.target.closest("[data-wifi-profile-forget]");
    if (forgetButton) { deleteNetworkProfile(forgetButton.dataset.wifiProfileForget, forgetButton.dataset.wifiProfileName); return; }
    var button = event.target.closest("[data-wifi-ssid]");
    if (!button) return;
    openWifiConnectDialog(button.dataset.wifiSsid, button.dataset.wifiSecurity);
  });
  $("network-config-form").addEventListener("submit", submitNetworkConfig);
  $("network-config-cancel").addEventListener("click", function () { $("network-config-dialog").close(); });
  $("network-config-security").addEventListener("change", function () {
    $("network-password-wrap").hidden = $("network-config-kind").value !== "wifi" || this.value === "open";
  });
  $("network-ipv4-method").addEventListener("change", updateNetworkIpFields);
  $("network-ipv6-method").addEventListener("change", updateNetworkIpFields);
  $("network-confirm").addEventListener("click", confirmNetworkChange);
  $("network-rollback").addEventListener("click", rollbackNetworkChange);
  $("network-transaction-copy").addEventListener("click", copyNetworkConfirmation);
  $("update-open").addEventListener("click", openUpdateDialog);
  $("update-version-select").addEventListener("change", function () {
    selectedUpdateRelease = updateReleases.find(function (item) { return item.version === $("update-version-select").value; }) || null;
    renderSelectedUpdateRelease();
  });
  $("update-version-close").addEventListener("click", function () { $("update-version-dialog").close(); });
  $("update-dialog-install").addEventListener("click", async function () {
    if (!selectedUpdateRelease || !selectedUpdateRelease.can_install) return;
    try {
      await loadNetwork();
      $("update-version-dialog").close();
      $("update-interface-error").textContent = "";
      $("update-interface-dialog").showModal();
    } catch (error) {
      $("update-version-error").textContent = error.message || String(error);
    }
  });
  $("update-interface-cancel").addEventListener("click", function () { $("update-interface-dialog").close(); });
  $("update-interface-confirm").addEventListener("click", async function () {
    if (!selectedUpdateRelease) return;
    $("update-interface-confirm").disabled = true;
    $("update-interface-error").textContent = "";
    try {
      var selectedInterface = $("update-interface").value || "auto";
      var result = await api("/api/update/install", {
        method: "POST",
        body: JSON.stringify({
          version: selectedUpdateRelease.version,
          interface: selectedInterface === "auto" ? null : selectedInterface
        })
      });
      $("update-interface-dialog").close();
      $("update-message").textContent = result.message || "Установщик подтвердил запуск.";
      $("update-result").hidden = true;
      $("update-steps").hidden = false;
      startUpdatePolling();
      await loadUpdateStatus();
    } catch (error) {
      $("update-interface-error").textContent = error.message || String(error);
    } finally {
      $("update-interface-confirm").disabled = false;
    }
  });
  $("host-restart").addEventListener("click", async function () {
    if (!window.confirm("Перезагрузить Raspberry Pi? Все активные подключения временно прервутся.")) return;
    $("host-restart").disabled = true;
    try {
      await api("/api/restart", { method: "POST" });
      $("update-message").textContent = "Команда перезагрузки принята системой.";
    } catch (error) {
      $("update-message").textContent = "Перезагрузка не выполнена: " + (error.message || String(error));
      $("host-restart").disabled = false;
    }
  });
  $("logout").addEventListener("click", function () {
    if (cameraSession) logout(false);
    else ensureCameraAuthorization();
  });
  $("auth-cancel").addEventListener("click", function () {
    if ($("login").open) $("login").close();
    if (window.resolveCameraAuthorization) {
      window.resolveCameraAuthorization(false);
      window.resolveCameraAuthorization = null;
      pendingCameraAuthorization = null;
    }
  });
  $("camera-credential-profile").addEventListener("change", function () {
    applyCredentialProfile(this.value, "camera");
  });
  $("nvr-credential-profile").addEventListener("change", function () {
    applyCredentialProfile(this.value, "nvr");
  });
  $("camera-credential-form").addEventListener("submit", async function (event) {
    event.preventDefault();
    $("credential-error").textContent = "";
    try {
      await api("/api/camera-credentials", {
        method: "POST",
        body: JSON.stringify({
          name: $("credential-name").value.trim(),
          username: $("credential-username").value.trim(),
          password: $("credential-password").value
        })
      });
      $("camera-credential-form").reset();
      await loadCameraCredentials();
      toast("Набор учётных данных сохранён в зашифрованном виде.");
    } catch (error) {
      showError("credential-error", error);
    } finally {
      $("credential-password").value = "";
    }
  });
  $("camera-credential-list").addEventListener("click", async function (event) {
    var useButton = event.target.closest(".credential-use");
    if (useButton) {
      if ($("camera-form").hidden) $("camera-add-toggle").click();
      $("camera-credential-profile").value = useButton.dataset.id;
      await applyCredentialProfile(useButton.dataset.id, "camera");
      $("camera-form").scrollIntoView({ behavior: "smooth", block: "start" });
      return;
    }
    var deleteButton = event.target.closest(".credential-delete");
    if (deleteButton) {
      if (!window.confirm("Удалить сохранённый набор учётных данных? Уже добавленные камеры не изменятся.")) return;
      try {
        await api("/api/camera-credentials/" + encodeURIComponent(deleteButton.dataset.id), { method: "DELETE" });
        await loadCameraCredentials();
        toast("Набор удалён.");
      } catch (error) { toast(error.message, true); }
    }
  });
  $("camera-add-toggle").addEventListener("click", function () {
    editingCamera = null;
    $("camera-form").reset();
    $("camera-id").value = makeCameraId();
    $("camera-name").readOnly = false;
    $("camera-submit").textContent = "Сохранить камеру";
    $("camera-form").hidden = !$("camera-form").hidden;
  });
  $("camera-cancel").addEventListener("click", function () {
    editingCamera = null; $("camera-form").reset(); $("camera-id").value = ""; $("camera-name").readOnly = false;
    $("camera-submit").textContent = "Сохранить камеру"; $("camera-form").hidden = true;
  });
  $("camera-form").addEventListener("submit", async function (event) {
    event.preventDefault(); $("camera-error").textContent = "";
    var name = $("camera-name").value.trim(), url = $("camera-url").value.trim(), full = $("camera-fullscreen").value.trim();
    var username = $("camera-username").value.trim(), password = $("camera-password").value;
    var credentialProfileId = $("camera-credential-profile").value || null;
    try {
      if (!credentialProfileId) {
        url = applyRtspCredentials(url, username, password);
        if (full) full = applyRtspCredentials(full, username, password);
      }
      var payload = { id: editingCamera || $("camera-id").value, generate_id: false, name: name, url: url, fullscreen_url: full || null, credential_profile_id: credentialProfileId, decoder: $("camera-decoder").value, enabled: editingCamera ? editingCameraEnabled : true };
      if (!await ensureCameraAuthorization()) return;
      var saved = editingCamera
        ? await api("/api/cameras/" + encodeURIComponent(editingCamera), { method: "PUT", body: JSON.stringify(payload) })
        : await api("/api/cameras", { method: "POST", body: JSON.stringify(payload) });
      var savedId = editingCamera || saved.id || "";
      if (savedId && cameraPreviewUrls.has(savedId)) { URL.revokeObjectURL(cameraPreviewUrls.get(savedId)); cameraPreviewUrls.delete(savedId); }
      editingCamera = null; editingCameraEnabled = true; $("camera-form").reset(); $("camera-id").value = ""; $("camera-name").readOnly = false;
      $("camera-submit").textContent = "Сохранить камеру"; $("camera-form").hidden = true;
      await loadCameras(); await loadStatus(); toast("Камера «" + name + "» сохранена. ID: " + savedId);
    } catch (error) { showError("camera-error", error); }
  });
  var toggleOutputScreen = async function (button) {
    button.disabled = true;
    var turnOn = screenPaused;
    try {
      await api(turnOn ? "/api/resume" : "/api/pause", { method: "POST" });
      await loadStatus();
      toast(turnOn ? "Экран включён." : "Экран выключен.");
    } catch (error) { toast(error.message || String(error), true); }
    finally { button.disabled = false; }
  };
  $("screen-toggle").addEventListener("click", function () { toggleOutputScreen(this); });
  $("overview-screen-toggle").addEventListener("click", function () { toggleOutputScreen(this); });
  $("overview-camera-buttons").addEventListener("click", function (event) {
    var button = event.target.closest("button[data-camera-id]");
    if (button) selectOverviewSource("camera", button.dataset.cameraId, button);
  });
  $("overview-panel-buttons").addEventListener("click", function (event) {
    var button = event.target.closest("button[data-panel-id]");
    if (button) selectOverviewSource("panel", button.dataset.panelId, button);
  });
  $("tv-show").addEventListener("click", async function () {
    this.disabled = true;
    try { await api("/api/tv/show", { method: "POST" }); toast("Запрос HDMI-CEC на выбор WallVision отправлен."); }
    catch (e) { toast(e.message, true); }
    finally { this.disabled = false; }
  });
  $("tv-return").addEventListener("click", async function () {
    this.disabled = true;
    try { await api("/api/tv/return", { method: "POST" }); toast("Запрос HDMI-CEC на освобождение входа отправлен."); }
    catch (e) { toast(e.message, true); }
    finally { this.disabled = false; }
  });
  $("monitor-brightness").addEventListener("input", function () {
    $("monitor-brightness-value").textContent = this.value + "%";
  });
  $("monitor-brightness-save").addEventListener("click", function () {
    setMonitorDisplay({ brightness_percent: Number($("monitor-brightness").value) });
  });
  $("monitor-power-toggle").addEventListener("click", function () {
    var turnOn = this.getAttribute("aria-pressed") === "true";
    setMonitorDisplay({ powered: turnOn });
  });
  $("hdmi-brightness").addEventListener("input", function () { $("hdmi-brightness-value").textContent = this.value + "%"; });
  $("settings-form").addEventListener("submit", async function (event) {
    event.preventDefault();
    var patch = {
      hdmi_brightness_percent: Number($("hdmi-brightness").value),
      rotation_interval: Number($("rotation").value),
      fullscreen_timeout: Number($("fullscreen-timeout").value),
      monitor_idle_timeout_seconds: Number($("monitor-idle-timeout").value),
      spacing: Number($("spacing").value),
      hardware_decoder_limit: Number($("hardware-decoder-limit").value),
      screen_boot_mode: $("screen-boot-mode").value,
      pause_off_screen: $("pause-off-screen").checked,
      debug_overlay: $("debug-overlay").checked
    };
    try { await api("/api/settings", { method: "PUT", body: JSON.stringify(patch) }); $("settings-message").textContent = "Настройки сохранены."; toast("Настройки сохранены."); }
    catch (e) { $("settings-message").textContent = e.message; }
  });
  $("backup-export-form").addEventListener("submit", async function (event) {
    event.preventDefault();
    var passphrase = $("backup-export-passphrase").value;
    $("backup-message").textContent = "Создаю и шифрую резервную копию…";
    try {
      var exportOptions = {
        method: "POST",
        credentials: "same-origin",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ passphrase: passphrase })
      };
      var response = await fetch("/api/backup/export", exportOptions);
      if (response.status === 401) {
        cameraSession = false;
        if (!(await ensureCameraAuthorization())) throw new Error("Для экспорта резервной копии требуется пароль настройки камер.");
        response = await fetch("/api/backup/export", exportOptions);
      }
      if (!response.ok) {
        var error = {};
        try { error = await response.json(); } catch (_) {}
        var englishError = error.error || error.message || ("HTTP " + response.status);
        throw new Error(error.error_ru
          ? error.error_ru + "\nEnglish: " + englishError
          : "Ошибка создания резервной копии. Подробности: " + englishError + "\nEnglish: " + englishError);
      }
      var blob = await response.blob();
      var objectUrl = URL.createObjectURL(blob);
      var link = document.createElement("a");
      link.href = objectUrl;
      link.download = "wallvision-backup.wvb";
      document.body.appendChild(link);
      link.click();
      link.remove();
      window.setTimeout(function () { URL.revokeObjectURL(objectUrl); }, 1000);
      $("backup-message").textContent = "Зашифрованная резервная копия скачана. Храните её и парольную фразу отдельно.";
    } catch (error) {
      $("backup-message").textContent = "Не удалось создать копию: " + (error.message || String(error)) + "\nEnglish: " + (error.message || String(error));
    } finally {
      $("backup-export-passphrase").value = "";
    }
  });
  $("backup-restore-form").addEventListener("submit", async function (event) {
    event.preventDefault();
    var file = $("backup-file").files[0];
    var passphrase = $("backup-restore-passphrase").value;
    if (!file) return;
    if (file.size > 16 * 1024 * 1024 + 64) {
      $("backup-message").textContent = "Файл резервной копии превышает допустимый размер.";
      return;
    }
    if (!window.confirm("Восстановить конфигурацию из выбранной копии? Текущие настройки камер и панелей будут заменены. После этого потребуется перезагрузка.")) return;
    $("backup-message").textContent = "Проверяю пароль и целостность архива…";
    try {
      var bytes = new Uint8Array(await file.arrayBuffer());
      var binary = "";
      for (var offset = 0; offset < bytes.length; offset += 0x8000) {
        binary += String.fromCharCode.apply(null, bytes.subarray(offset, Math.min(offset + 0x8000, bytes.length)));
      }
      var result = await api("/api/backup/restore", {
        method: "POST",
        body: JSON.stringify({ passphrase: passphrase, backup_base64: btoa(binary) })
      });
      $("backup-message").textContent = result.restart_required
        ? "Конфигурация восстановлена. Перезагрузите Raspberry Pi на вкладке «Состояние системы», чтобы применить её."
        : "Конфигурация восстановлена.";
      $("backup-file").value = "";
    } catch (error) {
      $("backup-message").textContent = "Восстановление не выполнено: " + (error.message || String(error));
    } finally {
      $("backup-restore-passphrase").value = "";
    }
  });
  var vendorFromText = function (value) {
    var text = String(value || "").toLowerCase();
    if (text.indexOf("hiwatch") >= 0) return "HiWatch";
    if (text.indexOf("hikvision") >= 0 || text.indexOf("hik-webs") >= 0) return "Hikvision";
    if (text.indexOf("dahua") >= 0 || text.indexOf("dvr") >= 0) return "Dahua";
    if (text.indexOf("reolink") >= 0) return "Reolink";
    if (text.indexOf("axis") >= 0) return "Axis";
    if (text.indexOf("uniview") >= 0 || text.indexOf("unv") >= 0) return "Uniview";
    if (text.indexOf("tapo") >= 0 || text.indexOf("tp-link") >= 0 || text.indexOf("tplink") >= 0) return "TP-Link / Tapo";
    return null;
  };
  var cameraVendorOptions = [
    ["auto", "Автоопределение"], ["hikvision", "Hikvision"], ["hiwatch", "HiWatch"],
    ["dahua", "Dahua"], ["uniview", "Uniview"], ["reolink", "Reolink"],
    ["tplink", "TP-Link / Tapo"], ["axis", "Axis"], ["generic", "Универсальный RTSP"],
    ["custom", "Вручную"]
  ];
  var cameraVendorKey = function (vendor) {
    var value = String(vendor || "").toLowerCase();
    if (value === "hiwatch") return "hiwatch";
    if (value === "hikvision") return "hikvision";
    if (value === "dahua") return "dahua";
    if (value === "uniview") return "uniview";
    if (value === "reolink") return "reolink";
    if (value.indexOf("tp-link") >= 0 || value.indexOf("tapo") >= 0) return "tplink";
    if (value === "axis") return "axis";
    return "auto";
  };
  var vendorRtspCandidates = function (vendor, host, port) {
    var root = "rtsp://" + host + ":" + (port || 554);
    var paths = {
      hikvision: [["Основной поток", "/Streaming/Channels/101"], ["Дополнительный поток", "/Streaming/Channels/102"]],
      hiwatch: [["Основной поток", "/Streaming/Channels/101"], ["Дополнительный поток", "/Streaming/Channels/102"]],
      dahua: [["Основной поток", "/cam/realmonitor?channel=1&subtype=0"], ["Дополнительный поток", "/cam/realmonitor?channel=1&subtype=1"]],
      uniview: [["Основной поток", "/unicast/c1/s0/live"], ["Дополнительный поток", "/unicast/c1/s1/live"]],
      reolink: [["Основной поток", "/h264Preview_01_main"], ["Дополнительный поток", "/h264Preview_01_sub"]],
      tplink: [["Основной поток", "/stream1"], ["Дополнительный поток", "/stream2"]],
      axis: [["Основной поток", "/axis-media/media.amp"]],
      generic: [["Основной поток", "/stream1"], ["Дополнительный поток", "/stream2"]]
    };
    return (paths[vendor] || paths.generic).map(function (item) {
      return { label: item[0] + " · шаблон", path: item[1], uri: root + item[1] };
    });
  };
  var authenticatedOnvifCandidates = async function (device, username, password) {
    if (!device.xaddr) return [];
    var credentials = { xaddr: device.xaddr, username: username || null, password: password || null };
    var info = await api("/api/discovery/onvif/device-info", { method: "POST", body: JSON.stringify(credentials) });
    var profiles = await api("/api/discovery/onvif/profiles", { method: "POST", body: JSON.stringify(credentials) });
    var resolved = [];
    for (const profile of (profiles.profiles || []).slice(0, 8)) {
      try {
        var stream = await api("/api/discovery/onvif/stream-uri", {
          method: "POST",
          body: JSON.stringify(Object.assign({}, credentials, { profile_token: profile.token }))
        });
        if (stream.uri) resolved.push({ name: profile.name || "", uri: stream.uri, token: profile.token });
      } catch (_) {}
    }
    var detected = vendorFromText([info.manufacturer, info.model, info.hardware_id].filter(Boolean).join(" "));
    resolved.sort(function (a, b) {
      var score = function (item) { return /sub|low|extra|secondary/i.test(item.name) ? 1 : 0; };
      return score(a) - score(b);
    });
    var candidates = resolved.map(function (item, index) {
      var isSub = /sub|low|extra|secondary/i.test(item.name) || (index > 0 && resolved.length > 1);
      return {
        label: (isSub ? "Дополнительный поток" : "Основной поток") + " · ONVIF" + (item.name ? " · " + item.name : ""),
        path: (new URL(item.uri)).pathname,
        uri: item.uri,
        vendor: detected
      };
    });
    return { vendor: detected, candidates: candidates };
  };
  $("discovery-interface").addEventListener("change", updateDiscoverySubnet);
  $("discover-all").addEventListener("click", async function () {
    var button = $("discover-all");
    var progressTimer = null;
    var discoveryStartedAt = Date.now();
    var onvifCompleted = 0;
    var onvifTotal = 0;
    var rtspCompleted = false;
    var progressStage = "Обновляю список сетевых интерфейсов";
    var updateDiscoveryProgress = function () {
      var elapsed = Math.max(0, Math.floor((Date.now() - discoveryStartedAt) / 1000));
      var elapsedText = String(Math.floor(elapsed / 60)).padStart(2, "0") + ":" +
        String(elapsed % 60).padStart(2, "0");
      var details = "ONVIF: " + onvifCompleted + "/" + onvifTotal + " интерфейсов · RTSP: " +
        (rtspCompleted ? "завершён" : "выполняется") + " · прошло " + elapsedText;
      $("discovery-progress").textContent = progressStage
        ? progressStage + " · " + details
        : details;
    };
    button.disabled = true;
    $("discovery-status").textContent = "Обновляю список интерфейсов и запускаю ONVIF + RTSP поиск…";
    $("rtsp-discovery-status").textContent = "Выполняется поиск…";
    $("discovery-onvif-list").textContent = "";
    $("discovery-rtsp-pending").textContent = "";
    $("discovery-rtsp-added").textContent = "";
    updateDiscoveryProgress();
    progressTimer = window.setInterval(updateDiscoveryProgress, 500);
    try {
      var selectedInterface = $("discovery-interface").value || "all";
      await loadNetwork();
      if (selectedInterface !== "all" && !Array.prototype.some.call($("discovery-interface").options, function (option) {
        return option.value === selectedInterface;
      })) selectedInterface = "all";
      $("discovery-interface").value = selectedInterface;
      var mainCidrs = parseNetworkList($("discovery-subnet").value);
      var extraCidrs = parseNetworkList($("discovery-additional-cidrs").value);
      var cidrs = mainCidrs.concat(extraCidrs).filter(function (cidr, index, all) {
        return all.indexOf(cidr) === index;
      });
      if (!cidrs.length) throw new Error("Не удалось определить подсеть. Выберите сетевой адаптер или укажите CIDR вручную.");
      var request = {
        subnet: cidrs[0],
        additional_cidrs: cidrs.slice(1),
        timeout_ms: 900
      };
      var interfaces = selectedInterface === "all"
        ? networkDevices.filter(function (device) {
          return (device.addresses || []).some(function (address) { return /^\d+\.\d+\.\d+\.\d+\/\d+$/.test(address); });
        }).map(function (device) { return device.interface; })
        : [selectedInterface];
      onvifTotal = interfaces.length || 1;
      progressStage = "Идёт сканирование ONVIF и RTSP";
      updateDiscoveryProgress();
      var rtspPromise = api("/api/discovery/rtsp", {
        method: "POST",
        body: JSON.stringify(Object.assign({}, request, { interface: selectedInterface === "all" ? null : selectedInterface }))
      }).then(function (result) {
        rtspCompleted = true;
        updateDiscoveryProgress();
        return result;
      });
      var onvifPromise = Promise.all((interfaces.length ? interfaces : [null]).map(function (iface) {
        return api("/api/discovery/onvif", {
          method: "POST",
          body: JSON.stringify(Object.assign({}, request, { interface: iface, timeout_ms: 5000 }))
        }).catch(function (error) {
          return { devices: [], elapsed_ms: 0, error: error.message || String(error), interface: iface };
        }).finally(function () {
          onvifCompleted += 1;
          updateDiscoveryProgress();
        });
      }));
      var results = await Promise.all([rtspPromise, onvifPromise]);
      var rtspResult = results[0];
      var onvifResults = results[1];
      var onvifByHost = {};
      onvifResults.forEach(function (result) {
        (result.devices || []).forEach(function (device) {
          onvifByHost[device.host] = device;
        });
      });
      var onvifDevices = Object.keys(onvifByHost).sort().map(function (host) {
        var device = onvifByHost[host];
        device.vendor = vendorFromText([device.types, device.scopes].filter(Boolean).join(" "));
        return device;
      });
      var rtspByHost = {};
      (rtspResult.devices || []).forEach(function (device) {
        if (!rtspByHost[device.host]) rtspByHost[device.host] = { host: device.host, rtsp: [], allCandidates: [] };
        rtspByHost[device.host].rtsp.push(device);
        (device.candidates || []).forEach(function (candidate) {
          rtspByHost[device.host].allCandidates.push({
            uri: candidate.uri, path: candidate.path, label: candidate.label, port: device.port
          });
        });
      });
      var rtspDevices = Object.keys(rtspByHost).sort().map(function (host) {
        var device = rtspByHost[host];
        var onvif = onvifByHost[host];
        device.xaddr = onvif && (onvif.xaddrs || [])[0] || null;
        device.onvif = !!onvif;
        device.vendor = device.rtsp.map(function (item) { return item.vendor; }).find(Boolean) ||
          (onvif && onvif.vendor) || null;
        return device;
      });
      var scannedNetworks = interfaces.length || 1;
      var scannedRtspAddresses = Number(rtspResult.scanned_targets || rtspResult.scanned_ports || 0);
      var discoveredHosts = {};
      onvifDevices.forEach(function (device) { discoveredHosts[device.host] = true; });
      rtspDevices.forEach(function (device) { discoveredHosts[device.host] = true; });
      var discoveredCount = Object.keys(discoveredHosts).length;
      $("discovery-status").textContent = "Готово. Проверено сетей: " + scannedNetworks +
        " · RTSP-адресов: " + scannedRtspAddresses + " · найдено устройств: " + discoveredCount + ".";
      progressStage = "";
      updateDiscoveryProgress();
      $("discovery-onvif-list").innerHTML = onvifDevices.map(function (device) {
        var xaddr = (device.xaddrs || [])[0] || "";
        return '<article class="list-item"><div><strong>' + escapeHtml(device.host) + '</strong><small>' +
          escapeHtml(device.vendor || "Производитель не определён") + '</small><small>' +
          escapeHtml(device.types || "ONVIF") + '</small><small>' +
          escapeHtml(device.scopes || "Устройство обнаружено через ONVIF") + '</small></div>' +
          '<div class="actions"><button type="button" class="secondary onvif-configure" data-host="' +
          escapeAttr(device.host) + '" data-xaddr="' + escapeAttr(xaddr) + '">Настроить</button></div></article>';
      }).join("") || '<p class="muted">ONVIF-устройства не найдены.</p>';
      window.wallvisionDiscoveryDevices = rtspDevices;
      var cameras = await api("/api/cameras");
      refreshDiscoveryCameraStates(cameras);
      Array.prototype.forEach.call(document.querySelectorAll(".onvif-configure"), function (button) {
        button.addEventListener("click", function () {
          var device = onvifDevices.find(function (item) { return item.host === button.dataset.host; });
          var httpPort = 80;
          if (button.dataset.xaddr) {
            try {
              var parsed = new URL(button.dataset.xaddr);
              httpPort = parsed.port ? Number(parsed.port) : (parsed.protocol === "https:" ? 443 : 80);
            } catch (_) {}
          }
          $("nvr-panel").hidden = false;
          $("nvr-host").value = device.host;
          $("nvr-http-port").value = httpPort;
          $("nvr-rtsp-port").value = 554;
          $("nvr-vendor").value = device.vendor === "Hikvision" ? "hikvision" : device.vendor === "Dahua" ? "dahua" : "auto";
          $("nvr-status").textContent = "Выбрано ONVIF-устройство " + device.host + ". Укажите учётные данные и нажмите «Найти потоки».";
          $("nvr-panel").scrollIntoView({ behavior: "smooth", block: "center" });
        });
      });
    } catch (error) {
      $("discovery-status").textContent = "Поиск не выполнен: " + (error.message || String(error));
      $("discovery-progress").textContent = "Ошибка поиска. Проверьте параметры сети и повторите попытку.";
      $("rtsp-discovery-status").textContent = "Ошибка поиска: " + (error.message || String(error));
    } finally {
      if (progressTimer !== null) window.clearInterval(progressTimer);
      button.disabled = false;
    }
  });
  $("discovery-add-selected").addEventListener("click", async function () {
    var rows = Array.prototype.slice.call(document.querySelectorAll("#discovery-rtsp-pending tr"))
      .filter(function (row) { return row.querySelector(".discovery-device-select:checked"); });
    if (!rows.length) return;
    var button = this;
    button.disabled = true;
    var added = 0;
    var failed = 0;
    for (const row of rows) {
      var device = window.wallvisionDiscoveryDevices[Number(row.dataset.discoveryDeviceIndex)];
      var status = row.querySelector(".discovery-row-status");
      var username = row.querySelector(".discovery-row-username").value.trim();
      var password = row.querySelector(".discovery-row-password").value;
      var profileId = row.querySelector(".discovery-row-profile").value || null;
      var selectedVendor = row.querySelector(".discovery-row-vendor").value;
      var detectedVendor = cameraVendorKey(device.vendor);
      var effectiveVendor = selectedVendor === "auto" ? detectedVendor : selectedVendor;
      var scannedCandidates = (device.allCandidates || []).slice();
      var presetCandidates = effectiveVendor === "custom" ? [] :
        vendorRtspCandidates(effectiveVendor === "auto" ? "generic" : effectiveVendor, device.host,
          (device.rtsp[0] && device.rtsp[0].port) || 554);
      // Put the selected manufacturer's paths first: a generic /stream1
      // candidate must never outrank a Hikvision /Streaming/Channels/101 path.
      var candidates = presetCandidates.map(function (candidate) {
        return Object.assign({}, candidate, { label: "1 · " + candidate.label });
      }).concat(scannedCandidates.map(function (candidate) {
        return Object.assign({}, candidate, { label: "2 · " + candidate.label });
      })).filter(function (candidate, index, all) {
        return all.findIndex(function (item) {
          return normalizeRtspIdentity(item.uri) === normalizeRtspIdentity(candidate.uri);
        }) === index;
      });
      status.textContent = device.xaddr ? "Проверяю ONVIF с указанными учётными данными…" : "Подготавливаю RTSP-шаблоны…";
      try {
        if (device.xaddr) {
          try {
            var onvifResult = await authenticatedOnvifCandidates(device, username, password);
            if (selectedVendor === "auto" && onvifResult.vendor) {
              effectiveVendor = cameraVendorKey(onvifResult.vendor);
            }
            var onvifCandidates = onvifResult.candidates || [];
            var detectedPresets = effectiveVendor === "auto" || effectiveVendor === "custom" ? [] :
              vendorRtspCandidates(effectiveVendor, device.host, (device.rtsp[0] && device.rtsp[0].port) || 554);
            candidates = onvifCandidates.map(function (candidate) {
              return Object.assign({}, candidate, { label: "0 · " + candidate.label });
            }).concat(candidates).filter(function (candidate, index, all) {
              return all.findIndex(function (item) { return normalizeRtspIdentity(item.uri) === normalizeRtspIdentity(candidate.uri); }) === index;
            });
          } catch (_) {
            // ONVIF is optional: vendor RTSP templates and scanned candidates remain available.
          }
        }
        if (!candidates.length) throw new Error("Не удалось сформировать RTSP-кандидаты. Выберите производителя или режим «Вручную».");
        status.textContent = "Проверяю основной и дополнительный потоки…";
        var verification = await api("/api/discovery/rtsp/verify", {
          method: "POST",
          body: JSON.stringify({
            candidates: candidates.slice(0, 24),
            username: username,
            password: password,
            credential_profile_id: profileId
          })
        });
        var valid = verification.valid_candidates || [];
        if (!valid.length) throw new Error(verification.error || "Не удалось подтвердить доступ к видеопотоку.");
        var main = valid.find(function (item) { return /основн|main/i.test(item.label); }) ||
          valid.find(function (item) { return !/дополнительн|sub/i.test(item.label); }) || valid[0];
        var sub = valid.find(function (item) { return /дополнительн|sub/i.test(item.label); }) || null;
        var hasSub = sub && normalizeRtspIdentity(sub.uri) !== normalizeRtspIdentity(main.uri);
        var mainUrl = profileId ? main.uri : applyRtspCredentials(main.uri, username, password);
        var subUrl = hasSub ? (profileId ? sub.uri : applyRtspCredentials(sub.uri, username, password)) : null;
        var payload = {
          name: "Камера " + device.host,
          generate_id: true,
          url: subUrl || mainUrl,
          fullscreen_url: subUrl ? mainUrl : null,
          credential_profile_id: profileId,
          decoder: "auto"
        };
        status.textContent = "Проверка пройдена. Добавляю камеру…";
        await api("/api/cameras", { method: "POST", body: JSON.stringify(payload) });
        status.textContent = "Добавлена";
        status.classList.remove("error");
        added++;
      } catch (error) {
        status.textContent = "Ошибка: " + (error.message || String(error));
        status.classList.add("error");
        failed++;
      }
    }
    var rowErrors = {};
    rows.forEach(function (row) {
      var index = Number(row.dataset.discoveryDeviceIndex);
      var device = window.wallvisionDiscoveryDevices[index];
      var status = row.querySelector(".discovery-row-status");
      if (device && status && status.classList.contains("error")) rowErrors[device.host] = status.textContent;
    });
    await loadCameras();
    await loadStatus();
    var cameras = await api("/api/cameras");
    refreshDiscoveryCameraStates(cameras);
    Array.prototype.forEach.call(document.querySelectorAll("#discovery-rtsp-pending tr"), function (row) {
      var device = window.wallvisionDiscoveryDevices[Number(row.dataset.discoveryDeviceIndex)];
      var status = row.querySelector(".discovery-row-status");
      if (device && status && rowErrors[device.host]) {
        status.textContent = rowErrors[device.host];
        status.classList.add("error");
      }
    });
    $("rtsp-discovery-status").textContent = "Добавлено: " + added + " · ошибок: " + failed + ".";
    toast("Добавление завершено. Успешно: " + added + ", ошибок: " + failed + (failed ? ". Проверьте строки с ошибками." : "."));
    button.disabled = !document.querySelector(".discovery-device-select:checked");
  });
  var buildNvrRtspUrl = function (streamPath) {
    var host = $("nvr-host").value.trim();
    var port = Number($("nvr-rtsp-port").value || 554);
    if (!host) throw new Error("Укажите IP-адрес NVR.");
    if (!Number.isInteger(port) || port < 1 || port > 65535) {
      throw new Error("RTSP-порт должен быть от 1 до 65535.");
    }
    var username = $("nvr-username").value.trim();
    var password = $("nvr-password").value;
    var userInfo = username
      ? encodeURIComponent(username) + (password ? ":" + encodeURIComponent(password) : "") + "@"
      : "";
    return "rtsp://" + userInfo + host + ":" + port + streamPath;
  };

  var addNvrCamera = function (channel, mainPath, subPath, channelName) {
    var host = $("nvr-host").value.trim();
    var mainUrl = mainPath ? buildNvrRtspUrl(mainPath) : "";
    var subUrl = subPath ? buildNvrRtspUrl(subPath) : "";
    if (!mainUrl) throw new Error("У канала отсутствует основной поток. Добавление отменено.");
    document.querySelector('[data-tab="cameras"]').click();
    if (!$("camera-form").hidden) $("camera-cancel").click();
    $("camera-add-toggle").click();
    $("camera-id").value = makeCameraId();
    $("camera-name").value = channelName && channelName.trim()
      ? channelName.trim()
      : "Камера " + host + " · канал " + channel;
    $("camera-name").readOnly = false;
    $("camera-url").value = subUrl || mainUrl;
    $("camera-fullscreen").value = subUrl ? mainUrl : "";
    $("camera-credential-profile").value = $("nvr-credential-profile").value || "";
    if ($("camera-credential-profile").value) {
      applyCredentialProfile($("camera-credential-profile").value, "camera");
    }
    $("camera-submit").textContent = "Сохранить камеру";
    $("camera-form").scrollIntoView({ behavior: "smooth", block: "start" });
    toast(subUrl
      ? "Подставлены основной и дополнительный потоки. Проверьте URL и сохраните камеру."
      : "Основной поток подставлен. Дополнительный поток отсутствует; камера будет добавлена без него.");
  };

  $("nvr-discover").addEventListener("click", async function () {
    var button = $("nvr-discover");
    button.disabled = true;
    $("nvr-status").textContent = "Определяю производителя и запрашиваю список потоков…";
    $("nvr-channel-list").textContent = "";
    try {
      var result = await api("/api/discovery/nvr/channels", {
        method: "POST",
        body: JSON.stringify({
          host: $("nvr-host").value.trim(),
          http_port: Number($("nvr-http-port").value || 80),
          rtsp_port: Number($("nvr-rtsp-port").value || 554),
          vendor: $("nvr-vendor").value,
          credential_profile_id: $("nvr-credential-profile").value || null,
          username: $("nvr-credential-profile").value ? null : ($("nvr-username").value.trim() || null),
          password: $("nvr-credential-profile").value ? null : ($("nvr-password").value || null)
        })
      });
      $("nvr-manual-vendor").value = result.vendor.toLowerCase();
      $("nvr-status").textContent = result.vendor + (result.model ? " · " + result.model : "")
        + " · каналов: " + result.channels.length + ". При добавлении сохраняются оба доступных потока.";
      $("nvr-channel-list").innerHTML = result.channels.map(function (channel) {
        var online = channel.online === true ? "Онлайн"
          : (channel.online === false ? "Не в сети" : "Статус неизвестен");
        return '<article class="list-item"><div><strong>' + escapeHtml(channel.name) + '</strong>' +
          '<small>Канал ' + channel.channel + ' · ' + online + '</small>' +
          (channel.source_ip ? '<small>IP камеры: ' + escapeHtml(channel.source_ip) + '</small>' : '') +
          '</div><div class="actions">' +
          '<button type="button" class="secondary nvr-add-stream" data-channel="' + channel.channel +
          '" data-name="' + escapeAttr(channel.name) + '" data-main-path="' + escapeAttr(channel.main_stream_path || "") +
          '" data-sub-path="' + escapeAttr(channel.sub_stream_path || "") + '">Добавить камеру и оба потока</button>' +
          '</div></article>';
      }).join("");
      Array.prototype.forEach.call(document.querySelectorAll(".nvr-add-stream"), function (streamButton) {
        streamButton.addEventListener("click", function () {
          try {
            addNvrCamera(
              Number(streamButton.dataset.channel),
              streamButton.dataset.mainPath,
              streamButton.dataset.subPath,
              streamButton.dataset.name
            );
          } catch (error) {
            $("nvr-status").textContent = error.message || String(error);
          }
        });
      });
    } catch (error) {
      $("nvr-status").textContent = (error.message || String(error))
        + " Можно указать производителя и номер канала вручную.";
    } finally {
      button.disabled = false;
    }
  });

  $("nvr-manual-add").addEventListener("click", function () {
    var channel = Number($("nvr-manual-channel").value);
    var vendor = $("nvr-manual-vendor").value;
    if (!Number.isInteger(channel) || channel < 1 || channel > 64) {
      $("nvr-status").textContent = "Номер канала должен быть от 1 до 64.";
      return;
    }
    var mainPath, subPath;
    if (vendor === "hikvision") {
      mainPath = "/Streaming/Channels/" + (channel * 100 + 1);
      subPath = "/Streaming/Channels/" + (channel * 100 + 2);
    } else {
      mainPath = "/cam/realmonitor?channel=" + channel + "&subtype=0";
      subPath = "/cam/realmonitor?channel=" + channel + "&subtype=1";
    }
    try {
      addNvrCamera(channel, mainPath, subPath);
    } catch (error) {
      $("nvr-status").textContent = error.message || String(error);
    }
  });

  $("panel-add-toggle").addEventListener("click", function () {
    editingPanel = null;
    $("panel-form").reset();
    $("panel-id").value = makePanelId();
    $("panel-name").value = "";
    $("panel-editor-title").textContent = "Новая панель";
    $("panel-submit").textContent = "Сохранить панель";
    $("panel-error").textContent = "";
    $("panel-editor-view").showModal();
    panelGridRows = 1;
    panelGridCols = 1;
    panelGridCameras = [[null]];
    panelGridSlots = [[null]];
    panelExtraFeedsBySlot = {};
    renderPanelPresets();
    renderVisualPanelGrid();
    syncPanelPayloadFields();
    $("panel-name").focus();
  });
  $("panel-editor-view").addEventListener("cancel", function () {
    editingPanel = null;
  });
  $("panel-cancel").addEventListener("click", function () {
    editingPanel = null;
    $("panel-form").reset();
    if ($("panel-editor-view").open) $("panel-editor-view").close();
    $("panel-error").textContent = "";
  });
  $("panel-form").addEventListener("submit", async function (event) {
    event.preventDefault();
    $("panel-error").textContent = "";
    var payload = {
      id: $("panel-id").value,
      name: $("panel-name").value.trim(),
      layout: $("panel-layout").value.trim(),
      viewports: JSON.parse($("panel-viewports").value || "[]")
    };
    if (!payload.name) {
      $("panel-error").textContent = "Укажите название панели.";
      $("panel-name").focus();
      return;
    }
    if (!payload.viewports.length) {
      $("panel-error").textContent = "Назначьте хотя бы одну камеру в сетке.";
      return;
    }
    try {
      if (editingPanel) await api("/api/panels/" + encodeURIComponent(editingPanel), { method: "PUT", body: JSON.stringify(payload) });
      else await api("/api/panels", { method: "POST", body: JSON.stringify(payload) });
      editingPanel = null;
      $("panel-form").reset();
      if ($("panel-editor-view").open) $("panel-editor-view").close();
      await loadPanels();
      await loadStatus();
      toast("Панель сохранена.");
    } catch (error) {
      $("panel-error").textContent = error.message || String(error);
    }
  });
  var updateBridgeInterfaceFields = function () {
    var camera = networkDevices.find(function (device) { return device.interface === $("bridge-camera-interface").value; });
    var uplink = networkDevices.find(function (device) { return device.interface === $("bridge-uplink-interface").value; });
    $("bridge-camera-mac").value = camera ? (camera.mac || "") : "";
    $("bridge-uplink-mac").value = uplink ? (uplink.mac || "") : "";
    if (uplink && uplink.gateway && !$("bridge-uplink-gateway").dataset.userEdited) {
      $("bridge-uplink-gateway").value = uplink.gateway;
    }
  };
  var cameraBridgeValidated = false;
  var cameraBridgeRequest = null;
  var cameraBridgeTransaction = null;
  var validateCameraBridge = async function (event) {
    event.preventDefault();
    var camera = networkDevices.find(function (device) { return device.interface === $("bridge-camera-interface").value; });
    var uplink = networkDevices.find(function (device) { return device.interface === $("bridge-uplink-interface").value; });
    if (!camera || !uplink) {
      $("bridge-result").textContent = "Выберите оба обнаруженных сетевых интерфейса.";
      return;
    }
    if (camera.interface === uplink.interface || camera.mac === uplink.mac) {
      $("bridge-result").textContent = "Интерфейсы камеры и uplink должны быть разными.";
      return;
    }
    if (!camera.mac || !uplink.mac) {
      $("bridge-result").textContent = "Нельзя проверить адаптер без MAC-адреса.";
      return;
    }
    var priority = Number($("bridge-rule-priority").value);
    var table = Number($("bridge-table").value);
    if (!Number.isInteger(priority) || priority < 1 || priority > 32765 ||
        !Number.isInteger(table) || table < 1 || table > 4294967295) {
      $("bridge-result").textContent = "Проверьте приоритет policy rule и номер таблицы маршрутизации.";
      return;
    }
    var payload = {
      camera_interface: camera.interface,
      camera_mac: camera.mac,
      uplink_interface: uplink.interface,
      uplink_mac: uplink.mac,
      uplink_gateway: $("bridge-uplink-gateway").value.trim(),
      uplink_dns: parseNetworkList($("bridge-uplink-dns").value),
      camera_cidr: $("bridge-camera-cidr").value.trim(),
      camera_address: $("bridge-camera-address").value.trim(),
      pool_start: $("bridge-pool-start").value.trim(),
      pool_end: $("bridge-pool-end").value.trim(),
      lease: $("bridge-lease").value.trim(),
      rule_priority: priority,
      table: table
    };
    cameraBridgeValidated = false;
    cameraBridgeRequest = payload;
    $("bridge-apply").disabled = true;
    $("bridge-validate").disabled = true;
    $("bridge-result").textContent = "Проверяю MAC-привязки, шлюз, пересечение подсетей и доступность policy rule…";
    $("bridge-details").hidden = true;
    try {
      var result = await api("/api/network/camera-bridge/validate", {
        method: "POST", body: JSON.stringify(payload)
      });
      cameraBridgeValidated = true;
      $("bridge-apply").disabled = false;
      $("bridge-result").textContent = "Проверка пройдена. Сеть пока не изменялась. Для активации нажмите «Временно включить мост».";
      $("bridge-details").textContent = JSON.stringify(result, null, 2);
      $("bridge-details").hidden = false;
    } catch (error) {
      cameraBridgeValidated = false;
      $("bridge-apply").disabled = true;
      $("bridge-result").textContent = "Проверка не пройдена: " + (error.message || String(error));
    } finally {
      $("bridge-validate").disabled = false;
    }
  };
  $("bridge-apply").addEventListener("click", async function () {
    if (!cameraBridgeValidated || !cameraBridgeRequest) return;
    if (!window.confirm("Временно изменить маршрутизацию, NAT и DHCP? Если не подтвердить соединение, настройки автоматически откатятся.")) return;
    $("bridge-apply").disabled = true;
    $("bridge-result").textContent = "Активирую Camera Bridge и запускаю таймер автоматического отката…";
    try {
      var result = await api("/api/network/camera-bridge/apply", {
        method: "POST", body: JSON.stringify(cameraBridgeRequest)
      });
      cameraBridgeTransaction = { transaction_id: result.transaction_id, token: result.token };
      $("bridge-transaction-id").value = result.transaction_id;
      $("bridge-transaction-token").value = result.token;
      $("bridge-transaction").hidden = false;
      $("bridge-result").textContent = "Мост включён временно. На подтверждение: " + result.rollback_seconds + " секунд.";
      toast("Camera Bridge активирован временно.");
    } catch (error) {
      $("bridge-result").textContent = "Не удалось включить Camera Bridge: " + (error.message || String(error));
      $("bridge-apply").disabled = false;
    }
  });
  $("bridge-confirm").addEventListener("click", async function () {
    if (!cameraBridgeTransaction) return;
    $("bridge-confirm").disabled = true;
    try {
      await api("/api/network/camera-bridge/confirm", {
        method: "POST", body: JSON.stringify(cameraBridgeTransaction)
      });
      cameraBridgeTransaction = null;
      $("bridge-transaction").hidden = true;
      await refreshCameraBridgeStatus();
      $("bridge-result").textContent = "Camera Bridge подтверждён и будет восстановлен после перезагрузки.";
      toast("Camera Bridge сохранён.");
    } catch (error) {
      $("bridge-result").textContent = "Подтверждение не удалось: " + (error.message || String(error));
    } finally { $("bridge-confirm").disabled = false; }
  });
  $("bridge-rollback").addEventListener("click", async function () {
    if (!cameraBridgeTransaction) return;
    $("bridge-rollback").disabled = true;
    try {
      await api("/api/network/camera-bridge/rollback", {
        method: "POST", body: JSON.stringify(cameraBridgeTransaction)
      });
      cameraBridgeTransaction = null;
      $("bridge-transaction").hidden = true;
      $("bridge-result").textContent = "Временная конфигурация Camera Bridge отменена.";
      $("bridge-apply").disabled = false;
    } catch (error) {
      $("bridge-result").textContent = "Откат не выполнен: " + (error.message || String(error));
    } finally { $("bridge-rollback").disabled = false; }
  });
  $("bridge-deactivate").addEventListener("click", async function () {
    if (!window.confirm("Отключить Camera Bridge и восстановить сохранённое состояние интерфейсов?")) return;
    $("bridge-deactivate").disabled = true;
    try {
      await api("/api/network/camera-bridge", { method: "DELETE" });
      cameraBridgeValidated = false;
      cameraBridgeRequest = null;
      $("bridge-apply").disabled = true;
      await refreshCameraBridgeStatus();
      $("bridge-result").textContent = "Camera Bridge отключён. Исходное состояние сети восстановлено.";
      toast("Camera Bridge отключён.");
    } catch (error) {
      $("bridge-result").textContent = "Не удалось отключить мост: " + (error.message || String(error));
    } finally { $("bridge-deactivate").disabled = false; }
  });
  var invalidateCameraBridgeValidation = function () {
    cameraBridgeValidated = false;
    cameraBridgeRequest = null;
    $("bridge-apply").disabled = true;
  };
  $("camera-bridge-form").addEventListener("input", invalidateCameraBridgeValidation);
  $("camera-bridge-form").addEventListener("change", invalidateCameraBridgeValidation);
  $("bridge-camera-interface").addEventListener("change", updateBridgeInterfaceFields);
  $("bridge-uplink-interface").addEventListener("change", updateBridgeInterfaceFields);
  $("bridge-uplink-gateway").addEventListener("input", function () {
    $("bridge-uplink-gateway").dataset.userEdited = "true";
  });
  $("camera-bridge-form").addEventListener("submit", validateCameraBridge);
  $("matter-save").addEventListener("click", async function () {
    $("matter-message").textContent = "";
    try {
      var settings = {
        enabled: $("matter-enabled").checked,
        development_credentials: $("matter-development-credentials").checked,
        network_interface: $("matter-network-interface").value.trim() || null
      };
      await api("/api/matter/settings", { method: "PUT", body: JSON.stringify(settings) });
      await loadMatterSettings();
      $("matter-message").textContent = "Настройки сохранены. Перезапустите Raspberry Pi для применения.";
      $("matter-restart").hidden = false;
      toast("Настройки Matter сохранены.");
    } catch (error) {
      showError("matter-message", error);
    }
  });
  $("matter-open-window").addEventListener("click", async function () {
    $("matter-pairing-message").textContent = "";
    $("matter-open-window").disabled = true;
    try {
      var result = await api("/api/matter/admin/commissioning/open", {
        method: "POST",
        body: JSON.stringify({ timeout_secs: 300 })
      });
      $("matter-manual-code").textContent = result.manual_code || "";
      $("matter-qr-payload").textContent = result.qr_payload || "";
      if (result.qr_svg) {
        $("matter-qr-image").src = "data:image/svg+xml;charset=utf-8," + encodeURIComponent(result.qr_svg);
        $("matter-qr-image").hidden = false;
      } else {
        $("matter-qr-image").removeAttribute("src");
        $("matter-qr-image").hidden = true;
      }
      $("matter-pairing-data").hidden = false;
      $("matter-close-window").hidden = false;
      $("matter-pairing-message").textContent = "Окно Enhanced Commissioning открыто. Код и QR позволяют добавить администратора — не передавайте их посторонним.";
      await loadMatterAdmin();
      toast("Окно Matter-сопряжения открыто.");
    } catch (error) {
      showError("matter-pairing-message", error);
    } finally {
      $("matter-open-window").disabled = false;
    }
  });
  $("matter-close-window").addEventListener("click", async function () {
    $("matter-close-window").disabled = true;
    try {
      await api("/api/matter/admin/commissioning/revoke", { method: "POST" });
      $("matter-pairing-data").hidden = true;
      $("matter-qr-image").removeAttribute("src");
      $("matter-qr-image").hidden = true;
      $("matter-close-window").hidden = true;
      $("matter-pairing-message").textContent = "Окно Enhanced Commissioning отозвано.";
      await loadMatterAdmin();
    } catch (error) {
      showError("matter-pairing-message", error);
    } finally {
      $("matter-close-window").disabled = false;
    }
  });
  $("matter-refresh-fabrics").addEventListener("click", loadMatterAdmin);
  $("matter-fabrics-list").addEventListener("click", async function (event) {
    var button = event.target.closest("[data-remove-fabric]");
    if (!button) return;
    var index = button.dataset.removeFabric;
    if (!window.confirm("Отозвать Fabric с индексом " + index + "? Эта экосистема потеряет доступ к WallVision.")) return;
    button.disabled = true;
    try {
      await api("/api/matter/admin/fabrics/" + encodeURIComponent(index), { method: "DELETE" });
      await loadMatterAdmin();
      toast("Доступ Matter отозван.");
    } catch (error) {
      showError("matter-pairing-message", error);
      button.disabled = false;
    }
  });
  $("matter-reset-fabrics").addEventListener("click", async function () {
    if (!window.confirm("ВНИМАНИЕ: будут удалены все Matter Fabric, кроме того, что WallVision создаст заново. Home Assistant, Apple Home, Google Home и другие экосистемы потребуется подключить повторно. Продолжить?")) return;
    var confirmation = window.prompt("Для подтверждения введите RESET_ALL_FABRICS");
    if (confirmation !== "RESET_ALL_FABRICS") return;
    var button = $("matter-reset-fabrics");
    button.disabled = true;
    try {
      await api("/api/matter/admin/reset", {
        method: "POST",
        body: JSON.stringify({ confirmation: confirmation })
      });
      $("matter-pairing-data").hidden = true;
      $("matter-qr-image").removeAttribute("src");
      $("matter-qr-image").hidden = true;
      $("matter-close-window").hidden = true;
      $("matter-pairing-message").textContent = "Matter Fabric сброшены. WallVision повторно подключён как локальный администратор.";
      await loadMatterAdmin();
      toast("Matter Fabric сброшены.");
    } catch (error) {
      showError("matter-pairing-message", error);
    } finally {
      button.disabled = false;
    }
  });
  $("matter-restart").addEventListener("click", async function () {
    if (!window.confirm("Перезапустить Raspberry Pi и применить настройки Matter?")) return;
    $("matter-restart").disabled = true;
    try {
      await api("/api/restart", { method: "POST" });
      $("matter-message").textContent = "Команда перезапуска отправлена. Соединение скоро прервётся.";
    } catch (error) {
      showError("matter-message", error);
      $("matter-restart").disabled = false;
    }
  });
  $("settings-open").addEventListener("click", function () { $("settings-dialog").showModal(); });
  $("settings-close").addEventListener("click", function () { $("settings-dialog").close(); });
  $("password-change-open").addEventListener("click", function () {
    $("settings-dialog").close();
    $("master-password-change-message").textContent = "";
    $("password-change-dialog").showModal();
  });
  $("password-change-cancel").addEventListener("click", function () { $("password-change-dialog").close(); });
  $("master-password-change-form").addEventListener("submit", async function (event) {
    event.preventDefault();
    var current = $("master-password-current").value;
    var next = $("master-password-new").value;
    var confirm = $("master-password-confirm").value;
    var message = $("master-password-change-message");
    if (next !== confirm) {
      message.textContent = "Новый пароль и подтверждение не совпадают.";
      return;
    }
    if (next.length < 12 || !/^[\x20-\x7e]+$/.test(next)) {
      message.textContent = "Новый пароль должен содержать не менее 12 печатных ASCII-символов.";
      return;
    }
    var button = this.querySelector('button[type="submit"]');
    button.disabled = true;
    message.textContent = "Изменяю пароль…";
    try {
      await api("/api/auth/change-password", {
        method: "POST",
        body: JSON.stringify({ current_password: current, new_password: next })
      });
      $("master-password-current").value = "";
      $("master-password-new").value = "";
      $("master-password-confirm").value = "";
      message.textContent = "Пароль WEB изменён. Текущий сеанс сохранён, остальные сеансы отозваны.";
      toast("Пароль WEB изменён.");
      $("password-change-dialog").close();
    } catch (error) {
      message.textContent = error.message || String(error);
    } finally {
      button.disabled = false;
    }
  });
  initializeAuth();
  ["pointerdown", "keydown", "touchstart", "mousemove", "wheel", "scroll"].forEach(function (eventName) {
    document.addEventListener(eventName, armIdleLogout, { passive: true });
  });
  Array.prototype.forEach.call(document.querySelectorAll("#manager-nav [data-tab]"), function (button) {
    button.addEventListener("click", function () {
      Array.prototype.forEach.call(document.querySelectorAll("#manager-nav .tab"), function (b) { b.classList.toggle("active", b === button); });
      Array.prototype.forEach.call(document.querySelectorAll(".tab-page"), function (page) { page.hidden = page.id !== "tab-" + button.dataset.tab; });
      if (button.dataset.tab === "discovery") loadNetwork().catch(function (error) { $("network-message").textContent = error.message || String(error); });
      if (button.dataset.tab === "integrations") loadMatterSettings().catch(function (error) { showError("matter-message", error); });
      if (button.dataset.tab === "cameras") loadCameraCredentials().catch(function (error) { toast(error.message, true); });
      if (button.dataset.tab === "admin") loadLogs().catch(function (error) { toast(error.message, true); });
    });
  });
  Array.prototype.forEach.call(document.querySelectorAll("[data-admin-page]"), function (button) {
    button.addEventListener("click", function () {
      Array.prototype.forEach.call(document.querySelectorAll("[data-admin-page]"), function (item) { item.classList.toggle("active", item === button); });
      Array.prototype.forEach.call(document.querySelectorAll(".admin-page"), function (page) {
        page.hidden = page.id !== "admin-page-" + button.dataset.adminPage;
      });
      if (button.dataset.adminPage === "logs") loadLogs().catch(function (error) { toast(error.message, true); });
      if (button.dataset.adminPage === "updates") {
        loadUpdateStatus().catch(function (error) { toast(error.message, true); });
      }
      if (button.dataset.adminPage === "network") loadNetwork().catch(function (error) { $("network-message").textContent = error.message || String(error); });
    });
  });
}());
