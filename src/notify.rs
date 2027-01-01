//! Notifications: telling the agent that requests wait for it.
//!
//! The one thing this tool puts into the agent's conversation, word for
//! word but for the count, which is of every request in the queue:
//!
//! ```text
//! <Switchboard-Authorizer>
//! You have 3 requests waiting
//! </Switchboard-Authorizer>
//! ```
//!
//! The rules:
//!
//! 1. **There is none of an empty queue.** One is written and sent of a
//!    [`Waiting`], which is never of no request.
//! 2. **At most one each [`INTERVAL`]**, counted from the end of the last
//!    attempt.
//! 3. **One covers every request in the queue when it is counted.** A
//!    request that none covered makes another, whatever the agent does.
//! 4. **So does the agent being inactive while requests wait**, covered or
//!    not. It is looked at once the interval is over, and where it is
//!    active then, watched until it is not. It is watched at no other time:
//!    a watch keeps this tool up, as a request's caller does.
//! 5. **Every failure is tried again**, each interval, while it is owed.
//!    **A refusal is not a failure**: what the authorizer refuses, a
//!    notification or the watch, is not asked again before a newer request
//!    makes a notification.
//! 6. **Nothing is kept of it**: the queue is emptied by a start.

use std::time::Duration;

use diverge_sdk::civilization::endpoints::agents::{list, message};
use diverge_sdk::civilization::{key, reference};
use diverge_sdk::container_proxy::inside::Client;
use futures_util::StreamExt as _;
use rmcp::model::ContentBlock;
use tokio::sync::watch;
use tokio::time::Instant;

use crate::queue::Waiting;
use crate::state::{Own, Shared, State};

/// Rule 2.
const INTERVAL: Duration = Duration::from_secs(60);

/// Why the agent is messaged.
const TELLING: &str = "Telling an agent that requests wait for it to decide them";

/// Why the agent is watched.
const WATCHING: &str = "Watching for an agent to stop while requests wait for it to decide them";

/// The notification of `waiting`.
fn text(waiting: &Waiting) -> String {
    let noun = if waiting.count.get() == 1 { "request" } else { "requests" };
    format!("<Switchboard-Authorizer>\nYou have {} {noun} waiting\n</Switchboard-Authorizer>", waiting.count)
}

/// Why the civilization did not do what it was asked: rule 5.
#[derive(Debug)]
pub enum Undone {
    Refused(String),
    Failed(String),
}

/// The worker, for the container's life. `changes` is of the queue.
pub async fn work(state: Shared, mut changes: watch::Receiver<()>) {
    let mut watches = true;
    loop {
        let waiting = owed(&state, &mut changes, &mut watches).await;
        match tell(&state, &waiting).await {
            Ok(()) => {
                state.queue.told(&waiting).await;
                watches = true;
            }
            Err(Undone::Refused(why)) => {
                eprintln!("a notification was refused, and is not sent again: {why}");
                state.queue.told(&waiting).await;
                watches = false;
            }
            Err(Undone::Failed(why)) => eprintln!("a notification was not delivered, and is tried again in a minute: {why}"),
        }
        // Rule 2.
        tokio::time::sleep(INTERVAL).await;
    }
}

/// Wait until a notification is owed: rules 3 and 4. `watches` is whether
/// the agent may be watched, and is unset by a refusal.
async fn owed(state: &State, changes: &mut watch::Receiver<()>, watches: &mut bool) -> Waiting {
    // When the agent is looked at next, after a look that failed.
    let mut look = Instant::now();
    loop {
        // Before the queue is read, so that no change is missed.
        changes.borrow_and_update();
        let Some(waiting) = state.queue.waiting().await else {
            changed(changes).await;
            continue;
        };
        if !waiting.untold.is_empty() {
            return waiting;
        }
        if !*watches {
            changed(changes).await;
            continue;
        }
        tokio::select! {
            () = changed(changes) => continue,
            () = tokio::time::sleep_until(look) => {}
        }
        match inactive(state, changes).await {
            // The queue is read again: it may have emptied meanwhile.
            Ok(true) => {
                if let Some(waiting) = state.queue.waiting().await {
                    return waiting;
                }
            }
            Ok(false) => {}
            Err(Undone::Refused(why)) => {
                eprintln!("watching the agent was refused, and is not asked again before the next request: {why}");
                *watches = false;
            }
            Err(Undone::Failed(why)) => {
                eprintln!("the agent could not be watched, and is looked at again in a minute: {why}");
                look = Instant::now() + INTERVAL;
            }
        }
    }
}

