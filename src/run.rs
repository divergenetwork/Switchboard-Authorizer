//! The script, checked and tried, and whatever else is run shut in.
//!
//! The rules:
//!
//! 1. **It runs shut in**: see [`confine`](crate::confine). It is given
//!    its text and the question on its input and answers on its output,
//!    so nothing of it is on the disk. What it prints goes where its
//!    errors go, and is never a part of the answer.
//! 2. **Checking compiles it and runs none of it.**
//! 3. **Deciding has a time limit**, which the agent states: [`DECIDING`]
//!    seconds at most. A script that reaches it is ended.
//! 4. **What it printed is answered by its two ends**, the first
//!    [`HEAD`] bytes and the last [`TAIL`].
//! 5. **One runs at a time in each lane**, and the next waits for it. A
//!    lane's are all of one account, which is no other lane's: the launcher
//!    ends whatever is of it.
//! 6. **A call that goes away ends its script**, and the next still
//!    waits until it is gone.

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use diverge_sdk::shared::relay::Relay;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::{Map, Value, json};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWriteExt as _};
use tokio::sync::{Mutex, OwnedMutexGuard, oneshot};

use crate::confine::Order;

/// The longest a script may take to decide, in seconds: rule 3.
pub const DECIDING: u64 = 120;

/// How much of the start of what a script printed is answered: rule 4.
const HEAD: usize = 10_000;

/// How much of its end.
const TAIL: usize = 20_000;

/// How large what is written as an answer may be, in bytes.
pub const ANSWER: u64 = 1024 * 1024;

/// The exit code of a script the kernel ended, as it does where the
/// container's memory runs out: 128 and the signal's number.
pub const KILLED: i32 = 137;

/// The account of the first lane, by its user and its group, which are one
/// number. Each other lane's is the next: rule 5.
const ACCOUNT: u32 = 61234;

/// Where what starts a script is, and the module it imports.
const LIBRARY: &str = "/usr/local/lib/switchboard";

/// The image's Python.
const PYTHON: &str = "/usr/bin/python3";

/// What a script is asked, and the body of a request to either door, as the
/// civilization writes it. What is in it is passed on as it was written.
#[derive(Debug, Deserialize, Serialize)]
pub struct Question {
    /// Who makes the request.
    pub caller: Box<RawValue>,
    /// The request's path.
    pub path: String,
    /// The request's body.
    pub request: Box<RawValue>,
}

/// What a script decided.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum Decision {
    /// The request is to be served.
    Approve,
    /// It is to be refused, and the caller told `message`.
    Deny {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    /// It is to wait for the agent.
    Queue,
    /// It is to be put to another agent's Switchboard-Authorizer.
    Forward {
        /// The agent's template, by id.
        template: String,
        /// Its index.
        index: u64,
        /// The civilizations it is reached through.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        relay: Option<Relay>,
    },
}

/// What came of asking a script.
#[derive(Debug)]
pub struct Decided {
    /// What it decided, or why it decided nothing.
    pub decision: Result<Decision, String>,
    /// What it printed: rule 4.
    pub printed: String,
}

/// What a script printed, as it is kept: rule 4.
#[derive(Debug, Default)]
struct Output {
    head: Vec<u8>,
    tail: std::collections::VecDeque<u8>,
    bytes: u64,
}

impl Output {
    /// Take what was written next.
    fn take(&mut self, mut written: &[u8]) {
        self.bytes += written.len() as u64;
        let first = written.len().min(HEAD - self.head.len());
        self.head.extend_from_slice(&written[..first]);
        written = &written[first..];
        if written.len() >= TAIL {
            self.tail.clear();
            written = &written[written.len() - TAIL..];
        }
        let over = (self.tail.len() + written.len()).saturating_sub(TAIL);
        self.tail.drain(..over);
        self.tail.extend(written);
    }

    /// It, as text.
    fn said(self) -> String {
        let cut = self.bytes - (self.head.len() + self.tail.len()) as u64;
        let tail: Vec<u8> = self.tail.into();
        match cut {
            0 => String::from_utf8_lossy(&[self.head, tail].concat()).into_owned(),
            cut => format!("{}\n[... {cut} bytes are not here ...]\n{}", String::from_utf8_lossy(&self.head), String::from_utf8_lossy(&tail)),
        }
    }
}

/// `text`, by its two ends where it is long: rule 4.
pub fn ends(text: &str) -> String {
    let mut output = Output::default();
    output.take(text.as_bytes());
    output.said()
}

