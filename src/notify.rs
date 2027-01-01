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
//! 1. **At most one each [`INTERVAL`]**, counted from the end of the last
//!    attempt.
//! 2. **One covers every request in the queue when it is counted.** Another
//!    follows only where a request that none covered is in the queue.
//! 3. **Every failure is tried again**, each interval, while a request that
//!    none covered waits. **A refusal is not a failure**: what the
//!    authorizer refuses is not sent again, and only a newer request makes
//!    another.
//! 4. **Nothing is kept of it**: the queue is emptied by a start.

use std::time::Duration;

use diverge_sdk::civilization::endpoints::agents::message;
use diverge_sdk::civilization::reference;
use diverge_sdk::container_proxy::inside::Client;
use rmcp::model::ContentBlock;
use tokio::sync::watch;
use tokio::time::Instant;

use crate::state::{Shared, State};

/// Rule 1.
const INTERVAL: Duration = Duration::from_secs(60);

/// Why the agent is messaged.
const TELLING: &str = "Telling an agent that requests wait for it to decide them";

/// The notification, where `waiting` requests are in the queue.
fn text(waiting: usize) -> String {
    let noun = if waiting == 1 { "request" } else { "requests" };
    format!("<Switchboard-Authorizer>\nYou have {waiting} {noun} waiting\n</Switchboard-Authorizer>")
}

/// What became of a notification that was not delivered: rule 3.
#[derive(Debug)]
pub enum Undelivered {
    Refused(String),
    Failed(String),
}

/// What wakes the one worker.
#[derive(Default)]
pub struct Notifier {
    queued: watch::Sender<()>,
    /// What a test answers in the civilization's place, where there is one.
    #[cfg(test)]
    pub fake: Option<fake::Fake>,
}

impl Notifier {
    /// A request was queued.
    pub fn queued(&self) {
        self.queued.send_replace(());
    }

    /// What the worker is woken by, from here on.
    pub fn woken(&self) -> watch::Receiver<()> {
        self.queued.subscribe()
    }
}

/// The worker, for the container's life: rules 1 to 3.
pub async fn work(state: Shared, mut woken: watch::Receiver<()>) {
    let mut next = Instant::now();
    while woken.changed().await.is_ok() {
        loop {
            tokio::time::sleep_until(next).await;
            let (waiting, untold) = state.queue.untold().await;
            if untold.is_empty() {
                break;
            }
            match tell(&state, text(waiting)).await {
                Ok(()) => state.queue.told(&untold).await,
                Err(Undelivered::Refused(why)) => {
                    eprintln!("a notification was refused, and is not sent again: {why}");
                    state.queue.told(&untold).await;
                }
                Err(Undelivered::Failed(why)) => eprintln!("a notification was not delivered, and is tried again in a minute: {why}"),
            }
            next = Instant::now() + INTERVAL;
        }
    }
}

/// Send the agent `text` as a chat message: `Ok` once its program has it.
async fn tell(state: &State, text: String) -> Result<(), Undelivered> {
    use message::server::response::Frame;
    #[cfg(test)]
    if let Some(fake) = &state.notifier.fake {
        return fake.tell(text).await;
    }
    let own = state.own.get().ok_or_else(|| Undelivered::Failed("the tool is not registered yet".to_string()))?;
    let request = message::client::request::Frame {
        agent: reference::Agent::TemplateIndex { template: own.agent.template.clone(), index: own.agent.index },
        message: message::client::request::Message::Chat { content: vec![ContentBlock::text(text)] },
        watch: None,
        justification: Some(TELLING.to_string()),
        relay: None,
    };
    let answer = state.peers.civilization.once(&Client::default(), |handle| async move { message::client::execute::execute(&handle, &request).await }).await;
    match answer.map_err(Undelivered::Failed)? {
        Frame::Delivered => Ok(()),
        Frame::Unauthorized => Err(Undelivered::Refused("this tool is not authorized to message its agent".to_string())),
        Frame::UnauthorizedWithMessage(why) => Err(Undelivered::Refused(format!("this tool is not authorized to message its agent: {why}"))),
        Frame::UnauthorizedWithError(error) => Err(Undelivered::Failed(format!("whether this tool may message its agent could not be asked of the authorizer: {}", error.0))),
        Frame::Error(error) => Err(Undelivered::Failed(error.0.to_string())),
        other => Err(Undelivered::Failed(format!("{other:?}"))),
    }
}

