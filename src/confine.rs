//! What confines a script: the program run again as a launcher, which
//! shuts itself in and then becomes the script's Python. What an agent
//! reads and edits the script with, `grep`, `sed` and `awk`, is run the
//! same way, and "the script" below is any of them.
//!
//! The proxy beside this tool answers on the container's loopback with
//! no credential: the civilization as this tool, and Postgres as its
//! administrator. So a script is run where it reaches nothing but what
//! it is given: its own text and the question, on its input.
//!
//! The server runs `switchboard-authorizer --launch <order>`, the [`Order`] as JSON,
//! with the script's three pipes as its own. Two steps follow, each a
//! process of its own with one thread:
//!
//! 1. **The launcher** runs the next step, waits for it, and ends
//!    everything of the script: [`launch`].
//! 2. **The confined** step puts on every other layer and becomes the
//!    script's Python: [`confined`].
//!
//! The rules:
//!
//! 1. **Every layer is put on, or the script is not run.** A layer
//!    that cannot be put on ends the launcher, with why, before any of
//!    the script is run.
//! 2. **No network.** seccomp refuses every socket but a Unix one, and
//!    no other descriptor is open: the proxy cannot be reached. Where
//!    the kernel can, Landlock refuses every port besides, from Linux
//!    6.7 for TCP: a second wall, and not one that is required.
//! 3. **No other process.** seccomp refuses it to start a process or a
//!    thread, so no shell and no program is run beside it. It runs as an
//!    account nothing else runs as, so it signals nothing, and it reads
//!    of no process. That another is there it can tell.
//! 4. **No capability.** It runs as the image's `script`, an account
//!    with nothing, and cannot become another.
//! 5. **Only the files it is given, and none to write.** Landlock lets
//!    it read what the order names to read and run what it names to run,
//!    and nothing else in the container. It writes no file anywhere.
//! 6. **Only the kernel it needs.** seccomp refuses what makes a
//!    namespace or a mount, what reads another process, what loads a
//!    program into the kernel, and what keeps memory or messages that
//!    are not counted as the script's. Its memory has no limit but the
//!    container's: where that runs out, the kernel ends the script, and
//!    not the program.
//! 7. **It ends when the launcher is told to end it**, or when the
//!    launcher is gone, and the launcher ends only once every process
//!    of the script has: [`launch`]'s caller then knows nothing of the
//!    script is left running. Where the launcher is itself killed, the
//!    script's first process ends with it, and [`end`] ends the rest.
//! 8. **What keeps the handler ready starts scripts itself**, and runs
//!    none of one: `python/keep.py`, an order that [keeps](Order::keeps).
//!    It is shut in as a script is, but that it may start a process, and
//!    that it stays root with three capabilities: to become an account, by
//!    its user and its group, and to end a process. Each process it starts
//!    puts on what it lacks itself, an account of its lane and
//!    [`filters`], before it is given a question or runs any of the
//!    script.
//!
//! None of it needs a capability that a container is not given: there is
//! no namespace here, since making one needs `CAP_SYS_ADMIN`.
//!
//! What is not closed: the time the processor takes, which a script
//! can measure; and a Unix socket somewhere in the container that
//! anyone may write to, which Landlock does not stop a script
//! connecting to before Linux 7.1. The image has none.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// What the launcher is told: the program to become, and what it may
/// reach.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Order {
    /// The program to become: the script's Python.
    pub program: PathBuf,
    /// Its arguments.
    pub arguments: Vec<String>,
    /// Its environment, whole: nothing of the launcher's is passed on.
    pub environment: Vec<(String, String)>,
    /// The folder it starts in.
    pub directory: PathBuf,
    /// The account it runs as, by its user and its group.
    pub account: (u32, u32),
    /// What it may read: files, and folders with everything in them.
    pub read: Vec<PathBuf>,
    /// What it may run, and read: files.
    pub execute: Vec<PathBuf>,
    /// Whether it is what starts scripts, and no script: rule 8. The
    /// account is then not taken.
    pub keeps: bool,
}

#[cfg(target_os = "linux")]
pub use linux::{confined, filters, launch};

#[cfg(target_os = "linux")]
mod linux {
    use std::collections::BTreeMap;
    use std::io::Read as _;
    use std::os::fd::AsRawFd as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    use std::os::unix::process::CommandExt as _;
    use std::path::Path;
    use std::process::Command;