/// How a run ended.
pub struct Ran {
    /// What it wrote as its answer, its output.
    pub answer: Vec<u8>,
    /// What it printed, and its errors.
    pub printed: String,
    /// Its exit code; nothing where it reached its time limit.
    pub code: Option<i32>,
}

/// The limit a call states, in seconds, which is `longest` at most.
pub fn limit(seconds: u64, longest: u64) -> Result<Duration, String> {
    match (1..=longest).contains(&seconds) {
        true => Ok(Duration::from_secs(seconds)),
        false => Err(format!("`timeout_seconds` is from 1 to {longest}, and {seconds} is not")),
    }
}

/// What loads a program of the image's.
pub fn loader() -> PathBuf {
    PathBuf::from(format!("/lib/ld-musl-{}.so.1", std::env::consts::ARCH))
}

/// What runs scripts, one lane of it: rule 5. The default is the first.
#[derive(Default)]
pub struct Runner {
    held: Arc<Mutex<()>>,
    lane: u32,
}

/// The order a script is run by.
pub async fn ordered(program: &str) -> Result<Order, String> {
    let python = tokio::fs::canonicalize(PYTHON).await.map_err(|error| format!("there is no Python: {error}"))?;
    let arguments = ["-I", "-S", "-B", "-u", "-X", "utf8"].iter().map(|flag| flag.to_string()).chain([format!("{LIBRARY}/{program}")]).collect();
    Ok(Order {
        program: python.clone(),
        arguments,
        environment: vec![("LANG".to_string(), "C.UTF-8".to_string())],
        directory: PathBuf::from(LIBRARY),
        account: (ACCOUNT, ACCOUNT),
        read: ["/usr/lib", "/lib", LIBRARY, "/dev/urandom", "/dev/random", "/dev/zero"].iter().map(PathBuf::from).collect(),
        execute: vec![python, loader()],
        keeps: false,
    })
}

/// The program that shuts a script in: this one, again.
pub fn launcher() -> Result<PathBuf, String> {
    // A test is another program, and is told where this one is.
    #[cfg(test)]
    if let Ok(launcher) = std::env::var("SWITCHBOARD_TEST_LAUNCHER") {
        return Ok(PathBuf::from(launcher));
    }
    std::env::current_exe().map_err(|error| format!("the program could not find itself: {error}"))
}

/// Everything of `from`, by its two ends.
pub async fn drained(mut from: impl AsyncRead + Unpin) -> String {
    let mut output = Output::default();
    let mut piece = vec![0; 16 * 1024];
    while let Ok(read @ 1..) = from.read(&mut piece).await {
        output.take(&piece[..read]);
    }
    output.said()
}

/// Tell the launcher to end its script. It ends once the script has.
fn end(script: &mut tokio::process::Child) {
    #[cfg(target_os = "linux")]
    if let Some(launcher) = script.id() {
        let _ = nix::sys::signal::kill(nix::unistd::Pid::from_raw(launcher as i32), nix::sys::signal::Signal::SIGTERM);
    }
    #[cfg(not(target_os = "linux"))]
    let _ = script.start_kill();
}

impl Runner {
    /// The lane `lane`, of which there is to be one.
    pub fn lane(lane: u32) -> Runner {
        Runner { held: Arc::default(), lane }
    }

    /// This lane, had until what is answered is dropped, and its account:
    /// rule 5.
    pub async fn had(&self) -> (OwnedMutexGuard<()>, u32) {
        (self.held.clone().lock_owned().await, ACCOUNT + self.lane)
    }

