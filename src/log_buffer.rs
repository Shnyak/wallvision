// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded in-memory application log for the Web Manager.
//!
//! The same formatted records are written to stdout (and therefore journald)
//! and retained in a small ring buffer for authenticated, read-only viewing.

use std::collections::VecDeque;
use std::io::{self, Write};
use std::sync::{Arc, Mutex, OnceLock};
use tracing_subscriber::fmt::MakeWriter;

const MAX_LINES: usize = 500;
const MAX_LINE_CHARS: usize = 4096;

#[derive(Clone, Default)]
struct LogBuffer {
    lines: Arc<Mutex<VecDeque<String>>>,
}

impl LogBuffer {
    fn push(&self, bytes: &[u8]) {
        let line = String::from_utf8_lossy(bytes);
        let mut line = redact_line(&line);
        if line.chars().count() > MAX_LINE_CHARS {
            line = line
                .chars()
                .rev()
                .take(MAX_LINE_CHARS)
                .collect::<String>()
                .chars()
                .rev()
                .collect();
        }
        let mut lines = self
            .lines
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        lines.push_back(line);
        while lines.len() > MAX_LINES {
            lines.pop_front();
        }
    }

    fn snapshot(&self, limit: usize) -> Vec<String> {
        let lines = self
            .lines
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        lines
            .iter()
            .rev()
            .take(limit)
            .cloned()
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect()
    }
}

fn global() -> &'static LogBuffer {
    static BUFFER: OnceLock<LogBuffer> = OnceLock::new();
    BUFFER.get_or_init(LogBuffer::default)
}

/// Return the newest requested lines, oldest first.
pub fn snapshot(limit: usize) -> Vec<String> {
    global().snapshot(limit.min(MAX_LINES))
}

#[derive(Clone, Copy, Default)]
pub struct LogBufferMakeWriter;

#[doc(hidden)]
pub struct LogBufferWriter {
    stdout: io::Stdout,
    pending: Vec<u8>,
    buffer: &'static LogBuffer,
}

impl<'a> MakeWriter<'a> for LogBufferMakeWriter {
    type Writer = LogBufferWriter;
    fn make_writer(&'a self) -> Self::Writer {
        LogBufferWriter {
            stdout: io::stdout(),
            pending: Vec::new(),
            buffer: global(),
        }
    }
}

impl LogBufferWriter {
    fn publish_line(&mut self, bytes: &[u8]) -> io::Result<()> {
        let redacted = redact_line(&String::from_utf8_lossy(bytes));
        self.stdout.write_all(redacted.as_bytes())?;
        self.stdout.write_all(b"\n")?;
        self.buffer.push(redacted.as_bytes());
        Ok(())
    }

    fn publish_complete_lines(&mut self) -> io::Result<()> {
        while let Some(end) = self.pending.iter().position(|byte| *byte == b'\n') {
            let mut line: Vec<u8> = self.pending.drain(..=end).collect();
            line.pop();
            self.publish_line(&line)?;
        }
        Ok(())
    }
}

impl Write for LogBufferWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.pending.extend_from_slice(bytes);
        self.publish_complete_lines()?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if !self.pending.is_empty() {
            let line = std::mem::take(&mut self.pending);
            self.publish_line(&line)?;
        }
        self.stdout.flush()
    }
}

fn redact_line(line: &str) -> String {
    let clean = strip_ansi(line);
    let mut output = redact_rtsp_urls(&clean);
    for key in [
        "password=",
        "passwd=",
        "pwd=",
        "username=",
        "user=",
        "auth=",
        "credential=",
        "credentials=",
        "token=",
        "api_key=",
        "apikey=",
        "secret=",
        "authorization=",
        "authorization: bearer ",
        "proxy-authorization: bearer ",
    ] {
        let mut cursor = 0;
        loop {
            let lower = output.to_ascii_lowercase();
            let Some(relative) = lower.get(cursor..).and_then(|tail| tail.find(key)) else {
                break;
            };
            let at = cursor + relative;
            let value_start = at + key.len();
            if output[value_start..].starts_with("[redacted]") {
                cursor = value_start + "[redacted]".len();
                continue;
            }
            let value_end = output[value_start..]
                .find(|character: char| {
                    character.is_whitespace()
                        || matches!(character, '&' | ',' | ';' | '"' | '\'' | '}')
                })
                .map(|offset| value_start + offset)
                .unwrap_or(output.len());
            if value_end == value_start {
                break;
            }
            let was_end = value_end == output.len();
            output.replace_range(value_start..value_end, "[redacted]");
            cursor = value_start + "[redacted]".len();
            if was_end {
                break;
            }
        }
    }
    output
}

