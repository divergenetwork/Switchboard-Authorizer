//! The MCP server at `/mcp`: the tools the operator, its agent, calls.
//! There are none yet.

use rmcp::model::{Implementation, ServerCapabilities, ServerConfig};
use rmcp::ServerHandler;

use crate::NAME;

/// The server.
pub struct Server;

impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build()).with_server_info(Implementation::new(NAME, env!("CARGO_PKG_VERSION")))
    }
}