/// The queue's next change. What tells of them lives as long as the
/// program.
async fn changed(changes: &mut watch::Receiver<()>) {
    if changes.changed().await.is_err() {
        std::future::pending::<()>().await;
    }
}

/// Wait until the agent is inactive, `true`, or the queue changes, `false`.
async fn inactive(state: &State, changes: &mut watch::Receiver<()>) -> Result<bool, Undone> {
    use list::server::response::Frame;
    #[cfg(test)]
    if let Some(agent) = &state.agent {
        return agent.inactive(changes).await;
    }
    let own = own(state)?;
    let request = list::client::request::Frame {
        justification: Some(WATCHING.to_string()),
        filter: list::client::request::Filter { agents: vec![key::exact::Agent { template: own.agent.template.clone(), index: own.agent.index }], ..Default::default() },
        ..Default::default()
    };
    let (mut agents, cancel) = state
        .peers
        .civilization
        .open(&Client::default(), "whether the agent is active", |handle| {
            let request = request.clone();
            async move { list::client::execute::execute(&handle, &request).await }
        })
        .await
        .map_err(Undone::Failed)?;
    let seen = loop {
        let frame = tokio::select! {
            () = changed(changes) => break Ok(false),
            frame = agents.next() => frame,
        };
        match frame {
            Some(Ok(Frame::Added(agent) | Frame::Changed(agent))) if !agent.active => break Ok(true),
            Some(Ok(Frame::Added(_) | Frame::Changed(_) | Frame::Listed)) => {}
            Some(Ok(Frame::Removed(_))) => break Err(Undone::Failed("the agent is gone".to_string())),
            Some(Ok(Frame::Unauthorized)) => break Err(Undone::Refused("this tool is not authorized to list its agent".to_string())),
            Some(Ok(Frame::UnauthorizedWithMessage(why))) => break Err(Undone::Refused(format!("this tool is not authorized to list its agent: {why}"))),
            Some(Ok(Frame::UnauthorizedWithError(error))) => break Err(Undone::Failed(format!("whether this tool may list its agent could not be asked of the authorizer: {}", error.0))),
            Some(Ok(Frame::Error(error))) => break Err(Undone::Failed(error.0.to_string())),
            Some(Err(error)) => break Err(Undone::Failed(format!("the watch was cut short: {error}"))),
            None => break Err(Undone::Failed("the watch ended".to_string())),
        }
    };
    // Rule 4: none is left open.
    let _ = cancel.cancel().await;
    seen
}

fn own(state: &State) -> Result<&Own, Undone> {
    state.own.get().ok_or_else(|| Undone::Failed("the tool is not registered yet".to_string()))
}

