//! Forwarding: a request put to another agent's Switchboard-Authorizer.
//!
//! The rules:
//!
//! 1. **It is a tool that agent has, of this image**, by digest, whatever
//!    its template: the agent's tools are listed to find it. An agent that
//!    has none, or several, is not forwarded to. No other tool is ever
//!    reached.
//! 2. **A forward is one HTTP request to that tool's API**, made through
//!    the civilization, which starts the other where it is not running. Its
//!    body is the request as it came here, and its answer the answer.
//! 3. **It waits for as long as the other takes.**
//! 4. **Whatever keeps the answer from coming whole is an error**, for the
//!    agent here to read, and the request is then decided here.
//! 5. **A request is forwarded [`MOST`] times at most**, by every agent
//!    together: each says in a header how many there were. So agents that
//!    forward to one another end.
//! 6. **Through other civilizations, it is the same**: with a `relay`, the
//!    other agent is looked for, and reached, at the end of it.
//! 7. **Each request says why it is made**, and one that is refused is not
//!    made again.

use diverge_sdk::civilization::endpoints::tools::{api, list};
use diverge_sdk::civilization::{key, reference};
use diverge_sdk::container_proxy::inside::Client;
use diverge_sdk::shared::containers::api::request::Head;
use diverge_sdk::shared::containers::authorizer::response::Answer;
use diverge_sdk::shared::relay::Relay;
use futures_util::StreamExt as _;

use crate::civilization::Civilization;
use crate::run::Question;
use crate::state::Own;

/// Where a request is put, in the API.
pub const PATH: &str = "/api/authorizer";

/// The header that says how many times a request was forwarded: rule 5.
pub const FORWARDS: &str = "switchboard-forwards";

/// The most times one is: rule 5.
pub const MOST: u32 = 9;

/// How many bytes of an answer are read at most.
const ANSWER: usize = 16 * 1024 * 1024;

/// Why the other agent's tools are listed: rule 7.
const FINDING: &str = "Finding the Switchboard-Authorizer of the agent a request is forwarded to";

/// Why the other is reached: rule 7.
const FORWARDING: &str = "Forwarding a request for authorization, as this agent's script decided";

/// What reaches other agents' Switchboard-Authorizers.
#[derive(Default)]
pub struct Peers {
    /// The civilization, over the connection kept.
    pub civilization: Civilization,
    /// What a test answers in the civilization's place, where there is one.
    #[cfg(all(test, target_os = "linux"))]
    fake: Option<fake::Fake>,
}

/// Which of the tools `found`, each by its template's id, is the one:
/// rule 1.
fn only(mut found: Vec<(String, key::Agent)>) -> Result<(String, key::Agent), String> {
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => Err("there is no such agent, or it has no Switchboard-Authorizer of the same image as this one".to_string()),
        several => Err(format!("that agent has {several} Switchboard-Authorizers, and is to have one")),
    }
}

/// What the other answered, read: rule 4.
fn read(status: Option<u16>, answer: &[u8]) -> Result<Answer, String> {
    match status {
        Some(200) => serde_json::from_slice(answer).map_err(|error| format!("its Switchboard-Authorizer's answer did not come whole: {error}")),
        Some(status) => Err(format!("its Switchboard-Authorizer answered {status}: {}", crate::run::ends(&String::from_utf8_lossy(answer)))),
        None => Err("its Switchboard-Authorizer ended its answer before it began".to_string()),
    }
}

impl Peers {
    /// Peers whose part a test plays.
    #[cfg(all(test, target_os = "linux"))]
    pub fn faked(fake: fake::Fake) -> Peers {
        Peers { fake: Some(fake), ..Peers::default() }
    }

    /// Put `question` to the Switchboard-Authorizer of the agent `index` of
    /// `template`. It was forwarded `forwards` times before.
    pub async fn forward(&self, own: &Own, template: &str, index: u64, relay: Option<&Relay>, forwards: u32, question: Question) -> Result<Answer, String> {
        if forwards >= MOST {
            return Err(format!("it was forwarded {forwards} times already, which is the most"));
        }
        if relay.is_none() && own.agent.template == template && own.agent.index == index {
            return Err("that is this agent itself".to_string());
        }
        #[cfg(all(test, target_os = "linux"))]
        if let Some(fake) = &self.fake {
            return fake.forward(template, index, relay, forwards + 1, question).await;
        }
        let client = Client::default();
        let to = reference::Agent::TemplateIndex { template: template.to_string(), index };
        let tool = self.find(&client, own, to, relay).await?;
        let body = serde_json::to_vec(&question).map_err(|error| error.to_string())?;
        drop(question);
        // A body is passed on only where its length is stated.
        let headers = [("content-type", "application/json".to_string()), ("content-length", body.len().to_string()), (FORWARDS, (forwards + 1).to_string())];
        let frame = api::client::request::Frame {
            tool,
            head: Head { method: "POST".to_string(), path: PATH.to_string(), headers: headers.into_iter().map(|(name, value)| (name.to_string(), value)).collect() },
            justification: Some(FORWARDING.to_string()),
            relay: relay.cloned(),
        };
        let (mut answers, way) = self
            .civilization
            .open(&client, "its Switchboard-Authorizer", |handle| {
                let frame = frame.clone();
                async move { api::client::execute::execute(&handle, &frame).await }
            })
            .await?;
        // A body that does not go out whole is no failure of its own: a
        // request refused is over at once, and its answer says so.
        if way.body(&body).await.is_ok() {
            let _ = way.end().await;
        }
        drop(body);
        let (mut status, mut answer) = (None, Vec::new());
        loop {
            use api::server::response::Frame;
            match answers.next().await {
                Some(Ok(Frame::Head(head))) => status = Some(head.status),
                Some(Ok(Frame::Body(bytes))) => {
                    if answer.len() + bytes.len() > ANSWER {
                        return Err("its Switchboard-Authorizer answered more than an answer is".to_string());
                    }
                    answer.extend_from_slice(&bytes);
                }
                Some(Ok(Frame::NotFound)) => return Err("it has its Switchboard-Authorizer no longer".to_string()),
                Some(Ok(Frame::Unauthorized)) => return Err("this tool is not authorized to reach its Switchboard-Authorizer".to_string()),
                Some(Ok(Frame::UnauthorizedWithMessage(why))) => return Err(format!("this tool is not authorized to reach its Switchboard-Authorizer: {why}")),
                Some(Ok(Frame::UnauthorizedWithError(error))) => return Err(format!("whether this tool may reach its Switchboard-Authorizer could not be asked of the authorizer: {}", error.0)),
                Some(Ok(Frame::NoApi)) => return Err("its tool has no API".to_string()),
                Some(Ok(Frame::Error(error))) => return Err(format!("the civilization could not reach its Switchboard-Authorizer: {}", error.0)),
                Some(Err(error)) => return Err(format!("the answer was cut short: {error}")),
                None => return read(status, &answer),
            }
        }
    }

