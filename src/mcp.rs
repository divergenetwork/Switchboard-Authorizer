//! The MCP server at `/mcp`: the tools the operator, its agent, calls.
//!
//! To add a tool: a parameters type, an entry in [`NAMES`] and in
//! [`all`], and an arm in [`called`].
//!
//! Every change an agent writes of the script is made by [`keep`]: one
//! that is no Python, or that changes nothing, is not made.

use std::sync::Arc;

use rmcp::model::{CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation, JsonObject, ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler};
use schemars::JsonSchema;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::NAME;
use crate::filter::{self, Grep, Program, Rewrite};
use crate::run;
use crate::script::{self, Edit};
use crate::state::{Shared, State};

/// Every tool's name, in the order they are listed.
const NAMES: [&str; 12] = ["read_script", "write_script", "edit_script", "grep_script", "sed_script", "awk_script", "list_script_versions", "save_script_version", "load_script_version", "delete_script_version", "set_handler", "clear_handler"];

/// `read_script`'s parameters.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Read {
    /// The first line to read, from 1. Absent, the first there is.
    #[serde(default)]
    start_line: Option<usize>,
    /// The last line to read. Absent, or past the end, the last there is.
    #[serde(default)]
    end_line: Option<usize>,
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
    /// The edits, which are of different lines. Every line number is of the
    /// script as it is before any of them.
    edits: Vec<Edit>,
}

/// `save_script_version`'s parameters.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Save {
    /// The version's name.
    version: String,
    /// Whether this replaces a version that exists. True where there is none
    /// of that name is an error, and so is false where there is one.
    overwrite: bool,
}

/// The parameters of `load_script_version`, `delete_script_version` and
/// `set_handler`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Named {
    /// The version's name.
    version: String,
}

/// The parameters of a tool that takes none.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Nothing {}

