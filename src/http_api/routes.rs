// This file contains modifications generated with assistance from Qwen AI
// SPDX-License-Identifier: GPL-3.0-or-later

//! Axum route table for the REST API.

use axum::extract::DefaultBodyLimit;
use axum::middleware;
use axum::routing::{get, post, put};
use axum::Router;

use crate::http_api::handlers::{
    backup, camera_credentials, cameras, control, discovery, logs, matter, monitor, network,
    nvr_discovery, panels, reset, restart, rtsp_discovery, settings, status, update,
};
use crate::http_api::manager;
use crate::http_api::state::AppState;

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/", get(manager::root_redirect))
        // Portable backups are encrypted with an independent backup passphrase.
        .route(
            "/api/backup/export",
            axum::routing::post(backup::export_backup),
        )
        .route(
            "/api/backup/restore",
            axum::routing::post(backup::restore_backup)
                .layer(DefaultBodyLimit::max(24 * 1024 * 1024)),
        )
        // Static Manager shell is public; data/action routes remain authenticated.
        .route("/manager", get(manager::index))
        .route("/manager/", get(manager::index))
        .route("/manager/assets/app.js", get(manager::app_js))
        .route("/manager/assets/app.css", get(manager::app_css))
        // Public login state and one-time bearer-bootstrapped master-password setup.
        .route("/api/auth/status", get(crate::http_api::auth::auth_status))
        .route(
            "/api/auth/setup",
            post(crate::http_api::auth::setup_master_password),
        )
        .route("/api/auth/login", post(crate::http_api::auth::login))
        .route(
            "/api/auth/change-password",
            post(crate::http_api::auth::change_master_password),
        )
        .route("/api/auth/logout", post(crate::http_api::auth::logout))
        .route("/api/auth/reset", post(reset::reset_configuration))
        // On-demand ONVIF multicast discovery (bounded, no credential guessing).
        .route("/api/discovery/onvif", post(discovery::discover_onvif))
        .route(
            "/api/discovery/onvif/device-info",
            post(discovery::get_device_info),
        )
        .route(
            "/api/discovery/onvif/profiles",
            post(discovery::get_media_profiles),
        )
        .route(
            "/api/discovery/onvif/stream-uri",
            post(discovery::get_stream_uri),
        )
        .route(
            "/api/discovery/nvr/channels",
            post(nvr_discovery::discover_nvr_channels).layer(DefaultBodyLimit::max(16 * 1024)),
        )
        .route(
            "/api/discovery/rtsp",
            post(rtsp_discovery::discover_rtsp_devices).layer(DefaultBodyLimit::max(16 * 1024)),
        )
        .route(
            "/api/discovery/rtsp/verify",
            post(rtsp_discovery::verify_rtsp_credentials).layer(DefaultBodyLimit::max(64 * 1024)),
        )
        // Read-only NetworkManager inventory and on-demand Wi-Fi scan.
        .route(
            "/api/matter/settings",
            get(matter::get_settings).put(matter::update_settings),
        )
        .route("/api/matter/status", get(matter::get_status))
        .route(
            "/api/matter/commissioning/open",
            post(matter::open_commissioning_window),
        )
        .route(
            "/api/matter/commissioning/close",
            post(matter::close_commissioning_window),
        )
        .route("/api/matter/admin/status", get(matter::get_admin_status))
        .route("/api/matter/admin/fabrics", get(matter::get_admin_fabrics))
        .route(
            "/api/matter/admin/fabrics/:fabric_index",
            axum::routing::delete(matter::remove_fabric),
        )
        .route(
            "/api/matter/admin/commissioning/open",
            post(matter::open_enhanced_commissioning_window),
        )
        .route(
            "/api/matter/admin/commissioning/revoke",
            post(matter::revoke_enhanced_commissioning),
        )
        .route("/api/matter/admin/reset", post(matter::reset_all_fabrics))
        .route("/api/network", get(network::status))
        .route("/api/network/wifi/scan", post(network::scan_wifi))
        .route("/api/network/apply", post(network::apply_profile))
        .route(
            "/api/network/camera-bridge/validate",
            post(network::validate_camera_bridge),
        )
        .route(
            "/api/network/camera-bridge/apply",
            post(network::apply_camera_bridge),
        )
        .route(
            "/api/network/camera-bridge/confirm",
            post(network::confirm_camera_bridge),
        )
        .route(
            "/api/network/camera-bridge/rollback",
            post(network::rollback_camera_bridge),
        )
        .route(
            "/api/network/camera-bridge",
            get(network::camera_bridge_status).delete(network::deactivate_camera_bridge),
        )
        .route("/api/network/confirm", post(network::confirm_profile))
        .route("/api/network/rollback", post(network::rollback_profile))
        .route("/api/network/profiles", get(network::saved_profiles))
        .route(
            "/api/network/profiles/:uuid/connect",
            post(network::connect_saved_profile),
        )
        .route(
            "/api/network/profiles/:uuid/disconnect",
            post(network::disconnect_saved_profile),
        )
        .route(
            "/api/network/forwarding",
            get(network::list_forwarding).post(network::add_forwarding),
        )
        .route(
            "/api/network/forwarding/:rule_id",
            axum::routing::delete(network::delete_forwarding),
        )
        .route(
            "/api/network/forwarding/:rule_id/confirm",
            post(network::confirm_forwarding),
        )
        .route(
            "/api/network/profiles/:uuid",
            put(network::set_profile_priority).delete(network::delete_saved_profile),
        )
        // State control
        .route("/api/pause", post(control::pause))
        .route("/api/resume", post(control::resume))
        .route("/api/tv/show", post(control::show_tv))
        .route("/api/tv/return", post(control::return_tv))
        .route("/api/grid", post(control::grid))
        .route("/api/fullscreen", post(control::fullscreen))
        .route("/api/reload", post(control::reload))
        // Physical Raspberry Pi monitor display (SPI backlight / framebuffer blank).
        .route(
            "/api/monitor/display",
            get(monitor::get_display).put(monitor::set_display),
        )
        // Display settings
        .route(
            "/api/settings",
            get(settings::get_settings).put(settings::put_settings),
        )
        // Panels
        .route(
            "/api/panels",
            get(panels::list_panels).post(panels::create_panel),
        )
        .route("/api/panels/active", get(panels::active_panel))
        .route("/api/panels/order", put(panels::reorder_panels))
        .route(
            "/api/panels/:id",
            get(panels::get_panel)
                .put(panels::update_panel)
                .delete(panels::delete_panel),
        )
        .route("/api/panels/:id/activate", post(panels::activate_panel))
        // Reusable encrypted camera/NVR credential profiles.
        .route(
            "/api/camera-credentials",
            get(camera_credentials::list).post(camera_credentials::create),
        )
        .route(
            "/api/camera-credentials/:id",
            get(camera_credentials::get)
                .put(camera_credentials::update)
                .delete(camera_credentials::delete),
        )
        // Cameras
        .route(
            "/api/cameras",
            get(cameras::list_cameras).post(cameras::create_camera),
        )
        .route(
            "/api/cameras/bulk",
            axum::routing::post(cameras::create_cameras_bulk),
        )
        .route(
            "/api/cameras/:name",
            put(cameras::update_camera).delete(cameras::delete_camera),
        )
        .route("/api/cameras/:name/test", post(cameras::test_camera))
        .route("/api/cameras/:name/metadata", get(cameras::camera_metadata))
        .route("/api/cameras/:name/snapshot", get(cameras::snapshot_camera))
        // Status
        .route("/api/status", get(status::status))
        .route("/api/logs", get(logs::get_logs))
        .route("/api/restart", post(restart::restart))
        .route("/api/update/releases", get(update::releases))
        .route("/api/update/check", get(update::check))
        .route("/api/update/status", get(update::update_status))
        .route("/api/update/install", post(update::install))
        // Camera metadata is redacted. Only camera configuration mutations require a master-password session; the Manager is intended for a trusted private LAN.
        .layer(middleware::from_fn(
            crate::http_api::auth::require_api_token,
        ))
        .with_state(state)
}