    /// The Switchboard-Authorizer of the agent `to`: rules 1 and 6.
    async fn find(&self, client: &Client, own: &Own, to: reference::Agent, relay: Option<&Relay>) -> Result<reference::Tool, String> {
        use list::server::response::Frame;
        let request = list::client::request::Frame {
            justification: Some(FINDING.to_string()),
            relay: relay.cloned(),
            // One it has, by its template or attached: a detached tool is had by nobody.
            filter: list::client::request::Filter { owners: vec![reference::Owner::Agent(to)], attached: Some(true), ..Default::default() },
            arguments: false,
            count: None,
        };
        let (mut tools, cancel) = self
            .civilization
            .open(client, "which tools the other agent has", |handle| {
                let request = request.clone();
                async move { list::client::execute::execute(&handle, &request).await }
            })
            .await?;
        let mut found = Vec::new();
        let listed = loop {
            match tools.next().await {
                Some(Ok(Frame::Added(tool))) => {
                    if let (true, key::Owner::Agent(agent)) = (tool.template.image.digest == own.registered.image.digest, tool.owner) {
                        found.push((tool.id, agent));
                    }
                }
                Some(Ok(Frame::Listed)) => break Ok(()),
                Some(Ok(Frame::Changed(_) | Frame::Removed(_))) => {}
                Some(Ok(Frame::Unauthorized)) => break Err("this tool is not authorized to list that agent's tools".to_string()),
                Some(Ok(Frame::UnauthorizedWithMessage(why))) => break Err(format!("this tool is not authorized to list that agent's tools: {why}")),
                Some(Ok(Frame::UnauthorizedWithError(error))) => break Err(format!("whether this tool may list that agent's tools could not be asked of the authorizer: {}", error.0)),
                Some(Ok(Frame::Error(error))) => break Err(format!("that agent's tools could not be listed: {}", error.0)),
                Some(Err(error)) => break Err(format!("the list of that agent's tools was cut short: {error}")),
                None => break Err("the list of that agent's tools ended before it was whole".to_string()),
            }
        };
        let _ = cancel.cancel().await;
        listed?;
        let (template, agent) = only(found)?;
        Ok(reference::Tool { template, owner: reference::Owner::Agent(reference::Agent::TemplateIndex { template: agent.template, index: agent.index }) })
    }
}

/// The civilization's part, played by a test.
#[cfg(all(test, target_os = "linux"))]
pub mod fake {
    use tokio::sync::{Mutex, mpsc, oneshot};

    use super::*;

    /// What was forwarded: to whom, which time it is, and the request.
    #[derive(Debug)]
    pub struct Forwarded {
        pub template: String,
        pub index: u64,
        pub relay: Option<Relay>,
        pub forwards: u32,
        pub question: Question,
        pub answer: oneshot::Sender<Result<Answer, String>>,
    }

    /// Each forward is sent here, and waits for its answer.
    pub struct Fake(pub Mutex<mpsc::UnboundedSender<Forwarded>>);

    impl Fake {
        pub async fn forward(&self, template: &str, index: u64, relay: Option<&Relay>, forwards: u32, question: Question) -> Result<Answer, String> {
            let (answer, answered) = oneshot::channel();
            self.0.lock().await.send(Forwarded { template: template.to_string(), index, relay: relay.cloned(), forwards, question, answer }).expect("the test is there");
            answered.await.expect("the test answers")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_switchboard_is_the_one() {
        let one = |id: &str| (id.to_string(), key::Agent { template: "9f2c".to_string(), index: 1, name: None });
        assert_eq!(only(vec![one("a")]).expect("the one").0, "a");
        assert!(only(vec![]).expect_err("none").contains("no such agent"));
        assert!(only(vec![one("a"), one("b")]).expect_err("two").contains("has 2"));
    }

    #[test]
    fn an_answer_is_whole_or_is_none() {
        assert_eq!(read(Some(200), br#"{"authorized":false,"message":"no"}"#), Ok(Answer { authorized: false, message: Some("no".to_string()) }));
        assert!(read(Some(200), br#"{"authorized":tr"#).expect_err("cut").contains("whole"));
        assert!(read(Some(503), b"down").expect_err("failed").contains("503: down"));
        assert!(read(None, b"").is_err());
    }
}
