//! An authorization, from either door to its answer.
//!
//! The rules:
//!
//! 1. **There are as many slots as the template says**, each a lane that
//!    scripts run in. A request waits for one, and they are taken in the
//!    order they came, whichever door they came by.
//! 2. **Its body is not read before it has a slot.**
//! 3. **The handler is run on it, and decides it.** One that decides
//!    nothing queues it, with why. Where there is no handler, it is queued.
//! 4. **The slot is let go once the script has ended** and what became of
//!    the request is kept. One that is queued or forwarded holds none
//!    while it waits: two agents that forward to one another would
//!    otherwise each wait for the other's.
//! 5. **Nothing limits how long it waits**, for a slot, for the agent, or
//!    for the agent it is forwarded to.

use axum::Json;
use axum::body::Body;
use axum::http::StatusCode;
use chrono::Utc;
use diverge_sdk::civilization::creator::Creator;
use diverge_sdk::shared::containers::authorizer::response::Answer;
use serde_json::{Value, json};
use tokio::sync::{Mutex, mpsc};

use crate::queue::{self, Held};
use crate::run::{Decided, Decision, Question, Runner};
use crate::state::Shared;

/// The slots: rule 1. Whoever waits for one waits for the lock, which is
/// had in the order it was asked for.
pub struct Line {
    free: mpsc::UnboundedSender<Runner>,
    next: Mutex<mpsc::UnboundedReceiver<Runner>>,
}

impl Line {
    /// A line with `concurrency` slots. The first lane is not among them:
    /// it is the agent's own tools'.
    pub fn new(concurrency: u32) -> Line {
        let (free, next) = mpsc::unbounded_channel();
        for lane in 1..=concurrency {
            let _ = free.send(Runner::lane(lane));
        }
        Line { free, next: Mutex::new(next) }
    }

    /// The next slot.
    async fn slot(&self) -> Slot {
        let runner = self.next.lock().await.recv().await;
        Slot { runner, free: self.free.clone() }
    }
}

/// A slot, had until this is dropped.
struct Slot {
    runner: Option<Runner>,
    free: mpsc::UnboundedSender<Runner>,
}

impl Drop for Slot {
    fn drop(&mut self) {
        if let Some(runner) = self.runner.take() {
            let _ = self.free.send(runner);
        }
    }
}

/// Why there is no answer, as the program says it: the civilization tells
/// the caller that its authorizer gave none, and this.
pub type Failed = (StatusCode, Json<Value>);

fn refused(error: impl ToString) -> Failed {
    (StatusCode::BAD_REQUEST, Json(json!({ "kind": "request", "error": error.to_string() })))
}

fn broken(error: String) -> Failed {
    (StatusCode::SERVICE_UNAVAILABLE, Json(json!({ "kind": "store", "error": error })))
}

/// The request in `body`, which is an authorizer's question.
async fn read(body: Body) -> Result<Question, Failed> {
    let body = axum::body::to_bytes(body, usize::MAX).await.map_err(refused)?;
    let question: Question = serde_json::from_slice(&body).map_err(refused)?;
    serde_json::from_str::<Creator>(question.caller.get()).map_err(|error| refused(format!("`caller` is not one a civilization states: {error}")))?;
    Ok(question)
}

/// Why a handler decided nothing, with what it printed: what the agent is
/// to mend it by.
fn undecided(error: &str, printed: &str) -> String {
    match printed.trim().is_empty() {
        true => error.to_string(),
        false => format!("{}\n\nIt printed:\n{printed}", error.trim_end()),
    }
}

