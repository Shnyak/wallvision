# Raspberry Pi 3 H.264 load testing

This diagnostic build is intended to measure the real camera-wall limit on a
Raspberry Pi 3. It raises the H.264 V4L2 session guard from 6 to 16 and sets
the diagnostic build's default `hardware_decoder_limit` to 16. This is a
test build, not a recommended production default. The normal stable default
should remain conservative after testing.

## What is collected

Every 10 seconds, the systemd journal receives one machine-searchable
`WALLVISION_LOADTEST` line containing:

- wanted, hardware-decoded, software-decoded, connecting and failed feed counts;
- CPU busy percentage and SoC temperature;
- current ARM clock frequency, when the kernel exposes it;
- available system RAM;
- CMA total and free memory;
- one-minute load average;
- the raw `vcgencmd get_throttled` result, when `vcgencmd` is installed.

The existing per-camera report continues to log decoded FPS and cumulative
decoder errors for each feed every 10 seconds. Decoder-open records include
the requested and actual FFmpeg decoder, CMA free/total immediately before
`avcodec_open2`, and the FFmpeg error code/text on failure. Hardware-to-
software fallback reasons are logged as well.

## Follow the test live

```bash
sudo journalctl -u wallvision.service -f -o cat | grep --line-buffered -E 'WALLVISION_LOADTEST|WALLVISION_DECODER_OPEN|decoded .*fps|hardware decoder fallback|stalled|error'
```

Save a test run for later comparison:

```bash
sudo journalctl -u wallvision.service --since "30 minutes ago" -o short-iso | grep -E 'WALLVISION_LOADTEST|WALLVISION_DECODER_OPEN|decoded .*fps|hardware decoder fallback|stalled|error' > ~/wallvision-loadtest-$(date +%F-%H%M).log
```

Check firmware throttling independently:

```bash
vcgencmd get_throttled
```

The raw bitmask is retained in each telemetry line. A non-zero value can
include current or historical undervoltage/throttling flags; compare the
value before and after each run rather than treating every historical bit
as an active event.

## Suggested test sequence

Keep the same camera set, stream profile, display layout and network path
throughout the test. The known baseline profile is 640x480 H.264 at 22 fps
and 2048 kbit/s per camera.

1. Run 6 feeds for 5-10 minutes.
2. Increase to 8, then 10, then 12, then 16 feeds, holding each step for
   5-10 minutes.
3. Save the journal after each step and note any visible frame drops,
   freezes, reconnects or display instability.
4. Repeat the highest stable step for at least 30 minutes.

A practical limit is the highest count that sustains the expected per-camera
FPS without repeated decoder errors, reconnects, CMA depletion, thermal
throttling or display stalls. The first count that opens a software decoder
is not automatically a failure: use the per-feed decoder column to separate
hardware and software paths.

Do not infer capacity from decoder-open success alone. Judge the sustained
FPS, error counters, free CMA/RAM, temperature and throttling together.

## Diagnostic package

The ARM64 Debian package for this branch is a separate WallVision 0.5.7
load-test build. It is produced by the non-Docker CI package workflow and is
not published as the stable GitHub release. The package's default decoder
budget is 16 so the Pi 3 can be tested beyond the former six-session guard.

## Camera enable and disable

Use the Cameras page in Web Manager to disable feeds that should not consume a
video decoder during a test. Disabling a camera persists the setting, stops its
grid and fullscreen sessions, and excludes it from native hardware decoder
selection. Its URL and saved credentials remain configured. Re-enable it to
allow the renderer to reconnect. Disabled feeds remain visible in the wall and
are marked as disabled in the diagnostics overlay. Older configuration files without an
enabled field treat every camera as enabled.

## Validation notes

The diagnostic branch is validated with the full CI test suite and a clean Debian Trixie ARM64 package-install smoke test before it is considered ready for device testing.