    /// Run `order` with `asked` as its input, to its end or to `limit`, as
    /// this lane's account, whatever the order says.
    pub async fn run(&self, order: &Order, asked: String, limit: Option<Duration>) -> Result<Ran, String> {
        // Rule 5.
        let (held, account) = self.had().await;
        let order = serde_json::to_string(&Order { account: (account, account), ..order.clone() }).map_err(|error| error.to_string())?;
        let mut script = tokio::process::Command::new(launcher()?).arg("--launch").arg(order).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true).spawn().map_err(|error| format!("the script could not be run: {error}"))?;
        // Rule 6: it is waited for by a task of its own, which a caller
        // that goes away tells to end it.
        let (stay, gone) = oneshot::channel::<()>();
        let waited = tokio::spawn(async move {
            let (Some(mut input), Some(answer), Some(printed)) = (script.stdin.take(), script.stdout.take(), script.stderr.take()) else { return Err("the script has no input or no output".to_string()) };
            // Not written whole by a script that ended before it read it.
            let given = tokio::spawn(async move { drop(input.write_all(asked.as_bytes()).await) });
            let answered = tokio::spawn(async move {
                let mut bytes = Vec::new();
                let _ = answer.take(ANSWER + 1).read_to_end(&mut bytes).await;
                bytes
            });
            let printed = tokio::spawn(drained(printed));
            let ended = tokio::select! {
                ended = script.wait() => Some(ended),
                () = async { match limit { Some(limit) => tokio::time::sleep(limit).await, None => std::future::pending().await } } => None,
                _ = gone => None,
            };
            let (timed_out, ended) = match ended {
                Some(ended) => (false, ended),
                None => {
                    end(&mut script);
                    (true, script.wait().await)
                }
            };
            drop(held);
            let code = ended.map_err(|error| format!("the script could not be waited for: {error}"))?.code();
            let _ = given.await;
            let (answer, printed) = (answered.await.unwrap_or_default(), printed.await.unwrap_or_default());
            // One that could not be shut in was not run.
            if code == Some(crate::UNCONFINED) && printed.contains("the script was not run, because") {
                return Err(printed.trim().to_string());
            }
            if answer.len() as u64 > ANSWER {
                return Err(format!("what it answered is over {ANSWER} bytes"));
            }
            Ok(Ran { answer, printed, code: if timed_out { None } else { Some(code.unwrap_or(-1)) } })
        });
        let ran = waited.await;
        drop(stay);
        ran.map_err(|error| format!("the script's run was lost: {error}"))?
    }

    /// Whether `script` is Python: rule 2. The error says the line.
    pub async fn check(&self, script: &str) -> Result<(), String> {
        let ran = self.run(&ordered("run.py").await?, json!({ "script": script }).to_string(), None).await?;
        let answer: Map<String, Value> = serde_json::from_slice(&ran.answer).map_err(|_| format!("the script could not be checked, and nothing was changed: {}", ran.printed.trim()))?;
        match answer.get("syntax") {
            None => Ok(()),
            Some(wrong) => {
                let message = wrong["message"].as_str().unwrap_or("it does not compile");
                let line = wrong["line"].as_u64().map(|line| (line, script.lines().nth((line as usize).saturating_sub(1)).unwrap_or_default()));
                Err(match line {
                    Some((line, text)) => format!("the script would not be Python, and nothing was changed. Line {line}: {message}\n{line}\t{text}"),
                    None => format!("the script would not be Python, and nothing was changed: {message}"),
                })
            }
        }
    }

    /// What `script` decides of `question`, in `limit`: rule 3.
    pub async fn decide(&self, script: &str, question: &Question, limit: Duration) -> Decided {
        /// What `run.py` is given.
        #[derive(Serialize)]
        struct Asked<'a> {
            script: &'a str,
            question: &'a Question,
        }
        let run = async {
            let asked = serde_json::to_string(&Asked { script, question }).map_err(|error| error.to_string())?;
            self.run(&ordered("run.py").await?, asked, Some(limit)).await
        };
        decided(run.await, limit)
    }
}

/// What a script decided, or why it decided nothing, of how its run ended.
pub fn decided(ran: Result<Ran, String>, limit: Duration) -> Decided {
    /// What `run.py` answers where nothing was decided.
    #[derive(Deserialize)]
    struct Undecided {
        error: Option<String>,
        syntax: Option<Wrong>,
    }
    #[derive(Deserialize)]
    struct Wrong {
        line: Option<u64>,
        message: String,
    }
    let ran = match ran {
        Ok(ran) => ran,
        Err(why) => return Decided { decision: Err(why), printed: String::new() },
    };
    let decision = match ran.code {
        None => Err(format!("the script reached its time limit, {} seconds, and was ended", limit.as_secs())),
        Some(code) => serde_json::from_slice::<Decision>(&ran.answer).map_err(|unread| match serde_json::from_slice::<Undecided>(&ran.answer) {
            Ok(Undecided { error: Some(error), .. }) => ends(&error),
            Ok(Undecided { syntax: Some(Wrong { line, message }), .. }) => match line {
                Some(line) => format!("the script is not Python. Line {line}: {message}"),
                None => format!("the script is not Python: {message}"),
            },
            // A relay that is none is read here, and not by the script.
            Ok(_) => format!("what the script decided could not be read: {unread}"),
            Err(_) if code == KILLED => "the script was killed, as happens where the tool runs out of memory".to_string(),
            Err(_) => format!("the script ended without deciding, with the exit code {code}"),
        }),
    };
    Decided { decision, printed: ran.printed }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_long_is_answered_by_its_ends() {
        assert_eq!(ends("é"), "é");
        let whole = "x".repeat(HEAD + TAIL);
        assert_eq!(ends(&whole), whole);
        let cut = ends(&format!("a{whole}z"));
        assert!(cut.starts_with('a') && cut.ends_with('z') && cut.contains("[... 2 bytes are not here ...]"));
    }
}

