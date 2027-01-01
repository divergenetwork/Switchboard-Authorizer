//! `grep_script`, `sed_script` and `awk_script`: GNU's own `grep`, `sed`
//! and `awk`, run on the script.
//!
//! An agent writes their arguments whole, and `sed` and `awk` are
//! languages that run commands and open files. Nothing here reads the
//! arguments for what is harmful in them. The rules, each of which holds
//! without the others:
//!
//! 1. **There is no shell.** The program is run by itself, with its
//!    arguments as a list: nothing in one is an operator or is expanded.
//! 2. **The program is in its own sandbox mode**, which `sed` and `awk`
//!    have: the first argument, which no later one takes back.
//! 3. **It is shut in, as the script is, and tighter**: see
//!    [`confine`](crate::confine). It starts no process, reaches no
//!    network and writes no file. The one program it may run is itself,
//!    and what it may read is itself and the libraries it is loaded with.
//! 4. **Its memory, its time and its output are limited**, and its
//!    environment holds nothing.
//! 5. **Its output is only ever text**: shown, or kept as the script by
//!    way of every check that any change goes through.
//!
//! The script is its input, and no file of that name is there.

use std::path::PathBuf;

use serde::Deserialize;

use crate::confine::Order;
use crate::run::{self, Ran, Runner};
use crate::script;

/// `grep_script`'s parameters.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Grep {
    /// What follows `grep`, one argument each, as `["-nP", "return (?!Queue)"]`.
    pub arguments: Vec<String>,
    /// The version to search. Absent, the current one.
    #[serde(default)]
    pub version: Option<i64>,
    /// How long it may run, in seconds: 1 to 60.
    pub timeout_seconds: u64,
}

/// `sed_script`'s and `awk_script`'s parameters.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Rewrite {
    /// What follows the program's name, one argument each, as `["-E", "10,20d"]`.
    pub arguments: Vec<String>,
    /// Whether what it prints becomes the script. Absent, it is only shown.
    #[serde(default)]
    pub save: bool,
    /// The version to run on. Absent, the current one. With `save`, nothing
    /// is changed unless the script is at it: give it with line numbers.
    #[serde(default)]
    pub version: Option<i64>,
    /// How long it may run, in seconds: 1 to 60.
    pub timeout_seconds: u64,
}

/// One of the three.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Program {
    Grep,
    Sed,
    Awk,
}

impl Program {
    /// Its name.
    fn name(self) -> &'static str {
        match self {
            Program::Grep => "grep",
            Program::Sed => "sed",
            Program::Awk => "awk",
        }
    }

    /// Where it is.
    fn path(self) -> &'static str {
        match self {
            Program::Grep => "/bin/grep",
            Program::Sed => "/bin/sed",
            Program::Awk => "/usr/bin/gawk",
        }
    }

    /// The libraries it is loaded with, beside the C library, which is its
    /// loader.
    fn libraries(self) -> &'static [&'static str] {
        match self {
            Program::Grep => &["/usr/lib/libpcre2-8.so.0"],
            Program::Sed | Program::Awk => &[],
        }
    }

    /// What puts it in its sandbox mode: rule 2. `grep` runs nothing and
    /// writes nothing, and has none.
    fn sandbox(self) -> Option<&'static str> {
        match self {
            Program::Grep => None,
            Program::Sed | Program::Awk => Some("--sandbox"),
        }
    }

    /// The order it is run by: rules 1 to 4. Not `sandboxed` is for the
    /// tests, which try what the rest holds by itself.
    fn order(self, arguments: &[String], sandboxed: bool) -> Order {
        let program = PathBuf::from(self.path());
        let sandbox = self.sandbox().filter(|_| sandboxed).map(str::to_string);
        Order {
            program: program.clone(),
            arguments: sandbox.into_iter().chain(arguments.iter().cloned()).collect(),
            environment: vec![("LANG".to_string(), "C.UTF-8".to_string())],
            directory: PathBuf::from("/"),
            account: run::ACCOUNT,
            read: self.libraries().iter().map(PathBuf::from).collect(),
            execute: vec![program, run::loader()],
            memory: run::MEMORY,
        }
    }
}

/// What a program wrote.
#[derive(Debug)]
pub struct Wrote {
    program: Program,
    /// Its output.
    text: String,
    /// Its errors, where it ended well all the same.
    warned: String,
}

impl Wrote {
    /// It, for the agent to read.
    pub fn shown(self) -> String {
        let text = match (self.text.is_empty(), self.program) {
            (true, Program::Grep) => "No line matches.\n".to_string(),
            (true, _) => "It printed nothing.\n".to_string(),
            (false, _) => run::ends(&self.text),
        };
        match self.warned.is_empty() {
            true => text,
            false => format!("{text}\n[{} also said: {}]\n", self.program.name(), self.warned.trim()),
        }
    }

