//! What every door of the program shares.

use std::sync::Arc;

use diverge_sdk::civilization::key;
use diverge_sdk::container_proxy::inside::register::request::Request;
use tokio::sync::{Mutex, OnceCell};

use crate::keep::Keeper;
use crate::line::Line;
use crate::peers::Peers;
use crate::query::Reader;
use crate::queue::Queue;
use crate::run::Runner;
use crate::store::Store;

/// What the registration says.
pub struct Own {
    /// The registration itself.
    pub registered: Request,
    /// The agent that operates this tool.
    pub agent: key::Agent,
    /// The slots, as many as the arguments say.
    pub line: Line,
}

/// The container's own: the agent it is of, and its script.
#[derive(Default)]
pub struct State {
    /// What the registration says, once there is one.
    pub own: OnceCell<Own>,
    /// The draft, the versions saved, and the handler.
    pub store: Store,
    /// What runs what the agent's own tools run, apart from every slot.
    pub runner: Runner,
    /// What keeps the handler ready to run.
    pub keeper: Keeper,
    /// The requests that wait for the agent.
    pub queue: Queue,
    /// What a test answers the notifications with, where there is one.
    #[cfg(test)]
    pub agent: Option<crate::notify::fake::Agent>,
    /// What the agent reads them by.
    pub reader: Reader,
    /// Other agents' Switchboard-Authorizers.
    pub peers: Peers,
    /// Held by a change of the script, from where it is read to where it
    /// is kept.
    pub changing: Mutex<()>,
}

/// The state, shared.
pub type Shared = Arc<State>;
