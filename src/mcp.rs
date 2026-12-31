//! The MCP server at `/mcp`: the tools the operator, its agent, calls.
//!
//! To add a tool: a parameters type, an entry in [`NAMES`] and in
//! [`all`], and an arm in [`called`].
//!
//! Every change of the script goes through [`change`]: a change that is
//! no Python, or that changes nothing, makes no version.

use std::sync::Arc;

use rmcp::model::{CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation, JsonObject, ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler};
use schemars::JsonSchema;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::NAME;
use crate::run::Test;
use crate::script::{self, Edit};
use crate::state::{Shared, State};

/// Every tool's name, in the order they are listed.
const NAMES: [&str; 8] = ["read_script", "search_script", "write_script", "edit_script", "splice_script", "list_script_versions", "restore_script_version", "test_script"];

/// `read_script`'s parameters.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Read {
    /// The first line to read, from 1. Absent, the first.
    #[serde(default)]
    start_line: Option<usize>,
    /// The last line to read. Absent, the last.
    #[serde(default)]
    end_line: Option<usize>,
    /// The version to read. Absent, the current one.
    #[serde(default)]
    version: Option<i64>,
}

/// `search_script`'s parameters.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Search {
    /// The regular expression, matched against each line.
    pattern: String,
    /// How many lines to show around each match, 20 at most. Absent, 0.
    #[serde(default)]
    context: usize,
}

/// `write_script`'s parameters.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Write {
    /// The whole script.
    script: String,
}

/// `edit_script`'s parameters.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Edits {
    /// The replacements, made in order, each on what the one before it left.
    edits: Vec<Edit>,
}

/// `splice_script`'s parameters.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Splice {
    /// The version the line numbers are of.
    version: i64,
    /// The line to splice at, from 1. One past the last adds to the end.
    start_line: usize,
    /// How many lines to remove from there. Absent, 0.
    #[serde(default)]
    delete_lines: usize,
    /// The lines to put there. Absent, none.
    #[serde(default)]
    text: String,
}

/// `restore_script_version`'s parameters.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Restore {
    /// The version to restore.
    version: i64,
}

/// The parameters of a tool that takes none.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Nothing {}

/// Every tool, as `tools/list` states them.
fn all() -> Vec<Tool> {
    vec![
        tool::<Read>(
            "read_script",
            "Read your script, with its version and its line numbers: at most 1000 lines at once. The script is Python, with the standard library alone. It defines `authorize(caller, path, request)`, which returns `Approve()`, `Deny(message)` or `Queue()`, imported from `switchboard`. It has no network and no files, and starts no process. It is not asked about real requests yet: every one is refused.",
        ),
        tool::<Search>("search_script", "Find the lines of your script that match a regular expression."),
        tool::<Write>("write_script", "Replace your whole script. Every change of the script is a new version, and one that is not valid Python is refused."),
        tool::<Edits>("edit_script", "Replace exact text in your script. All of the edits are made, or none."),
        tool::<Splice>("splice_script", "Insert, remove or replace lines of your script by their numbers. Refused where the script is no longer at `version`."),
        tool::<Nothing>("list_script_versions", "List the versions of your script, the newest first. The last 100 are kept, and version 0, the one it began as."),
        tool::<Restore>("restore_script_version", "Make an older version of your script the current one, as a new version."),
        tool::<Test>("test_script", "Run your script on a request you make up, and see its decision, what it printed, and its error. Nothing is authorized or refused by it."),
    ]
}

/// A tool, its input schema the JSON Schema of its parameters.
fn tool<P: JsonSchema>(name: &'static str, description: &'static str) -> Tool {
    let schema = serde_json::to_value(schemars::schema_for!(P)).ok().and_then(|value| value.as_object().cloned()).unwrap_or_default();
    Tool::new(name, description, Arc::new(schema))
}

/// The call's arguments, read as the tool's parameters.
fn parameters<P: DeserializeOwned>(arguments: JsonObject) -> Result<P, String> {
    serde_json::from_value(Value::Object(arguments)).map_err(|error| format!("the parameters are not what this tool takes: {error}"))
}