/// Send the agent the notification of `waiting`: `Ok` once its program has
/// it.
async fn tell(state: &State, waiting: &Waiting) -> Result<(), Undone> {
    use message::server::response::Frame;
    #[cfg(test)]
    if let Some(agent) = &state.agent {
        return agent.tell(text(waiting)).await;
    }
    let own = own(state)?;
    let request = message::client::request::Frame {
        agent: reference::Agent::TemplateIndex { template: own.agent.template.clone(), index: own.agent.index },
        message: message::client::request::Message::Chat { content: vec![ContentBlock::text(text(waiting))] },
        watch: None,
        justification: Some(TELLING.to_string()),
        relay: None,
    };
    let answer = state.peers.civilization.once(&Client::default(), |handle| async move { message::client::execute::execute(&handle, &request).await }).await;
    match answer.map_err(Undone::Failed)? {
        Frame::Delivered => Ok(()),
        Frame::Unauthorized => Err(Undone::Refused("this tool is not authorized to message its agent".to_string())),
        Frame::UnauthorizedWithMessage(why) => Err(Undone::Refused(format!("this tool is not authorized to message its agent: {why}"))),
        Frame::UnauthorizedWithError(error) => Err(Undone::Failed(format!("whether this tool may message its agent could not be asked of the authorizer: {}", error.0))),
        Frame::Error(error) => Err(Undone::Failed(error.0.to_string())),
        other => Err(Undone::Failed(format!("{other:?}"))),
    }
}

/// The agent, and the civilization before it, played by a test.
#[cfg(test)]
pub mod fake {
    use tokio::sync::{Mutex, mpsc};

    use super::*;

    pub struct Agent {
        /// Each notification, and when it came.
        pub heard: mpsc::UnboundedSender<(Instant, String)>,
        /// What the first are answered with. The rest are delivered.
        pub answers: Mutex<Vec<Undone>>,
        /// Whether it is active, or why that is not said.
        pub active: watch::Receiver<Result<bool, &'static str>>,
    }

    impl Agent {
        pub async fn tell(&self, text: String) -> Result<(), Undone> {
            self.heard.send((Instant::now(), text)).expect("the test is there");
            let mut answers = self.answers.lock().await;
            if answers.is_empty() { Ok(()) } else { Err(answers.remove(0)) }
        }

