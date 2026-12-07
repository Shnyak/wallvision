# Raspberry Pi monitor display

WallVision's physical monitor controls are optional and do not replace the HDMI/KMS camera-wall output.

## Supported kernel interfaces

The API discovers the first usable backlight under `/sys/class/backlight` and reads its `brightness` and `max_brightness` attributes. If available, `bl_power` is used for physical backlight power control. Otherwise the API can use the framebuffer blank attribute (by default `/sys/class/graphics/fb1/blank`) for power on/off.

The monitor is not assumed to be present. On headless systems, or with a driver that exposes none of these interfaces, the API reports unsupported controls and the camera wall continues to run.

## Web Manager

Open **Экран → Физический дисплей Raspberry Pi** to inspect detected capabilities, set brightness from 0 to 100 percent, and switch the local display on or off. Controls are enabled only when the corresponding kernel interface is detected.

These controls are separate from HDMI/KMS video-wall pause/resume, HDMI-CEC TV input selection, and camera decoding pause policy.

## API

All endpoints are protected by the existing WallVision API authentication/session middleware.

- `GET /api/monitor/display` — reports the detected backlight, brightness, and power capabilities.
- `PUT /api/monitor/display` — accepts a partial JSON object such as `{"brightness_percent":65}` or `{"powered":false}`.

Unsupported operations return HTTP 503 with a diagnostic message. Invalid empty patches return HTTP 400.

## Boot screen

When `/dev/fb1` exists, the WallVision systemd unit attempts to render a branded startup screen before starting the camera-wall process. The step is deliberately non-fatal: a missing framebuffer, unavailable Python display dependency, or permission error must not prevent the HDMI/KMS wall from starting.

The Debian package installs the splash script and Python imaging dependencies. A udev rule grants the existing `video` group write access only to backlight brightness/power and framebuffer blank attributes. The service's systemd sandbox grants write access to those sysfs class paths.

## Hardware validation still required

The exact attributes exposed by a particular SPI display driver vary. Verify the reported capabilities and test brightness and power on the target Raspberry Pi/display combination. CI can validate the API and packaging, but cannot prove physical panel behavior.
