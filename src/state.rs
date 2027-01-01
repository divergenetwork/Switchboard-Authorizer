//! What every door of the program shares.

use std::sync::Arc;

use diverge_sdk::civilization::key;
use tokio::sync::{Mutex, OnceCell};

use crate::run::Runner;
use crate::store::Store;

/// The container's own: the agent it is of, and its script.
#[derive(Default)]
pub struct State {
    /// The agent that operates this tool, once it is registered.
    pub agent: OnceCell<key::Agent>,
    /// The active script, and the versions saved.
    pub store: Store,
    /// What runs the script.
    pub runner: Runner,
    /// Held by a change of the script, from where it is read to where it
    /// is kept.
    pub changing: Mutex<()>,
}

/// The state, shared.
pub type Shared = Arc<State>;
