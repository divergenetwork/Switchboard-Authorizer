//! Switchboard-Authorizer: the authorizer an agent operates, with a
//! script it writes. The script decides each request, or leaves it to its
//! agent, or to another's.
//!
//! The program is an HTTP server on the container's loopback, at the
//! port [`diverge_sdk::container_proxy::inside::port()`] names, and
//! the proxy the provider puts beside it is its only caller:
//!
//! | path | what it is | where |
//! |---|---|---|
//! | `POST /register` | the registration, once | [`register`] |
//! | `POST /authorizer` | whether a request may be served | [`authorizer`] |
//! | `POST /api/authorizer` | the same, asked by way of the API | [`authorizer`] |
//! | `/api` | the API, which has nothing else | [`api`] |
//! | `/mcp` | the MCP server: the tools its agent calls | [`mcp`] |
//!
//! `--schema` prints the JSON Schema of the arguments it takes, which
//! is the `schema` of the image's `.diverge/DIVERGE.md`. `--launch` and
//! `--confined` are the program's own, for a script: see [`confine`].
//!
//! # Listening first
//!
//! The proxy sends the registration once, the moment the container
//! starts, and a program that is not listening then has failed to
//! start. So the program listens before anything else.

mod api;
mod arguments;
mod authorizer;
mod civilization;
mod confine;
mod filter;
mod keep;
mod line;
mod mcp;
mod notify;
mod peers;
mod query;
mod queue;
mod register;
mod run;
mod script;
mod state;
mod store;

use std::io::Write as _;
use std::sync::Arc;

use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::{StreamableHttpServerConfig, StreamableHttpService};

use crate::arguments::Arguments;
use crate::state::State;

/// The image's name, as its MCP server states it. The same as `name`
/// in `.diverge/DIVERGE.md`.
const NAME: &str = "switchboard-authorizer";

/// The exit code of a script that was not run, because it could not be
/// shut in.
const UNCONFINED: i32 = 125;

/// The program: the server, or on `--schema`, the schema.
fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    match arguments.as_slice() {
        [] => {}
        ["--schema"] => return schema(),
        // Before any thread is made: what confines a process confines
        // the thread that asks, and there is to be one.
        #[cfg(target_os = "linux")]
        ["--launch", order] => match confine::launch(order) {
            Ok(code) => std::process::exit(code),
            Err(why) => unconfined(&why),
        },
        #[cfg(target_os = "linux")]
        ["--confined", order, alive] => unconfined(&confine::confined(order, alive)),
        _ => {
            let _ = writeln!(std::io::stderr(), "usage: {NAME} [--schema]");
            std::process::exit(2);
        }
    }
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("the runtime could not be built");
    runtime.block_on(serve());
}

/// A script that was not run: why, where what it prints would be.
#[cfg(target_os = "linux")]
fn unconfined(why: &str) -> ! {
    let _ = writeln!(std::io::stderr(), "{NAME}: the script was not run, because it could not be confined: {why}");
    std::process::exit(UNCONFINED)
}

/// `--schema`: the JSON Schema of [`Arguments`] on stdout.
fn schema() {
    let text = serde_json::to_string_pretty(&schemars::schema_for!(Arguments)).expect("the schema is JSON");
    if let Err(error) = writeln!(std::io::stdout(), "{text}") {
        let _ = writeln!(std::io::stderr(), "{error}");
        std::process::exit(1);
    }
}

/// Every door but the MCP server.
fn doors() -> axum::Router<state::Shared> {
    axum::Router::new()
        .route("/register", axum::routing::post(register::register))
        .route("/authorizer", axum::routing::post(authorizer::authorize))
        .route(peers::PATH, axum::routing::post(authorizer::authorize))
        .route("/api", axum::routing::any(api::none))
        .route("/api/{*path}", axum::routing::any(api::none))
}

/// The server, for the container's life, bound on the loopback.
async fn serve() {
    let state = Arc::new(State::default());
    // No MCP session ends for being idle, and none for being slow to
    // begin: the proxy keeps one session for as long as it needs it.
    let mut sessions = LocalSessionManager::default();
    sessions.session_config.keep_alive = None;
    sessions.session_config.init_timeout = None;
    // No limit on how long a request is: what reached the proxy is taken.
    let served = state.clone();
    let mcp = StreamableHttpService::new(move || Ok(mcp::Server(served.clone())), Arc::new(sessions), StreamableHttpServerConfig::default().with_max_request_body_bytes(usize::MAX));
    let app = doors().nest_service("/mcp", mcp).layer(axum::extract::DefaultBodyLimit::disable()).with_state(state);
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", diverge_sdk::container_proxy::inside::port())).await.expect("the port could not be bound");
    axum::serve(listener, app).await.expect("the server stopped unexpectedly");
}

#[cfg(test)]
mod tests {
    use diverge_sdk::shared::containers::info::Document;

    use super::*;

    /// The image's `.diverge/DIVERGE.md` is one Diverge accepts, and
    /// says what the program says: its type, its name, and the schema
    /// of its arguments; and that it is an authorizer, one agent's own.
    #[test]
    fn the_document_agrees_with_the_program() {
        let document = Document::parse(include_str!("../.diverge/DIVERGE.md"), false).expect("the document is valid");
        let document = serde_json::to_value(&document).expect("the document is JSON");
        assert_eq!(document["type"], "tool");
        assert_eq!(document["name"], NAME);
        assert_eq!(document["schema"], serde_json::to_value(schemars::schema_for!(Arguments)).expect("the schema is JSON"));
        assert_eq!((document["scope"].clone(), document["authorizer"].clone(), document["api"].clone()), (serde_json::json!("instance"), serde_json::json!(true), serde_json::json!(true)));
    }

    /// Ask the program, as the proxy does, and read its status and its body.
    async fn asked(address: std::net::SocketAddr, request: &str, body: &str) -> (u16, serde_json::Value) {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let mut stream = tokio::net::TcpStream::connect(address).await.expect("listening");
        stream.write_all(format!("{request} HTTP/1.1\r\nhost: x\r\nconnection: close\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}", body.len()).as_bytes()).await.expect("asked");
        let mut said = String::new();
        stream.read_to_string(&mut said).await.expect("answered");
        let (head, body) = said.split_once("\r\n\r\n").expect("a head");
        (head.split(' ').nth(1).and_then(|status| status.parse().ok()).expect("a status"), serde_json::from_str(body).expect("JSON"))
    }

    #[tokio::test]
    async fn the_api_has_one_endpoint() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bound");
        let address = listener.local_addr().expect("an address");
        tokio::spawn(async move { axum::serve(listener, doors().with_state(Arc::default())).await });
        for request in ["GET /api", "POST /api/authorize", "DELETE /api/a/b/c?d=e"] {
            let (status, body) = asked(address, request, "").await;
            assert_eq!((status, body["kind"].as_str()), (404, Some("not_found")), "{request}");
        }
        // Neither door answers before the registration.
        for request in ["POST /authorizer", "POST /api/authorizer"] {
            assert_eq!(asked(address, request, "{}").await.0, 503, "{request}");
        }
    }
}
