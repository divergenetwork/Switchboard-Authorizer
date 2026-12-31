//! What every door of the program shares.

use std::sync::Arc;

use diverge_sdk::civilization::key;
use tokio::sync::OnceCell;

/// The container's own: the agent it is of.
#[derive(Default)]
pub struct State {
    /// The agent that operates this tool, once it is registered.
    pub agent: OnceCell<key::Agent>,
}

/// The state, shared.
pub type Shared = Arc<State>;
