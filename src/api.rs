//! The API at `/api`. It has one endpoint, `POST /api/authorizer`, which
//! is [`authorizer`](crate::authorizer)'s. Every other path is `404`.

use axum::Json;
use axum::http::StatusCode;
use serde_json::{Value, json};

use crate::peers::PATH;

/// The module's one rule.
pub async fn none() -> (StatusCode, Json<Value>) {
    (StatusCode::NOT_FOUND, Json(json!({ "kind": "not_found", "error": format!("Switchboard-Authorizer's API has one endpoint, `POST {PATH}`") })))
}