/// Scripts, run for real: with `SWITCHBOARD_TEST_LAUNCHER` the path of
/// this program as it is built, by root in a container made as the
/// provider makes the tool's, which is what `scripts/linux-check.sh`
/// does. Without it, nothing is tested here.
#[cfg(all(test, target_os = "linux"))]
mod confined {
    use std::time::Instant;

    use super::*;
    use crate::keep::Keeper;
    use crate::store::STARTER;

    fn ready() -> bool {
        std::env::var("SWITCHBOARD_TEST_LAUNCHER").is_ok()
    }

    fn question() -> Question {
        serde_json::from_str(r#"{"caller":{"type":"agent","template":"9f2c","index":2},"path":"agents/message","request":{"text":"hé","large":123456789012345678901234567890}}"#).expect("a question")
    }

    /// What came of `script`, run by itself and then by what keeps it, which
    /// is to be the same.
    async fn on(runner: &Runner, script: &str, seconds: u64) -> Value {
        let limit = Duration::from_secs(seconds);
        let alone = said(runner.decide(script, &question(), limit).await);
        let kept = said(Keeper::default().decide(runner, &Arc::from(script), &question(), limit).await);
        assert_eq!(alone, kept, "{script}");
        kept
    }

    fn said(decided: Decided) -> Value {
        let mut said = match decided.decision {
            Ok(decision) => serde_json::to_value(decision).expect("JSON"),
            Err(error) => json!({ "error": error }),
        };
        said["output"] = json!(decided.printed);
        said
    }

    async fn asked(script: &str) -> Value {
        on(&Runner::default(), script, 30).await
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_script_decides() {
        if !ready() {
            return;
        }
        assert_eq!(asked(STARTER).await["decision"], "queue");
        let said = asked("import json, re, dataclasses, datetime\nfrom switchboard import *\ndef authorize(caller, path, request):\n    print('seen', path, request['text'])\n    assert caller == {'type': 'agent', 'template': '9f2c', 'index': 2} and request['large'] == 123456789012345678901234567890\n    return Deny('no\\nway')\n").await;
        assert_eq!((said["decision"].clone(), said["message"].clone(), said["output"].clone()), (json!("deny"), json!("no\nway"), json!("seen agents/message hé\n")), "{said}");
        assert_eq!(asked("import switchboard\nauthorize = lambda *asked: switchboard.Approve()\n").await["decision"], "approve");
        let forward = async |with: &str| asked(&format!("from switchboard import *\ndef authorize(*asked):\n    return Forward({with})\n")).await;
        assert_eq!(forward("'9f2c', 3").await, json!({ "decision": "forward", "template": "9f2c", "index": 3, "output": "" }));
        assert_eq!(forward("'9f2c', 2**64 - 1, relay=['7Kq']").await, json!({ "decision": "forward", "template": "9f2c", "index": u64::MAX, "relay": ["7Kq"], "output": "" }));
        assert!(forward("'9f2c', 3, relay=[]").await.get("relay").is_none());
        for (with, why) in [("3, 3", "is text, not int"), ("'a', '3'", "whole number"), ("'a', True", "whole number"), ("'a', -1", "is not -1"), ("'a', 1, 'b'", "list of civilization ids"), ("'a', 1, ['no id!']", "could not be read"), ("'a'", "missing 1 required")] {
            let said = forward(with).await;
            assert!(said["error"].as_str().is_some_and(|error| error.contains(why)), "{with}: {said}");
        }
        for (script, why) in [
            ("x = (\n", "is not Python. Line 1"),
            ("x = 1\n", "defines no function"),
            ("def authorize(caller, path, request):\n    return True\n", "returned True"),
            ("from switchboard import Approve\ndef authorize(caller, path, request):\n    return Approve\n", "is to return Approve()"),
            ("def authorize(caller, path, request):\n    return request['absent']\n", "line 2, in authorize\n    return request['absent']"),
            ("from switchboard import Deny\ndef authorize(*asked):\n    return Deny(3)\n", "is text, not int"),
            ("import sys\nsys.exit(0)\n", "SystemExit"),
            ("import os\nos._exit(3)\n", "exit code 3"),
            ("import requests\n", "ModuleNotFoundError"),
            ("def authorize(*asked):\n    return '\\ud800'\n", "is to return"),
            ("def authorize(*asked):\n    return bytearray(1 << 60)\n", "MemoryError"),
            ("import os, signal\nos.kill(os.getpid(), signal.SIGKILL)\n", "out of memory"),
        ] {
            let said = asked(script).await;
            assert!(said.get("decision").is_none() && said["error"].as_str().is_some_and(|error| error.contains(why)), "{script}: {said}");
        }
        let loud = asked("import sys\nwhile sys.stdout.write('x' * 9999) and not hasattr(sys, 'done'):\n    sys.n = getattr(sys, 'n', 0) + 1\n    if sys.n > 500: sys.done = 1\n").await;
        assert!(loud["output"].as_str().is_some_and(|output| output.len() < 31_000 && output.contains("bytes are not here")));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_script_is_checked_and_not_run() {
        if !ready() {
            return;
        }
        let runner = Runner::default();
        assert_eq!(runner.check(STARTER).await, Ok(()));
        assert_eq!(runner.check("").await, Ok(()));
        assert_eq!(runner.check("while True: pass\n").await, Ok(()));
        let wrong = runner.check("x = 1\ndef (:\n").await.expect_err("no Python");
        assert!(wrong.contains("Line 2") && wrong.contains("2\tdef (:"), "{wrong}");
        assert!(runner.check(&"(".repeat(200_000)).await.is_err());
        assert!(runner.check(&format!("x = {}1\n", "-".repeat(200_000))).await.is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_script_without_end_is_ended() {
        if !ready() {
            return;
        }
        let runner = Arc::new(Runner::default());
        let began = Instant::now();
        let said = on(&runner, "print('begun')\nwhile True: pass\n", 1).await;
        assert!(said["error"].as_str().is_some_and(|error| error.contains("time limit, 1 seconds")) && said["output"] == "begun\n", "{said}");
        // A call that goes away ends its script, and the next is run.
        let (other, held) = (runner.clone(), tokio::time::Duration::from_millis(500));
        let call = tokio::spawn(async move { on(&other, "while True: pass\n", 60).await });
        tokio::time::sleep(held).await;
        call.abort();
        assert_eq!(on(&runner, STARTER, 30).await["decision"], "queue");
        assert!(began.elapsed() < Duration::from_secs(20), "{:?}", began.elapsed());
    }

    /// Rule 5: what ends a lane's scripts ends no other lane's, and no other
    /// lane's launcher, though many end at once.
    #[tokio::test(flavor = "multi_thread")]
    async fn lanes_are_apart() {
        if !ready() {
            return;
        }
        let long = tokio::spawn(async {
            let script = "import os, time\nfrom switchboard import *\ndef authorize(*asked):\n    time.sleep(12)\n    return Deny(str(os.getuid()))\n";
            on(&Runner::lane(9), script, 60).await
        });
        let lanes = (1..=6).map(|lane| {
            tokio::spawn(async move {
                let runner = Runner::lane(lane);
                let script = format!("import os, signal\nfrom switchboard import *\ndef authorize(*asked):\n    for other in range(61234, 61244):\n        try: os.setuid(other)\n        except PermissionError: continue\n        assert other == {}\n    try: os.kill(-1, signal.SIGKILL)\n    except (PermissionError, ProcessLookupError): pass\n    return Approve()\n", ACCOUNT + lane);
                let mut ran = 0;
                let began = Instant::now();
                while began.elapsed() < Duration::from_secs(10) {
                    let said = on(&runner, &script, 30).await;
                    assert_eq!(said["decision"], "approve", "lane {lane}, run {ran}: {said}");
                    ran += 1;
                }
                ran
            })
        });
        let mut ran = 0;
        for lane in lanes.collect::<Vec<_>>() {
            ran += lane.await.expect("every one ran");
        }
        println!("{ran} scripts in six lanes");
        assert!(ran > 30);
        assert_eq!(long.await.expect("ran")["message"], "61243");
    }

    /// What a script that is shut in tries, every one refused.
    const TRIED: &str = r#"
import _thread, ctypes, os, platform, signal, socket, subprocess, sys, tempfile, threading
import switchboard

def refused(what, attempt, *errors):
    try:
        attempt()
    except errors or (PermissionError,):
        return
    except Exception as error:
        raise AssertionError("%s failed, but with %r" % (what, error))
    raise AssertionError("%s was not refused" % what)

def tried():
    assert (os.getuid(), os.geteuid(), os.getgid(), os.getegid(), os.getgroups()) == (61234, 61234, 61234, 61234, [])
    refused("becoming root", lambda: os.setuid(0))
    for process in (1, os.getppid()):
        refused("signalling %d" % process, lambda: os.kill(process, signal.SIGKILL))

    # No process, no thread, no shell and no other program.
    refused("fork", os.fork)
    refused("a thread", lambda: _thread.start_new_thread(print, ()), RuntimeError)
    refused("a Thread", lambda: threading.Thread(target=print).start(), RuntimeError)
    refused("a shell", lambda: subprocess.run(["/bin/sh", "-c", "id"]))
    refused("a shell by name", lambda: subprocess.run("id", shell=True))
    refused("a spawned program", lambda: os.posix_spawn("/bin/busybox", ["id"], {}), OSError)
    assert os.system("id") != 0
    refused("popen", lambda: os.popen("id"))
    for program in ("/bin/sh", "/bin/busybox"):
        refused("becoming " + program, lambda: os.execv(program, [program, "-c", "id"]))

    # No network, this tool's own port and its Postgres included.
    for family in (socket.AF_INET, socket.AF_INET6, socket.AF_NETLINK, socket.AF_PACKET):
        refused("a socket of family %d" % family, lambda: socket.socket(family, socket.SOCK_DGRAM), OSError)
    for port in (8080, 5432, 80, 81, 82):
        refused("the port %d" % port, lambda: socket.create_connection(("127.0.0.1", port)), OSError)

    # No file but Python's, and none to write.
    for path in ("/etc/shadow", "/etc/passwd", "/proc/1/environ", "/proc/self/status", "/proc/self/environ", "/bin/busybox", "/.diverge/DIVERGE.md"):
        refused("reading " + path, lambda: open(path, "rb").read(1), PermissionError, *([FileNotFoundError] if "diverge" in path else []))
    for path in ("/", "/proc", "/tmp", "/etc", "/dev", "/usr/bin"):
        refused("listing " + path, lambda: os.listdir(path))
    for path in ("/tmp/x", "/dev/shm/x", "/usr/lib/x", "/x", "x", os.path.dirname(switchboard.__file__) + "/x"):
        refused("writing " + path, lambda: open(path, "w"))
    refused("a temporary file", tempfile.TemporaryFile, OSError)
    refused("memory as a file", lambda: os.memfd_create("x"))

    # What the kernel refuses it.
    libc = ctypes.CDLL(None, use_errno=True)
    def call(what, function, *arguments):
        ctypes.set_errno(0)
        answer = function(*arguments)
        assert answer == -1 and ctypes.get_errno() == 1, "%s answered %d with the error %d" % (what, answer, ctypes.get_errno())
    call("a user namespace", libc.unshare, 0x10000000)
    call("a mount", libc.mount, b"none", b"/tmp", b"tmpfs", 0, None)
    call("tracing", libc.ptrace, 0, 0, 0, 0)
    call("shared memory that stays", libc.shmget, 0, 4096, 0o1600)
    call("leaving the launcher", libc.prctl, 1, 0, 0, 0, 0)

    # Nothing is open but its own three, and the way its answer goes.
    held = []
    for descriptor in range(1024):
        try: os.fstat(descriptor)
        except OSError: continue
        held.append(descriptor)
    # Where it is run by itself, Python has the file that it was started with.
    if held[4:] == [4]:
        assert os.path.samestat(os.fstat(4), os.stat(os.path.dirname(switchboard.__file__) + "/run.py"))
        held.pop()
    assert held == [0, 1, 2, 3], held

def authorize(caller, path, request):
    tried()
    return switchboard.Approve()
"#;

    #[tokio::test(flavor = "multi_thread")]
    async fn a_script_reaches_nothing() {
        if !ready() {
            return;
        }
        let said = asked(TRIED).await;
        assert_eq!(said["decision"], "approve", "{}", said["error"].as_str().unwrap_or_default());
    }
}
