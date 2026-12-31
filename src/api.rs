//! The API at `/api`. It has no endpoint yet: every path is `404`.

use axum::Json;
use axum::http::StatusCode;
use serde_json::{Value, json};

/// The module's one rule.
pub async fn none() -> (StatusCode, Json<Value>) {
    (StatusCode::NOT_FOUND, Json(json!({ "kind": "not_found", "error": "Switchboard-Authorizer's API has no endpoints yet" })))
}
