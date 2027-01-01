//! `POST /register`: the registration, once.

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use diverge_sdk::civilization::key;
use diverge_sdk::container_proxy::inside::register::request::Request;
use diverge_sdk::shared::containers::request::Which;
use serde_json::{Value, json};

use crate::arguments::Arguments;
use crate::line::Line;
use crate::notify;
use crate::state::{Own, Shared};

/// The agent a registration says this tool is of. It is one agent's
/// own, which is what its image's scope, `instance`, makes every tool of
/// it.
fn agent(request: &Request) -> Result<key::Agent, String> {
    match &request.which {
        Which::Owner(key::Owner::Agent(agent)) => Ok(agent.clone()),
        _ => Err("Switchboard-Authorizer is one agent's own, and this registration names no agent as its owner".to_string()),
    }
}

/// `POST /register`. The rules:
///
/// 1. Arguments that are not [`Arguments`] are `400`, with why.
/// 2. A tool that is not one agent's own is `400`: see [`agent`].
/// 3. A second registration is `409`, whatever it carries.
/// 4. Otherwise `204`, and the agent is told of what is queued from here on.
pub async fn register(State(state): State<Shared>, Json(request): Json<Request>) -> Result<StatusCode, (StatusCode, Json<Value>)> {
    // Rule 1.
    let arguments = Arguments::read(request.arguments.clone()).map_err(|why| (StatusCode::BAD_REQUEST, Json(json!({ "kind": "arguments", "error": why }))))?;
    // Rule 2.
    let agent = agent(&request).map_err(|why| (StatusCode::BAD_REQUEST, Json(json!({ "kind": "owner", "error": why }))))?;
    // Rule 3.
    if state.own.set(Own { registered: request, agent, line: Line::new(arguments.concurrency) }).is_err() {
        return Err((StatusCode::CONFLICT, Json(json!({ "kind": "registered", "error": "already registered, and it never changes" }))));
    }
    // Rule 4.
    tokio::spawn(notify::work(state.clone(), state.notifier.woken()));
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registration(which: Value) -> Request {
        let mut request = json!({ "arguments": { "concurrency": 1 }, "template": "77aa", "image": { "digest": "sha256:0000000000000000000000000000000000000000000000000000000000000000", "references": [] }, "kind": "tool" });
        request.as_object_mut().expect("an object").extend(which.as_object().expect("an object").clone());
        serde_json::from_value(request).expect("a registration")
    }

    #[test]
    fn it_is_one_agents_own() {
        let helper = json!({ "template": "9f2c", "index": 2, "name": "helper" });
        let agent = agent(&registration(json!({ "owner": { "agent": helper } }))).expect("an agent's");
        assert_eq!((agent.template.as_str(), agent.index), ("9f2c", 2));
        assert!(super::agent(&registration(json!({ "owner": "template" }))).expect_err("no agent's").contains("names no agent"));
    }
}
