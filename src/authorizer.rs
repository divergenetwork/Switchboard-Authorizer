//! `POST /authorizer`: whether a request put to the civilization may be
//! served.
//!
//! Nothing decides yet, so there is no answer: `501`, which the
//! civilization tells whoever asked as an authorizer that could not
//! decide. The request is not served.

use axum::Json;
use axum::http::StatusCode;
use diverge_sdk::shared::containers::authorizer::request::Request;
use serde_json::{Value, json};

/// The module's one rule.
pub async fn authorize(Json(_asked): Json<Request>) -> (StatusCode, Json<Value>) {
    (StatusCode::NOT_IMPLEMENTED, Json(json!({ "kind": "unfinished", "error": "this authorizer decides nothing yet" })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn nothing_is_authorized() {
        let asked = serde_json::from_value(json!({ "caller": { "type": "agent", "template": "9f2c", "index": 2 }, "path": "info", "request": {} })).expect("a question");
        let (status, body) = authorize(Json(asked)).await;
        assert!(!status.is_success());
        assert!(body.0.get("authorized").is_none());
    }
}
