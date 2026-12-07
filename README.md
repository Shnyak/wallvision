# WallVision — camera wall for Raspberry Pi

> **План работ и актуальный статус:** [TODO.md](TODO.md) — единый список задач и журнал завершения с датой/временем UTC, commit/PR и результатами проверок.

> WallVision развивается как самостоятельный проект с собственной системной и пакетной идентичностью.
> Авторские уведомления исходного кода Sebastian Noack сохранены; лицензия проекта — GPL-3.0-or-later.

## Авторство модификаций

Все изменения (HTTP REST API, поддержка панелей, динамическое конфигурирование)
были **сгенерированы с помощью AI-ассистента Qwen (Alibaba Cloud)** по
техническому заданию пользователя.

Код предоставляется "как есть", без каких-либо гарантий. Перед использованием
в production требуется тщательное ревью и тестирование.
См. также [AI_GENERATED.md](AI_GENERATED.md) и [SECURITY.md](SECURITY.md).

## Отличия от оригинала

- Встроенный HTTP REST API на axum (порт 8080) для интеграции с Home Assistant
- Поддержка нескольких панелей (сцен) с graceful-переключением
- Динамическое изменение `spacing` / `pause_off_screen` / `background` /
  `rotation_interval` / `fullscreen_timeout` с сохранением в YAML
- Reference counting RTSP-декодеров: общие камеры не переподключаются при
  переключении панелей
- Автостоп декодеров при выключенном мониторе (DPMS через sysfs — работает без CEC)
- Полная совместимость с оригинальным управлением по HDMI-CEC

## Физический монитор Raspberry Pi

Опциональное управление яркостью и питанием SPI-дисплея, а также стартовый экран описаны в [документации монитора](docs/MONITOR_DISPLAY.md).

## Нативный видеоконвейер

На ARM-сборках WallVision запускает отдельный `wallvision-native`, использующий FFmpeg/libav для декодирования RTSP и настоящий DRM/KMS atomic commit для вывода кадров. API управляет дочерним рендерером: при смене панели, fullscreen, паузе/возобновлении и изменении настроек рендерер перезапускается с нужной сценой. Это освобождает DRM-ресурсы при смене сцены, но может давать короткое затемнение экрана на время перезапуска.

Для отладки рендерер можно запускать отдельно:

```bash
cargo run --release --features native-pipeline --bin wallvision-native -- /etc/wallvision/wallvision.yaml
```

По умолчанию используется `defaults.panel`; для выбора другой панели задайте `WALLVISION_PANEL=<id>` (используется единое пространство имён `WALLVISION_*`). Переменная `WALLVISION_NATIVE_RENDERER` позволяет указать путь к бинарнику, если он установлен не рядом с `wallvision`.

## HTTP API

Базовый URL: `http://<rpi-ip>:8080`. Все ответы — JSON.

**Авторизация обязательна для всех маршрутов `/api/*`.** Передавайте токен установки в заголовке `Authorization: Bearer <token>`. Токен создаётся при первой установке пакета и хранится в `/etc/wallvision/restart.env` с правами root-only. Интеграция Home Assistant отправляет его автоматически; для собственных клиентов используйте тот же заголовок. Не помещайте токен в URL и не публикуйте его в логах. API использует обычный HTTP без шифрования: ограничьте порт 8080 доверенной локальной сетью, не публикуйте его в интернете; для недоверенных сетей используйте TLS reverse proxy.

### Управление

| Метод | Путь | Описание |
|---|---|---|
| POST | `/api/pause` | Пауза: остановить все декодеры, чёрный экран |
| POST | `/api/resume` | Возобновить активную панель (сетка или fullscreen) |
| POST | `/api/grid` | Выйти из fullscreen в сетку |
| POST | `/api/fullscreen` | `{"camera":"pool","duration_seconds":60}` — переход на main-поток |
| POST | `/api/reload` | Перечитать `/etc/wallvision/wallvision.yaml` без рестарта |

### Настройки отображения

| Метод | Путь | Описание |
|---|---|---|
| GET | `/api/settings` | Текущие DisplaySettings |
| PUT | `/api/settings` | Частичное обновление (`spacing`, `background`, `pause_off_screen`, `rotation_interval`, `fullscreen_timeout`) — сохраняется в YAML и применяется на лету |

### Панели

| Метод | Путь | Описание |
|---|---|---|
| GET | `/api/panels` | Список панелей + активная |
| GET | `/api/panels/active` | Активная панель |
| GET | `/api/panels/{id}` | Полная структура панели |
| POST | `/api/panels` | Создать панель и сохранить её в YAML (валидация: уникальный id, квадратная сетка 3×3–8×8, существующие камеры) |
| PUT | `/api/panels/{id}` | Обновить и сохранить в YAML (активная — немедленно) |
| DELETE | `/api/panels/{id}` | Удалить из памяти и YAML (нельзя удалить последнюю) |
| POST | `/api/panels/{id}/activate` | Переключить панель (diff ref_count + atomic KMS commit) |

### Камеры

| Метод | Путь | Описание |
|---|---|---|
| GET | `/api/cameras` | Список камер с состоянием декодеров/ref_count |
| POST | `/api/cameras` | Добавить и сохранить в YAML (ref_count = 0, декодер стартует при первом использовании) |
| PUT | `/api/cameras/{name}` | Обновить URL и сохранить в YAML (при ref_count > 0 — перезапуск декодера) |
| DELETE | `/api/cameras/{name}` | Удалить из памяти и YAML; `409 Conflict`, если камера используется панелью |
| POST | `/api/cameras/{name}/test` | RTSP OPTIONS-проверка доступности |

