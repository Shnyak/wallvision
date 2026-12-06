# HDMI-CEC source control

HDMI-CEC control is owned by the native DRM renderer so the CEC adapter is associated with the active DRM card and HDMI connector.

## Web/API controls

- `POST /api/tv/show`: claim the WallVision logical address and announce WallVision as the active source.
- `POST /api/tv/return`: announce Inactive Source and release the WallVision input.

The native renderer reports command results to the API. If no renderer, DRM output or CEC adapter is available, the API returns an error instead of reporting success.

## Return-to-TV behavior

The return command uses the standard Inactive Source behavior. WallVision does not force a particular external input. The television chooses the next source according to its CEC implementation and input-selection settings. A previously observed active external source is required by the current adapter implementation; returning specifically to a set-top box must be verified with the target TV and box.

## Acceptance

CI can validate compilation and the Web Manager error path, but it cannot validate physical HDMI-CEC interoperability. Test on the target Raspberry Pi, HDMI cable, TV and set-top box before marking this feature hardware-accepted.