/// The civilization's part, played by a test.
#[cfg(test)]
pub mod fake {
    use tokio::sync::{Mutex, mpsc};

    use super::*;

    /// Each notification is sent to the test, and answered with the next
    /// of the answers it gave, or as delivered where none is left.
    pub struct Fake {
        pub told: mpsc::UnboundedSender<(Instant, String)>,
        pub answers: Mutex<Vec<Undelivered>>,
    }

    impl Fake {
        pub async fn tell(&self, text: String) -> Result<(), Undelivered> {
            self.told.send((Instant::now(), text)).expect("the test is there");
            let mut answers = self.answers.lock().await;
            if answers.is_empty() { Ok(()) } else { Err(answers.remove(0)) }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use tokio::sync::{Mutex, mpsc};

    use super::*;

    fn said(waiting: usize) -> String {
        format!("<Switchboard-Authorizer>\nYou have {waiting} request{} waiting\n</Switchboard-Authorizer>", if waiting == 1 { "" } else { "s" })
    }

    /// The worker, with its first notifications answered by `answers`.
    fn working(answers: Vec<Undelivered>) -> (Shared, mpsc::UnboundedReceiver<(Instant, String)>) {
        let (told, heard) = mpsc::unbounded_channel();
        let state: Shared = Arc::new(State { notifier: Notifier { fake: Some(fake::Fake { told, answers: Mutex::new(answers) }), ..Notifier::default() }, ..State::default() });
        tokio::spawn(work(state.clone(), state.notifier.woken()));
        (state, heard)
    }

    #[tokio::test(start_paused = true)]
    async fn one_a_minute_covers_all_that_wait() {
        let (state, mut heard) = working(vec![]);
        // The first is told of at once.
        let began = Instant::now();
        state.queue.put(1).await;
        state.notifier.queued();
        assert_eq!(heard.recv().await.expect("told"), (began, said(1)));
        // Those that follow are told of together, a minute after it.
        for id in 2..=5 {
            tokio::time::sleep(Duration::from_secs(5)).await;
            state.queue.put(id).await;
            state.notifier.queued();
        }
        assert_eq!(heard.recv().await.expect("told"), (began + INTERVAL, said(5)));
        // Nothing new, nothing said; and none of one decided meanwhile.
        state.queue.put(6).await;
        state.notifier.queued();
        state.queue.take(6).await;
        tokio::time::sleep(INTERVAL * 10).await;
        assert!(heard.try_recv().is_err());
        // After a pause, the next is told of at once again.
        let later = Instant::now();
        state.queue.put(7).await;
        state.notifier.queued();
        assert_eq!(heard.recv().await.expect("told"), (later, said(6)));
    }

    #[tokio::test(start_paused = true)]
    async fn a_failure_is_tried_again_and_a_refusal_is_not() {
        let failed = || Undelivered::Failed("down".to_string());
        let (state, mut heard) = working(vec![failed(), failed(), Undelivered::Refused("no".to_string())]);
        let began = Instant::now();
        state.queue.put(1).await;
        state.notifier.queued();
        for attempt in 0..3 {
            assert_eq!(heard.recv().await.expect("told"), (began + INTERVAL * attempt, said(1)));
        }
        tokio::time::sleep(INTERVAL * 10).await;
        assert!(heard.try_recv().is_err());
        state.queue.put(2).await;
        state.notifier.queued();
        assert_eq!(heard.recv().await.expect("told").1, said(2));
    }
}
