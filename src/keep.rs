//! The handler, kept ready to run.
//!
//! A script changes seldom and is run for every request, and nearly all of
//! the time a run takes is Python's own start. So one Python is started for
//! the handler, `python/keep.py`, and is copied for each request.
//!
//! The rules:
//!
//! 1. **One is kept: the last script asked for.** Another script starts
//!    another, and the one before ends with the last of its runs: a run goes
//!    on with the script it began with.
//! 2. **A run is a copy**, shut in as any script is before it is given the
//!    question, and nothing of it is there for the next: see
//!    [`confine`](crate::confine).
//! 3. **It is as any other run** in its lane, its limit, and what it
//!    answers: see [`run`](crate::run). A run that is waited for no longer is
//!    ended, and its lane is had until it has.
//! 4. **One that is gone is started again** by the next request. What ran in
//!    it decided nothing.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Mutex;

use crate::run::{Decided, Question, Runner, decided};

/// What keeps the handler.
#[derive(Default)]
pub struct Keeper(Mutex<Option<Arc<Kept>>>);

impl Keeper {
    /// What `script` decides of `question`, in `limit`, in the lane of
    /// `runner`.
    pub async fn decide(&self, runner: &Runner, script: &Arc<str>, question: &Question, limit: Duration) -> Decided {
        let run = async {
            let asked = serde_json::to_string(question).map_err(|error| error.to_string())?;
            self.ready(script).await?.run(runner, asked, limit).await
        };
        decided(run.await, limit)
    }

    /// The Python that has `script`: rules 1 and 4.
    pub async fn ready(&self, script: &Arc<str>) -> Result<Arc<Kept>, String> {
        let mut kept = self.0.lock().await;
        if let Some(kept) = kept.as_ref()
            && kept.script == *script
            && kept.lives().await
        {
            return Ok(kept.clone());
        }
        // The one before is let go first: its memory is the next's.
        *kept = None;
        Ok(kept.insert(Arc::new(Kept::start(script.clone()).await?)).clone())
    }
}

#[cfg(target_os = "linux")]
pub use linux::Kept;

#[cfg(target_os = "linux")]
mod linux {
    use std::io::IoSlice;
    use std::os::fd::{AsRawFd as _, OwnedFd};
    use std::process::Stdio;

