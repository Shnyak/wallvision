use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{watch, Mutex, RwLock};

struct RunningChild {
    child: Child,
    stdin: ChildStdin,
}

pub struct NativeRendererController {
    config_path: String,
    binary_path: PathBuf,
    child: Mutex<Option<RunningChild>>,
    operation: Mutex<()>,
    decoder_status: Arc<RwLock<HashMap<String, serde_json::Value>>>,
    display_on: AtomicBool,
    hdmi_brightness_percent: AtomicU8,
    renderer_state: watch::Sender<Option<serde_json::Value>>,
    cec_result: watch::Sender<Option<serde_json::Value>>,
}

impl NativeRendererController {
    pub fn new(
        config_path: impl Into<String>,
        initial_display_on: bool,
        initial_hdmi_brightness_percent: u8,
    ) -> Self {
        let binary_path = std::env::var_os("WALLVISION_NATIVE_RENDERER")
            .or_else(|| std::env::var_os("WALLVISION_NATIVE_RENDERER"))
            .map(PathBuf::from)
            .or_else(|| {
                std::env::current_exe()
                    .ok()
                    .and_then(|p| p.parent().map(|d| d.join("wallvision-native")))
            })
            .unwrap_or_else(|| PathBuf::from("wallvision-native"));

        let (renderer_state, _) = watch::channel(None);
        let (cec_result, _) = watch::channel(None);
        Self {
            config_path: config_path.into(),
            binary_path,
            child: Mutex::new(None),
            operation: Mutex::new(()),
            decoder_status: Arc::new(RwLock::new(HashMap::new())),
            display_on: AtomicBool::new(initial_display_on),
            hdmi_brightness_percent: AtomicU8::new(initial_hdmi_brightness_percent.min(100)),
            renderer_state,
            cec_result,
        }
    }

    /// Shared live decoder telemetry consumed by the HTTP status endpoint.
    pub fn decoder_status_handle(&self) -> Arc<RwLock<HashMap<String, serde_json::Value>>> {
        self.decoder_status.clone()
    }

    pub async fn select_panel(&self, panel: &str) -> anyhow::Result<()> {
        self.renderer_state.send_replace(None);
        if panel.contains('\n') || panel.contains('\r') {
            anyhow::bail!("panel id contains a line break");
        }
        let _operation = self.operation.lock().await;
        let mut guard = self.child.lock().await;
        let exited = match guard.as_mut() {
            Some(running) => running.child.try_wait()?.is_some(),
            None => true,
        };
        if exited {
            // try_wait reaps an exited child. Only a missing/dead renderer
            // needs a new process; ordinary panel changes stay in-process.
            self.decoder_status.write().await.clear();
            guard.take();
            drop(guard);
            return self.start_inner(panel, None).await;
        }

        // The native renderer already owns every configured Source and
        // supports PANEL over stdin. Keep all grid decoder sessions alive and
        // let its render loop switch to the incoming scene's existing frames.
        let running = guard.as_mut().expect("live renderer was checked above");
        let command = format!("PANEL {panel}\n");
        running.stdin.write_all(command.as_bytes()).await?;
        running.stdin.flush().await?;
        Ok(())
    }

    /// Reload the YAML-backed scene set after a configuration mutation.
    /// Unlike ordinary panel selection, this intentionally restarts the
    /// renderer so newly added cameras, panel definitions and settings are read.
    pub async fn reload(&self, panel: &str, fullscreen: Option<&str>) -> anyhow::Result<()> {
        self.restart(panel, fullscreen).await
    }

    pub async fn select_fullscreen(&self, camera: &str, panel: &str) -> anyhow::Result<()> {
        if panel.contains('\n')
            || panel.contains('\r')
            || camera.contains('\n')
            || camera.contains('\r')
        {
            anyhow::bail!("panel or camera id contains a line break");
        }
        let _operation = self.operation.lock().await;
        {
            let mut guard = self.child.lock().await;
            let exited = match guard.as_mut() {
                Some(running) => running.child.try_wait()?.is_some(),
                None => false,
            };
            if exited {
                guard.take();
            }
            let current_renderer_state = self.renderer_state.subscribe().borrow().clone();
            let already_visible = current_renderer_state.as_ref().is_some_and(|state| {
                state.get("status").and_then(|value| value.as_str()) == Some("committed")
                    && state.get("mode").and_then(|value| value.as_str()) == Some("fullscreen")
                    && state.get("camera").and_then(|value| value.as_str()) == Some(camera)
            });
            if already_visible && !exited && guard.is_some() {
                return Ok(());
            }
            // Keep the last committed renderer state while a new camera
            // connects. The native renderer retains its current KMS frame
            // until the requested camera has produced a replacement.
            if let Some(running) = guard.as_mut() {
                let command = format!("FULLSCREEN {camera}\n");
                running.stdin.write_all(command.as_bytes()).await?;
                running.stdin.flush().await?;
            } else {
                drop(guard);
                self.start_inner(panel, Some(camera)).await?;
            }
        }
        // Do not serialize later camera selections behind this bounded wait:
        // another request can replace an unavailable camera immediately.
        drop(_operation);
        self.wait_for_fullscreen(camera).await
    }