### Статус

| Метод | Путь | Описание |
|---|---|---|
| GET | `/api/status` | paused/screen_off/active_panel/uptime/cpu_temp_c/active_streams и т.д. |

Пример интеграции с Home Assistant:

```yaml
# secrets.yaml: wallvision_authorization: "Bearer <token from /etc/wallvision/restart.env>"
rest_command:
  wallvision_pause:
    url: http://10.0.0.20:8080/api/pause
    method: POST
    headers:
      Authorization: !secret wallvision_authorization
  wallvision_show_outside:
    url: http://10.0.0.20:8080/api/panels/outside/activate
    method: POST
    headers:
      Authorization: !secret wallvision_authorization
  wallvision_fullscreen_gate:
    url: http://10.0.0.20:8080/api/fullscreen
    method: POST
    headers:
      Authorization: !secret wallvision_authorization
      content-type: application/json
    body: '{"camera": "gate", "duration_seconds": 60}'
```

## Конфигурация

Формат YAML (см. [examples/wallvision.example.yaml](examples/wallvision.example.yaml)):
секции `display`, `feeds` (с опциональным `fullscreen_url`), `panels`
(`layout` + `viewports`) и `defaults`. Стандартный путь:
`/etc/wallvision/wallvision.yaml`.

## Сборка и установка

### Нативная сборка (на Raspberry Pi)

```bash
sudo apt install libavformat-dev libavcodec-dev libswscale-dev \
    libavutil-dev libdrm-dev pkg-config libcec-dev
cargo build --release --features hw
sudo install -m 0755 target/release/wallvision /usr/bin/wallvision
sudo install -m 0755 target/release/wallvision-native /usr/bin/wallvision-native
```

Без аппаратного вывода (только API, для разработки):
`cargo build --release --no-default-features`.

### .deb пакет (armhf)

Пакет, системный пользователь, группа, службы, исполняемые файлы и конфигурационные пути используют только имя `wallvision`. Установка рассчитана на чистую систему; переходные псевдонимы и миграция старой установки не входят в пакет.

```bash
./scripts/build-deb.sh armhf   # cross-build в Debian Bookworm chroot, без Docker
sudo apt install ./dist/wallvision_*_armhf.deb
systemctl enable --now wallvision
```

## Тесты

```bash
cargo test --all-features          # unit + integration (axum Router)
cargo clippy --all-features -- -D warnings
cargo fmt --all -- --check
```

## Происхождение и лицензия

WallVision — самостоятельный продукт с чистой системной идентичностью. В проекте сохраняются исходные авторские уведомления и лицензия GPL-3.0-or-later; новые компоненты и дальнейшая разработка ведутся под именем WallVision.



GPL-3.0-or-later (унаследована от оригинала). Оригинальный код —
Copyright (c) Sebastian Noack.


## Web Manager

The embedded browser UI is available at `http://<wallvision-ip>:8080/manager`. It is served by the existing WallVision process; it does not need a desktop environment, a separate web server, Node.js or a database.

The Manager is served by the existing WallVision process. Its browser login uses a master password stored as a PBKDF2-HMAC-SHA256 verifier (600,000 iterations) in a private file, and issues a 12-hour HttpOnly, SameSite=Strict session cookie. Login attempts are rate-limited. The first master password is initialized once using the installation Bearer token as a bootstrap credential; the token is not stored in browser storage or static assets. The existing Bearer token remains supported for Home Assistant and command-line clients.

On the Raspberry Pi the bootstrap token can be read locally by an administrator with:

```bash
sudo sed -n -e 's/^WALLVISION_RESTART_TOKEN=//p' /etc/wallvision/restart.env
```

The Manager now supports camera add/edit/delete/test, masks RTSP user-info in API responses and preserves existing credentials when a masked URL is saved unchanged. Panel add/edit/delete/activate and a text-grid preview are available; the slot-to-camera mapping is edited as JSON. Screen boot policy, hardware decoder limit and debug overlay are also exposed.

Only the static Manager shell and login/status endpoints are public. API actions require a valid session or the installation Bearer token. The API uses ordinary HTTP on the default port 8080; keep it on a trusted LAN or put it behind a properly configured TLS reverse proxy. The camera URLs in the existing YAML configuration are still stored as plaintext in a mode-0600 file; encrypted credential-vault migration is not yet complete.

The camera discovery page sends bounded ONVIF WS-Discovery through a selected adapter. If no primary subnet is entered, the adapter subnet is derived automatically; additional CIDRs filter returned addresses. This is multicast discovery, not an arbitrary unicast port scan or NVR channel enumeration.

The staged NetworkManager work adds independent Ethernet/Wi-Fi configuration, open/WPA2/WPA3-SAE profiles, DHCP/static IPv4/IPv6, DNS, gateways, route metrics/static routes and saved-profile priorities. Mutations use a root-owned broker with SO_PEERCRED authorization and a 90-second confirm-or-rollback transaction. Pending profile changes are also rolled back on boot after a power loss. Wi-Fi secrets are stored only in root-owned NetworkManager keyfiles.

Optional camera port forwarding is explicit and off by default. It uses a dedicated nftables table, requires a source CIDR and selected ingress/egress interfaces, and tracks/restores the IPv4 forwarding sysctl. It is inbound DNAT, not inter-interface routing and not WallVision's own RTSP playback. New rules require a separate confirmation within 90 seconds or they are automatically removed. Install nftables only if this optional feature is needed.

These network changes are staged but have not yet passed CI or hardware acceptance. No Raspberry Pi or live network has been modified. The Matter panel still reports development status; no Matter server is claimed to be running.