    use nix::sys::socket::{ControlMessage, MsgFlags, sendmsg};
    use serde_json::json;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _, Interest};
    use tokio::net::UnixStream;
    use tokio::net::unix::pipe;
    use tokio::process::Child;
    use tokio::sync::oneshot;

    use super::*;
    use crate::confine::{Order, filters};
    use crate::run::{ANSWER, Ran, drained, launcher, ordered};

    /// A Python that has a script. It ends where this is dropped, which a
    /// run keeps it from.
    pub struct Kept {
        pub script: Arc<str>,
        /// What it is asked by.
        control: Mutex<UnixStream>,
        /// What started it, which ends when it does, and with everything of
        /// it.
        pub launcher: Mutex<Child>,
    }

    fn unmade(error: impl std::fmt::Display) -> String {
        format!("the script could not be run: {error}")
    }

    impl Kept {
        /// Start one, and wait until it is ready.
        pub async fn start(script: Arc<str>) -> Result<Kept, String> {
            let order = serde_json::to_string(&Order { account: (0, 0), keeps: true, ..ordered("keep.py").await? }).map_err(unmade)?;
            let (mut control, its) = UnixStream::pair().map_err(unmade)?;
            let its = its.into_std().map_err(unmade)?;
            its.set_nonblocking(false).map_err(unmade)?;
            let mut launcher = tokio::process::Command::new(launcher()?).arg("--launch").arg(order).stdin(OwnedFd::from(its)).stdout(Stdio::null()).stderr(Stdio::piped()).kill_on_drop(true).spawn().map_err(unmade)?;
            let said = launcher.stderr.take().map(|said| tokio::spawn(drained(said)));
            let set = json!({ "script": &*script, "filters": filters()? }).to_string();
            let mut ready = [0];
            let started = async {
                control.write_all(&(set.len() as u32).to_le_bytes()).await?;
                control.write_all(set.as_bytes()).await?;
                control.read_exact(&mut ready).await
            };
            if let Err(error) = started.await {
                let _ = launcher.wait().await;
                let said = match said {
                    Some(said) => said.await.unwrap_or_default(),
                    None => String::new(),
                };
                return Err(if said.trim().is_empty() { unmade(error) } else { said.trim().to_string() });
            }
            Ok(Kept { script, control: Mutex::new(control), launcher: Mutex::new(launcher) })
        }

        /// Whether it is there still.
        pub async fn lives(&self) -> bool {
            matches!(self.launcher.lock().await.try_wait(), Ok(None))
        }

        /// Run a copy on the question `asked`: rules 2 and 3.
        pub async fn run(self: Arc<Self>, runner: &Runner, asked: String, limit: Duration) -> Result<Ran, String> {
            let (held, account) = runner.had().await;
            let (question, asks) = std::io::pipe().map_err(unmade)?;
            let (answers, answer) = std::io::pipe().map_err(unmade)?;
            let (prints, printed) = std::io::pipe().map_err(unmade)?;
            let (mut status, its) = UnixStream::pair().map_err(unmade)?;
            let its = its.into_std().map_err(unmade)?;
            its.set_nonblocking(false).map_err(unmade)?;
            let mut asks = pipe::Sender::from_owned_fd(asks.into()).map_err(unmade)?;
            let answers = pipe::Receiver::from_owned_fd(answers.into()).map_err(unmade)?;
            let prints = pipe::Receiver::from_owned_fd(prints.into()).map_err(unmade)?;
            let given = [question.as_raw_fd(), answer.as_raw_fd(), printed.as_raw_fd(), its.as_raw_fd()];
            {
                let control = self.control.lock().await;
                let sent = || sendmsg::<()>(control.as_raw_fd(), &[IoSlice::new(&account.to_le_bytes())], &[ControlMessage::ScmRights(&given)], MsgFlags::MSG_NOSIGNAL, None).map_err(std::io::Error::from);
                control.async_io(Interest::WRITABLE, sent).await.map_err(unmade)?;
            }
            // The copy's alone from here on.
            drop((question, answer, printed, its));
            // It is waited for by a task of its own, which a caller that goes
            // away tells to end it.
            let (stay, gone) = oneshot::channel::<()>();
            let waited = tokio::spawn(async move {
                // Not written whole to a script that ended before it read it.
                let given = tokio::spawn(async move { drop(asks.write_all(asked.as_bytes()).await) });
                let answered = tokio::spawn(async move {
                    let mut bytes = Vec::new();
                    let _ = answers.take(ANSWER + 1).read_to_end(&mut bytes).await;
                    bytes
                });
                let printed = tokio::spawn(drained(prints));
                let ended = tokio::select! {
                    code = status.read_u8() => Some(code),
                    () = tokio::time::sleep(limit) => None,
                    _ = gone => None,
                };
                let (timed_out, code) = match ended {
                    Some(code) => (false, code),
                    None => {
                        // What ends it.
                        let _ = status.shutdown().await;
                        (true, status.read_u8().await)
                    }
                };
                if code.is_err() {
                    // All of it is gone, and its copies, once its launcher is.
                    let _ = self.launcher.lock().await.wait().await;
                }
                drop((held, self));
                let _ = given.await;
                let (answer, printed) = (answered.await.unwrap_or_default(), printed.await.unwrap_or_default());
                let code = match code {
                    _ if timed_out => None,
                    Ok(code) => Some(i32::from(code)),
                    Err(_) => return Err("the script was ended, as happens where the tool runs out of memory".to_string()),
                };
                if code == Some(crate::UNCONFINED) && printed.contains("the script was not run, because") {
                    return Err(printed.trim().to_string());
                }
                if answer.len() as u64 > ANSWER {
                    return Err(format!("what it answered is over {ANSWER} bytes"));
                }
                Ok(Ran { answer, printed, code })
            });
            let ran = waited.await;
            drop(stay);
            ran.map_err(|error| format!("the script's run was lost: {error}"))?
        }
    }
}

/// Where a script cannot be shut in, none is kept.
#[cfg(not(target_os = "linux"))]
pub struct Kept {
    pub script: Arc<str>,
}

#[cfg(not(target_os = "linux"))]
impl Kept {
    pub async fn start(_script: Arc<str>) -> Result<Kept, String> {
        Err("a script is run on Linux alone".to_string())
    }

    pub async fn lives(&self) -> bool {
        false
    }

    pub async fn run(self: Arc<Self>, _runner: &Runner, _asked: String, _limit: Duration) -> Result<crate::run::Ran, String> {
        Err("a script is run on Linux alone".to_string())
    }
}

/// Scripts that are kept, run for real: see `confined` in `run.rs`, whose
/// scripts are all run by this too.
#[cfg(all(test, target_os = "linux"))]
mod confined {
    use std::time::Instant;

    use super::*;
    use crate::run::Decision;

    fn ready() -> bool {
        std::env::var("SWITCHBOARD_TEST_LAUNCHER").is_ok()
    }

    /// A script whose `authorize` is `body`.
    fn script(body: &str) -> Arc<str> {
        Arc::from(format!("import os, random, signal, time\nfrom switchboard import *\nran = []\ndef authorize(caller, path, request):\n    {body}\n"))
    }

