# Web Manager application logs

The Web Manager exposes a read-only log view backed by a bounded in-memory ring buffer.

## API

- `GET /api/logs?limit=200`
- The requested limit is clamped to 1–500 lines.
- Entries are returned oldest-first within the requested tail.
- The ring buffer is process-local and is reset when WallVision restarts.

Formatted log records continue to stdout/journald. RTSP userinfo and common credential/token assignments are redacted before they are retained for the Web Manager and before they are written to stdout.
