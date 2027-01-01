//! The queue: requests that wait for the agent to decide them.
//!
//! The rules:
//!
//! 1. **A request is kept in the database**, body and all, and only who
//!    waits for its answer is kept in memory. Where there is nobody to
//!    answer, there is no request: what an earlier start left is deleted
//!    by the store, as it makes its tables.
//! 2. **It is held before it is queued.** One that is being forwarded is
//!    kept, and not shown to the agent. It is queued only where that
//!    fails.
//! 3. **It is decided once.** Of two decisions made at once, one finds it
//!    gone.
//! 4. **It goes when its caller does**, as far as the program is told.
//!    The proxy tells it nothing of a caller that left the civilization's
//!    door, and the request then stays until it is decided.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use diverge_sdk::shared::containers::authorizer::response::Answer;
use serde::Deserialize;
use tokio::sync::{Mutex, oneshot};

use crate::run::Question;
use crate::state::{Shared, State};
use crate::store::failed;

/// Who waits for an answer, each by its request's id.
#[derive(Default)]
pub struct Queue(Mutex<HashMap<i64, Caller>>);

/// One who waits.
struct Caller {
    decided: oneshot::Sender<Answer>,
    /// Whether a notification covered its request: see
    /// [`notify`](crate::notify).
    told: bool,
}

impl Queue {
    /// How many wait, and which of them no notification covered.
    pub async fn untold(&self) -> (usize, Vec<i64>) {
        let waiting = self.0.lock().await;
        (waiting.len(), waiting.iter().filter(|(_, caller)| !caller.told).map(|(id, _)| *id).collect())
    }

    /// A notification covered `ids`.
    pub async fn told(&self, ids: &[i64]) {
        let mut waiting = self.0.lock().await;
        for id in ids {
            if let Some(caller) = waiting.get_mut(id) {
                caller.told = true;
            }
        }
    }

    /// A request that waits, with no database.
    #[cfg(test)]
    pub async fn put(&self, id: i64) {
        self.0.lock().await.insert(id, Caller { decided: oneshot::channel().0, told: false });
    }

    /// It waits no longer.
    #[cfg(test)]
    pub async fn take(&self, id: i64) {
        self.0.lock().await.remove(&id);
    }
}

/// Text as the database can keep it.
fn kept(text: &str) -> String {
    text.replace('\0', "\u{fffd}")
}

/// A request that is kept, for as long as this is: rules 2 and 4.
pub struct Held {
    state: Shared,
    id: i64,
}

impl Drop for Held {
    fn drop(&mut self) {
        let (state, id) = (self.state.clone(), self.id);
        tokio::spawn(async move {
            state.queue.0.lock().await.remove(&id);
            // One that could not be deleted is deleted by the next start.
            let _ = gone(&state, id).await;
        });
    }
}

/// Delete a request from the database.
async fn gone(state: &State, id: i64) -> Result<(), String> {
    sqlx::query("delete from requests where id = $1").bind(id).execute(state.store.instance().await?).await.map_err(failed)?;
    Ok(())
}

/// Keep `question`, which came at `arrived_at`: rule 1.
pub async fn hold(state: &Shared, arrived_at: DateTime<Utc>, question: &Question) -> Result<Held, String> {
    /// What is shown of a body by itself.
    #[derive(Deserialize)]
    struct Justified {
        justification: Option<String>,
    }
    let justification = serde_json::from_str::<Justified>(question.request.get()).ok().and_then(|body| body.justification);
    let id = sqlx::query_scalar("insert into requests (arrived_at, caller, path, justification, request) values ($1, $2::json, $3, $4, $5::json) returning id")
        .bind(arrived_at)
        .bind(question.caller.get())
        .bind(kept(&question.path))
        .bind(justification.as_deref().map(kept))
        .bind(question.request.get())
        .fetch_one(state.store.instance().await?)
        .await
        .map_err(failed)?;
    Ok(Held { state: state.clone(), id })
}

/// A request in the queue, and its answer once there is one.
pub struct Waiting {
    _held: Held,
    answer: oneshot::Receiver<Answer>,
}

impl Held {
    /// Queue it: show it to the agent, with the `error` that brought it
    /// here, where one did.
    pub async fn queue(self, error: Option<String>) -> Result<Waiting, String> {
        let (decided, answer) = oneshot::channel();
        // First, so that none the agent is shown has nobody to answer.
        self.state.queue.0.lock().await.insert(self.id, Caller { decided, told: false });
        sqlx::query("update requests set queued_at = now(), error = $2 where id = $1").bind(self.id).bind(error.as_deref().map(kept)).execute(self.state.store.instance().await?).await.map_err(failed)?;
        self.state.notifier.queued();
        Ok(Waiting { _held: self, answer })
    }
}

impl Waiting {
    /// What the agent decides, however long it takes.
    pub async fn answer(self) -> Result<Answer, String> {
        self.answer.await.map_err(|_| "the request was lost before it was decided".to_string())
    }
}

/// `approve_request` and `deny_request`: rule 3.
pub async fn decide(state: &State, id: i64, answer: Answer) -> Result<(), String> {
    let waiting = state.queue.0.lock().await.remove(&id).ok_or_else(|| format!("no request {id} is waiting: it was decided, or its caller left, or there was none"))?;
    if let Err(why) = gone(state, id).await {
        state.queue.0.lock().await.insert(id, waiting);
        return Err(why);
    }
    waiting.decided.send(answer).map_err(|_| format!("the caller of the request {id} left before this, and was told nothing"))
}