fn strip_ansi(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for code in chars.by_ref() {
                    if ('@'..='~').contains(&code) {
                        break;
                    }
                }
            }
            continue;
        }
        output.push(ch);
    }
    output
}

fn redact_rtsp_urls(line: &str) -> String {
    let mut output = String::with_capacity(line.len());
    let mut cursor = 0;
    while cursor < line.len() {
        let tail = &line[cursor..];
        let next = ["rtsp://", "rtspt://"]
            .iter()
            .filter_map(|scheme| tail.find(scheme).map(|offset| (offset, *scheme)))
            .min_by_key(|(offset, _)| *offset);
        let Some((offset, scheme)) = next else {
            output.push_str(tail);
            break;
        };
        let start = cursor + offset;
        output.push_str(&line[cursor..start]);
        let end = line[start..]
            .find(|character: char| {
                character.is_whitespace() || matches!(character, '"' | '\'' | ')' | ']' | ',' | ';')
            })
            .map(|offset| start + offset)
            .unwrap_or(line.len());
        output.push_str(&redact_rtsp_url(&line[start..end], scheme));
        cursor = end;
    }
    output
}

fn redact_rtsp_url(url: &str, scheme: &str) -> String {
    let rest = &url[scheme.len()..];
    let authority_end = rest
        .find(|character| matches!(character, '/' | '?' | '#'))
        .unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let mut result = String::new();
    result.push_str(scheme);
    if let Some((_credentials, host)) = authority.rsplit_once('@') {
        result.push_str("[redacted]@");
        result.push_str(host);
    } else {
        result.push_str(authority);
    }
    result.push_str(&rest[authority_end..]);
    result
}

#[cfg(test)]
mod tests {
    use super::{redact_line, strip_ansi, LogBuffer, MAX_LINES};

    #[test]
    fn log_buffer_is_bounded_and_returns_oldest_first() {
        let buffer = LogBuffer::default();
        for index in 0..(MAX_LINES + 3) {
            buffer.push(format!("line {index}").as_bytes());
        }
        assert_eq!(buffer.snapshot(2), vec!["line 501", "line 502"]);
    }

    #[test]
    fn ansi_control_sequences_are_removed_from_logs() {
        assert_eq!(strip_ansi("\u{1b}[0m\u{1b}[32mINFO\u{1b}[0m"), "INFO");
    }

    #[test]
    fn log_redaction_masks_rtsp_user_info_and_sensitive_assignments() {
        let redacted = redact_line(
            "RTSP rtsp://alice:secret@192.168.1.10/live?token=abc&profile=1 password=hidden",
        );
        assert!(!redacted.contains("alice:secret"));
        assert!(!redacted.contains("token=abc"));
        assert!(!redacted.contains("password=hidden"));
        assert!(redacted.contains("[redacted]@192.168.1.10"));
    }

    #[test]
    fn log_redaction_masks_bearer_authorization_headers() {
        let redacted = redact_line(
            "request headers: Authorization: Bearer installation-secret Proxy-Authorization: Bearer proxy-secret",
        );
        assert!(!redacted.contains("installation-secret"));
        assert!(!redacted.contains("proxy-secret"));
        assert!(redacted.contains("Authorization: Bearer [redacted]"));
        assert!(redacted.contains("Proxy-Authorization: Bearer [redacted]"));
    }
}
