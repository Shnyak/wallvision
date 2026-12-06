# WallVision — TODO и журнал выполнения

Единый источник актуальных задач проекта. Перед каждым новым этапом читать этот файл и брать незавершённые пункты отсюда.

## Правила
- Статусы: TODO / IN PROGRESS / BLOCKED / DONE.
- DONE ставить только после проверки. Каждое завершение записывать в журнал с точным временем UTC (ISO 8601), commit/PR и результатом проверки.
- Частично готовые функции не отмечать DONE: разбивать на проверяемые подзадачи.
- Новые требования добавлять сюда сразу после согласования.
- При каждом обновлении отражать актуальные CI, PR и hardware validation.
- Не использовать Docker. Не менять работающие устройства и сеть без отдельного разрешения.
- PR #68 остаётся Draft; merge/release без явного согласования не выполнять.

## Текущий статус (проверено 2026-12-06)
- Основной репозиторий: [Shnyak/wallvision](https://github.com/Shnyak/wallvision), ветка `feature/web-manager-matter`.
- Основной PR: [#68](https://github.com/Shnyak/wallvision/pull/68), открыт, Draft, не слит; merge/release не выполнялись.
- Текущий branch ref HEAD: `63caa9c5a562c5d6cf1df957f1f81424e3f1d97c`; PR metadata требует повторной сверки после обновления head ref.
- Последний завершённый PR CI [47634269597](https://github.com/Shnyak/wallvision/actions/runs/47634269597) FAILED на старом HEAD `3c774db`: один тест выявил ошибочное присвоение WallVision чужого pre-existing `forward_guard`. Исправление внесено в `64a567c`, дополнительно защищён Camera Bridge от чужого guard и добавлен regression test в HEAD `63caa9c`. Новый CI run для исправленного HEAD пока не появился; CI-проверка остаётся обязательной.
- Предыдущие полные CI runs [47614837191](https://github.com/Shnyak/wallvision/actions/runs/47614837191) и [47614838368](https://github.com/Shnyak/wallvision/actions/runs/47614838368) прошли на более раннем HEAD `1d4d126`; они не подтверждают последние исправления. Package build jobs skipped согласно политике.
- Web Manager browser E2E ранее прошёл; ручная cross-browser/device проверка, реальные камеры/NVR и reboot acceptance остаются.
- NetworkManager UI/API, persistent profiles, transactional rollback, root broker, per-interface ONVIF discovery, inbound DNAT и отдельный Camera LAN Bridge реализованы в ветке. Исправление firewall guard ownership ожидает CI; аппаратная проверка адаптеров, Camera Bridge, восстановления сети и реального NAT ещё не проводилась.
- Полное удаление legacy identity `viewpie` и clean install без миграции остаются отдельным обязательным этапом.
- Спецификация сети: `docs/NETWORK_MANAGER.md`; она обновлена с описанием Camera Bridge и аппаратных ограничений.
- Monitor: [PR #9](https://github.com/Shnyak/wallvision-monitor/pull/9), Draft, не слит; HEAD `29162cabae7c544be6028db41e100ac906f549f3`; [CI run 47500200080](https://github.com/Shnyak/wallvision-monitor/actions/runs/47500200080) — SUCCESS.
- HDMI-CEC: WallVision [PR #63](https://github.com/Shnyak/wallvision/pull/63), Draft; HA integration [PR #48](https://github.com/Shnyak/wallvision-home-assistant-integration/pull/48), Draft. Аппаратная проверка не проводилась.
- Последний опубликованный WallVision release: [v0.3.6](https://github.com/Shnyak/wallvision/releases/tag/v0.3.6). v0.3.7 и Monitor release не опубликованы.
- Проверка на RegMon02/запасном SD не проводилась. Работающие устройства и сеть не изменялись.
- Готовый установочный комплект не готов; package matrix запускать только после завершения всех модулей.

## Реализованные части (не означают завершение родительских задач)
- [x] Базовый Web Manager встроен в существующий Axum HTTP server; базовые camera/panel workflows и grid assignment editor присутствуют в PR #68.
- [x] ONVIF WS-Discovery / GetDeviceInformation, Media profiles и RTSP URI extraction добавлены; Digest/Basic challenge handling реализован. Реальные камеры и NVR пока не проверены.
- [x] Начальная browser auth: master-password setup/login с PBKDF2-HMAC-SHA256 verifier, 12h HttpOnly/SameSite cookies, login rate limit и same-origin checks. Argon2id evaluation, security audit и recovery/reset остаются отдельной работой; CSRF same-origin guard покрыт интеграционными тестами.
- [x] Read-only NetworkManager inventory для всех обнаруженных устройств, включая USB/виртуальные адаптеры, и Wi-Fi scan на выбранном интерфейсе добавлены. Это проверено прежним CI; аппаратная проверка не проводилась.
- [x] Matter Core adapter и controller-agnostic architecture/docs добавлены. Это не Matter protocol runtime: commissioning, clusters, mDNS, fabrics и Multi-Admin отсутствуют.
- [x] Monitor installer имеет preflight/backup/rollback/uninstall groundwork; shell/installer CI прошёл. Это не production-ready installer и не hardware validation.
- [x] HDMI-CEC source-control API и HA service groundwork находятся в отдельных Draft PR #63 и #48; аппаратное поведение не проверено.

## P0 — обязательное для завершения текущего проекта

### CI и текущая ветка
- [x] DONE — CI для HEAD `76ef991b67feff19c1231e725056bf38110fd6e1`: Rust tests, native pipeline, FFmpeg/DRM renderer, fmt, clippy и Debian package builds Bookworm armhf, Bookworm arm64, Trixie arm64 прошли в runs 47510582992 и 47510586905.
- [x] DONE — последний подтверждённый CI run 47520483545 прошёл на branch HEAD до пакетного обновления.
- [x] DONE — Web Manager security/API test batch на code HEAD `570ee5a44ce8582a40a5fa601c56985ed9eaf920`: push CI [47563702555](https://github.com/Shnyak/wallvision/actions/runs/47563702555) и PR CI [47563707076](https://github.com/Shnyak/wallvision/actions/runs/47563707076) SUCCESS; package build skipped. Документационный HEAD `39655ae` имеет отдельный push CI `47564018741` в процессе.
- [ ] TODO — после завершения Web Manager одним крупным batch выполнить clean-install identity refactor и полный CI; package matrix должна остаться skipped.
- [ ] TODO — запускать Debian package matrix вручную только после реализации всех запланированных модулей.

### Web Manager
Связанные задачи: [#70 ONVIF](https://github.com/Shnyak/wallvision/issues/70), [#72 редакторы](https://github.com/Shnyak/wallvision/issues/72), [#73 безопасность](https://github.com/Shnyak/wallvision/issues/73).
- [x] DONE — базовый grid editor: назначение камер в ячейки, добавление строк/столбцов и сохранение через API присутствуют в PR #68.
- [x] DONE — 16×16 square preview, квадратные ячейки редактора, исправление неполных строк и client-side валидация сетки/слотов; embedded JavaScript validation прошёл в CI run 47540251948. Browser E2E ещё не проводился.
- [x] DONE — завершена client-side валидация ссылок камеры, повторных ID слотов и ссылок grid slot; Chromium E2E проверяет все три отрицательных сценария и успешное сохранение корректной панели. JSON остаётся в раскрываемом расширенном режиме. [CI run 47573265761](https://github.com/Shnyak/wallvision/actions/runs/47573265761) SUCCESS.
- [ ] TODO — проверить ONVIF discovery, Digest auth, получение профилей и RTSP URI на реальных камерах разных производителей.
- [x] DONE — добавлен vendor-specific NVR channel discovery API и Web Manager UI для Hikvision ISAPI и Dahua CGI: автоопределение производителя, список каналов, main/sub stream paths, перенос ONVIF IP в NVR форму, HTTP/RTSP ports, login/password, ручные RTSP-шаблоны и fallback по номеру канала. Пароль не возвращается API; RTSP user-info кодируется в браузере и сохраняется только через существующий encrypted vault. Добавлены unit tests парсеров, private/link-local IPv4 validation и Chromium E2E для public-IP rejection и обоих ручных URL шаблонов. [Push CI 47567895667](https://github.com/Shnyak/wallvision/actions/runs/47567895667) и [PR CI 47567900737](https://github.com/Shnyak/wallvision/actions/runs/47567900737) SUCCESS.
- [ ] TODO — проверить Hikvision/Dahua API, Digest auth, доступность каналов и RTSP URL на реальных NVR разных моделей/firmware; расширить список производителей по фактическим устройствам.
- [ ] TODO — проверить ограничения WS-Security UsernameToken и нестандартной ONVIF-аутентификации.
- [x] DONE — начальный password bootstrap/login, PBKDF2-HMAC-SHA256 verifier, 12h HttpOnly/SameSite session cookies, login rate limit и same-origin checks присутствуют в PR #68.
- [ ] TODO — усилить до production: оценить KDF (Argon2id), CSRF/revocation/logout, recovery/reset, security audit и тесты.
- [ ] IN PROGRESS — device-bound AES-256-GCM vault реализован: случайный ключ в /var/lib/wallvision, 0700/0600, автоматическая миграция plaintext URL при Config::load, шифрование при save_atomic, systemd доступ к каталогу. Symlink/TOCTOU защита усилена через pinned directory fd, openat/O_NOFOLLOW и проверку owner/type/mode ключевого файла и каталога; добавлены тесты symlink и plaintext с префиксом `wv1:`. RTSP credentials маскируются в CameraDto и Debug для FeedConfig/DecoderInner; дополнительно маскируются распространённые query-параметры `username`, `password`, `token`, `auth`, `api_key` и другие credential-like ключи. При редактировании неизменённые замаскированные user-info/query секреты восстанавливаются из сохранённой конфигурации, обычные параметры URL остаются редактируемыми. Добавлены unit tests для redaction/restore, включая совместное использование user-info и query credentials. Реализован portable backup/restore: YAML с расшифрованными URL существует только в памяти, архив защищён AES-256-GCM и PBKDF2-HMAC-SHA256 (600 000 итераций, случайная 16-byte salt, 12-byte nonce, 16-byte tag); отдельная парольная фраза 12–1024 bytes. Restore проверяет AEAD и валидирует Config до записи, затем повторно шифрует RTSP URL ключом целевого устройства; source key не экспортируется. API `/api/backup/export` и `/api/backup/restore`, UI формы добавлены в Web Manager; после restore требуется reboot. HTTP API integration test проверяет бинарный export, cache/no-store headers, отказ без токена и Origin, разрешение same-origin browser export/restore по отдельной backup passphrase без master camera session, запрет cross-origin, wrong passphrase, tampered archive, сохранность destination при ошибках и успешный restore. Unit/API tests, native pipeline, FFmpeg/DRM, fmt и Clippy прошли в [PR CI 47563707076](https://github.com/Shnyak/wallvision/actions/runs/47563707076) и [push CI 47563702555](https://github.com/Shnyak/wallvision/actions/runs/47563702555) на code HEAD `570ee5a`; package build skipped. Browser E2E и hardware reboot acceptance остаются.
- [x] DONE — базовая системная страница: uptime, CPU temperature/load, load average, RAM/root storage, decoder diagnostics, update check/install и безопасный host restart; Chromium E2E/CI прошли на HEAD `1d4d126`.
- [ ] TODO — отдельный просмотр системных логов с обязательной редактировкой секретов; реальные обновление/перезагрузка и boot recovery проверить на Raspberry Pi.
- [ ] TODO — реализовать реальные формы подключения Home Assistant и Matter commissioning; текущий раздел интеграций содержит только статические карточки.
- [ ] TODO — проверить мобильный и desktop интерфейс в браузерах.
- [x] DONE — добавлен Chromium/Playwright browser E2E на headless сервере: Manager открывается без master password; camera create/edit/delete требует мастер-сессию; session reload/logout; RTSP query-secret masking; backup download/restore без camera master session; mobile viewport smoke; NVR public-target rejection и Dahua/Hikvision manual RTSP URL construction. Скрипт `tests/web_manager_browser_e2e.js`, fixture `tests/fixtures/web_manager_browser.yaml`; latest push [47567895667](https://github.com/Shnyak/wallvision/actions/runs/47567895667) и PR [47567900737](https://github.com/Shnyak/wallvision/actions/runs/47567900737) SUCCESS.
- [ ] TODO — ручная проверка мобильной/desktop-вёрстки в разных браузерах и проверка 12h session expiry; аппаратная проверка перезагрузки на RegMon02 остаётся отдельной.

### Clean-install identity — только WallVision
- [ ] IN PROGRESS — в staged batch выполнено полное переименование установочной идентичности: package, системные user/group, service/socket units, конфигурационные пути, env names, API и updater; убраны aliases, compatibility fallbacks, migration helper и устаревшие bootstrap/build scripts.
- [ ] IN PROGRESS — добавлены проверки пакета на чистую идентичность; требуется полный поиск по репозиторию, CI и ревизия итогового .deb.
- [ ] TODO — проверить чистую установку на Raspberry Pi OS Trixie ARM64; миграция старой системы не предусмотрена.

### Сеть — встроенные и USB адаптеры
Связанная задача: [#71 NetworkManager](https://github.com/Shnyak/wallvision/issues/71).
- [x] DONE — read-only inventory перечисляет все NetworkManager устройства, включая дополнительные USB/виртуальные Ethernet и Wi-Fi; показывает MAC, driver, IPv4/IPv6, gateway и SSID активного Wi-Fi; сканирование привязано к явно выбранному Wi-Fi интерфейсу. Добавлены unit-тесты проверки имени интерфейса и точного выбора Wi-Fi адаптера. Проверено CI на commit `fcd93663`: Rust tests, native pipeline, FFmpeg/DRM renderer, fmt, clippy и все три package targets прошли в runs [47511709179](https://github.com/Shnyak/wallvision/actions/runs/47511709179) и [47511713907](https://github.com/Shnyak/wallvision/actions/runs/47511713907). Hardware validation не проводилась; сетевые профили не менялись.
- [x] DONE — Web Manager настраивает все обнаруженные Ethernet/Wi-Fi адаптеры с обязательной MAC-привязкой; поддерживает open/WPA2/WPA3-SAE, несколько профилей, автоподключение и приоритеты. WPA3 пароль проверен Chromium E2E.
- [x] DONE — DHCP/static IPv4/IPv6, DNS, gateway, default-route metrics, статические маршруты и per-interface route inventory реализованы.
- [x] DONE — ONVIF WS-Discovery привязан к выбранному адаптеру; подсеть определяется автоматически, дополнительные CIDR проверяются и объединяются с фильтром ответов. Это фильтрация multicast discovery results, не unicast port scan.
- [x] DONE — root-owned Network Broker: bounded JSON, operation/field allowlist, SO_PEERCRED с точной проверкой UID `wallvision`, без shell; Wi-Fi secrets не попадают в argv/logs.
- [x] DONE — профили сохраняются как root-owned mode-0600 keyfiles в `/etc/NetworkManager/system-connections`; они переживают выход broker/reboot. Подтверждение проверяет наличие и права файла; rollback удаляет только candidate. Добавлена запись каталога в systemd sandbox.
- [x] DONE — 90-секундная транзакция: candidate profile, одноразовый токен (хранится только hash), подтверждение из Web Manager, rollback при таймауте/ошибке и boot recovery после power loss.
- [ ] TODO — аппаратно проверить восстановление Ethernet и работу с несколькими USB адаптерами на RegMon02.

### Проброс камер / NAT / firewall
- [x] DONE — отдельный UI/API для входящего DNAT, выключенный по умолчанию. Требуются ingress/egress interfaces с MAC, TCP/UDP, ports, private IPv4 destination и explicit source CIDR; подтверждение отдельным токеном в течение 90 секунд, timeout/boot rollback.
- [x] DONE — отдельная таблица `ip wallvision`; не flush/replace чужие таблицы. Локальные TCP listeners и UDP bindings на внешнем порту выявляются и блокируют конфликт; проверка `nft --version` выполняется до изменения `ip_forward`; пакет рекомендует `nftables`.
- [x] DONE — если IPv4 forwarding был выключен до WallVision, включается `forward_guard` с policy drop: пропускает только заданный DNAT flow и established/related replies. Если forwarding был включён ранее, существующая политика не подменяется. Значение sysctl восстанавливается после удаления последнего правила.
- [x] DONE — общая `flock` блокировка сериализует API, timer rollback, boot restore и delete; устранена гонка между подтверждением NAT и таймером.
- [x] DONE — CI tests покрывают MAC binding, port conflicts, missing nftables, token hash, timer dispatch, guard chain, boot restore, deletion и sysctl rollback. Ранние push [47614837191](https://github.com/Shnyak/wallvision/actions/runs/47614837191) и PR [47614838368](https://github.com/Shnyak/wallvision/actions/runs/47614838368) SUCCESS на старом HEAD.
- [x] DONE — исправлено владение pre-existing `forward_guard`: DNAT не присваивает чужой guard и не добавляет в него правила, если forwarding уже был включён. Commit [64a567c](https://github.com/Shnyak/wallvision/commit/64a567c9c69eb53de8b619270b9697453a3f9138).
- [x] DONE — Camera Bridge отказывает в активации при обнаружении guard, не подтверждённого сохранённым состоянием WallVision; добавлен regression test. Commits [11833cc](https://github.com/Shnyak/wallvision/commit/11833cce0922d6804f49117dd50fb2c227734036) и [63caa9c](https://github.com/Shnyak/wallvision/commit/63caa9c5a562c5d6cf1df957f1f81424e3f1d97c).
- [ ] IN PROGRESS — прогнать полный CI на актуальном HEAD; последний run [47634269597](https://github.com/Shnyak/wallvision/actions/runs/47634269597) выявил regression до исправлений, новый run пока отсутствует.
- [ ] TODO — аппаратно проверить реальную достижимость камеры через DNAT, reboot restore и удаление пакета; отдельно проверить конфликты с правилами сторонних nftables таблиц.
- [x] DONE — ограничения hairpin NAT, IPv4-only DNAT, CGNAT и внешнего маршрутизатора описаны в `docs/NETWORK_MANAGER.md`.

### Camera passthrough / masquerade bridge — отдельная функция, не DNAT
- [x] DONE — отдельный opt-in Camera Bridge реализован: камера в Ethernet LAN по умолчанию `192.168.50.0/24`, адрес Pi `192.168.50.1`, DHCP dnsmasq `192.168.50.100–150`, lease 7 дней; интерфейс DHCP-only, DNS отключён.
- [x] DONE — явный выбор camera Ethernet и uplink адаптеров с MAC binding; встроенный `wlan0` защищён от выбора как uplink. NetworkManager переводит только camera interface в unmanaged с восстановлением прежнего профиля/состояния.
- [x] DONE — policy routing table 200, uplink default route, nftables forwarding и masquerade; NetworkManager dispatcher обновляет policy gateway после DHCP renew и удаляет только принадлежащий мосту маршрут при uplink down.
- [x] DONE — transactional apply/confirm/deactivate, независимый 90s rollback, boot recovery, DHCP service lifecycle, adapter reservation и shared guard coordination с DNAT. Unit tests покрывают preflight, DHCP, policy route refresh, rollback, confirmation, boot restore, MAC mismatch и конфликт транзакций.
- [ ] IN PROGRESS — повторный полный CI после последних firewall ownership fixes; аппаратная проверка остаётся отдельной.
- [ ] TODO — проверить на RegMon02/запасном SD: DHCP lease на камере, camera-to-uplink доступ, динамическую смену uplink gateway, NAT/return traffic, timeout rollback, reboot recovery, deactivate и coexistence с DNAT. Не менять текущую рабочую сеть без отдельного разрешения.

### Matter Bridge — универсальный, не HA-only
Связанная задача: [#67](https://github.com/Shnyak/wallvision/issues/67). Архитектура: [docs/MATTER_BRIDGE.md](docs/MATTER_BRIDGE.md).
- [ ] TODO — пересмотреть endpoint layout: Aggregator endpoint, bridged endpoints панелей, отдельный endpoint экрана.
- [ ] TODO — постоянное хранение соответствия WallVision panel ID ↔ Matter endpoint ID; ID не должны сдвигаться при изменении набора панелей.
- [ ] TODO — проверить Descriptor и Bridged Device Basic Information clusters, UniqueID, reachability и уведомления об изменениях.
- [ ] TODO — зафиксировать точную версию rs-matter; runtime за отдельной opt-in Cargo feature, выключенной в default build. Пока rs-matter dependency/runtime не добавлялись.
- [ ] TODO — собрать Linux ARM64 Matter accessory PoC на Raspberry Pi OS Trixie 64-bit.
- [ ] TODO — реализовать On/Off handlers панелей и экрана через typed Core adapter.
- [ ] TODO — настроить реальный Linux mDNS (Avahi/resolve после проверки Bookworm/Trixie), multicast и работу при нескольких интерфейсах.
- [ ] TODO — реализовать QR/manual pairing и commissioning напрямую в WallVision.
- [ ] TODO — сохранять fabrics/operational credentials между перезапусками; права, backup/restore и явный factory reset.
- [ ] TODO — проверить discovery/commissioning независимым Matter controller/tool, не только HA.
- [ ] TODO — Multi-Admin: второй controller/fabric, синхронизация и управление с обоих.
- [ ] TODO — добавить Web Manager controls: enable/disable, pairing, QR/manual code, endpoints, fabrics, status и revoke.
- [ ] TODO — доказать, что Matter/mDNS failure не останавливает камеры, Core API и Web Manager.
- [ ] TODO — измерить CPU/RAM на Pi 3 B+ (1 GB) и влияние на 10 камер.
- [ ] TODO — составить фактическую compatibility matrix Apple Home, Google Home, SmartThings, HA и Alice/Yandex только для поддерживаемых clusters/device types.
- [ ] TODO — Matter Camera/video оставить отдельной будущей фазой; RTSP URL сам по себе не Matter Camera.

## P1 — интеграции и системные функции
- [ ] TODO — завершить Home Assistant integration поверх общего Core API, без дублирования бизнес-логики.
- [ ] TODO — завершить HDMI-CEC: ACTIVE_SOURCE/INACTIVE_SOURCE, проверить поведение с ТВ и приставкой.
- [ ] TODO — boot screen policy, display power, last state и взаимодействие с CEC; тест без Waveshare.
- [ ] TODO — необязательный Waveshare touchscreen UI; Web Manager должен работать без дисплея.
- [ ] TODO — проверить все сценарии headless режима.

## P1 — видеостена и производительность
- [ ] TODO — проверить fullscreen на main/first stream, возврат к панели и переключения.
- [ ] TODO — проверить RTSP 404/paused/errors и отсутствие декодирования неактивных камер.
- [ ] TODO — проверить hardware decoder slots и software fallback; не приравнивать число камер к HW decoder count.
- [ ] TODO — измерить 10 камер на RegMon01 и масштабирование выше 10: CPU/RAM/FPS/bitrate.
- [ ] TODO — проверить KMS atomic commit/presentation counters и случай decoded frames при 0 presented frames.
- [ ] TODO — завершить grid editor preview и квадратную раскладку 16×16, если остаётся в утверждённом UI scope.

## P1 — WallVision Monitor / RegMon02
Репозиторий: [wallvision-monitor](https://github.com/Shnyak/wallvision-monitor), [PR #9](https://github.com/Shnyak/wallvision-monitor/pull/9), [Issue #10](https://github.com/Shnyak/wallvision-monitor/issues/10).
- [ ] TODO — довести production installer: preflight/backup/rollback/uninstall groundwork уже есть в PR #9; остаются тесты повторной установки, проверка всех отказов и hardware validation.
- [ ] TODO — получить исходник legacy Wi-Fi helper, провести аудит и заменить безопасным решением.
- [ ] TODO — стабильное определение Waveshare touchscreen вместо предположения /dev/input/event0.
- [ ] TODO — проверить Bookworm armhf/arm64 и Trixie arm64; RegMon02 целевой образ — Trixie 64-bit Lite.
- [ ] TODO — пакет/release workflow без Docker и с checksum.
- [ ] TODO — чистая установка на запасную SD, update, rollback, uninstall, reboot и восстановление сети.
- [ ] TODO — отдельно проверить Waveshare touchscreen; headless установка не должна зависеть от дисплея.

## P2 — релиз и поддержка
- [x] DONE — CI package matrix Bookworm armhf/arm64 и Trixie arm64 проходит для WallVision HEAD 76ef991b.- [ ] TODO — release workflow, публикация воспроизводимых .deb и SHA256SUMS; проверка Cargo.lock/cargo test --locked.
- [ ] TODO — проверить Cargo.lock и cargo test --locked в release workflow.
- [ ] TODO — release notes, install/upgrade/rollback guide и checksums.
- [ ] TODO — обновить документацию API, Web Manager, сети, Matter, HA и CEC.
- [ ] TODO — финальный acceptance test на запасной SD RegMon02; только после него комплект считается готовым к пользовательской проверке.

## Журнал выполненных задач

Формат: YYYY-MM-DDTHH:MM:SSZ — DONE — задача — commit/PR — проверка и результат.

2026-12-05T10:40:15Z — DONE — создан единый TODO.md с правилами статусов, приоритетами, сетевым/USB/NAT backlog, Matter, Web Manager, Monitor и журналом — [commit 7477bc9](https://github.com/Shnyak/wallvision/commit/7477bc9c56f6e525d66547c32a5e0d08e92874ee) — файл создан в рабочей ветке; содержимое проверено чтением через GitHub API. CI файла документации отдельно не запускался.

2026-12-05T10:50:47Z — DONE — синхронизирован верхний статус TODO с фактическим PR/CI; зафиксированы частичные реализации Web Manager, ONVIF, auth, NetworkManager, Matter и Monitor без ложного закрытия незавершённых задач — проверены GitHub PR metadata, CI job conclusions и связанные Issues. Документационный commit: [e65b0072](https://github.com/Shnyak/wallvision/commit/e65b0072c5c708fda7ee1613b180a7849d4baf83); CI для него запущен. Аппаратная проверка не проводилась.

2026-12-05T11:11:59Z — IN PROGRESS — добавлены unit-тесты валидации имени сетевого интерфейса и выбора точного Wi-Fi адаптера; TODO синхронизирован с USB inventory — [commit aefa8aa8](https://github.com/Shnyak/wallvision/commit/aefa8aa831f63b303ccd3d90f53de32f25ab7b1b), последующая коррекция UTC/CI статуса — [commit 2e7e0c02](https://github.com/Shnyak/wallvision/commit/2e7e0c02103416842d3d99d4817c5f1007c0c55b) — CI новых commits отменён последующими push; fixture correction ниже.

2026-12-05T11:12:35Z — IN PROGRESS — исправлен тестовый fixture: literal `\` заменён на реальные переводы строк — [commit c212b98](https://github.com/Shnyak/wallvision/commit/c212b98f79b1bcf1ef6e9cfebd9ea3720a2a748d) — CI runs 47513292225 и 47513295008 завершились FAILURE на `cargo fmt --check`; исходный код форматирования исправляется следующим commit. Hardware validation не проводилась.


2026-12-05T13:52:31Z — IN PROGRESS — staged implementation включает clean-install identity, NetworkManager broker, WPA2/WPA3 profiles, DHCP/static IPv4/IPv6, routes/metrics, per-interface ONVIF discovery, 90s profile rollback с boot recovery, opt-in DNAT с обязательным 90s confirmation, uninstall cleanup, тесты и manual package-build gate — [implementation commit 1b05d4a](https://github.com/Shnyak/wallvision/commit/1b05d4a64467fa86906a1f9274f6dcb06381c9d6). Branch ref не обновлён, CI и hardware validation не запускались.



2026-12-06T05:48:35Z — DONE — сетевой менеджер и NAT hardening прошли полный CI на code HEAD `1d4d126`: persistent NetworkManager profiles, MAC-bound mutations, WPA3 browser E2E, NAT lock, local port conflict checks, nftables preflight и default-drop guard — [push CI 47614837191](https://github.com/Shnyak/wallvision/actions/runs/47614837191), [PR CI 47614838368](https://github.com/Shnyak/wallvision/actions/runs/47614838368) SUCCESS; package build skipped. Hardware network/camera acceptance не проводилась; live network не менялась.

## Build policy
- Push/PR CI runs tests, formatting and static checks only; it does not build Debian installation packages.
- Debian armhf/arm64 package builds are gated behind manual workflow_dispatch input build_packages=true.
- Do not enable that input or create a release tag until all planned WallVision features/modules are implemented and the final test matrix is green.
- No Dockerfiles, compose configuration or container build scripts remain in the repository.

2026-12-05T14:44:32.823Z — IN PROGRESS — Web Manager: квадратный 16×16 preview, квадратные ячейки визуального редактора, удаление строк/столбцов и расширенные системные метрики; требуется embedded-JS check и полный CI после завершения веб-пакета.

2026-12-05T14:47:21.565Z — IN PROGRESS — Web Manager: добавлены управление обновлением/перезагрузкой и получение снимка камеры; визуальный редактор слотов и камер готовится к CI. Browser/hardware acceptance не проводились.

2026-12-05T14:48:01.167Z — IN PROGRESS — Web Manager: визуальное создание/удаление слотов и назначение камер реализовано поверх panel API; требуется embedded-JS validation и browser acceptance.

2026-12-05T14:49:59.934Z — IN PROGRESS — Web Manager: добавлена таблица decoder_status по каждой камере и проверка формата ID слота; требуется embedded-JS validation и CI.

2026-12-05T14:52:40.915Z — IN PROGRESS — Web Manager: добавлены копирование панели и список панелей, использующих каждую камеру; требуется embedded-JS validation и CI.


2026-12-05T16:06Z — DONE — rustfmt исправления для 29 hunk в 9 Rust-файлах записаны в ветку — commit 585927c2 — commit создан и branch ref обновлён; полная CI-проверка ожидалась в следующем batch.

2026-12-05T16:06Z — IN PROGRESS — добавлен device-bound AES-256-GCM vault для RTSP URL, отдельный machine key, автоматическая plaintext migration при загрузке, systemd/postinst permissions — commit 2620e4fa — CI run 47540251948: helper и JavaScript passed; Rust tests failed на borrow-of-moved PathBuf в тесте прав ключа; исправление и migration tests готовятся. Никаких package builds не запускалось.


2026-12-05T16:35:15Z — DONE — исправлены два rustfmt diff в тесте миграции учётных данных — [commit 6514fef3](https://github.com/Shnyak/wallvision/commit/6514fef3f9a547d9a78cb39420e2c721e3d17605) — push CI [47542883395](https://github.com/Shnyak/wallvision/actions/runs/47542883395) и PR CI [47542891856](https://github.com/Shnyak/wallvision/actions/runs/47542891856) SUCCESS; unit/native tests, FFmpeg/DRM compile, fmt и clippy прошли; package build skipped. Hardware validation не проводилась.


2026-12-05T16:50:42.210Z — DONE — CI для hardened credential key loader: [commit 858e265d](https://github.com/Shnyak/wallvision/commit/858e265dba142a254fb42c32771d0ee93b6cfe1f), [push run 47544029565](https://github.com/Shnyak/wallvision/actions/runs/47544029565) SUCCESS — зависимости, installer helper, embedded JS, Rust tests, native pipeline, FFmpeg/DRM compile, fmt и clippy прошли; package build skipped. API/log audit: RTSP credentials маскируются в CameraDto; probe error/log path не включает URL. Backup/restore не реализован; hardware/browser acceptance не проводились.


2026-12-05T16:54:02Z — REQUIREMENT CLARIFIED — master password is only an authorization gate for camera configuration changes; it must not gate normal Web Manager viewing, video wall startup, RTSP decryption, stream reconnects or reboot recovery. The daemon must unlock the device-local vault key automatically at boot. Issue #73 updated to reflect this boundary. Implemented next: global browser login removed; only POST/PUT/DELETE camera configuration routes require a master-password session. Dashboard, read-only views, display controls and other local Manager operations no longer depend on that session. Cookie-authenticated camera changes remain same-origin protected; privileged restart/update actions accept same-origin browser requests while CLI/API clients retain Bearer-token authorization.

2026-12-05T16:58:30Z — IMPLEMENTED — Web Manager no longer has a global login screen. Read-only dashboard, previews, panel switching, display settings and local Manager actions load without a master password. POST /api/cameras and PUT/DELETE /api/cameras/:name require a short-lived master-password session; the browser asks for it only when saving/deleting a camera. Same-origin browser requests can use local maintenance endpoints without exposing the service Bearer token; non-browser clients retain Bearer-token authorization for privileged restart/update actions. Added route matcher and same-origin authorization tests. CI for latest code is pending; no browser E2E or hardware test yet.


2026-12-05T19:00:00Z — DONE — CI и redaction hardening для RTSP credentials: commits `ae7803e`, `53558cb`, `69e798d`; [push run 47556003998](https://github.com/Shnyak/wallvision/actions/runs/47556003998) и [PR run 47556009053](https://github.com/Shnyak/wallvision/actions/runs/47556009053) SUCCESS — installer helper, embedded JS, Rust tests, native pipeline, FFmpeg/DRM compile, `cargo fmt --check` и Clippy прошли; package build skipped. Добавлены тесты, гарантирующие отсутствие RTSP логина/пароля в Debug output `FeedConfig` и `DecoderInner`. Browser E2E и hardware reboot validation не проводились.


2026-12-05T19:07:44Z — IN PROGRESS — добавлен encrypted portable backup/restore для Web Manager: commits `9b1cfa9`, `56e6566`, `3aae9eff`, `90a35b4`, `0dc6e30`, `a95ebd7`, `332478f`, `550e655`, `be407f9`, `c574f4d`, `640ce80`, `f5ef6c4`, `dffff61`, `962a80a`, `363bfa2`, `1c77167`. Реализованы AES-256-GCM + PBKDF2-HMAC-SHA256 600k, API export/restore, UI формы, проверка AEAD и Config до записи, повторное шифрование ключом целевого устройства. Runs 47557497649/47557502191: Rust unit tests, native pipeline и FFmpeg/DRM SUCCESS; PR fmt обнаружил только rustfmt diff, исправлено commits 962a80a/363bfa2/1c77167. Повторные push/PR runs 47557766671/47557770334 пока IN PROGRESS на установке системных зависимостей; fmt/Clippy после правок не подтверждены. Не собирались пакеты, PR не слит, hardware/browser E2E не проводились.


2026-12-05T19:41:01Z — DONE — исправлен тип HTTP response у `/api/backup/restore`: handler возвращает `Response`, чтобы применить `Cache-Control: no-store, private` и `Pragma: no-cache` — [commit 82d9dbc](https://github.com/Shnyak/wallvision/commit/82d9dbc24de345938154b10465be55286a188c46) — [CI run 47560768188](https://github.com/Shnyak/wallvision/actions/runs/47560768188) SUCCESS: installer helper, JS, Rust unit tests, native pipeline, FFmpeg/DRM, fmt и Clippy; package build skipped. Backup API E2E/browser/hardware reboot validation не проводились.


2026-12-05T19:52:00Z — IN PROGRESS — добавлен HTTP API E2E для portable backup/restore — commit `6e853bc`; CI run `47561673707` выявил исключительно rustfmt diff в `tests/api_integration.rs` (helper, embedded JS, Rust tests, native pipeline и FFmpeg/DRM прошли). Форматирование исправлено commit `9c6d06e`; повторные push/PR runs `47562502657` и `47562506531` выполняются. Пакеты не собирались; PR #68 остаётся Draft.


2026-12-05T20:11:49Z — DONE — расширено сокрытие RTSP-секретов: помимо user-info маскируются credential-like query-параметры; при редактировании замаскированные значения восстанавливаются из сохранённого URL, добавлены unit tests для redaction/restore — commits `0fe9c7e`, `e7fa2cc`, `582b172`, `f697695`, `dab8f5a`, formatting commit `570ee5a`, PR #68 — проверки: PR CI [47563707076](https://github.com/Shnyak/wallvision/actions/runs/47563707076) SUCCESS и push CI [47563702555](https://github.com/Shnyak/wallvision/actions/runs/47563702555) SUCCESS; Rust tests, native pipeline, FFmpeg/DRM, fmt, Clippy прошли. Также добавлены HTTP integration assertions для same-origin/cross-origin backup access и camera-write master-session gate. Browser E2E и hardware reboot acceptance не проводились.

2026-12-05T20:12:30Z — DONE — синхронизированы верхний статус TODO и PR #68 с фактическим code HEAD `570ee5a`, CI push/PR SUCCESS, результатами RTSP query-secret redaction и same-origin backup API tests; документационный commit `39655ae` — CI run `47564018741` запущен. Browser E2E, hardware camera/NVR и reboot acceptance остаются незавершёнными.

2026-12-05T20:12:45Z — DONE — исправлена ссылка на актуальный branch HEAD `5d8a170` после синхронизации PR #68; code CI на `570ee5a` остаётся SUCCESS, документационные CI для новых commits выполняются, package build не запускался.

2026-12-05T20:28:00Z — DONE — добавлен Chromium/Playwright browser E2E для реального Web Manager и headless API: чистый запуск без master password, master prompt для camera writes, session reload/logout, RTSP query-secret redaction/edit, backup download и restore без master session, mobile viewport smoke — commits `11897e2` и `e0c92f1`; [push CI 47565186017](https://github.com/Shnyak/wallvision/actions/runs/47565186017) и [PR CI 47565190475](https://github.com/Shnyak/wallvision/actions/runs/47565190475) SUCCESS; package build skipped. Manual cross-browser/device layout, 12h expiry and hardware reboot acceptance остаются незавершёнными.

2026-12-05T21:02:00Z — DONE — добавлены Hikvision ISAPI и Dahua CGI NVR channel discovery API и Web Manager UI: vendor auto-detect, channels/main-sub paths, ONVIF device address handoff, manual RTSP templates, credential encoding, private IPv4 SSRF guard — code commit `4ec6cf7`; parser unit tests и Chromium E2E (public IP rejected, Hikvision/Dahua URL templates) прошли в [push CI 47567895667](https://github.com/Shnyak/wallvision/actions/runs/47567895667) и [PR CI 47567900737](https://github.com/Shnyak/wallvision/actions/runs/47567900737) SUCCESS. Package build skipped. Real NVR model/firmware and RTSP hardware validation remain outstanding.


2026-12-05T21:53:26Z — DONE — расширен Chromium Web Manager E2E: проверены неизвестная камера, дублирующийся slot ID, отсутствующий grid slot и сохранение валидной панели; устранены ошибки переключения вкладок/раскрытия расширенного JSON в тесте — [commit 9e1dce9](https://github.com/Shnyak/wallvision/commit/9e1dce916e00e151ece86f85b5d32c29693738f9) — [CI run 47573265761](https://github.com/Shnyak/wallvision/actions/runs/47573265761) SUCCESS; browser E2E, Rust/API tests, native pipeline, FFmpeg/DRM, fmt и Clippy прошли; package build skipped. Реальные камеры/NVR, reboot и cross-browser hardware acceptance не проводились.

2026-12-06T09:43:05Z — IN PROGRESS — завершена программная реализация отдельного Camera LAN Bridge (DHCP dnsmasq, policy routing table 200, nftables forwarding/masquerade, NetworkManager unmanaged handoff, uplink DHCP dispatcher, timed transaction/rollback, boot restore/deactivate); обновлены `docs/NETWORK_MANAGER.md` и PR #68. Исправлен ownership bug для pre-existing `forward_guard` в DNAT и добавлен отказ Camera Bridge при foreign guard; добавлен regression test. Commits: [64a567c](https://github.com/Shnyak/wallvision/commit/64a567c9c69eb53de8b619270b9697453a3f9138), [00bbae5](https://github.com/Shnyak/wallvision/commit/00bbae5e5a058ee52d26521d15549f6721668b62), [11833cc](https://github.com/Shnyak/wallvision/commit/11833cce0922d6804f49117dd50fb2c227734036), [63caa9c](https://github.com/Shnyak/wallvision/commit/63caa9c5a562c5d6cf1df957f1f81424e3f1d97c). Последний CI [47634269597](https://github.com/Shnyak/wallvision/actions/runs/47634269597) выявил один failing regression до исправлений; новый CI для актуального HEAD пока не создан. Hardware acceptance не проводилась; live Raspberry Pi/network не изменялись.
