# Network Manager — implementation and safety

This document describes the NetworkManager integration and opt-in camera
port-forwarding implementation for issue #71. The code is published in
`feature/web-manager-matter` and PR #68 remains Draft. Current validated
code HEAD is `1d4d126`; push and PR CI runs 47614837191 and 47614838368
passed. Package builds and hardware acceptance have not been performed.
No live Raspberry Pi or network configuration has been changed.

## Authority and privilege boundary

- NetworkManager is the only authority for Ethernet, Wi-Fi, profiles,
  addresses and routes. WallVision does not write legacy interface files or
  invoke legacy Wi-Fi scripts.
- The HTTP process runs as the unprivileged wallvision account with
  NoNewPrivileges=yes.
- Mutations use a separate root-owned, socket-activated helper. Its Unix
  socket is root:wallvision, mode 0660; every accepted connection is
  independently authorized with Linux SO_PEERCRED and the exact installed
  wallvision UID.
- The helper accepts one bounded JSON request per connection. It rejects
  unknown operations/fields, malformed input, oversized requests and trailing
  data. Only typed allowlisted operations are accepted.
- Commands use fixed executable paths and argv arrays, never a shell. They
  have bounded time/output. Wi-Fi secrets are written to root-owned
  mode-0600 NetworkManager keyfiles, never argv, API status or logs.

## Adapters and connection profiles

All NetworkManager Ethernet and Wi-Fi devices are enumerated, including USB
adapters. Every mutation requires an explicit interface and its current MAC
address; missing or changed adapter identity is rejected. Enumeration order
and interface name alone are never treated as identity.

The Web Manager supports:
- Wi-Fi scanning on the selected adapter; open, WPA2-PSK and WPA3-SAE profiles.
- Multiple saved WallVision profiles and per-profile autoconnect priority.
  Only inactive profiles created by WallVision can be deleted through this UI.
- DHCP/static IPv4 and IPv6, gateway, DNS, default route metrics and static
  routes. Route destinations, next hops, address families and metrics are
  validated before a profile is written.
- Per-adapter route inventory, including default routes and metrics.

NetworkManager retains existing known-good profiles. WallVision creates a
candidate profile and does not edit the previous profile in place during the
trial. Candidate keyfiles are written under
`/etc/NetworkManager/system-connections/` with mode 0600 so they remain
persistent after the broker exits and after a reboot. The broker and boot
rollback service have write access only to this NetworkManager directory.
Successful confirmation leaves the candidate keyfile in place; rollback and
explicit deletion remove only the corresponding WallVision profile file.
The boot service rolls back pending candidates before they can become a
permanent autoconnect profile.

## Apply, confirm and rollback

A network change is a transaction, not a fire-and-forget command:

1. Snapshot the currently active connection and adapter identity.
2. Create and activate a candidate profile while preserving the previous one.
3. Start an independent systemd rollback timer (90 seconds).
4. Return a one-time random confirmation token; only its SHA-256 hash is kept
   in root-owned transaction state.
5. The user reconnects to Web Manager at the new address and explicitly
   confirms with the transaction ID and token.
6. If the timer expires, activation fails, or the user requests rollback,
   WallVision restores the previous connection and removes only its candidate.

The browser may lose its connection when the address changes. If confirmation
is not completed, the timer restores the previous profile. The boot restore
service also rolls back any profile transaction that remained pending across a
power loss. Uninstall rolls back pending network transactions but deliberately
does not delete confirmed saved profiles, so removing WallVision cannot
silently remove a connection the device may rely on.

## Camera discovery

ONVIF WS-Discovery can bind to a selected adapter's IPv4 address. When no
explicit subnet is supplied, the interface's current subnet is derived and
used to filter responses. Additional CIDRs are validated and combined as an
allow-list union with the primary subnet.

This remains multicast WS-Discovery; CIDRs filter returned addresses. It is
not an arbitrary unicast port scan and does not change firewall or routing
state.

## Camera port forwarding

Inbound camera forwarding is a separate, explicit opt-in feature. It is off
by default and is distinct from:
- routing between two local interfaces;
- WallVision's own RTSP playback;
- inbound NAT/DNAT to a camera.

Each rule requires an ingress and egress interface with expected MACs, TCP or
UDP, external and camera ports, a private IPv4 destination, and an explicit
source CIDR. 0.0.0.0/0 is allowed only when the user enters it deliberately.
A local IPv4 TCP listener or bound UDP socket on the external port is detected
and causes the request to be rejected. The helper also verifies that the
`nft` executable is available before changing `net.ipv4.ip_forward`; the
Debian package recommends `nftables`.

A newly added rule starts in a pending state with a separate 90-second
systemd rollback timer. The Web Manager receives a one-time token and must
confirm the rule after checking camera reachability. The rule is active during
that confirmation window so reachability can be tested; unconfirmed rules
are removed on timeout and are also rolled back at boot if power was lost
before confirmation.

Rules are placed only in the dedicated `ip wallvision` nftables table. The
helper does not flush or replace unrelated tables or rules. Cross-process
`flock` serialization protects rule creation, confirmation, deletion and
timer/boot rollback from racing over the same state file.

If IPv4 forwarding was disabled before WallVision first enables a rule, a
separate `forward_guard` base chain uses policy `drop`. It allows only the
explicitly configured DNAT flow and established/related return traffic; other
forwarded traffic remains blocked. When the last WallVision rule is removed,
the guard is removed and the prior sysctl value is restored. If forwarding was
already enabled before WallVision, WallVision does not replace that existing
forwarding policy. A systemd oneshot service restores only confirmed rules
after reboot. Package removal deletes only WallVision-owned rules, stops
their timers, rolls back pending network transactions and restores its own
sysctl change.

The current implementation is IPv4 DNAT. It is not the separate camera
subnet-to-uplink masquerade bridge. Hairpin NAT, CGNAT and external
router/firewall behavior remain deployment constraints.

## Validation

### Automated tests — passed

Push CI [47614837191](https://github.com/Shnyak/wallvision/actions/runs/47614837191)
and PR CI [47614838368](https://github.com/Shnyak/wallvision/actions/runs/47614838368)
passed on code HEAD `1d4d126`. Coverage includes:
- strict broker request validation, peer UID and stale/missing MAC rejection;
- persistent NetworkManager keyfile creation, secure permissions, confirmation
  and removal on rollback;
- DHCP/static profile validation, WPA3-SAE and secret redaction;
- profile transaction confirmation, timeout/boot rollback;
- NAT token hash, timer dispatch, port conflict detection, state locking,
  sysctl restoration and guard-chain behavior;
- installer/helper validation, embedded JavaScript, Rust/API tests, native
  pipeline, FFmpeg/DRM renderer, browser E2E, `cargo fmt --check` and Clippy.

Debian package build jobs were skipped according to the project build policy.

### Hardware acceptance — not performed

RegMon02 acceptance still needs multiple USB Ethernet/Wi-Fi adapters,
independent scan/connect/reconnect, DHCP/static addressing, multiple saved
networks and priorities, route metrics, wrong passwords, dropped browser
sessions, timed rollback, Ethernet recovery and explicit NAT enable/disable.
Real camera/NVR port-forward reachability and reboot restoration also remain
to be checked.

Development CI must not change any live Raspberry Pi or network. Hardware
acceptance requires the user's explicit authorization.