    async fn wait_for_fullscreen(&self, camera: &str) -> anyhow::Result<()> {
        let mut receiver = self.renderer_state.subscribe();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(6);
        loop {
            if let Some(state) = receiver.borrow().clone() {
                let reported_camera = state.get("camera").and_then(|value| value.as_str());
                let status = state.get("status").and_then(|value| value.as_str());
                if reported_camera == Some(camera) && status == Some("committed") {
                    return Ok(());
                }
                if reported_camera == Some(camera) && status == Some("error") {
                    let message = state
                        .get("error")
                        .and_then(|value| value.as_str())
                        .unwrap_or("native renderer rejected the fullscreen frame");
                    anyhow::bail!("{message}");
                }
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return pending_fullscreen_timeout(camera);
            }
            match tokio::time::timeout(remaining, receiver.changed()).await {
                Ok(Ok(())) => {}
                Ok(Err(_)) => anyhow::bail!("native renderer status channel closed"),
                Err(_) => return pending_fullscreen_timeout(camera),
            }
        }
    }

    pub async fn show_tv(&self) -> anyhow::Result<()> {
        self.cec_command("CEC_SHOW", "show").await
    }

    pub async fn return_tv(&self) -> anyhow::Result<()> {
        self.cec_command("CEC_RETURN", "return").await
    }