    async fn said(keeper: &Keeper, runner: &Runner, script: &Arc<str>, seconds: u64) -> String {
        let question = serde_json::from_str(r#"{"caller":{},"path":"x","request":{}}"#).expect("a question");
        match keeper.decide(runner, script, &question, Duration::from_secs(seconds)).await.decision {
            Ok(Decision::Deny { message }) => message.unwrap_or_default(),
            other => format!("{other:?}"),
        }
    }

    /// Rules 1 and 2.
    #[tokio::test(flavor = "multi_thread")]
    async fn nothing_of_a_run_is_there_for_the_next() {
        if !ready() {
            return;
        }
        let (keeper, runner) = (Keeper::default(), Runner::default());
        let counting = script("ran.append(1); import switchboard; switchboard.Seen = getattr(switchboard, 'Seen', 0) + 1; return Deny('%d %d %r' % (len(ran), switchboard.Seen, random.random()))");
        let first = keeper.ready(&counting).await.expect("kept");
        let mut drawn = std::collections::BTreeSet::new();
        for _ in 0..20 {
            let said = said(&keeper, &runner, &counting, 30).await;
            assert!(said.starts_with("1 1 "), "{said}");
            assert!(drawn.insert(said), "the same was drawn twice");
        }
        assert!(Arc::ptr_eq(&first, &keeper.ready(&counting).await.expect("kept")), "it was not kept");
        // Another script is another's, and one like it is not.
        assert_eq!(said(&keeper, &runner, &script("return Deny('other')"), 30).await, "other");
        assert!(!Arc::ptr_eq(&first, &keeper.ready(&counting).await.expect("kept")));
    }

    /// Rule 3.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_run_is_ended_alone() {
        if !ready() {
            return;
        }
        let (keeper, lanes) = (Arc::new(Keeper::default()), [1, 2].map(|lane| Arc::new(Runner::lane(lane))));
        let kept = script("time.sleep(3 if os.getuid() == 61236 else 60); return Deny('whole')");
        let (other, lane, its) = (keeper.clone(), lanes[1].clone(), kept.clone());
        let whole = tokio::spawn(async move { said(&other, &lane, &its, 30).await });
        let began = Instant::now();
        assert!(said(&keeper, &lanes[0], &kept, 1).await.contains("time limit"));
        let (other, lane, its) = (keeper.clone(), lanes[0].clone(), kept.clone());
        let call = tokio::spawn(async move { said(&other, &lane, &its, 60).await });
        tokio::time::sleep(Duration::from_millis(300)).await;
        call.abort();
        // Its lane is free once it has ended.
        drop(lanes[0].had().await);
        assert!(began.elapsed() < Duration::from_secs(3), "{:?}", began.elapsed());
        assert_eq!(whole.await.expect("ran"), "whole");
    }

    /// Rule 4.
    #[tokio::test(flavor = "multi_thread")]
    async fn one_that_is_gone_is_started_again() {
        if !ready() {
            return;
        }
        let (keeper, runner) = (Arc::new(Keeper::default()), Arc::new(Runner::default()));
        let slow = script("time.sleep(1); return Deny('whole')");
        let kept = keeper.ready(&slow).await.expect("kept");
        let (other, lane, its) = (keeper.clone(), runner.clone(), slow.clone());
        let running = tokio::spawn(async move { said(&other, &lane, &its, 30).await });
        tokio::time::sleep(Duration::from_millis(400)).await;
        // The launcher's one child is the Python.
        let launcher = kept.launcher.lock().await.id().expect("it runs");
        let children = std::fs::read_to_string(format!("/proc/{launcher}/task/{launcher}/children")).expect("read");
        nix::sys::signal::kill(nix::unistd::Pid::from_raw(children.trim().parse().expect("one")), nix::sys::signal::Signal::SIGKILL).expect("ended");
        let lost = running.await.expect("ran");
        assert!(lost.contains("out of memory"), "{lost}");
        assert_eq!(said(&keeper, &runner, &slow, 30).await, "whole");
    }

    /// Many at once of one script, in lanes that cannot end one another,
    /// and how long each takes.
    #[tokio::test(flavor = "multi_thread")]
    async fn lanes_are_apart_and_runs_are_quick() {
        if !ready() {
            return;
        }
        let keeper = Arc::new(Keeper::default());
        let hostile = script("\n    for process in (-1, os.getppid(), 1):\n        try: os.kill(process, signal.SIGKILL)\n        except (PermissionError, ProcessLookupError): pass\n    return Deny('whole')");
        let kept = keeper.ready(&hostile).await.expect("kept");
        let began = Instant::now();
        let lanes: Vec<_> = (1..=6)
            .map(|lane| {
                let (keeper, hostile) = (keeper.clone(), hostile.clone());
                tokio::spawn(async move {
                    let runner = Runner::lane(lane);
                    for _ in 0..200 {
                        assert_eq!(said(&keeper, &runner, &hostile, 30).await, "whole");
                    }
                })
            })
            .collect();
        for lane in lanes {
            lane.await.expect("every one ran");
        }
        println!("1200 kept runs in six lanes in {:?}", began.elapsed());
        assert!(Arc::ptr_eq(&kept, &keeper.ready(&hostile).await.expect("kept")), "it was ended");
        let (runner, began) = (Runner::default(), Instant::now());
        for _ in 0..100 {
            said(&keeper, &runner, &hostile, 30).await;
        }
        println!("one kept run after another: {:?} each", began.elapsed() / 100);
    }
}