/// Make what `to` makes of the script its next version. Where `from` is
/// given, only if that is the version it is at.
async fn change(state: &State, from: Option<i64>, to: impl FnOnce(&str) -> Result<String, String>) -> Result<String, String> {
    let _changing = state.changing.lock().await;
    let now = state.store.get(None).await?;
    if let Some(from) = from.filter(|from| *from != now.version) {
        return Err(format!("the script is at version {}, and not {from}: read it again. Nothing was changed", now.version));
    }
    let script = to(&now.script)?;
    script::fits(&script)?;
    if script == now.script {
        return Err(format!("that changes nothing: the script is still at version {}", now.version));
    }
    state.runner.check(&script).await?;
    match state.store.add(now.version, &script).await? {
        Some(version) => Ok(format!("Version {version}. {}", script::changed(&now.script, &script))),
        None => Err("the script was changed by another call meanwhile: read it again. Nothing was changed".to_string()),
    }
}

/// Call the tool `name`.
async fn called(state: &State, name: &str, arguments: JsonObject) -> Result<Value, String> {
    Ok(match name {
        "read_script" => {
            let asked: Read = parameters(arguments)?;
            let kept = state.store.get(asked.version).await?;
            json!(format!("Version {}. {}", kept.version, script::read(&kept.script, asked.start_line, asked.end_line)?))
        }
        "search_script" => {
            let asked: Search = parameters(arguments)?;
            let kept = state.store.get(None).await?;
            json!(format!("Version {}. {}", kept.version, script::search(&kept.script, &asked.pattern, asked.context)?))
        }
        "write_script" => {
            let asked: Write = parameters(arguments)?;
            json!(change(state, None, |_| Ok(script::tidy(&asked.script))).await?)
        }
        "edit_script" => {
            let asked: Edits = parameters(arguments)?;
            json!(change(state, None, |now| script::edit(now, &asked.edits)).await?)
        }
        "splice_script" => {
            let asked: Splice = parameters(arguments)?;
            json!(change(state, Some(asked.version), |now| script::splice(now, asked.start_line, asked.delete_lines, &asked.text)).await?)
        }
        "list_script_versions" => {
            let Nothing {} = parameters(arguments)?;
            json!({ "versions": state.store.list().await? })
        }
        "restore_script_version" => {
            let asked: Restore = parameters(arguments)?;
            let kept = state.store.get(Some(asked.version)).await?;
            json!(change(state, None, |_| Ok(kept.script)).await?)
        }
        "test_script" => {
            let asked: Test = parameters(arguments)?;
            let kept = state.store.get(asked.version).await?;
            state.runner.test(&kept.script, &asked).await?
        }
        _ => return Err(format!("there is no tool named {name}")),
    })
}

/// The MCP server: one for each session the proxy opens, all sharing
/// the container's state.
#[derive(Clone)]
pub struct Server(pub Shared);

impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build()).with_server_info(Implementation::new(NAME, env!("CARGO_PKG_VERSION")))
    }

    async fn list_tools(&self, _request: Option<PaginatedRequestParams>, _context: RequestContext<RoleServer>) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(all()))
    }

    async fn call_tool(&self, request: CallToolRequestParams, _context: RequestContext<RoleServer>) -> Result<CallToolResponse, ErrorData> {
        if !NAMES.contains(&request.name.as_ref()) {
            return Err(ErrorData::invalid_params(format!("there is no tool named {}", request.name), None));
        }
        // A tool's own failure is its error result, for the agent to read.
        Ok(CallToolResponse::from(match called(&self.0, &request.name, request.arguments.unwrap_or_default()).await {
            Ok(Value::String(said)) => CallToolResult::success(vec![ContentBlock::text(said)]),
            Ok(value) => CallToolResult::structured(value),
            Err(why) => CallToolResult::error(vec![ContentBlock::text(why)]),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_name_is_a_tool_and_no_description_breaks_a_line() {
        let all = all();
        assert_eq!(all.iter().map(|tool| tool.name.as_ref()).collect::<Vec<_>>(), NAMES);
        for tool in &all {
            let description = tool.description.as_deref().unwrap_or_default();
            assert!(!description.is_empty() && !description.contains('\n') && !description.contains("  "), "{}", tool.name);
        }
    }
}
