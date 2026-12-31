//! `POST /authorizer`: whether a request put to the civilization may be
//! served.
//!
//! None is, yet: every one is refused, and the agent's script is not
//! asked.

use axum::Json;
use diverge_sdk::shared::containers::authorizer::request::Request;
use diverge_sdk::shared::containers::authorizer::response::Answer;

/// What whoever made a request is told.
const REFUSED: &str = "Switchboard-Authorizer does not authorize requests yet.";

/// The module's one rule.
pub async fn authorize(Json(_asked): Json<Request>) -> Json<Answer> {
    Json(Answer { authorized: false, message: Some(REFUSED.to_string()) })
}
