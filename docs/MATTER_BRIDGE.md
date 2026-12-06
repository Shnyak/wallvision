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

1. **Compile-time isolation — implemented:** the Matter stack is behind the opt-in Cargo feature `matter`; default builds do not pull its dependencies or start the runtime.
2. **Bridge runtime — implemented in code, hardware proof pending:** root and Aggregator endpoints, persistent panel endpoints, a separate display endpoint, Bridged Basic Information and On/Off clusters are built by the runtime. Linux mDNS uses the selected uplink interface.
3. **Persistence — implemented in code, restart proof pending:** endpoint identities are stored in the WallVision Matter state directory; rs-matter fabric/operational state uses its persistent directory store. Both directories are owner-only.
4. **Core routing — implemented:** On/Off writes route through the typed Core adapter to panel selection and display power. Core remains the only configuration authority.
5. **Multi-Admin — not yet accepted:** the stack's fabric support is present, but opening a commissioning window for a second administrator and verifying concurrent controllers still need implementation and external tests.
6. **Web Manager — commissioning controls implemented in code:** enable/disable, explicit development-credential opt-in, network-interface override, runtime status, guarded host-restart action, authenticated commissioning-window open/close, manual code, QR payload and a locally generated SVG QR image. The QR image is generated on the WallVision host; no third-party QR service is used. Fabric reset/revoke controls remain pending.
7. **Compatibility and resource validation — pending:** test independent controllers and record exact model/OS/app versions; measure idle/commissioned RAM and CPU on Raspberry Pi 3 Model B+ (1 GB). Matter failure must not block video.
8. **Release gate — pending:** build and install Bookworm arm64 and Trixie arm64 packages with Matter, retain the legacy Bookworm armhf package without Matter, then validate on RegMon02. Do not mark the feature supported until external commissioning and Pi hardware validation pass.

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

The optional `matter` Cargo feature pins `rs-matter = 0.5.1` and is compiled by CI. The runtime in `src/matter_runtime.rs` now builds:
- Matter root endpoint 0 and Aggregator endpoint 1;
- one bridged-node endpoint per configured panel, with persistent endpoint IDs and standard On/Off;
- display endpoint 255, also with On/Off;
- Bridged Basic Information labels and unique IDs;
- a typed command channel from Matter handlers into the existing Core adapter;
- a dedicated Matter thread with startup/shutdown tied to the WallVision process.

The Core adapter in `src/matter_bridge.rs` reads panel/display state and routes On/Off writes through `PanelManager` and the existing display-control path. It does not expose arbitrary REST or shell commands. The endpoint registry in `src/matter_endpoint_registry.rs` reserves endpoint 1 for the Aggregator, allocates panel endpoints in 2..=254 and reserves 255 for display power. Removed endpoint IDs are not automatically reused.

Fabric state is stored under `/var/lib/wallvision/matter/fabrics`; endpoint assignments are stored beside it. Both directories are created with owner-only permissions. Linux network discovery is filtered to the configured Matter interface, or to the interface with the lowest-metric IPv4 default route. This avoids advertising Matter on an isolated camera-facing interface such as `eth0` when the home-network uplink is Wi-Fi.

The Web Manager exposes enablement, explicit development-credential opt-in, interface selection, runtime status, a guarded host-restart action and authenticated commissioning-window open/close. After opening the window it returns the manual code and QR payload and generates an SVG QR image locally using the pinned no-heap QR encoder. The QR, manual code and payload are sensitive while the commissioning window is open and are not written to the service journal. The current runtime uses rs-matter's built-in development DAC/commissioning credentials and test VID; this is strictly for lab/test commissioners. Production ecosystem pairing is not promised until a registered VID/PID and production DAC/PAI/PAA chain are configured.

The Matter runtime has passed x86_64 feature compilation and the current repository CI path. ARM64 package builds, external-controller commissioning, fabric survival across a real Pi restart, Multi-Admin handover, resource measurements and RegMon02 hardware tests remain open.


## Multi-Admin implementation contract (next integrated change set)

The current `rs-matter` server runtime exposes a Basic Commissioning Window only. It does not expose a server-side operation that can safely mint the enhanced-window PAKE verifier and execute the timed Administrator Commissioning command. The Web Manager must not label the current Basic window as Multi-Admin.

The controller-side API assessment selected `matter-controller 0.19.0` as the candidate integration surface. Its documented API provides:

- `MatterController` with a persistent `FileStore` and a stable commissioner identity;
- `create_fabric` guarded by a prior `fabrics()` check (it is deliberately not idempotent);
- `commission` for the one-time local bootstrap of the WallVision node, followed by persisted node discovery through `nodes()`;
- `Node::open_commissioning_window(OpenWindowOpts)` for a true Enhanced Commissioning Window and fresh second-admin onboarding payload;
- `Node::revoke_commissioning` and `commissioning_window_status`;
- `Node::list_fabrics` for the device's actual Operational Credentials Fabric table, including other administrators;
- `Node::remove_fabric` for device-side revocation, with the library's fail-closed protection against removing the current CASE fabric.

The controller crate has its own discovery abstraction and starts a default mDNS responder unless a custom `Discovery` is supplied. The existing `rs-matter` runtime also advertises over mDNS. The integrated change must explicitly resolve and test this dual-responder arrangement on Linux rather than assume that two independent responders coexist. A controller that cannot resolve the node over the intended uplink must fail closed and leave the existing bridge runtime and Web Manager available.

### Required integrated lifecycle

1. On first startup only, create a persistent WallVision-admin controller Fabric using a real, clock-valid certificate interval and a stable node identity. Never regenerate it on normal restart.
2. Commission the local WallVision Matter node onto that admin Fabric exactly once, persist its node ID, and restore it from the controller store after restart. Do not silently erase the existing external fabrics in the device's table.
3. Keep the bootstrap Basic Commissioning path distinct from the user-facing Enhanced Commissioning / Multi-Admin action. Once the local admin Fabric is installed, close the bootstrap window.
4. Open and revoke Enhanced Commissioning through the persisted CASE session. Return fresh onboarding material only to an authenticated Web Manager session, and never log or persist the temporary passcode, salt, verifier or QR payload.
5. Read the device-side Fabric table before rendering controls. Show fabric label, vendor, fabric ID and fabric index only when supplied by the device; do not infer identity from array order.
6. Protect the WallVision admin Fabric in both UI and server logic. Reject removal of the current CASE Fabric, even if a caller bypasses the UI. External Fabric removal must be an explicit, confirmed operation and must report device errors without pretending success.
7. A full reset is a separate, destructive workflow. It must coordinate external Fabric removal where possible, stop the CASE session, clear the device's operational state using a defined reset procedure, then clear the local controller store and endpoint/fabric persistence. Deleting only the controller file is not a factory reset.

### Capacity and acceptance

The current bridge declares `MAX_FABRICS = 5`. The persistent WallVision-admin Fabric consumes one slot, leaving at most four additional administrator fabrics unless the stack's configured capacity is deliberately increased and verified. Do not promise unlimited Multi-Admin.

The single integrated change set must include runtime/controller lifecycle, authenticated API routes, Web Manager controls, persistence and recovery behavior, destructive-operation guards, and automated tests. Run the full Matter-enabled CI matrix only after that complete change set is present. Required external acceptance remains: commission a second independent controller, verify both administrators can operate the node, revoke one external Fabric, restart WallVision and confirm the remaining Fabric table and admin CASE session persist.

**Status: design contract only; controller dependency and Multi-Admin runtime are not yet integrated.**