    use landlock::{ABI, Access as _, AccessFs, AccessNet, RulesetAttr as _, RulesetCreatedAttr as _, RulesetStatus, Scope, path_beneath_rules};
    use nix::fcntl::{FcntlArg, FdFlag, fcntl};
    use nix::errno::Errno;
    use nix::sys::prctl::{set_child_subreaper, set_no_new_privs, set_pdeathsig};
    use nix::sys::resource::{Resource, setrlimit};
    use nix::sys::signal::{SigSet, Signal, kill};
    use nix::sys::wait::{WaitPidFlag, WaitStatus, waitpid};
    use nix::unistd::{Gid, Pid, Uid, close, setgroups, setresgid, setresuid, setsid};
    use seccompiler::{BpfProgram, SeccompAction, SeccompCmpArgLen, SeccompCmpOp, SeccompCondition, SeccompFilter, SeccompRule, TargetArch, sock_filter};

    use super::Order;

    /// The one device anything may write to: it keeps nothing.
    const WRITTEN: [&str; 1] = ["/dev/null"];

    /// How many descriptors a script may have open.
    const OPEN: u64 = 64;

    /// How many what starts scripts may: rule 8.
    const KEEPING: u64 = 1024;

    /// How far from a script's account is the one its launcher is of while
    /// it acts as it. Nothing runs as that, and it is each account's own:
    /// were it one for all, two launchers that end their scripts at the same
    /// moment would signal one another.
    const APART: u32 = 1000;

