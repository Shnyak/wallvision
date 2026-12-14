// This file contains modifications generated with assistance from Qwen AI
// SPDX-License-Identifier: GPL-3.0-or-later

//! WallVision entry point.
//!
//! Loads the YAML configuration, chooses a display backend (real KMS/DRM on
//! Raspberry Pi, headless elsewhere), starts the embedded HTTP API on
//! port 8080 and wires HDMI-CEC events into the same control path.

use std::net::SocketAddr;
use std::process::{Child, Command};
use std::sync::Arc;

use anyhow::Context;
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;

use wallvision::config::Config;
use wallvision::http_api;
use wallvision::kms::{DisplayBackend, HeadlessBackend};
#[cfg(feature = "matter")]
use wallvision::matter_admin::MatterAdminRuntime;
#[cfg(feature = "matter")]
use wallvision::matter_runtime::{self, MatterRuntimeConfig, MatterRuntimeStatus};
use wallvision::native_controller::NativeRendererController;
use wallvision::wall::Resolution;
use wallvision::{DEFAULT_API_BIND, DEFAULT_CONFIG_PATH};

fn main() -> anyhow::Result<()> {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info,wallvision=debug"));
    tracing_subscriber::fmt()
        .with_ansi(false)
        .with_env_filter(filter)
        .with_writer(wallvision::log_buffer::LogBufferMakeWriter::default())
        .init();

    let config_path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| DEFAULT_CONFIG_PATH.to_string());
    let bind: SocketAddr = std::env::var("WALLVISION_API_BIND")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| DEFAULT_API_BIND.parse().unwrap());

    info!(path = %config_path, %bind, "starting WallVision");

    let cfg = Config::load(&config_path)
        .with_context(|| format!("loading configuration from {config_path}"))?;

    info!(
        feeds = cfg.feeds.len(),
        panels = cfg.panels.len(),
        initial_panel = %cfg.initial_panel(),
        "configuration loaded and validated"
    );
    for (name, panel) in &cfg.panels {
        info!(
            panel = %name,
            label = %panel.name,
            viewports = panel.viewports.len(),
            cameras = panel.camera_count(),
            rows = panel.grid().len(),
            "configured panel"
        );
        for viewport in &panel.viewports {
            tracing::debug!(
                panel = %name,
                slot = %viewport.slot,
                feeds = ?viewport.feeds,
                "configured viewport"
            );
        }
    }

    // Resolution: from env override or default HDMI 1080p; the hardware
    // backend replaces it with the detected connector mode.
    let resolution = Resolution {
        width: std::env::var("WALLVISION_WIDTH")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(1920),
        height: std::env::var("WALLVISION_HEIGHT")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(1080),
    };

    let backend: Arc<dyn DisplayBackend> = create_backend()?;
    let start_screen_on = cfg
        .display
        .screen_boot_mode
        .resolve(cfg.display.last_screen_on);
    let native_renderer = if cfg!(feature = "native-pipeline") {
        Some(Arc::new(NativeRendererController::new(
            config_path.clone(),
            start_screen_on,
            cfg.display.hdmi_brightness_percent,
        )))
    } else {
        None
    };

    let rt = tokio::runtime::Runtime::new().context("initialising tokio runtime")?;
    rt.block_on(async move {
        if let Some(renderer) = &native_renderer {
            let initial_panel = cfg.initial_panel();
            if !initial_panel.is_empty() {
                if let Err(e) = renderer.select_panel(&initial_panel).await {
                    error!(
                        panel = %initial_panel,
                        error = %e,
                        "native renderer failed to start; keeping HTTP API available"
                    );
                }
            } else {
                info!("no panels configured yet; renderer stays idle until the first panel is created");
            }
            if !start_screen_on && !initial_panel.is_empty() {
                // Apply the persisted OFF state before exposing the API, so
                // the screen does not remain lit while HA connects after boot.
                if let Err(e) = renderer.set_display_power(false).await {
                    error!("native renderer failed to restore screen-off state: {e}");
                }
            }
        }

        let state = http_api::run(
            cfg,
            backend.clone(),
            resolution,
            &config_path,
            bind,
            native_renderer.clone(),
        )
        .await
        .context("starting HTTP API")?;
        // Optional SPI touchscreen client, supervised by the main WallVision service.
        let mut monitor_ui: Option<Child> = if std::env::var("WALLVISION_MONITOR_UI")
            .map(|value| value != "0" && value != "false")
            .unwrap_or(true)
            && std::path::Path::new("/dev/fb1").exists()
            && std::path::Path::new("/dev/input/event0").exists()
            && std::env::var("WALLVISION_RESTART_TOKEN")
                .is_ok_and(|value| !value.trim().is_empty())
        {
            match Command::new("/usr/bin/python3")
                .arg("/usr/lib/wallvision/monitor/touch_ui.py")
                .spawn()
            {
                Ok(child) => {
                    info!(pid = child.id(), "SPI touchscreen monitor UI started");
                    Some(child)
                }
                Err(error) => {
                    warn!(%error, "SPI touchscreen UI could not start; Web Manager remains available");
                    None
                }
            }
        } else {
            info!("SPI touchscreen UI is disabled or its optional hardware/token is unavailable");
            None
        };

        #[cfg(feature = "matter")]
        let mut matter_admin_task = None;

        #[cfg(feature = "matter")]
        let matter_runtime = {
            let settings = state.config.read().await.matter.clone();
            if settings.enabled {
                let runtime_config = MatterRuntimeConfig {
                    network_interface: settings.network_interface.clone(),
                    development_credentials: settings.development_credentials,
                    ..MatterRuntimeConfig::default()
                };
                let admin_storage_dir = runtime_config.storage_dir.clone();
                match matter_runtime::start(state.clone(), runtime_config).await {
                    Ok(runtime) => {
                        let control = runtime.control();
                        *state.matter_control.write().await = Some(control.clone());
                        *state.matter_admin_status.write().await = "starting".to_string();
                        let admin_state = state.clone();
                        matter_admin_task = Some(tokio::spawn(async move {
                            match MatterAdminRuntime::start(&admin_storage_dir, control).await {
                                Ok(admin) => {
                                    *admin_state.matter_admin.write().await = Some(admin);
                                    *admin_state.matter_admin_status.write().await = "ready".to_string();
                                    info!("persistent local Matter administrator is ready");
                                }
                                Err(error) => {
                                    *admin_state.matter_admin_status.write().await = format!("failed: {error}");
                                    warn!(%error, "Matter Bridge is running, but its local administrator could not be initialised");
                                }
                            }
                        }));
                        let mut status_rx = runtime.status();
                        let status_state = state.matter_status.clone();
                        tokio::spawn(async move {
                            loop {
                                let status_text = match &*status_rx.borrow() {
                                    MatterRuntimeStatus::Disabled => "disabled".to_string(),
                                    MatterRuntimeStatus::Starting => "starting".to_string(),
                                    MatterRuntimeStatus::Running => "running".to_string(),
                                    MatterRuntimeStatus::RestartRequired => {
                                        "restart_required".to_string()
                                    }
                                    MatterRuntimeStatus::Failed(message) => {
                                        format!("failed: {message}")
                                    }
                                    MatterRuntimeStatus::Stopped => "stopped".to_string(),
                                };
                                *status_state.write().await = status_text;
                                if status_rx.changed().await.is_err() {
                                    break;
                                }
                            }
                        });
                        Some(runtime)
                    }
                    Err(error) => {
                        *state.matter_admin_status.write().await = "unavailable".to_string();
                        *state.matter_status.write().await = format!("failed: {error}");
                        error!(%error, "Matter Bridge could not start; HTTP API remains available");
                        None
                    }
                }
            } else {
                *state.matter_status.write().await = "disabled".to_string();
                *state.matter_admin_status.write().await = "disabled".to_string();
                None
            }
        };

        #[cfg(not(feature = "matter"))]
        {
            if state.config.read().await.matter.enabled {
                *state.matter_admin_status.write().await = "unavailable".to_string();
                *state.matter_status.write().await = "unavailable".to_string();
                warn!("Matter is enabled in configuration, but this build has no Matter feature");
            }
        }

        info!("WallVision running — press Ctrl-C to stop");
        tokio::signal::ctrl_c()
            .await
            .context("waiting for ctrl-c")?;
        if let Some(child) = monitor_ui.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
        info!("shutting down: stopping Matter Bridge, renderer and decoders cleanly");
        #[cfg(feature = "matter")]
        if let Some(task) = matter_admin_task { task.abort(); }
        #[cfg(feature = "matter")]
        if let Some(runtime) = matter_runtime { runtime.shutdown().await; }
        if let Some(renderer) = &native_renderer {
            renderer.stop().await;
        }
        if let Err(e) = state.manager.pause().await {
            error!("shutdown pause failed: {e}");
        }
        Ok::<(), anyhow::Error>(())
    })
}

/// The API manager tracks layout state; the native renderer child owns the DRM card.
fn create_backend() -> anyhow::Result<Arc<dyn DisplayBackend>> {
    if cfg!(feature = "native-pipeline") {
        info!("using headless layout backend; native renderer owns physical DRM/KMS output");
    } else {
        tracing::warn!(
            "using headless display backend: no video will be shown on a physical monitor"
        );
    }
    Ok(Arc::new(HeadlessBackend::new()))
}