/// Whether the request in `body` may be served. It was forwarded
/// `forwards` times on its way here.
pub async fn authorize(state: &Shared, forwards: u32, body: Body) -> Result<Answer, Failed> {
    let arrived_at = Utc::now();
    let own = state.own.get().ok_or_else(|| broken("the tool is not registered yet".to_string()))?;
    // Rules 1 and 2.
    let slot = own.line.slot().await;
    let question = read(body).await?;
    // Rule 3.
    let decided = match (state.store.handler().await.map_err(broken)?, &slot.runner) {
        (Some((script, limit)), Some(runner)) => state.keeper.decide(runner, &script, &question, limit).await,
        _ => Decided { decision: Ok(Decision::Queue), printed: String::new() },
    };
    let (held, error) = match decided.decision {
        Ok(Decision::Approve) => return Ok(Answer { authorized: true, message: None }),
        Ok(Decision::Deny { message }) => return Ok(Answer { authorized: false, message }),
        Ok(Decision::Queue) => (hold(state, arrived_at, &question).await?, None),
        Err(error) => (hold(state, arrived_at, &question).await?, Some(undecided(&error, &decided.printed))),
        Ok(Decision::Forward { template, index, relay }) => {
            let held = hold(state, arrived_at, &question).await?;
            // Rule 4.
            drop(slot);
            return match state.peers.forward(own, &template, index, relay.as_ref(), forwards, question).await {
                Ok(answer) => Ok(answer),
                Err(why) => {
                    let to = relay.map(|relay| format!(", through {}", json!(relay))).unwrap_or_default();
                    let why = format!("it could not be forwarded to the agent {index} of the template {template}{to}: {why}");
                    held.queue(Some(why)).await.map_err(broken)?.answer().await.map_err(broken)
                }
            };
        }
    };
    let waiting = held.queue(error).await.map_err(broken)?;
    // Rule 4.
    drop((slot, question));
    waiting.answer().await.map_err(broken)
}

async fn hold(state: &Shared, arrived_at: chrono::DateTime<Utc>, question: &Question) -> Result<Held, Failed> {
    queue::hold(state, arrived_at, question).await.map_err(broken)
}

/// The line, with scripts run for real and a real database: see
/// [`run`](crate::run)'s tests.
#[cfg(all(test, target_os = "linux"))]
mod confined {
    use std::net::SocketAddr;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use diverge_sdk::civilization::key;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpStream;

    use super::*;
    use crate::peers::fake::{Fake, Forwarded};
    use crate::peers::{FORWARDS, MOST, Peers};
    use crate::state::{Own, State};
    use crate::store::{self, Store};

    const QUESTION: &str = r#"{"caller":{"type":"agent","template":"9f2c","index":2},"path":"agents/message","request":{"justification":"to say \u0000 hé","large":123456789012345678901234567890}}"#;

    struct Here {
        state: Shared,
        address: SocketAddr,
        forwarded: mpsc::UnboundedReceiver<Forwarded>,
    }

    /// The program, served, with a database and slots of its own.
    async fn here(what: &str, concurrency: u32) -> Option<Here> {
        std::env::var("SWITCHBOARD_TEST_LAUNCHER").ok()?;
        let store = Store::at(store::fresh(what).await?);
        let (sent, forwarded) = mpsc::unbounded_channel();
        let state: Shared = Arc::new(State { store, peers: Peers::faked(Fake(Mutex::new(sent))), ..State::default() });
        let owner = json!({ "template": "aaaa", "index": 0 });
        let registered = json!({ "arguments": {}, "template": "77aa", "image": { "digest": format!("sha256:{}", "0".repeat(64)), "references": [] }, "kind": "tool", "owner": { "agent": owner } });
        let agent = key::Agent { template: "aaaa".to_string(), index: 0, name: None };
        let _ = state.own.set(Own { registered: serde_json::from_value(registered).expect("a registration"), agent, line: Line::new(concurrency) });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bound");
        let address = listener.local_addr().expect("an address");
        let served = state.clone();
        tokio::spawn(async move { axum::serve(listener, crate::doors().with_state(served)).await });
        Some(Here { state, address, forwarded })
    }

    impl Here {
        /// Make the script whose `authorize` is `body` the handler.
        async fn handler(&self, name: &str, body: &str, seconds: u64) {
            let script = format!("import os, time\nfrom switchboard import *\ndef authorize(caller, path, request):\n    {body}\n");
            self.state.store.save(name, &script, false).await.expect("saved");
            self.state.store.handle(name, Duration::from_secs(seconds)).await.expect("the handler");
        }

