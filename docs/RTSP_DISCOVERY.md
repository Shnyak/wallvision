# RTSP discovery and camera import

WallVision discovers local RTSP endpoints without attempting credentials. The Web Manager merges RTSP and ONVIF discovery by IPv4 address, then lets the operator select a manufacturer preset for each device.

## Import flow

1. RTSP discovery identifies reachable RTSP endpoints and returns candidate paths.
2. When WS-Discovery found the same host, its ONVIF XAddr is attached to the RTSP result.
3. After the operator supplies credentials, WallVision tries authenticated ONVIF device information, media profiles and GetStreamUri calls.
4. If ONVIF is unavailable, disabled, or rejected by the camera, the selected manufacturer preset contributes RTSP path candidates.
5. FFprobe verifies each candidate independently. A camera is imported only when at least one video stream opens successfully.

ONVIF is a protocol, not a manufacturer. It is an optional authenticated source of model and stream metadata; it is not required for RTSP discovery or import.

## Manufacturer presets

- Hikvision and HiWatch: /Streaming/Channels/101 (main) and /Streaming/Channels/102 (sub).
- Dahua: /cam/realmonitor?channel=1&subtype=0 (main) and subtype=1 (sub).
- Uniview: /unicast/c1/s0/live (main) and /unicast/c1/s1/live (sub).
- Reolink: /h264Preview_01_main and /h264Preview_01_sub.
- TP-Link/Tapo: /stream1 and /stream2.
- Axis: /axis-media/media.amp.
- Generic RTSP: /stream1 and /stream2.

Presets are candidates, not guarantees: camera firmware, channel number, permissions and stream configuration can change the paths. The operator can override automatic detection or select custom candidates.

## Stream mapping

When both streams pass verification, WallVision saves the sub stream as camera.url for normal multi-camera viewing and the main stream as camera.fullscreen_url for fullscreen. If only one stream is available, it is saved as the normal stream and fullscreen falls back to it.

## Security

- Discovery and RTSP verification are restricted to private and link-local IPv4 networks.
- ONVIF requests are sent only to the literal private IPv4 XAddr returned by discovery.
- Credentials are supplied by the operator or resolved server-side from a saved credential profile.
- Credentials are not included in discovery results or diagnostic logs.
- ONVIF is attempted only with explicitly supplied credentials; no password guessing is performed.
