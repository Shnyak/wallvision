// SPDX-License-Identifier: GPL-3.0-or-later

//! A clean install must expose the Web Manager before cameras or panels exist.

use std::sync::Arc;

use wallvision::config::Config;
use wallvision::http_api;
use wallvision::kms::{DisplayBackend, HeadlessBackend};
use wallvision::wall::Resolution;

#[tokio::test]
async fn empty_configuration_starts_http_manager() {
    let config = Config::from_yaml("matter:\n  enabled: false\n")
        .expect("empty first-run configuration is valid");
    assert!(config.feeds.is_empty());
    assert!(config.panels.is_empty());

    let backend: Arc<dyn DisplayBackend> = Arc::new(HeadlessBackend::new());
    let (_state, app) = http_api::build_app(
        config,
        backend,
        Resolution {
            width: 800,
            height: 480,
        },
        "/tmp/wallvision-first-run-empty.yaml",
    )
    .await;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ephemeral test port");
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve test API");
    });

    let client = reqwest::Client::new();
    let manager = client
        .get(format!("http://{address}/manager"))
        .send()
        .await
        .expect("Web Manager responds without configured panels");
    assert_eq!(manager.status(), reqwest::StatusCode::OK);

    let auth = client
        .get(format!("http://{address}/api/auth/status"))
        .send()
        .await
        .expect("authentication setup endpoint responds");
    assert_eq!(auth.status(), reqwest::StatusCode::OK);

    server.abort();
}
