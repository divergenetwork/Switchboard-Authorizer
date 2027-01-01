//! `POST /authorizer` and `POST /api/authorizer`: whether a request put to
//! the civilization may be served. One is the civilization's door and the
//! other the API's, and they are the same: see [`line`](crate::line). What
//! is forwarded comes by the API's, and says how many times it was.

use axum::Json;
use axum::body::Body;
use axum::extract::State;
use axum::http::HeaderMap;
use diverge_sdk::shared::containers::authorizer::response::Answer;

use crate::line::{self, Failed};
use crate::peers::FORWARDS;
use crate::state::Shared;

/// The module's one rule.
pub async fn authorize(State(state): State<Shared>, headers: HeaderMap, body: Body) -> Result<Json<Answer>, Failed> {
    let forwards = headers.get(FORWARDS).and_then(|count| count.to_str().ok()).and_then(|count| count.parse().ok()).unwrap_or(0);
    line::authorize(&state, forwards, body).await.map(Json)
}
