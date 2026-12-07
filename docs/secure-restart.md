# WallVision API authentication and system operations

The Debian package creates a random restart credential on first installation
and stores it in `/etc/wallvision/restart.env`, owned by root with mode
`0600`. The variable name is `WALLVISION_RESTART_TOKEN`. The token is not
printed again during upgrades.

The WallVision daemon runs as the unprivileged `wallvision` system account.
It receives only the supplementary `video` and `render` groups and the
specific systemd capability required for reboot. It does not run as root and
has no general sudo or polkit grant.

The API deliberately separates public local operation from protected
configuration:

- The static Manager shell, authentication status/login/logout, read-only
  inventory/status, bounded redacted application logs, discovery, and live
  playback/display controls are available without a master-password session.
  Camera RTSP credentials are masked in camera API responses. Treat these
  endpoints and their metadata as visible to clients on the trusted LAN.
- All state-changing API routes require either a valid Web Manager session
  or the installation Bearer token by default. Only an explicit allowlist of
  local operational actions (playback/display controls, camera tests, Wi-Fi
  scans, bounded device discovery, and panel activation) is exempt. Encrypted
  backup export/restore use their independent passphrase and same-origin
  protection. Configuration and system changes—including camera and panel
  CRUD/reordering, display settings, Matter administration, NetworkManager
  profiles, Camera Bridge and forwarding changes, reload/restart, and update
  installation—require the operator session or installation token. New
  mutation routes are protected unless deliberately added to the operational
  allowlist.
- Initial master-password setup is one-time and requires the installation
  Bearer token. Login and logout are public authentication endpoints; state
  changing browser requests with an Origin header must match both the request
  Host and the configured public scheme.
- The browser uses a 12-hour HttpOnly, SameSite=Strict session cookie, with
  the Secure attribute when the public scheme is HTTPS. It retries a protected
  action once after prompting for the master password when the session has
  expired. Home Assistant and local command-line clients can use the
  installation token for protected operations.

Keep port 8080 on a trusted LAN or behind a correctly configured TLS reverse
proxy; the default HTTP listener is not encrypted. When TLS terminates at a
reverse proxy, set `WALLVISION_PUBLIC_SCHEME=https` in
`/etc/wallvision/restart.env` and preserve the original Host header. Direct
HTTP installations use the default `http` scheme. The daemon rejects an
invalid scheme value rather than weakening the Origin check.

An administrator can read the initial token locally:

```sh
sudo sed -n 's/^WALLVISION_RESTART_TOKEN=//p' /etc/wallvision/restart.env
```

## Privileged operations

The updater uses a root-owned, socket-activated helper with a fixed
`INSTALL` operation. Network changes use a separate root-owned broker at
`/run/wallvision-network.sock`. That broker accepts connections only from
the `wallvision` UID, verified with Linux `SO_PEERCRED`; socket group
permissions are an additional boundary, not the authorization check.

The network broker accepts bounded JSON requests with a strict operation
allowlist. It does not execute shell commands, accept arbitrary command
arguments or expose NetworkManager secrets in argv or logs. Candidate
connection profiles are protected by a timed rollback transaction; the
browser must reconnect and explicitly confirm before the candidate is kept.

The updater verifies the release asset SHA-256 and Debian package metadata.
It pins the installed FFmpeg version during a WallVision update, so an update
cannot silently replace the distro decoder stack. No automatic release or
package build is performed by this document.

The package targets a clean WallVision installation. It does not migrate
previous product identities, accounts, service aliases or configuration paths.
