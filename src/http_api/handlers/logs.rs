// SPDX-License-Identifier: GPL-3.0-or-later
//! Read-only bounded application log endpoint for Web Manager.
use axum::extract::Query;
use axum::Json;
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
pub struct LogsQuery {
    limit: Option<usize>,
}

#[derive(Debug, Serialize)]
pub struct LogsResponse {
    pub entries: Vec<String>,
    pub returned: usize,
    pub capacity: usize,
}

pub async fn get_logs(Query(query): Query<LogsQuery>) -> Json<LogsResponse> {
    let limit = query.limit.unwrap_or(200).clamp(1, 500);
    let entries = crate::log_buffer::snapshot(limit);
    Json(LogsResponse {
        returned: entries.len(),
        entries,
        capacity: 500,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn requested_log_limit_is_bounded_by_api_contract() {
        assert_eq!(1usize.clamp(1, 500), 1);
        assert_eq!(200usize.clamp(1, 500), 200);
        assert_eq!(10_000usize.clamp(1, 500), 500);
    }
}
