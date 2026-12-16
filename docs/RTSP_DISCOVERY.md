# RTSP discovery

WallVision provides an explicit, bounded RTSP discovery operation for local IPv4 networks.

## API

- `POST /api/discovery/rtsp`
- Request fields:
  - `interface`: optional network interface name. If omitted together with `subnet` and `additional_cidrs`, WallVision derives the interface from the IPv4 default route.
  - `subnet`: optional IPv4 CIDR to scan instead of the selected interface's directly connected subnet.
  - `additional_cidrs`: optional list of additional IPv4 CIDRs.
  - `ports`: optional list of 1–8 TCP ports; defaults to 554, 8554 and 10554.
  - `timeout_ms`: optional per-connect/read timeout, clamped to 250–2000 ms; default 900 ms.

## Safety and limits

- Only RFC1918 and IPv4 link-local ranges are accepted.
- At most 4096 unique IPv4 hosts and 8 ports are scanned per request.
- At most one RTSP scan runs at a time; probes use bounded concurrency.
- The probe sends an unauthenticated RTSP OPTIONS request only. It does not guess passwords or issue camera-control commands.
- The result is a server response and optional vendor hint. A suggested stream path is not proof that the stream exists or that the supplied credentials work.

## Suggested stream paths

Known Server headers may produce vendor-specific candidates for Hikvision, Dahua, Reolink, Axis and Uniview. Unknown servers receive generic candidates. The Web Manager can transfer a candidate into the camera editor or copy the host/RTSP port into the NVR setup form.

RTSP username and password are entered separately in the camera editor and encoded into the stream URI when saved. API responses mask stored credentials.