    async fn cec_command(&self, command: &str, expected: &str) -> anyhow::Result<()> {
        let _operation = self.operation.lock().await;
        self.cec_result.send_replace(None);
        let mut receiver = self.cec_result.subscribe();
        {
            let mut guard = self.child.lock().await;
            let running = guard
                .as_mut()
                .ok_or_else(|| anyhow::anyhow!("native renderer is not running"))?;
            if running.child.try_wait()?.is_some() {
                anyhow::bail!("native renderer is not running");
            }
            running
                .stdin
                .write_all(format!("{command}\n").as_bytes())
                .await?;
            running.stdin.flush().await?;
        }
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let result = receiver
                .borrow()
                .as_ref()
                .cloned()
                .filter(|v| v.get("command").and_then(|x| x.as_str()) == Some(expected));
            if let Some(result) = result {
                if result.get("ok").and_then(|v| v.as_bool()) == Some(true) {
                    return Ok(());
                }
                anyhow::bail!(
                    "{}",
                    result
                        .get("error")
                        .and_then(|v| v.as_str())
                        .unwrap_or("HDMI-CEC command failed")
                );
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                anyhow::bail!("timed out waiting for HDMI-CEC command result");
            }
            match tokio::time::timeout(remaining, receiver.changed()).await {
                Ok(Ok(())) => {}
                Ok(Err(_)) => anyhow::bail!("native renderer status channel closed"),
                Err(_) => anyhow::bail!("timed out waiting for HDMI-CEC command result"),
            }
        }
    }

    pub async fn set_display_power(&self, on: bool) -> anyhow::Result<()> {
        // Keep the requested state even if the child is currently unavailable;
        // the next renderer start must honor the API's persisted preference.
        self.display_on.store(on, Ordering::Release);
        let _operation = self.operation.lock().await;
        let mut guard = self.child.lock().await;

        let running = guard
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("native renderer is not running"))?;

        let command = if on { "ON\n" } else { "OFF\n" };
        running.stdin.write_all(command.as_bytes()).await?;
        running.stdin.flush().await?;

        Ok(())
    }

    pub async fn set_hdmi_brightness(&self, percent: u8) -> anyhow::Result<()> {
        if percent > 100 {
            anyhow::bail!("HDMI brightness must be between 0 and 100 percent");
        }
        self.hdmi_brightness_percent
            .store(percent, Ordering::Release);
        let _operation = self.operation.lock().await;
        let mut guard = self.child.lock().await;
        let running = guard
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("native renderer is not running"))?;
        running
            .stdin
            .write_all(format!("BRIGHTNESS {percent}\n").as_bytes())
            .await?;
        running.stdin.flush().await?;
        Ok(())
    }

    async fn restart(&self, panel: &str, fullscreen: Option<&str>) -> anyhow::Result<()> {
        self.renderer_state.send_replace(None);
        let _operation = self.operation.lock().await;
        self.decoder_status.write().await.clear();
        self.stop_inner().await;
        self.start_inner(panel, fullscreen).await
    }

    async fn start_inner(&self, panel: &str, fullscreen: Option<&str>) -> anyhow::Result<()> {
        let mut command = Command::new(&self.binary_path);
        command
            .arg(&self.config_path)
            .env("WALLVISION_PANEL", panel)
            .env(
                "WALLVISION_HDMI_BRIGHTNESS",
                self.hdmi_brightness_percent
                    .load(Ordering::Acquire)
                    .to_string(),
            )
            .env(
                "WALLVISION_SCREEN_ON",
                if self.display_on.load(Ordering::Acquire) {
                    "1"
                } else {
                    "0"
                },
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());

        if let Some(camera) = fullscreen {
            command.env("WALLVISION_FULLSCREEN", camera);
        } else {
            command.env_remove("WALLVISION_FULLSCREEN");
        }

        let mut child = command.spawn().map_err(|e| {
            anyhow::anyhow!(
                "failed to start native renderer {}: {e}",
                self.binary_path.display()
            )
        })?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow::anyhow!("failed to open native renderer stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow::anyhow!("failed to open native renderer stdout"))?;
        let decoder_status = self.decoder_status.clone();
        let renderer_state = self.renderer_state.clone();
        let cec_result = self.cec_result.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Some(payload) = line
                    .strip_prefix("WALLVISION_RENDERER_STATE ")
                    .or_else(|| line.strip_prefix("WALLVISION_RENDERER_ERROR "))
                {
                    match serde_json::from_str::<serde_json::Value>(payload) {
                        Ok(status) => {
                            renderer_state.send_replace(Some(status));
                        }
                        Err(error) => {
                            tracing::warn!("invalid native renderer state event: {error}")
                        }
                    }
                } else if let Some(payload) = line.strip_prefix("WALLVISION_CEC_RESULT ") {
                    match serde_json::from_str::<serde_json::Value>(payload) {
                        Ok(result) => {
                            cec_result.send_replace(Some(result));
                        }
                        Err(error) => tracing::warn!("invalid native CEC result: {error}"),
                    }
                } else if let Some(payload) = line.strip_prefix("WALLVISION_DECODER_STATUS ") {
                    match serde_json::from_str::<serde_json::Value>(payload) {
                        Ok(status) => {
                            if let Some(camera) = status.get("camera").and_then(|v| v.as_str()) {
                                decoder_status
                                    .write()
                                    .await
                                    .insert(camera.to_string(), status);
                            }
                        }
                        Err(error) => {
                            tracing::warn!("invalid native decoder status event: {error}")
                        }
                    }
                } else {
                    // Preserve the renderer's existing journal output while
                    // reserving the prefixed line for machine-readable events.
                    tracing::info!(target: "wallvision::native", "{}", line);
                }
            }
        });

        tokio::time::sleep(std::time::Duration::from_millis(250)).await;

        if let Some(status) = child.try_wait()? {
            anyhow::bail!("native renderer exited during startup with status {status}");
        }

        *self.child.lock().await = Some(RunningChild { child, stdin });
        Ok(())
    }

    pub async fn stop(&self) {
        let _operation = self.operation.lock().await;
        self.stop_inner().await;
    }

    async fn stop_inner(&self) {
        if let Some(mut running) = self.child.lock().await.take() {
            // A graceful STOP asks every FFmpeg decoder to drain and join, but
            // decoder reads can remain blocked on a live RTSP stream. Terminate
            // the renderer directly and wait for exit before starting another:
            // its decoder threads are in the same process, and the kernel
            // releases its DRM/FFmpeg/V4L2 resources when the process exits.
            // This is also what prevents overlapping hardware decoder sessions
            // during a panel change on resource-constrained Raspberry Pi boards.
            let _ = running.child.kill().await;
            let _ = running.child.wait().await;
        }
    }
}

/// A slow or reconnecting camera is not a failed selection. The renderer
/// keeps the previous picture visible and continues trying the requested
/// fullscreen stream; the API must not roll the selection back just because
/// its first-frame acknowledgement exceeded the short synchronous wait.
fn pending_fullscreen_timeout(camera: &str) -> anyhow::Result<()> {
    tracing::warn!(
        camera,
        "fullscreen frame is still pending; keeping the requested selection while the renderer reconnects"
    );
    Ok(())
}

#[cfg(test)]
mod fullscreen_wait_tests {
    use super::*;

    #[test]
    fn missing_first_frame_is_pending_not_a_failed_selection() {
        assert!(pending_fullscreen_timeout("front_door").is_ok());
    }
}
