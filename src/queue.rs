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
use std::num::NonZeroUsize;

use chrono::{DateTime, Utc};
use diverge_sdk::shared::containers::authorizer::response::Answer;
use serde::Deserialize;
use tokio::sync::{Mutex, oneshot, watch};

use crate::run::Question;
use crate::state::{Shared, State};
use crate::store::failed;

/// Who waits for an answer, each by its request's id.
#[derive(Default)]
pub struct Queue {
    callers: Mutex<HashMap<i64, Caller>>,
    /// Told of each request that comes to the queue, and each that goes.
    changed: watch::Sender<()>,
}

/// One who waits.
struct Caller {
    decided: oneshot::Sender<Answer>,
    /// What the agent can know of its request.
    seen: Seen,
}

#[derive(PartialEq)]
enum Seen {
    /// It is not shown to the agent yet, and is not in the queue.
    Hidden,
    /// It is shown, and no notification covered it.
    Untold,
    /// A notification covered it: see [`notify`](crate::notify).
    Told,
}

/// The requests that are in the queue, one at least: [`Queue::waiting`]
/// alone makes this, and makes none of an empty queue.
pub struct Waiting {
    /// How many.
    pub count: NonZeroUsize,
    /// Those that no notification covered.
    pub untold: Vec<i64>,
}

impl Queue {
    /// The requests in the queue now, where there are any.
    pub async fn waiting(&self) -> Option<Waiting> {
        let callers = self.callers.lock().await;
        let shown = || callers.iter().filter(|(_, caller)| caller.seen != Seen::Hidden);
        let count = NonZeroUsize::new(shown().count())?;
        Some(Waiting { count, untold: shown().filter(|(_, caller)| caller.seen == Seen::Untold).map(|(id, _)| *id).collect() })
    }

    /// Every change of the queue from now on.
    pub fn changes(&self) -> watch::Receiver<()> {
        self.changed.subscribe()
    }

    /// A notification covered `waiting`.
    pub async fn told(&self, waiting: &Waiting) {
        let mut callers = self.callers.lock().await;
        for id in &waiting.untold {
            if let Some(caller) = callers.get_mut(id) {
                caller.seen = Seen::Told;
            }
        }
    }

    /// Keep who waits for `id`, and what it hears the answer by.
    async fn put(&self, id: i64) -> oneshot::Receiver<Answer> {
        let (decided, answer) = oneshot::channel();
        self.callers.lock().await.insert(id, Caller { decided, seen: Seen::Hidden });
        answer
    }

    /// The agent is shown `id` from here on.
    async fn show(&self, id: i64) {
        if let Some(caller) = self.callers.lock().await.get_mut(&id) {
            caller.seen = Seen::Untold;
        }
        self.changed.send_replace(());
    }

    /// Who waited for `id`, and waits no longer.
    async fn take(&self, id: i64) -> Option<Caller> {
        let taken = self.callers.lock().await.remove(&id);
        self.changed.send_replace(());
        taken
    }

    /// A request in the queue, with no database.
    #[cfg(test)]
    pub async fn queued(&self, id: i64) {
        drop(self.put(id).await);
        self.show(id).await;
    }

    /// It is decided.
    #[cfg(test)]
    pub async fn decided(&self, id: i64) {
        self.take(id).await;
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
            state.queue.take(id).await;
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
pub struct Queued {
    _held: Held,
    answer: oneshot::Receiver<Answer>,
}

impl Held {
    /// Queue it: show it to the agent, with the `error` that brought it
    /// here, where one did.
    pub async fn queue(self, error: Option<String>) -> Result<Queued, String> {
        // First, so that none the agent is shown has nobody to answer.
        let answer = self.state.queue.put(self.id).await;
        sqlx::query("update requests set queued_at = now(), error = $2 where id = $1").bind(self.id).bind(error.as_deref().map(kept)).execute(self.state.store.instance().await?).await.map_err(failed)?;
        self.state.queue.show(self.id).await;
        Ok(Queued { _held: self, answer })
    }
}

impl Queued {
    /// What the agent decides, however long it takes.
    pub async fn answer(self) -> Result<Answer, String> {
        self.answer.await.map_err(|_| "the request was lost before it was decided".to_string())
    }
}

/// `approve_request` and `deny_request`: rule 3.
pub async fn decide(state: &State, id: i64, answer: Answer) -> Result<(), String> {
    let waiting = state.queue.take(id).await.ok_or_else(|| format!("no request {id} is waiting: it was decided, or its caller left, or there was none"))?;
    if let Err(why) = gone(state, id).await {
        state.queue.callers.lock().await.insert(id, waiting);
        state.queue.changed.send_replace(());
        return Err(why);
    }
    waiting.decided.send(answer).map_err(|_| format!("the caller of the request {id} left before this, and was told nothing"))
}