/// Every tool, as `tools/list` states them.
fn all() -> Vec<Tool> {
    vec![
        tool::<Read>("read_script", "Read your draft, or a range of its lines, as it is: with no line numbers. `grep_script` with `[\"-n\", \"\"]` shows them."),
        tool::<Write>(
            "write_script",
            "Replace your whole draft, the script you work on. It is Python, with the standard library alone. It defines `authorize(caller, path, request)`, which returns `Approve()`, `Deny(message)` or `Queue()`, imported from `switchboard`. It has no network and no files, and starts no process. A change that is not valid Python is refused.",
        ),
        tool::<Edits>("edit_script", "Replace, insert and delete lines of your draft by their numbers. All of the edits are made, or none. Answers what changed."),
        tool::<Grep>("grep_script", "Run GNU grep on your draft: `[\"-n\", \"\"]` shows every line with its number. The script is the input: name no file. There is no shell, so arguments are not quoted for one."),
        tool::<Rewrite>("sed_script", "Run GNU sed on your draft, to see what it prints or, with `apply`, to make that the script. The script is the input: name no file, and do not use `-i`. There is no shell, so arguments are not quoted for one."),
        tool::<Rewrite>("awk_script", "Run GNU awk on your draft, to see what it prints or, with `apply`, to make that the script. The script is the input: name no file. There is no shell, so arguments are not quoted for one."),
        tool::<Nothing>("list_script_versions", "List the versions you saved, the last saved first, and which is the handler, and whether each is the same as your draft."),
        tool::<Save>("save_script_version", "Save a copy of your draft as a version. The handler cannot be overwritten. Nothing is saved by itself: save before a change you may want to undo. At most 100 are kept."),
        tool::<Named>("load_script_version", "Replace your draft with a version you saved. What the draft was is lost, unless it is saved."),
        tool::<Named>("delete_script_version", "Delete a version you saved. The draft stays as it is. The handler cannot be deleted."),
        tool::<Named>("set_handler", "Make a version you saved the handler: the script that decides requests. While it is, it cannot be overwritten or deleted, so to change what decides, save another version and make that the handler. Requests are not handled yet: every one is refused, whatever the handler."),
        tool::<Nothing>("clear_handler", "Leave no handler. Every request is refused while there is none."),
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

/// Make `script` the draft in place of `now`, and say what changed.
async fn keep(state: &State, now: &str, script: &str) -> Result<String, String> {
    script::fits(script)?;
    if script == now {
        return Err("that changes nothing: the draft is the same already".to_string());
    }
    state.runner.check(script).await?;
    state.store.redraft(script).await?;
    Ok(run::ends(&script::changed(now, script)))
}

/// `sed_script` and `awk_script`.
async fn rewrite(state: &State, program: Program, asked: Rewrite) -> Result<String, String> {
    // Held for as long as it runs only where it changes the script.
    let _changing = match asked.apply {
        true => Some(state.changing.lock().await),
        false => None,
    };
    let now = state.store.draft().await?;
    let wrote = filter::run(&state.runner, program, &now, &asked.arguments, asked.timeout_seconds).await?;
    match asked.apply {
        true => keep(state, &now, &wrote.script()?).await,
        false => Ok(wrote.shown()),
    }
}

/// Call the tool `name`. What changes the draft, or saves it, holds
/// `changing` from before it reads it.
async fn called(state: &State, name: &str, arguments: JsonObject) -> Result<Value, String> {
    Ok(match name {
        "read_script" => {
            let asked: Read = parameters(arguments)?;
            json!(run::ends(&script::read(&state.store.draft().await?, asked.start_line, asked.end_line)))
        }
        "write_script" => {
            let asked: Write = parameters(arguments)?;
            let _changing = state.changing.lock().await;
            json!(keep(state, &state.store.draft().await?, &script::tidy(&asked.script)).await?)
        }
        "edit_script" => {
            let asked: Edits = parameters(arguments)?;
            let _changing = state.changing.lock().await;
            let now = state.store.draft().await?;
            json!(keep(state, &now, &script::edit(&now, &asked.edits)?).await?)
        }
        "grep_script" => {
            let asked: Grep = parameters(arguments)?;
            json!(filter::run(&state.runner, Program::Grep, &state.store.draft().await?, &asked.arguments, asked.timeout_seconds).await?.shown())
        }
        "sed_script" => json!(rewrite(state, Program::Sed, parameters(arguments)?).await?),
        "awk_script" => json!(rewrite(state, Program::Awk, parameters(arguments)?).await?),
        "list_script_versions" => {
            let Nothing {} = parameters(arguments)?;
            json!({ "versions": state.store.list().await? })
        }
        "save_script_version" => {
            let asked: Save = parameters(arguments)?;
            let _changing = state.changing.lock().await;
            state.store.save(&asked.version, &state.store.draft().await?, asked.overwrite).await?;
            json!(format!("The draft is saved as {:?}.", asked.version))
        }
        "load_script_version" => {
            let asked: Named = parameters(arguments)?;
            let _changing = state.changing.lock().await;
            let (now, saved) = (state.store.draft().await?, state.store.saved(&asked.version).await?);
            if now == saved {
                return Ok(json!(format!("The draft is the same as {:?} already.", asked.version)));
            }
            // It was the draft once, and so is valid.
            state.store.redraft(&saved).await?;
            json!(format!("{:?} is loaded. {}", asked.version, run::ends(&script::changed(&now, &saved))))
        }
        "delete_script_version" => {
            let asked: Named = parameters(arguments)?;
            let _changing = state.changing.lock().await;
            state.store.delete(&asked.version).await?;
            json!(format!("The version {:?} is deleted.", asked.version))
        }
        "set_handler" => {
            let asked: Named = parameters(arguments)?;
            let _changing = state.changing.lock().await;
            json!(match state.store.handle(&asked.version).await? {
                Some(before) if before == asked.version => format!("The version {before:?} is the handler already."),
                Some(before) => format!("The version {:?} is the handler, in place of {before:?}.", asked.version),
                None => format!("The version {:?} is the handler.", asked.version),
            })
        }
        "clear_handler" => {
            let Nothing {} = parameters(arguments)?;
            let _changing = state.changing.lock().await;
            json!(format!("There is no handler now. It was {:?}.", state.store.unhandle().await?))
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