        pub async fn inactive(&self, changes: &mut watch::Receiver<()>) -> Result<bool, Undone> {
            let mut active = self.active.clone();
            loop {
                match *active.borrow_and_update() {
                    Ok(false) => return Ok(true),
                    Ok(true) => {}
                    Err("refused") => return Err(Undone::Refused("refused".to_string())),
                    Err(why) => return Err(Undone::Failed(why.to_string())),
                }
                tokio::select! {
                    () = changed(changes) => return Ok(false),
                    turned = active.changed() => turned.expect("the test is there"),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use tokio::sync::{Mutex, mpsc};

    use super::*;

    struct Here {
        state: Shared,
        heard: mpsc::UnboundedReceiver<(Instant, String)>,
        active: watch::Sender<Result<bool, &'static str>>,
        began: Instant,
    }

    /// The worker, with an agent that is active, and its first
    /// notifications answered by `answers`.
    fn here(answers: Vec<Undone>) -> Here {
        let ((heard, hears), (active, is)) = (mpsc::unbounded_channel(), watch::channel(Ok(true)));
        let state: Shared = Arc::new(State { agent: Some(fake::Agent { heard, answers: Mutex::new(answers), active: is }), ..State::default() });
        tokio::spawn(work(state.clone(), state.queue.changes()));
        Here { state, heard: hears, active, began: Instant::now() }
    }

    impl Here {
        /// The agent is this from now on.
        fn turns(&self, active: Result<bool, &'static str>) {
            let _ = self.active.send_replace(active);
        }

        /// The next notification comes `seconds` after the start, and is of
        /// `waiting` requests.
        async fn hears(&mut self, seconds: u64, waiting: usize) {
            let (at, said) = self.heard.recv().await.expect("the worker is there");
            let noun = if waiting == 1 { "request" } else { "requests" };
            assert_eq!(((at - self.began).as_secs(), said), (seconds, format!("<Switchboard-Authorizer>\nYou have {waiting} {noun} waiting\n</Switchboard-Authorizer>")));
        }

        /// `seconds` after the start come, and nothing was heard since the
        /// last.
        async fn silent_until(&mut self, seconds: u64) {
            tokio::time::sleep_until(self.began + Duration::from_secs(seconds)).await;
            assert!(self.heard.try_recv().is_err());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn one_a_minute_covers_all_that_wait() {
        let mut here = here(vec![]);
        // The first is told of at once.
        here.state.queue.queued(1).await;
        here.hears(0, 1).await;
        // Those that follow are told of together, a minute after it.
        for id in 2..=5 {
            tokio::time::sleep(Duration::from_secs(5)).await;
            here.state.queue.queued(id).await;
        }
        here.hears(60, 5).await;
        // An agent that is active hears of nothing old, and of a new one at
        // once where the minute is over.
        here.silent_until(1000).await;
        here.state.queue.queued(6).await;
        here.hears(1000, 6).await;
    }

    #[tokio::test(start_paused = true)]
    async fn an_agent_that_stops_while_requests_wait_is_told_again() {
        let mut here = here(vec![]);
        here.state.queue.queued(1).await;
        here.state.queue.queued(2).await;
        here.hears(0, 2).await;
        // It stops within the minute: told when that is over.
        here.silent_until(20).await;
        here.state.queue.decided(1).await;
        here.turns(Ok(false));
        here.hears(60, 1).await;
        // It works past the minute: told as it stops.
        here.turns(Ok(true));
        here.silent_until(200).await;
        here.turns(Ok(false));
        here.hears(200, 1).await;
        // It does nothing: told each minute, until none waits.
        here.hears(260, 1).await;
        here.state.queue.decided(2).await;
        here.silent_until(5000).await;
        here.turns(Ok(true));
        here.turns(Ok(false));
        here.silent_until(9000).await;
    }

    #[tokio::test(start_paused = true)]
    async fn an_empty_queue_is_never_told_of() {
        let mut here = here(vec![Undone::Failed("down".to_string())]);
        here.turns(Ok(false));
        here.silent_until(100).await;
        // Decided while another attempt is owed, the last having failed.
        here.state.queue.queued(1).await;
        here.hears(100, 1).await;
        here.state.queue.decided(1).await;
        here.silent_until(500).await;
        // Come and gone within the minute.
        here.state.queue.queued(2).await;
        here.hears(500, 1).await;
        here.state.queue.queued(3).await;
        here.state.queue.decided(2).await;
        here.state.queue.decided(3).await;
        here.silent_until(1000).await;
        // Decided while the agent is watched.
        here.turns(Ok(true));
        here.state.queue.queued(4).await;
        here.hears(1000, 1).await;
        here.silent_until(1100).await;
        here.state.queue.decided(4).await;
        here.turns(Ok(false));
        here.silent_until(2000).await;
        // And at the very moment it stops, whichever is seen first.
        for id in 10..60 {
            here.turns(Ok(true));
            here.state.queue.queued(id).await;
            here.heard.recv().await.expect("told");
            tokio::time::sleep(INTERVAL * 2).await;
            here.turns(Ok(false));
            here.state.queue.decided(id).await;
            tokio::time::sleep(INTERVAL * 2).await;
            assert!(here.heard.try_recv().is_err());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_failure_is_tried_again_and_a_refusal_is_not() {
        let failed = || Undone::Failed("down".to_string());
        let mut here = here(vec![failed(), failed(), Undone::Refused("no".to_string())]);
        here.turns(Ok(false));
        here.state.queue.queued(1).await;
        for seconds in [0, 60, 120] {
            here.hears(seconds, 1).await;
        }
        here.silent_until(1000).await;
        // A new request makes another, and the agent is watched again.
        here.state.queue.queued(2).await;
        here.hears(1000, 2).await;
        here.hears(1060, 2).await;
        // A watch that fails is tried again, and one refused is not.
        here.turns(Err("down"));
        here.silent_until(1130).await;
        here.turns(Ok(false));
        here.hears(1180, 2).await;
        here.turns(Err("refused"));
        here.silent_until(1300).await;
        here.turns(Ok(false));
        here.silent_until(3000).await;
        here.state.queue.queued(3).await;
        here.hears(3000, 3).await;
    }
}
