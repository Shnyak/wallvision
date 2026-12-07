// SPDX-License-Identifier: GPL-3.0-or-later
//! Public static shell for the local Web Manager.
//! Camera configuration mutations require a master-password session; ordinary viewing is password-free.

use axum::http::{header, HeaderName, HeaderValue};
use axum::response::{Html, IntoResponse, Redirect, Response};

/// Send the conventional site root to the Web Manager entry point.
pub async fn root_redirect() -> Redirect {
    Redirect::temporary("/manager/")
}

pub async fn index() -> Response {
    let mut response = Html(include_str!("../../web/manager/index.html")).into_response();
    let headers = response.headers_mut();
    headers.insert(
        HeaderName::from_static("content-security-policy"),
        HeaderValue::from_static(
            "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'",
        ),
    );
    headers.insert(
        HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        HeaderName::from_static("referrer-policy"),
        HeaderValue::from_static("no-referrer"),
    );
    response
}

pub async fn app_js() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../../web/manager/app.js"),
    )
}

pub async fn app_css() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        include_str!("../../web/manager/app.css"),
    )
}
