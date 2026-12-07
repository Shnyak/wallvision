# Web Manager and Matter Bridge architecture

Status: implementation plan, 2026-12-04. This document records the approved direction; it is not a claim that the features are already implemented.

## Product boundary

- WallVision Core owns cameras, panels, layouts, display state, runtime status and the configuration store.
- Web Manager is the single configuration UI. Camera RTSP settings, panel creation/layouts, integration setup, Matter publication, diagnostics and updates are configured here.
- Home Assistant and Alice are consumers/controllers. They must not become separate sources of camera or panel configuration.
- The Waveshare touchscreen UI is optional and is not required for setup or operation.
- No second database or duplicated configuration store.

## Web Manager

The Manager is served by the existing Axum HTTP server on the same origin as the REST API. It is a static HTML/CSS/JavaScript application embedded or served from the WallVision installation; no Node.js runtime, Python web server, Docker container or database is introduced.

The existing REST API remains the authoritative interface and the Manager calls it. Existing API routes and payloads stay backward compatible.

Initial UI areas:
1. Cameras — list, add, edit, remove, test connection, inspect configured stream profiles.
2. Panels — list, add, edit, remove, order, and edit the grid/camera assignment.
3. Display — screen state, rotation, spacing and related display settings.
4. Integrations — Home Assistant connection status and Matter bridge commissioning/publication.
5. Diagnostics — system status, camera connection errors, decoder status, API health and logs that are safe to expose.

No continuous video preview is created by the Manager. It may request the existing snapshot endpoint on a configurable interval. Browser rendering happens on the client device.

### Browser authentication

All existing /api/* routes remain protected by the installation Bearer token. The Manager must never embed the token in static HTML, URLs, source maps or server logs. The first implementation may ask the operator to enter the installation token and keep it only in tab-scoped session memory; a dedicated local user/session mechanism can be added after the threat model is reviewed. Do not silently weaken the existing API middleware or expose unauthenticated configuration endpoints.

### API and config ownership

All UI writes go through the same validated config mutation path used by the existing REST API. Web Manager must not edit YAML files directly from JavaScript or maintain a parallel JSON config.

## Matter Bridge

Matter is an optional adapter over WallVision Core. It publishes only supported standard Matter device types/clusters and maps incoming commands to the same core operations used by the HTTP API.

### First phase
- Standard Aggregator bridge root endpoint and commissioning state.
- One Bridged Node endpoint per selected panel, with Bridged Basic Information and a standard On/Off cluster. Panel selection is mutually exclusive; activating one panel updates the On/Off state of all published panel endpoints.
- A separate screen-power endpoint with a standard On/Off cluster and a device type chosen to match its semantics (not misrepresented as a camera or a light).
- Bridge/system reachability and basic diagnostic state where a standard cluster exists.
- Standard Matter fabrics and Multi-Admin; do not invent a vendor-specific pairing protocol.

The Web Manager owns enabling/disabling the bridge, the list of exposed panels, friendly names, commissioning window and fabric/reset operations. Losing Matter must not stop camera viewing or the HTTP API.

### Camera support is a later project

Matter Camera (Matter 1.5+) is not equivalent to publishing an RTSP URL. It requires the Matter camera device model, video-session negotiation and a compatible streaming path (including WebRTC requirements in clients such as Home Assistant). Do not advertise cameras as Matter Camera until that complete path is implemented and tested.

## Matter stack investigation

Candidate: project-chip/rs-matter 0.5.1 (Rust, Apache-2.0; source reviewed 2026-12-04). Upstream documents Matter 1.6 support and successful operation with Home Assistant and other major ecosystems. The workspace includes Linux Ethernet On/Off and bridge examples, uses an async-io/futures-lite host stack and provides built-in mDNS plus optional Avahi/zeroconf integrations. The crate's declared Rust minimum is 1.92. Its API is explicitly not stable and the project is a toolkit rather than a turnkey Linux daemon. Linux network, persistence, cryptography and mDNS integration must be assembled and tested. This is a strong PoC candidate, not yet a production dependency decision.

Before pinning it as a production dependency:
- Build a minimal Linux Ethernet/Wi-Fi accessory example on ARM64.
- Confirm commissioning and On/Off commands with Home Assistant.
- Confirm operational persistence across restart.
- Measure idle and commissioning RAM/CPU on Raspberry Pi 3 B+.
- Check whether the same pinned revision builds on Bookworm armhf. If not, keep the Matter feature optional and document its platform matrix without breaking the core ARMHF build.

No Docker-based Matter service. Prefer an in-process adapter if it can share the existing Tokio runtime safely; otherwise a separate optional process must communicate through the authenticated local API and its memory/CPU cost must be measured.

## Compatibility matrix

| Target | WallVision Core | Web Manager | Matter |
|---|---|---|---|
| Raspberry Pi OS Bookworm armhf | Must remain supported | Must remain supported | Optional; verify build/runtime |
| Raspberry Pi OS Bookworm arm64 | Must remain supported | Must remain supported | Optional; verify build/runtime |
| Raspberry Pi OS Trixie arm64 | Primary RegMon02 target | Must be supported | Primary Matter test target |

Debian packages are built against the matching distribution because Bookworm ships FFmpeg/libavcodec 59 while Trixie ships libavcodec 61. CI and releases therefore need separate artifacts: Bookworm armhf, Bookworm arm64, and Trixie arm64. The self-updater selects by both VERSION_CODENAME and dpkg architecture; old release asset names remain a Bookworm-only fallback.

The application must not require the Waveshare framebuffer or touchscreen. Those devices affect only the optional local display UI.

## Delivery sequence

1. Keep the existing API stable and establish the Web Manager static-asset/authentication boundary.
2. Implement the responsive Manager shell and camera/panel workflows using the existing API.
3. Add Manager diagnostics and HA/Matter setup pages.
4. Prove the selected Matter stack on Linux ARM64 and ARMHF before integrating it into the main binary.
5. Implement panel and screen endpoints, commissioning and Multi-Admin.
6. Add Matter Camera only as a separate, fully validated milestone.

## Explicit non-goals

- No changes to the live RegMon02 or RegMon01 during development.
- No Docker.
- No requirement for the Waveshare display.
- No duplicate camera/panel configuration in Home Assistant or Alice.
- No promise of offline Alice voice recognition: local Matter connectivity and offline speech recognition are separate capabilities.
