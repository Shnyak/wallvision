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
5. **Multi-Admin — implemented in code, interoperability pending:** Enhanced Commissioning opens a second-administrator window through the persistent local administrator CASE session; Fabric inventory/removal, commissioning revoke and explicit reset/recommission are exposed through authenticated Web Manager APIs. Unit/CI coverage verifies local-Fabric protection and safe local-admin bootstrap. External commissioning with two independent controllers, concurrent CASE sessions and restart recovery remains an acceptance gate.
6. **Web Manager — administration controls implemented in code:** enable/disable, explicit development-credential opt-in, network-interface override, runtime status, guarded host-restart action, authenticated Basic and Enhanced Commissioning windows, manual code, QR payload and a locally generated SVG QR image. The QR image is generated on the WallVision host; no third-party QR service is used. The authenticated admin UI also lists Fabrics, protects the local administrator Fabric, removes external Fabrics, revokes commissioning and performs an explicit-confirmation full reset/recommission. External-controller and hardware acceptance remain pending.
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


## Multi-Admin implementation

WallVision now starts a persistent local controller using matter-controller 0.19.0. On first startup it creates one stable local administrator Fabric, opens the bridge Basic Commissioning window internally, and commissions the WallVision node onto that Fabric. Controller state is stored in a private controller directory under the Matter storage root; normal restarts restore the existing controller identity and node association rather than creating a new Fabric.

The Web Manager uses the persisted CASE session for true Enhanced Commissioning. It can open an enhanced commissioning window with a fresh manual code and QR payload, revoke an active window, read the Operational Credentials Fabric table directly from the WallVision device, identify and protect the local administrator Fabric, remove an external Fabric through the device RemoveFabric command, and perform an explicit typed-confirmation full Fabric reset. The reset clears the device-side Fabric table, then commissions WallVision again as the local administrator using its preserved controller identity.

The controller uses CSA example-device attestation roots and development VID/PID only. This is a lab implementation, not a production attestation configuration or Matter certification. The controller and bridge each use their own mDNS implementation; coexistence and network-interface behavior still require real-device acceptance.

MAX_FABRICS is 5: WallVision's local administrator consumes one slot, leaving at most four additional administrator Fabrics. Do not promise unlimited Multi-Admin.

**Validation status:** the dependency and Matter-enabled compile path have passed CI. The integrated controller/API/UI change is awaiting its own full CI run and must still pass external-controller commissioning, restart persistence, revoke/removal and reset tests on a real Raspberry Pi before being considered complete.


## Multi-Admin implementation notes

The local administrator controller store has one reserved WallVision Fabric identity (Fabric ID 1). Startup now selects that exact Fabric by identity rather than relying on the first entry returned by the controller store; if the persistent store contains no WallVision administrator Fabric, startup fails closed instead of silently adopting another Fabric. External administrator Fabrics are represented in the bridge device Fabric table and are not treated as the local controller's own identity.

Fabric removal resolves the requested Fabric index against the live device table, rejects stale/missing indices and protects the local administrator Fabric before issuing the removal command. Automated tests cover store-order independence, missing local administrator state, missing Fabric indices, local-Fabric protection and removal of a non-local Fabric.

The persistent local administrator communicates with the WallVision bridge through its own CASE session. Listing or removing a remote administrator Fabric is performed against the bridge's live Operational Credentials Fabric table; it does not require the remote controller to be powered on or reachable. The remote controller is not contacted to approve its own removal. If the bridge or its CASE session is unavailable, CASE administration requests are bounded to 15 seconds and return an explicit error instead of holding a Web Manager request indefinitely. CASE reads and mutations share one operation lock so status/inventory reads cannot overlap a reset or Fabric mutation. An unavailable remote controller therefore does not block management of the bridge, while an unavailable bridge fails closed without changing controller-side state.

These checks improve local state integrity but do not prove external Multi-Admin interoperability. Required remaining acceptance includes at least two independent Matter controllers, real concurrent CASE sessions, process/device restart with multiple fabrics, revoke/removal while the remote controller is powered off, and reset/recommission recovery after partial failure.