        /// A connection with a request begun on it: its head, and `length`
        /// promised of a body.
        async fn begun(&self, path: &str, forwards: u32, length: usize) -> TcpStream {
            let mut stream = TcpStream::connect(self.address).await.expect("listening");
            stream.write_all(format!("POST {path} HTTP/1.1\r\nhost: x\r\nconnection: close\r\n{FORWARDS}: {forwards}\r\ncontent-length: {length}\r\n\r\n").as_bytes()).await.expect("written");
            stream
        }

        /// Ask, and what reads the answer.
        async fn asks(&self, path: &str, forwards: u32, body: &str) -> tokio::task::JoinHandle<(u16, Value)> {
            let mut stream = self.begun(path, forwards, body.len()).await;
            stream.write_all(body.as_bytes()).await.expect("written");
            tokio::spawn(answered(stream))
        }

        async fn asked(&self) -> Value {
            self.asks("/authorizer", 0, QUESTION).await.await.expect("answered").1
        }

        async fn query(&self, sql: &str) -> Result<Value, String> {
            let own = self.state.own.get().expect("registered");
            self.state.reader.run(&self.state.store, &own.registered, sql).await.map(|said| serde_json::from_str(&said).expect("JSON"))
        }

        /// The one request in the queue, once there is one: its id and error.
        async fn queued(&self) -> (i64, Option<String>) {
            for _ in 0..1000 {
                let said = self.query("select id, error from requests").await.expect("read");
                if let Some(row) = said["rows"].as_array().and_then(|rows| rows.first()) {
                    return (row[0].as_i64().expect("an id"), row[1].as_str().map(str::to_string));
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            panic!("nothing was queued");
        }

        async fn decide(&self, id: i64, authorized: bool, message: Option<&str>) -> Result<(), String> {
            queue::decide(&self.state, id, Answer { authorized, message: message.map(str::to_string) }).await
        }
    }

    async fn answered(mut stream: TcpStream) -> (u16, Value) {
        let mut said = String::new();
        stream.read_to_string(&mut said).await.expect("answered");
        let (head, body) = said.split_once("\r\n\r\n").expect("a head");
        (head.split(' ').nth(1).and_then(|status| status.parse().ok()).expect("a status"), serde_json::from_str(body).expect("JSON"))
    }

    /// Ask nine times by both doors, each run a third of a second, and answer
    /// when each run began and ended, in the order they were asked.
    async fn times(here: &Here) -> Vec<(f64, f64)> {
        here.handler("times", "began = time.monotonic(); time.sleep(0.3); return Deny('%f %f' % (began, time.monotonic()))", 30).await;
        let mut asked = Vec::new();
        for number in 0..9 {
            asked.push(here.asks(["/authorizer", "/api/authorizer"][number % 2], 0, QUESTION).await);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let mut times = Vec::new();
        for one in asked {
            let (_, said) = one.await.expect("answered");
            let (began, ended) = said["message"].as_str().and_then(|message| message.split_once(' ')).expect("two times");
            times.push((began.parse().expect("a time"), ended.parse().expect("a time")));
        }
        times
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn slots_are_as_many_as_there_are_and_taken_in_order() {
        for concurrency in [1, 3] {
            let Some(here) = here(&format!("line{concurrency}"), concurrency).await else { return };
            let times = times(&here).await;
            let most = times.iter().map(|(began, _)| times.iter().filter(|(other, ended)| other <= began && began < ended).count()).max();
            assert_eq!(most, Some(concurrency as usize), "{times:?}");
            // With several slots, those of one moment may begin in any order.
            for (at, (began, _)) in times.iter().enumerate() {
                assert!(times.iter().skip(at + concurrency as usize).all(|(later, _)| later > began), "{at}: {times:?}");
            }
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_body_is_not_read_before_its_turn() {
        let Some(here) = here("body", 1).await else { return };
        here.handler("slow", "time.sleep(2); return Approve()", 30).await;
        let first = here.asks("/authorizer", 0, QUESTION).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        // More than every buffer on the way holds.
        let body = format!("{{\"caller\":{{\"type\":\"agent\",\"template\":\"9f2c\",\"index\":2}},\"path\":\"x\",\"request\":{{\"text\":\"{}\"}}}}", "x".repeat(12 << 20));
        let mut second = here.begun("/api/authorizer", 0, body.len()).await;
        let began = Instant::now();
        second.write_all(body.as_bytes()).await.expect("read at last");
        assert!(began.elapsed() > Duration::from_secs(1), "read after {:?}", began.elapsed());
        assert_eq!(first.await.expect("answered").1["authorized"], true);
        assert_eq!(answered(second).await, (200, json!({ "authorized": true })));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_handler_decides_and_what_it_does_not_is_queued() {
        let Some(here) = here("decides", 1).await else { return };
        // No handler.
        let waits = here.asks("/authorizer", 0, QUESTION).await;
        let (id, error) = here.queued().await;
        assert_eq!(error, None);
        let said = here.query("select caller, path, justification, request, queued_at >= arrived_at as later from requests;").await.expect("read");
        assert_eq!((said["columns"].clone(), said["rows"][0][1].clone(), said["rows"][0][2].clone(), said["rows"][0][4].clone()), (json!(["caller", "path", "justification", "request", "later"]), json!("agents/message"), json!("to say \u{fffd} hé"), json!(true)));
        let own = here.state.own.get().expect("registered");
        assert!(here.state.reader.run(&here.state.store, &own.registered, "select request from requests").await.expect("read").contains("123456789012345678901234567890"));
        // It holds no slot: the only one is free for the next.
        here.handler("approve", "return Approve()", 30).await;
        assert_eq!(here.asked().await, json!({ "authorized": true }));
        here.decide(id, true, None).await.expect("approved");
        assert_eq!(waits.await.expect("answered"), (200, json!({ "authorized": true })));
        assert!(here.decide(id, true, None).await.expect_err("decided").contains("no request"));
        // Decided by the handler.
        here.handler("deny", "return Deny('no ' + path)", 30).await;
        assert_eq!(here.asked().await, json!({ "authorized": false, "message": "no agents/message" }));
        here.handler("plain", "return Deny()", 30).await;
        assert_eq!(here.asked().await, json!({ "authorized": false }));
        // Queued, each with why, and the agent's answer.
        for (number, (body, seconds, whys)) in [
            ("return Queue()", 30, &[][..]),
            ("print('saw', path); return request['absent']", 30, &["KeyError: 'absent'", "line 4, in authorize", "It printed:\nsaw agents/message"]),
            ("return True", 30, &["returned True"]),
            ("print('begun'); time.sleep(60)", 1, &["time limit, 1 seconds", "begun"]),
            ("return bytearray(1 << 60)", 30, &["MemoryError"]),
            ("os._exit(3)", 30, &["exit code 3"]),
            ("return Forward('a', 1, ['no id!'])", 30, &["could not be read"]),
            ("return Forward('aaaa', 0)", 30, &["this agent itself"]),
        ].into_iter().enumerate() {
            here.handler(&format!("queue {number}"), body, seconds).await;
            let waits = here.asks("/api/authorizer", 0, QUESTION).await;
            let (id, error) = here.queued().await;
            assert_eq!(error.is_none(), whys.is_empty(), "{body}: {error:?}");
            for why in whys {
                assert!(error.as_ref().is_some_and(|error| error.contains(why)), "{body}: {error:?}");
            }
            // Of two at once, one decides.
            let (one, other) = tokio::join!(here.decide(id, false, Some("ask")), here.decide(id, false, Some("ask")));
            assert!(one.is_ok() != other.is_ok(), "{one:?} {other:?}");
            assert_eq!(waits.await.expect("answered"), (200, json!({ "authorized": false, "message": "ask" })));
        }
        // What is no request is refused, and its slot let go.
        for wrong in ["", "{}", "[1]", r#"{"caller":{"type":"nobody"},"path":"x","request":{}}"#] {
            assert_eq!(here.asks("/authorizer", 0, wrong).await.await.expect("answered").0, 400, "{wrong}");
        }
        // One that runs keeps the handler it began with.
        here.handler("slow", "time.sleep(1); return Deny('old')", 30).await;
        let slow = here.asks("/authorizer", 0, QUESTION).await;
        tokio::time::sleep(Duration::from_millis(400)).await;
        here.handler("new", "return Deny('new')", 30).await;
        assert_eq!((slow.await.expect("answered").1["message"].clone(), here.asked().await["message"].clone()), (json!("old"), json!("new")));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_request_goes_with_its_caller_and_with_the_start() {
        let Some(here) = here("goes", 1).await else { return };
        let mut woken = here.state.queue.changes();
        let waits = here.asks("/authorizer", 0, QUESTION).await;
        let (id, _) = here.queued().await;
        // The agent is to be told of it.
        woken.changed().await.expect("woken");
        let waiting = here.state.queue.waiting().await.expect("one");
        assert_eq!((waiting.count.get(), waiting.untold), (1, vec![id]));
        waits.abort();
        let _ = waits.await;
        for _ in 0..200 {
            if here.query("select id from requests").await.expect("read")["rows"] == json!([]) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(here.query("select id from requests").await.expect("read")["rows"], json!([]));
        assert!(here.decide(id, true, None).await.is_err());
        // What the agent reads by writes nothing, and reads nothing else.
        let waits = here.asks("/authorizer", 0, QUESTION).await;
        let (second, _) = here.queued().await;
        assert!(second > id);
        for wrong in ["delete from requests", "select * from public.requests", "select * from public.draft", "select * from public.saved", "update agent.requests set path = 'x' returning 1", "select 1) as t; delete from agent.requests; select (1", "select 1; select 2", "create table x ()", "set role postgres", "", "select absent"] {
            let said = here.query(wrong).await.expect_err(wrong);
            assert!(!said.is_empty());
        }
        let many = here.query("select generate_series(1, 2000) as n -- a comment").await.expect("read");
        assert_eq!((many["rows"].as_array().map(Vec::len), many["truncated"].clone()), (Some(1000), json!(true)));
        // Another start finds none, and gives no id twice.
        let other = Store::at(here.state.store.url().expect("a test's"));
        let pool = other.instance().await.expect("the database");
        let left: i64 = sqlx::query_scalar("select count(*) from requests").fetch_one(pool).await.expect("counted");
        assert_eq!(left, 0);
        waits.abort();
        let _again = here.asks("/authorizer", 0, QUESTION).await;
        assert!(here.queued().await.0 > second);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_request_is_forwarded() {
        let Some(mut here) = here("forward", 1).await else { return };
        here.handler("forward", "return Forward('bbbb', 7, ['7Kq'])", 30).await;
        let waits = here.asks("/api/authorizer", 3, QUESTION).await;
        let first = here.forwarded.recv().await.expect("forwarded");
        assert_eq!((first.template.as_str(), first.index, first.forwards, json!(first.relay)), ("bbbb", 7, 4, json!(["7Kq"])));
        assert_eq!(serde_json::to_string(&first.question).expect("JSON"), QUESTION);
        // It is not the agent's to decide, and holds no slot.
        assert_eq!(here.query("select id from requests").await.expect("read")["rows"], json!([]));
        let second = here.asks("/authorizer", 0, QUESTION).await;
        let other = here.forwarded.recv().await.expect("forwarded");
        assert_eq!(other.forwards, 1);
        for (forwarded, waits, answer) in [(first, waits, Answer { authorized: false, message: Some("not here".to_string()) }), (other, second, Answer { authorized: true, message: None })] {
            forwarded.answer.send(Ok(answer.clone())).expect("waited for");
            assert_eq!(waits.await.expect("answered"), (200, json!(answer)));
        }
        // One that fails is queued, with why.
        let waits = here.asks("/authorizer", 0, QUESTION).await;
        here.forwarded.recv().await.expect("forwarded").answer.send(Err("it is gone".to_string())).expect("waited for");
        let (id, error) = here.queued().await;
        assert!(error.as_ref().is_some_and(|error| error.contains("the agent 7 of the template bbbb, through [\"7Kq\"]: it is gone")), "{error:?}");
        here.decide(id, true, None).await.expect("approved");
        assert_eq!(waits.await.expect("answered").1["authorized"], true);
        // So is one that was forwarded as often as one may be.
        let _waits = here.asks("/api/authorizer", MOST, QUESTION).await;
        assert!(here.queued().await.1.is_some_and(|error| error.contains("9 times already")));
        assert!(here.forwarded.try_recv().is_err());
    }
}