    /// Why a step failed, with what it was doing.
    fn failed(what: &str) -> impl Fn(nix::errno::Errno) -> String + '_ {
        move |error| format!("{what}: {error}")
    }

    /// The order, read.
    fn read(order: &str) -> Result<Order, String> {
        serde_json::from_str(order).map_err(|error| format!("the order could not be read: {error}"))
    }

    /// Kill every process of the account `user`, whatever it did to be
    /// apart. The rules:
    ///
    /// 1. **All of them at once.** The kernel is told to signal every
    ///    process the asker may, and while it does none can start another
    ///    unseen.
    /// 2. **Only them.** The asker may signal the account's and no other,
    ///    because for that moment it acts as the account, and is itself of
    ///    one that nothing runs as.
    /// 3. **None can signal back.** What it is of, and what it was, are not
    ///    the account.
    fn killed(user: u32) -> Result<(), String> {
        if user == 0 {
            return Err("a script is not run as root".to_string());
        }
        let root = Uid::from_raw(0);
        // Rules 2 and 3.
        setresuid(Uid::from_raw(user + APART), Uid::from_raw(user), root).map_err(failed("the script's account could not be acted as"))?;
        // Rule 1.
        let told = match kill(Pid::from_raw(-1), Signal::SIGKILL) {
            // There was none.
            Ok(()) | Err(Errno::ESRCH | Errno::EPERM) => Ok(()),
            Err(error) => Err(format!("the script's processes could not be ended: {error}")),
        };
        setresuid(root, root, root).map_err(failed("the script's account could not be left"))?;
        told
    }

    /// Whether a process of the account `user` is running still.
    fn running(user: u32) -> Result<bool, String> {
        let unread = |error: std::io::Error| format!("the processes could not be listed: {error}");
        for process in std::fs::read_dir("/proc").map_err(unread)?.flatten() {
            if !process.file_name().to_string_lossy().bytes().all(|byte| byte.is_ascii_digit()) {
                continue;
            }
            // One that is gone since is not running.
            let Ok(status) = std::fs::read_to_string(process.path().join("status")) else { continue };
            let stated = |name: &str| status.lines().find_map(|line| line.strip_prefix(name)).and_then(|rest| rest.split_whitespace().next());
            if stated("Uid:") == Some(user.to_string().as_str()) && !matches!(stated("State:"), Some("Z" | "X")) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// End every process of the account `user`, and wait until none is
    /// left: rule 7, where the launcher that should have is gone.
    fn end(user: u32) -> Result<(), String> {
        killed(user)?;
        while running(user)? {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        Ok(())
    }

    /// End every process whose parent is this one: what was left by one
    /// that [keeps](Order::keeps). None of them can start another.
    fn orphans() -> Result<(), String> {
        let own = std::process::id().to_string();
        for process in std::fs::read_dir("/proc").map_err(|error| format!("the processes could not be listed: {error}"))?.flatten() {
            let Ok(number) = process.file_name().to_string_lossy().parse::<i32>() else { continue };
            let Ok(status) = std::fs::read_to_string(process.path().join("status")) else { continue };
            // Not waited for until this is over, so the number is no other's.
            if status.lines().find_map(|line| line.strip_prefix("PPid:")).map(str::trim) == Some(own.as_str()) {
                let _ = kill(Pid::from_raw(number), Signal::SIGKILL);
            }
        }
        Ok(())
    }

    /// Give up every capability but those of rule 8, for good.
    fn capable() -> Result<(), String> {
        /// `CAP_KILL`, `CAP_SETGID` and `CAP_SETUID`.
        const KEPT: [u32; 3] = [5, 6, 7];
        let kept = KEPT.iter().fold(0u32, |kept, capability| kept | 1 << capability);
        // What a program it runs could have again. The last that the kernel
        // knows is before the first it refuses.
        for capability in 0..64 {
            if KEPT.contains(&capability) {
                continue;
            }
            // SAFETY: it takes numbers alone.
            if unsafe { libc::prctl(libc::PR_CAPBSET_DROP, libc::c_ulong::from(capability), 0, 0, 0) } != 0 {
                match Errno::last() {
                    Errno::EINVAL if capability > 0 => break,
                    error => return Err(format!("a capability could not be given up: {error}")),
                }
            }
        }
        // What it has. Version 3 of the call, of this process.
        let header: [u32; 2] = [0x2008_0522, 0];
        let sets: [u32; 6] = [kept, kept, 0, 0, 0, 0];
        // SAFETY: both are as long as version 3 reads, and outlive it.
        if unsafe { libc::syscall(libc::SYS_capset, header.as_ptr(), sets.as_ptr()) } != 0 {
            return Err(format!("the capabilities could not be given up: {}", Errno::last()));
        }
        Ok(())
    }

    /// The launcher: rules 1, 3 and 7. The answer is the script's
    /// exit code; of a script that a signal ended, 128 and the
    /// signal's number, as a shell says it.
    ///
    /// It holds one end of a pipe for as long as it lives, and the
    /// confined step reads the other to know that it still does.
    pub fn launch(order: &str) -> Result<i32, String> {
        let Order { account: (account, _), keeps, .. } = read(order)?;
        // Nothing is open but the script's three pipes: a descriptor
        // more would be a way out.
        let own = std::fs::read_dir("/proc/self/fd").map_err(|error| format!("the open descriptors could not be listed: {error}"))?;
        for descriptor in own.flatten() {
            let number: i32 = descriptor.file_name().to_string_lossy().parse().unwrap_or(-1);
            // The listing itself is one, of this process's own folder.
            let listing = std::fs::read_link(descriptor.path()).is_ok_and(|target| target == Path::new(&format!("/proc/{}/fd", std::process::id())));
            if number > 2 && !listing {
                return Err(format!("the descriptor {number} is open, and a script is given three"));
            }
        }
        // Rule 7: nothing of a script before this one is there.
        if !keeps {
            end(account)?;
        }
        // What the script leaves without a parent is this process's, to
        // be waited for.
        set_child_subreaper(true).map_err(failed("the script's processes could not be answered for"))?;
        // Rule 7: the two signals are waited for, and not delivered.
        let mut waited = SigSet::empty();
        waited.add(Signal::SIGTERM);
        waited.add(Signal::SIGCHLD);
        waited.thread_block().map_err(failed("the signals could not be held"))?;
        // What says this process lives: the confined step inherits the
        // reading end, and this process alone has the writing end.
        let (alive, living) = std::io::pipe().map_err(|error| format!("a pipe could not be made: {error}"))?;
        fcntl(&alive, FcntlArg::F_SETFD(FdFlag::empty())).map_err(failed("the pipe could not be passed on"))?;
        let program = std::env::current_exe().map_err(|error| format!("the launcher could not find itself: {error}"))?;
        let script = Command::new(program).arg("--confined").arg(order).arg(alive.as_raw_fd().to_string()).spawn().map_err(|error| format!("the confined step could not be run: {error}"))?;
        let script = Pid::from_raw(script.id() as i32);
        drop(alive);
        let mut ended = None;
        while ended.is_none() {
            // Rule 7: told to end it. It may not be the account's yet, so
            // it is named.
            if waited.wait().map_err(failed("the signals could not be waited for"))? == Signal::SIGTERM {
                let _ = kill(script, Signal::SIGKILL);
            }
            // Whatever ended, the script's first process or one it left.
            loop {
                match waitpid(None, Some(WaitPidFlag::WNOHANG)) {
                    Ok(WaitStatus::Exited(process, code)) if process == script => ended = Some(code),
                    Ok(WaitStatus::Signaled(process, signal, _)) if process == script => ended = Some(128 + signal as i32),
                    Ok(WaitStatus::StillAlive) | Err(Errno::ECHILD) => break,
                    Ok(_) | Err(Errno::EINTR) => {}
                    Err(error) => return Err(format!("the script could not be waited for: {error}")),
                }
            }
        }
        // Rule 3: every other goes with it, and is waited for.
        match keeps {
            true => orphans()?,
            false => killed(account)?,
        }
        loop {
            match waitpid(None, None) {
                Err(Errno::ECHILD) => break,
                Ok(_) | Err(Errno::EINTR) => {}
                Err(error) => return Err(format!("the script's processes could not be waited for: {error}")),
            }
        }
        drop(living);
        Ok(ended.unwrap_or(1))
    }

    /// The filters of a script, each as the kernel takes it, in
    /// hexadecimal: what `python/keep.py` puts on what it starts.
    pub fn filters() -> Result<Vec<String>, String> {
        let written = |filter: BpfProgram| filter.iter().flat_map(|one| [one.code.to_ne_bytes().as_slice(), &[one.jt, one.jf], &one.k.to_ne_bytes()].concat()).map(|byte| format!("{byte:02x}")).collect();
        Ok(refusals(false)?.into_iter().map(written).collect())
    }

    /// Rule 5.
    fn landlocked(order: &Order) -> Result<(), String> {
        // A rule for a path that is not there is no rule: each is there.
        for path in order.read.iter().chain(&order.execute) {
            if !path.exists() {
                return Err(format!("{} is not there, and the script is to reach it", path.display()));
            }
        }
        let failed = |error: landlock::RulesetError| format!("Landlock could not be put on: {error}");
        // Every right the newest kernel knows is refused, as far as
        // this kernel knows them, and then given where it is given.
        let abi = ABI::V10;
        let reading = AccessFs::ReadFile | AccessFs::ReadDir;
        let status = landlock::Ruleset::default()
            .handle_access(AccessFs::from_all(abi))
            .map_err(failed)?
            // Rule 2, where the kernel can: no port is given.
            .handle_access(AccessNet::from_all(abi))
            .map_err(failed)?
            .scope(Scope::from_all(abi))
            .map_err(failed)?
            .create()
            .map_err(failed)?
            .add_rules(path_beneath_rules(&order.read, reading))
            .map_err(failed)?
            .add_rules(path_beneath_rules(&order.execute, AccessFs::ReadFile | AccessFs::Execute))
            .map_err(failed)?
            .add_rules(path_beneath_rules(WRITTEN, AccessFs::ReadFile | AccessFs::WriteFile))
            .map_err(failed)?
            .restrict_self()
            .map_err(failed)?;
        // Rule 1.
        if status.ruleset == RulesetStatus::NotEnforced {
            return Err("this kernel has no Landlock, and a script is not run without it".to_string());
        }
        Ok(())
    }

    /// One filter: every system call of `rules` answers `errno`.
    fn refusing(rules: BTreeMap<i64, Vec<SeccompRule>>, errno: i32, architecture: TargetArch) -> Result<BpfProgram, String> {
        SeccompFilter::new(rules, SeccompAction::Allow, SeccompAction::Errno(errno as u32), architecture).and_then(TryInto::try_into).map_err(|error| format!("a seccomp filter could not be made: {error}"))
    }

    /// A rule that an argument meets a condition.
    fn when(argument: u8, length: SeccompCmpArgLen, comparison: SeccompCmpOp, value: u64) -> Result<SeccompRule, String> {
        SeccompCondition::new(argument, length, comparison, value).and_then(|condition| SeccompRule::new(vec![condition])).map_err(|error| format!("a seccomp rule could not be made: {error}"))
    }

    /// Rule 6: the filters, each put on after the one before it.
    /// Where it `keeps`, they let it start a process, and tie one to itself.
    fn refusals(keeps: bool) -> Result<Vec<BpfProgram>, String> {
        let architecture: TargetArch = std::env::consts::ARCH.try_into().map_err(|error| format!("seccomp is not known for this processor: {error}"))?;
        // What is refused outright: what makes a namespace or a mount,
        // what reaches another process, the kernel's keys or its tracing.
        let mut refused: Vec<i64> = vec![
            libc::SYS_unshare,
            libc::SYS_setns,
            libc::SYS_mount,
            libc::SYS_umount2,
            libc::SYS_pivot_root,
            libc::SYS_chroot,
            libc::SYS_fsopen,
            libc::SYS_fsconfig,
            libc::SYS_fsmount,
            libc::SYS_fspick,
            libc::SYS_move_mount,
            libc::SYS_open_tree,
            libc::SYS_mount_setattr,
            libc::SYS_ptrace,
            libc::SYS_process_vm_readv,
            libc::SYS_process_vm_writev,
            libc::SYS_process_madvise,
            libc::SYS_pidfd_getfd,
            libc::SYS_kcmp,
            libc::SYS_bpf,
            libc::SYS_perf_event_open,
            libc::SYS_keyctl,
            libc::SYS_add_key,
            libc::SYS_request_key,
            libc::SYS_io_uring_setup,
            libc::SYS_io_uring_enter,
            libc::SYS_io_uring_register,
            libc::SYS_userfaultfd,
            libc::SYS_open_by_handle_at,
            libc::SYS_name_to_handle_at,
            libc::SYS_kexec_load,
            libc::SYS_init_module,
            libc::SYS_finit_module,
            libc::SYS_delete_module,
            libc::SYS_personality,
            libc::SYS_fanotify_init,
            libc::SYS_syslog,
            libc::SYS_quotactl,
            libc::SYS_quotactl_fd,
            libc::SYS_lookup_dcookie,
            libc::SYS_sethostname,
            libc::SYS_setdomainname,
            libc::SYS_execveat,
            libc::SYS_swapon,
            libc::SYS_swapoff,
            libc::SYS_reboot,
            libc::SYS_acct,
            // What would outlive the script, or be another's to find.
            libc::SYS_shmget,
            libc::SYS_shmat,
            libc::SYS_shmctl,
            libc::SYS_msgget,
            libc::SYS_msgctl,
            libc::SYS_semget,
            libc::SYS_semctl,
            libc::SYS_mq_open,
            libc::SYS_mq_unlink,
            libc::SYS_memfd_create,
            libc::SYS_memfd_secret,
            // `statmount`, `listmount` and `open_tree_attr`, which have
            // one number on every processor and no name here yet.
            457,
            458,
            467,
        ];
        #[cfg(target_arch = "x86_64")]
        refused.extend([libc::SYS_kexec_file_load, libc::SYS_modify_ldt]);
        // `kexec_file_load`.
        #[cfg(target_arch = "aarch64")]
        refused.push(294);
        // Rule 3: a process or a thread.
        if !keeps {
            refused.push(libc::SYS_clone);
            #[cfg(target_arch = "x86_64")]
            refused.extend([libc::SYS_fork, libc::SYS_vfork]);
        }
        let mut rules: BTreeMap<i64, Vec<SeccompRule>> = refused.into_iter().map(|call| (call, Vec::new())).collect();
        // Rule 7: what ends it when the launcher is gone is not taken off.
        if !keeps {
            rules.insert(libc::SYS_prctl, vec![when(0, SeccompCmpArgLen::Dword, SeccompCmpOp::Eq, libc::PR_SET_PDEATHSIG as u64)?]);
        }
        let mut filters = vec![refusing(rules, libc::EPERM, architecture)?];
        // `clone3` hides its flags from a filter, so there is none: a
        // caller told so falls back to `clone`, which is refused.
        filters.push(refusing(BTreeMap::from([(libc::SYS_clone3, Vec::new())]), libc::ENOSYS, architecture)?);
        // Rule 2: no socket but a Unix one.
        let other = || when(0, SeccompCmpArgLen::Dword, SeccompCmpOp::Ne, libc::AF_UNIX as u64);
        filters.push(refusing(BTreeMap::from([(libc::SYS_socket, vec![other()?]), (libc::SYS_socketpair, vec![other()?])]), libc::EAFNOSUPPORT, architecture)?);
        // The filters above name system calls by their numbers, and on
        // this processor every one of them has a second number, with a
        // bit set, that reaches the same call: any with that bit ends
        // the process.
        #[cfg(target_arch = "x86_64")]
        filters.push(vec![
            // The number of the call.
            sock_filter { code: 0x20, jt: 0, jf: 0, k: 0 },
            // At or above the bit: the next. Below it: the one after.
            sock_filter { code: 0x35, jt: 0, jf: 1, k: 0x4000_0000 },
            sock_filter { code: 0x06, jt: 0, jf: 0, k: libc::SECCOMP_RET_KILL_PROCESS },
            sock_filter { code: 0x06, jt: 0, jf: 0, k: libc::SECCOMP_RET_ALLOW },
        ]);
        Ok(filters)
    }

    /// Rule 4: take the account, with no group but its own.
    fn become_account(order: &Order) -> Result<(), String> {
        let (user, group) = (Uid::from_raw(order.account.0), Gid::from_raw(order.account.1));
        if user.is_root() || group.as_raw() == 0 {
            return Err("a script is not run as root".to_string());
        }
        setgroups(&[]).map_err(failed("the groups could not be left"))?;
        setresgid(group, group, group).map_err(failed("the group could not be taken"))?;
        setresuid(user, user, user).map_err(failed("the account could not be taken"))?;
        if setresuid(Uid::from_raw(0), Uid::from_raw(0), Uid::from_raw(0)).is_ok() {
            return Err("the account could be left again".to_string());
        }
        Ok(())
    }

    /// The confined step: rules 1 and 4 to 7. It returns only where it
    /// failed: otherwise this process is the script's Python.
    pub fn confined(order: &str, alive: &str) -> String {
        match shut(order, alive) {
            Ok(never) => match never {},
            Err(why) => why,
        }
    }

    fn shut(order: &str, alive: &str) -> Result<std::convert::Infallible, String> {
        let order = read(order)?;
        // Rule 7, from the first moment. Changing account takes it off,
        // and it is put on again there.
        set_pdeathsig(Signal::SIGKILL).map_err(failed("the script could not be tied to the launcher"))?;
        // The launcher's pipe, opened while it still may be: see below.
        let mut living = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(format!("/proc/self/fd/{alive}")).map_err(|error| format!("the launcher could not be looked for: {error}"))?;
        // The one it came by is not the script's to have: rule 2.
        close(alive.parse::<i32>().map_err(|error| format!("the launcher could not be looked for: {error}"))?).map_err(failed("the launcher's pipe could not be let go"))?;
        SigSet::all().thread_unblock().map_err(failed("the signals could not be let through"))?;
        // A session of its own: the server's is not one it may signal.
        let _ = setsid();
        // Where memory runs out, the script is what the kernel ends.
        std::fs::write("/proc/self/oom_score_adj", "1000").map_err(|error| format!("the script could not be marked to be ended first: {error}"))?;
        setrlimit(Resource::RLIMIT_CORE, 0, 0).map_err(failed("the limits could not be set"))?;
        setrlimit(Resource::RLIMIT_FSIZE, 0, 0).map_err(failed("the limits could not be set"))?;
        // Two for each script it has started, where it starts them.
        let open = if order.keeps { KEEPING } else { OPEN };
        setrlimit(Resource::RLIMIT_NOFILE, open, open).map_err(failed("the limits could not be set"))?;
        std::env::set_current_dir(&order.directory).map_err(|error| format!("{} could not be entered: {error}", order.directory.display()))?;
        // Rule 4: nothing is gained by running a program, from here on.
        set_no_new_privs().map_err(failed("new privileges could not be refused"))?;
        // Rule 5.
        landlocked(&order)?;
        if order.keeps {
            // Rule 8.
            setgroups(&[]).map_err(failed("the groups could not be left"))?;
            capable()?;
        } else {
            become_account(&order)?;
        }
        // Rule 7, again, and then that the launcher is still there: its
        // end of the pipe is open for as long as it lives, and with it
        // gone there is nothing to read and no one to write.
        set_pdeathsig(Signal::SIGKILL).map_err(failed("the script could not be tied to the launcher"))?;
        match living.read(&mut [0]) {
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
            _ => return Err("the launcher is gone".to_string()),
        }
        drop(living);
        // Rule 6, last: what it refuses is what was needed above.
        for filter in refusals(order.keeps)? {
            seccompiler::apply_filter(&filter).map_err(|error| format!("seccomp could not be put on: {error}"))?;
        }
        let error = Command::new(&order.program).args(&order.arguments).env_clear().envs(order.environment.iter().map(|(name, value)| (name, value))).exec();
        Err(format!("{} could not be run: {error}", order.program.display()))
    }
}