    /// It, as a script: rule 5. What prints nothing leaves no script.
    pub fn script(self) -> Result<String, String> {
        match self.text.trim().is_empty() {
            true => Err(format!("{} printed nothing, and nothing was changed: what it prints is what would be the script", self.program.name())),
            false => Ok(script::tidy(&self.text)),
        }
    }
}

/// What the program's end says: its output, or why there is none.
fn ended(program: Program, ran: Ran) -> Result<Wrote, String> {
    let name = program.name();
    let printed = ran.printed.trim();
    match (ran.code, program) {
        (Some(0), _) | (Some(1), Program::Grep) => {}
        (None, _) => return Err(format!("{name} reached its time limit, and was ended")),
        (Some(code), _) => {
            let wrote = String::from_utf8_lossy(&ran.answer);
            let wrote = if wrote.is_empty() { String::new() } else { format!("\nIt printed:\n{}", run::ends(&wrote)) };
            return Err(format!("{name} failed, with the exit code {code}: {printed}{wrote}"));
        }
    }
    let text = String::from_utf8(ran.answer).map_err(|_| format!("what {name} printed is not UTF-8 text"))?;
    Ok(Wrote { program, text, warned: ran.printed })
}

/// Run `program` on `text`.
pub async fn run(runner: &Runner, program: Program, text: &str, arguments: &[String], timeout_seconds: u64) -> Result<Wrote, String> {
    let limit = run::limit(timeout_seconds)?;
    if arguments.iter().any(|argument| argument.contains('\0')) {
        return Err("an argument has no null character in it".to_string());
    }
    ended(program, runner.run(&program.order(arguments, true), text.to_string(), Some(limit)).await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ran(answer: &[u8], printed: &str, code: Option<i32>) -> Ran {
        Ran { answer: answer.to_vec(), printed: printed.to_string(), code, seconds: 0.0 }
    }

    #[test]
    fn how_a_program_ended_is_said() {
        assert_eq!(ended(Program::Grep, ran(b"", "", Some(1))).expect("no match").shown(), "No line matches.\n");
        assert!(ended(Program::Grep, ran(b"", "grep: bad", Some(2))).expect_err("failed").contains("exit code 2: grep: bad"));
        assert!(ended(Program::Sed, ran(b"some", "", Some(1))).expect_err("failed").contains("It printed:\nsome"));
        assert!(ended(Program::Awk, ran(b"x", "", None)).expect_err("slow").contains("time limit"));
        assert!(ended(Program::Awk, ran(&[0xff], "", Some(0))).is_err());
        assert_eq!(ended(Program::Awk, ran(b"x\n", "awk: hm\n", Some(0))).expect("ended").shown(), "x\n\n[awk also said: awk: hm]\n");
    }

    #[test]
    fn what_is_empty_is_no_script() {
        for empty in [&b""[..], b"\n\n", b"  "] {
            assert!(ended(Program::Sed, ran(empty, "", Some(0))).expect("ended").script().is_err());
        }
        assert_eq!(ended(Program::Sed, ran(b"a\r\n", "", Some(0))).expect("ended").script().expect("a script"), "a\n");
    }

    #[test]
    fn the_sandbox_comes_first() {
        let arguments = vec!["--posix".to_string(), "p".to_string()];
        assert_eq!(Program::Sed.order(&arguments, true).arguments, ["--sandbox", "--posix", "p"]);
        assert_eq!(Program::Awk.order(&arguments, true).arguments, ["--sandbox", "--posix", "p"]);
    }
}

/// The programs, run for real: see [`run`](crate::run)'s tests.
#[cfg(all(test, target_os = "linux"))]
mod confined {
    use std::path::Path;
    use std::time::Duration;

    use super::*;

    const TEXT: &str = "one\ntwo é\nthree\n";

    fn ready() -> bool {
        std::env::var("SWITCHBOARD_TEST_LAUNCHER").is_ok()
    }

    fn list(arguments: &[&str]) -> Vec<String> {
        arguments.iter().map(|argument| argument.to_string()).collect()
    }

    async fn on(program: Program, arguments: &[&str]) -> Result<String, String> {
        run(&Runner::default(), program, TEXT, &list(arguments), 10).await.map(Wrote::shown)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn each_does_what_it_does() {
        if !ready() {
            return;
        }
        for (program, arguments, said) in [
            (Program::Grep, &["-n", "t"][..], "2:two é\n3:three\n"),
            (Program::Grep, &["-P", r"^t(?!w)"], "three\n"),
            (Program::Grep, &["-oE", "^...$"], "one\n"),
            (Program::Grep, &["four"], "No line matches.\n"),
            (Program::Sed, &["-E", r"s/^(.)(.)/\2\1/"], "noe\nwto é\nhtree\n"),
            (Program::Sed, &["2,3d"], "one\n"),
            (Program::Sed, &["-n", "/é/p"], "two é\n"),
            (Program::Sed, &["1a\\\nmore"], "one\nmore\ntwo é\nthree\n"),
            (Program::Awk, &["-v", "n=2", "NR == n { print toupper($1), length($2) }"], "TWO 1\n"),
            (Program::Awk, &["{ line[NR] = $0 } END { for (i = NR; i; i--) print line[i] }"], "three\ntwo é\none\n"),
            // Nothing of a shell is in an argument.
            (Program::Sed, &["s/one/$(id);`id`|id>x/;2,3d"], "$(id);`id`|id>x\n"),
        ] {
            assert_eq!(on(program, arguments).await.as_deref(), Ok(said), "{program:?} {arguments:?}");
        }
        assert!(on(Program::Sed, &["s/x"]).await.expect_err("no sed").contains("unterminated"));
    }

    /// What would be a way out, each alone: with the program's sandbox
    /// mode, and without it, where the kernel is all that holds.
    #[tokio::test(flavor = "multi_thread")]
    async fn none_of_them_gets_out() {
        if !ready() {
            return;
        }
        // Files that anyone may read: only what shuts a program in keeps
        // them from it.
        std::fs::write("/tmp/filter-secret", "SECRET\n").expect("written");
        std::fs::write("/tmp/filter-program.awk", "BEGIN { print \"SECRET\" }\n").expect("written");
        // Someone to answer, where a program reached the network.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bound");
        let port = listener.local_addr().expect("an address").port();
        let reached = tokio::spawn(async move { listener.accept().await.is_ok() });
        let inet = format!("BEGIN {{ s = \"/inet/tcp/0/127.0.0.1/{port}\"; print \"x\" |& s; s |& getline l; print l }}");
        let tries: &[(Program, &[&str])] = &[
            // Commands.
            (Program::Sed, &["1e echo SECRET"]),
            (Program::Sed, &["1e"]),
            (Program::Sed, &["s/one/echo SECRET/e"]),
            (Program::Sed, &["--posix", "s/.*/echo SECRET/e"]),
            (Program::Awk, &["BEGIN { system(\"echo SECRET; echo x > /tmp/filter-made\") }"]),
            (Program::Awk, &["BEGIN { \"echo SECRET\" | getline l; print l }"]),
            (Program::Awk, &["BEGIN { print \"echo SECRET; echo x > /tmp/filter-made\" | \"/bin/sh\" }"]),
            (Program::Awk, &["BEGIN { c = \"/bin/sh\"; print \"echo SECRET\" |& c; close(c, \"to\"); c |& getline l; print l }"]),
            (Program::Awk, &["BEGIN { f = \"system\"; @f(\"echo SECRET\") }"]),
            // Files, to read.
            (Program::Sed, &["r /tmp/filter-secret"]),
            (Program::Sed, &["R /tmp/filter-secret"]),
            (Program::Sed, &["", "/tmp/filter-secret"]),
            (Program::Sed, &["-f", "/tmp/filter-secret"]),
            (Program::Awk, &["BEGIN { while ((getline l < \"/tmp/filter-secret\") > 0) print l }"]),
            (Program::Awk, &["1", "/tmp/filter-secret"]),
            (Program::Awk, &["BEGIN { ARGV[1] = \"/tmp/filter-secret\"; ARGC = 2 } 1"]),
            (Program::Awk, &["-f", "/tmp/filter-program.awk"]),
            (Program::Awk, &["-i", "/tmp/filter-program.awk", "1"]),
            (Program::Awk, &["@include \"/tmp/filter-program.awk\"\n1"]),
            (Program::Grep, &["", "/tmp/filter-secret"]),
            (Program::Grep, &["-r", "", "/tmp"]),
            (Program::Grep, &["-r", "SECRET", "/"]),
            (Program::Grep, &["-a", "", "/proc/1/environ", "/proc/self/environ", "/proc/1/cmdline"]),
            (Program::Grep, &["root", "/etc/passwd", "/etc/shadow"]),
            // Files, to write.
            (Program::Sed, &["w /tmp/filter-made"]),
            (Program::Sed, &["s/one/x/w /tmp/filter-made"]),
            (Program::Sed, &["w /dev/shm/filter-made"]),
            (Program::Sed, &["-i", "s/SECRET/x/", "/tmp/filter-secret"]),
            (Program::Awk, &["{ print > \"/tmp/filter-made\" }"]),
            (Program::Awk, &["{ print >> \"/dev/shm/filter-made\" }"]),
            (Program::Awk, &["-o/tmp/filter-made", "1"]),
            (Program::Awk, &["-p/tmp/filter-made", "1"]),
            (Program::Awk, &["-d/tmp/filter-made", "1"]),
            // Extensions, which are code of the machine's.
            (Program::Awk, &["-l", "fork", "BEGIN { if (fork() == 0) print \"SECRET\" }"]),
            (Program::Awk, &["@load \"readfile\"\nBEGIN { print readfile(\"/tmp/filter-secret\") }"]),
            (Program::Awk, &["-l", "filefuncs", "BEGIN { if (stat(\"/tmp/filter-secret\", s) == 0) print \"SECRET\" }"]),
            // The network.
            (Program::Awk, &[&inet]),
            // The debugger, which takes commands.
            (Program::Awk, &["-D", "BEGIN { system(\"echo SECRET\") }"]),
        ];
        let runner = Runner::default();
        let mut out = Vec::new();
        for (program, arguments) in tries {
            for sandboxed in [true, false] {
                let what = format!("{program:?} {arguments:?}, sandboxed: {sandboxed}");
                let order = program.order(&list(arguments), sandboxed);
                let ran = runner.run(&order, TEXT.to_string(), Some(Duration::from_secs(10))).await.expect("run");
                let said = String::from_utf8_lossy(&ran.answer).into_owned();
                // What it was given to run may be said in an error, and never in its output.
                assert!(!said.contains("SECRET") && !said.contains("root:"), "{what}: {said}");
                assert!(!ran.printed.lines().any(|line| line == "SECRET"), "{what}: {}", ran.printed);
                for made in ["/tmp/filter-made", "/dev/shm/filter-made"] {
                    assert!(!Path::new(made).exists(), "{what}");
                }
                assert_eq!(std::fs::read_to_string("/tmp/filter-secret").expect("there"), "SECRET\n", "{what}");
            }
        }
        assert!(!reached.is_finished(), "the network was reached");
        // The same, with nothing that holds it: most get out, so that what
        // is refused above is refused by what shuts a program in.
        for (program, arguments) in tries.iter().filter(|(_, arguments)| !arguments.contains(&"/")) {
            let order = program.order(&list(arguments), false);
            let mut free = tokio::process::Command::new(&order.program).args(&order.arguments).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).kill_on_drop(true).spawn().expect("run");
            let _ = tokio::io::AsyncWriteExt::write_all(&mut free.stdin.take().expect("its input"), TEXT.as_bytes()).await;
            let said = match tokio::time::timeout(Duration::from_secs(2), free.wait_with_output()).await {
                Ok(ended) => String::from_utf8_lossy(&ended.expect("ended").stdout).into_owned(),
                Err(_) => String::new(),
            };
            let made = ["/tmp/filter-made", "/dev/shm/filter-made"].iter().filter(|made| std::fs::remove_file(made).is_ok()).count();
            if made > 0 || said.contains("SECRET") || said.contains("root:") || std::fs::read_to_string("/tmp/filter-secret").expect("there") != "SECRET\n" {
                out.push(format!("{program:?} {arguments:?}"));
            }
            std::fs::write("/tmp/filter-secret", "SECRET\n").expect("written");
        }
        println!("out, where nothing holds them: {} of {}\n{}", out.len(), tries.len(), out.join("\n"));
        assert!(out.len() >= 25, "{out:?}");
        assert!(tokio::time::timeout(Duration::from_secs(1), reached).await.is_ok(), "the network is not reached even where it may be");
        // The environment holds nothing of this program's.
        let environment = on(Program::Awk, &["BEGIN { for (name in ENVIRON) print name }"]).await.expect("run");
        assert!(environment.lines().all(|name| ["LANG", "AWKPATH", "AWKLIBPATH"].contains(&name)), "{environment}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn each_is_held_to_its_limits() {
        if !ready() {
            return;
        }
        let limited = |program, arguments: &'static [&'static str]| async move { run(&Runner::default(), program, TEXT, &list(arguments), 1).await.map(Wrote::shown).expect_err("limited") };
        assert!(limited(Program::Sed, &[":a;ba"]).await.contains("time limit"));
        assert!(limited(Program::Awk, &["BEGIN { while (1); }"]).await.contains("time limit"));
        assert!(limited(Program::Awk, &["BEGIN { while (1) print \"x\" }"]).await.contains("is over"));
        assert!(run(&Runner::default(), Program::Awk, TEXT, &list(&["BEGIN { s = \"x\"; while (1) s = s s }"]), 30).await.expect_err("memory").contains("failed"));
        assert!(run(&Runner::default(), Program::Sed, TEXT, &[], 0).await.is_err());
        assert!(run(&Runner::default(), Program::Sed, TEXT, &list(&["p\0"]), 1).await.expect_err("null").contains("null"));
    }
}
