# WallVision Matter Bridge — architecture and acceptance plan

## Product boundary

The Matter Bridge is a first-class, local WallVision component. It is controller-agnostic and does not depend on Home Assistant, its API, add-ons, or process lifecycle. Home Assistant is one possible Matter controller, alongside Apple Home, Google Home, Samsung SmartThings and other controllers that implement the standard device types and clusters exported by WallVision.

The compatibility promise is deliberately precise: WallVision targets Matter controllers that support the device types, clusters, commissioning mode and network transport implemented by the bridge. It does not promise identical presentation, automations or voice-command coverage in every ecosystem. Maintain a tested compatibility matrix. Yandex/Alice is included only for models, regions and software versions whose Matter support includes the exported types and clusters.

Matter carries standard control and state, not video. RTSP URLs, camera streams, layouts, decoder settings, diagnostics and WallVision-specific configuration stay in WallVision Core and Web Manager. A Matter camera/video endpoint is a separate future project requiring the relevant Matter camera specification and media transport; an RTSP URL alone is not a Matter camera.

## First-phase device model

- One bridge/node identity for a WallVision installation.
- Root endpoint `0` and Aggregator endpoint `1`.
- One bridged-node endpoint for each configured panel, assigned persistently from `2..=254`, with Bridged Basic Information and standard On/Off clusters. Exactly one panel may be active; selecting one endpoint routes to the existing Core panel-selection operation and updates the reported states consistently.
- A separate display/screen endpoint `255`, routed through the existing screen-control operation where available.
- Standard root-node Basic Information, Descriptor, access-control, commissioning and operational-credentials behavior supplied by the Matter stack.
- Availability/diagnostics only through appropriate standard clusters; do not invent vendor-specific clusters for ordinary panel and screen controls.

The mapping layer must translate Matter commands into a small typed Core command interface. It must not expose arbitrary HTTP calls, accept shell commands, or bypass Core validation. A Matter command must not create or retain RTSP decoder sessions.

## Controller independence and fabrics

- Commission directly to WallVision over the local Matter network. HA is not a proxy or required service.
- Preserve operational credentials and fabric state across process/device restarts using a dedicated persistent store with restrictive filesystem permissions and backup/reset semantics.
- Support standard Multi-Admin: allow a second controller/fabric to be added using the Matter commissioning handover flow when supported by the controllers. Do not equate Multi-Admin with sharing one controller account.
- Do not silently erase fabrics when a Web Manager password is reset. Provide an explicit, warned factory-reset/uncommission operation.
- Keep the bridge optional and isolated. If Matter startup, mDNS or a controller session fails, camera viewing, Core API and Web Manager must continue operating.

## Rust stack assessment

The current candidate is the official `project-chip/rs-matter` implementation, consumed through the umbrella `rs-matter` crate rather than pinning a collection of internal split crates. Its upstream project describes Linux/embedded-Linux support and reports testing with Apple, Google, Alexa, Home Assistant, SmartThings and IKEA controllers. The upstream API is still evolving, so pin an exact tested version and update it deliberately.

For Linux production discovery, validate the upstream-recommended mDNS integration on the target OS (Avahi/resolve where appropriate) rather than treating an in-process commissioning test as proof of multicast discovery. Confirm package availability and service interaction on Bookworm and Trixie before making Avahi a hard dependency. The bridge must use the existing network interface and must not open a second configuration authority.

No dependency is approved for the production build until the feature-gated ARM64 build, runtime footprint, multicast discovery and external commissioning tests pass. Do not add a Matter dependency to default features.

## Implementation stages

1. **Compile-time isolation:** add an opt-in Cargo feature and a minimal Matter module/binary path. Default builds must not pull Matter crates or change runtime behavior.
2. **Linux ARM64 accessory PoC:** start one standard On/Off endpoint, generate onboarding data, advertise via real Linux mDNS, commission from an independent non-HA controller/tool, read and toggle the attribute.
3. **Persistence:** restart WallVision and prove the fabric and operational state survive. Verify file permissions and explicit reset behavior.
4. **Core routing:** route On/Off to a typed Core adapter, with tests for panel exclusivity, unknown endpoint IDs, unavailable panels and screen-control errors.
5. **Multi-Admin:** add a second fabric/controller using standard commissioning handover and prove both controllers can read state and issue commands without desynchronization.
6. **Product integration:** Web Manager enable/commission/status/revoke controls, QR/manual pairing code, endpoint selection, logs with secrets redacted, package dependencies and service lifecycle.
7. **Compatibility and resource validation:** test representative controllers and record exact model/OS/app versions; measure idle/commissioned RAM and CPU on Raspberry Pi 3 Model B+ (1 GB). Matter failure must not block video.
8. **Release gate:** Bookworm armhf/arm64 and Trixie arm64 package builds, no-Docker CI, installation/upgrade/rollback tests. Do not mark the feature supported until external commissioning and Pi hardware validation pass.

## Acceptance matrix

| Area | Required proof |
|---|---|
| Default build | No Matter dependencies or behavior when feature disabled |
| Linux ARM64 | Feature build and startup on Trixie 64-bit |
| Discovery | External controller discovers WallVision over actual LAN multicast |
| Commissioning | Non-HA controller commissions and reads/toggles On/Off |
| Persistence | Fabric survives restart; explicit reset is deterministic |
| Core integration | Matter command routes through typed Core adapter |
| Multi-Admin | Second controller/fabric commissions and remains synchronized |
| Isolation | Matter failure does not stop camera wall, Core API or Web Manager |
| Resource use | RAM/CPU measured on Pi 3 B+ |
| Compatibility | Exact controller/device/software combinations documented |

## Explicit non-goals for phase one

- Video transport, RTSP tunneling or Matter Camera support.
- Making Home Assistant the bridge host or configuration store.
- Promising support for every Matter controller regardless of cluster support.
- Custom Matter clusters for features already representable by standard clusters.
- Changes to a live RegMon device without explicit approval.
- Docker-based builds.


## Current implementation status

The Core-side implementation in `src/matter_bridge.rs` provides a typed adapter for:
- listing configured panels as endpoint descriptors;
- reading active-panel and display-power state;
- selecting a panel through `PanelManager`;
- controlling display power through the existing pause/resume path;
- producing snapshots with persistent endpoint identities through `snapshot_with_registry`.

Persistent endpoint assignments are implemented in `src/matter_endpoint_registry.rs`. The registry reserves endpoint 1 for the Aggregator, allocates panel endpoints in the range 2..=254, and reserves endpoint 255 for display power. Assignments survive restarts and panel reordering; removed IDs remain reserved and are not automatically reused. The registry is atomically written under a restrictive directory/file permission policy.

This is still Core groundwork, not a Matter protocol server. The branch does not yet include the `rs-matter` dependency, cluster handlers, commissioning, fabric persistence, mDNS advertising, Multi-Admin or Web Manager controls. Those remain the next implementation stages.

The adapter is a narrow Core boundary: Matter cluster handlers must call these typed methods only. They must not call arbitrary REST endpoints or shell commands.
