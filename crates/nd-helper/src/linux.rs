//! What holds a helper on Linux. Every library is loaded and every file is open by the time
//! [`confine`] runs, so the list of calls has none that takes a path, and Landlock grants
//! nothing: either one alone keeps the helper from the user's files and the network.

use std::io;
use std::os::fd::RawFd;

use landlock::{ABI, Access, AccessFs, AccessNet, Ruleset, RulesetAttr, Scope};
use libc::c_long;
use seccompiler::{
    BpfProgram, SeccompAction, SeccompCmpArgLen, SeccompCmpOp, SeccompCondition, SeccompFilter, SeccompRule,
};

/// Between the fork and the exec: system calls only.
pub(crate) fn before_exec(app: u32) -> io::Result<()> {
    // SAFETY: none of these takes a pointer.
    unsafe {
        if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0
            || libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0
        {
            return Err(io::Error::last_os_error());
        }
        // The app went before the line above could hear of it.
        if libc::getppid() as u32 != app {
            libc::_exit(1);
        }
        // Marked and not closed, since the descriptor that reports a failed exec is among them.
        let all = libc::syscall(libc::SYS_close_range, 3, libc::c_uint::MAX, libc::CLOSE_RANGE_CLOEXEC);
        if all != 0 {
            let mut limit: libc::rlimit = std::mem::zeroed();
            libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit);
            for fd in 3..limit.rlim_cur.min(1 << 20) as RawFd {
                libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
            }
        }
    }
    Ok(())
}

/// Closes the descriptors from `first` to `last`.
pub(crate) fn close(first: RawFd, last: RawFd) {
    // SAFETY: takes no pointer. What is closed is no longer used by this process.
    if first <= last && unsafe { libc::syscall(libc::SYS_close_range, first, last, 0) } != 0 {
        let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        // SAFETY: fills a struct on this stack, and as above.
        unsafe {
            libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit);
            for fd in first..=last.min(limit.rlim_cur.min(1 << 20) as RawFd) {
                libc::close(fd);
            }
        }
    }
}

/// Room for a picture's pixels to pass through in few turns.
pub(crate) fn widen(pipe: RawFd) {
    // SAFETY: takes no pointer. A refusal leaves the pipe as it was.
    unsafe { libc::fcntl(pipe, libc::F_SETPIPE_SZ, 1 << 20) };
}

pub(crate) fn watch(_: u64) {}

pub(crate) fn confine() -> Result<(), String> {
    // Where memory runs out, the kernel is to end this and not the app.
    let _ = std::fs::write("/proc/self/oom_score_adj", "500");
    // A kernel without Landlock has the list of calls alone.
    let _ = lock_files();
    let filter = filter().map_err(|e| e.to_string())?;
    // Every thread, for the ones a library or the app has started by now.
    seccompiler::apply_filter_all_threads(&filter).map_err(|e| e.to_string())
}

fn lock_files() -> Result<(), landlock::RulesetError> {
    let abi = ABI::V6;
    Ruleset::default()
        .handle_access(AccessFs::from_all(abi))?
        .handle_access(AccessNet::from_all(abi))?
        .scope(Scope::from_all(abi))?
        .create()?
        .restrict_self()?;
    Ok(())
}

/// Calls that reach nothing but the helper's own memory, threads, clock and open descriptors.
const FREE: &[c_long] = &[
    libc::SYS_read,
    libc::SYS_readv,
    libc::SYS_pread64,
    libc::SYS_write,
    libc::SYS_writev,
    libc::SYS_close,
    libc::SYS_lseek,
    libc::SYS_fstat,
    libc::SYS_recvmsg,
    libc::SYS_munmap,
    libc::SYS_mremap,
    libc::SYS_madvise,
    libc::SYS_brk,
    libc::SYS_futex,
    libc::SYS_set_robust_list,
    libc::SYS_rseq,
    libc::SYS_membarrier,
    libc::SYS_sched_yield,
    libc::SYS_sched_getaffinity,
    libc::SYS_getcpu,
    libc::SYS_rt_sigaction,
    libc::SYS_rt_sigprocmask,
    libc::SYS_rt_sigreturn,
    libc::SYS_sigaltstack,
    libc::SYS_restart_syscall,
    libc::SYS_clock_gettime,
    libc::SYS_clock_getres,
    libc::SYS_clock_nanosleep,
    libc::SYS_nanosleep,
    libc::SYS_gettimeofday,
    libc::SYS_getrandom,
    libc::SYS_getrusage,
    libc::SYS_getpid,
    libc::SYS_gettid,
    libc::SYS_sysinfo,
    libc::SYS_uname,
    libc::SYS_exit,
    libc::SYS_exit_group,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_time,
];

/// The calls a helper has, by an allowlist: whatever else there is, now or in a later kernel,
/// under another number or another architecture's, is not among them. A refused call says the
/// kernel has no such call, which is what a library has an answer to.
fn filter() -> Result<BpfProgram, seccompiler::BackendError> {
    use SeccompCmpArgLen::{Dword, Qword};
    use SeccompCmpOp::{Eq, MaskedEq};
    let rule = |conditions: &[(u8, SeccompCmpArgLen, SeccompCmpOp, u64)]| {
        let conditions = conditions
            .iter()
            .map(|(argument, length, how, value)| SeccompCondition::new(*argument, length.clone(), how.clone(), *value))
            .collect::<Result<_, _>>()?;
        SeccompRule::new(conditions)
    };
    let no_code = (2, Dword, MaskedEq(libc::PROT_EXEC as u64), 0);
    let counted = (libc::MAP_SHARED | libc::MAP_PRIVATE | libc::MAP_GROWSDOWN) as u64;
    let own = u64::from(std::process::id());
    let mut rules: Vec<(c_long, Vec<SeccompRule>)> = FREE.iter().map(|call| (*call, Vec::new())).collect();
    rules.extend([
        // Private memory, which the limit counts, and never code. A mapping that grows down is
        // taken for a stack, and those it does not count.
        (libc::SYS_mmap, vec![rule(&[no_code.clone(), (3, Dword, MaskedEq(counted), libc::MAP_PRIVATE as u64)])?]),
        (libc::SYS_mprotect, vec![rule(&[no_code])?]),
        // A thread. `clone3` keeps its flags in memory where a filter cannot see them, and the C
        // library goes on with this one when it is not there.
        (libc::SYS_clone, vec![rule(&[(0, Qword, MaskedEq(libc::CLONE_THREAD as u64), libc::CLONE_THREAD as u64)])?]),
        (libc::SYS_tgkill, vec![rule(&[(0, Dword, Eq, own)])?]),
        (
            libc::SYS_prctl,
            vec![rule(&[(0, Dword, Eq, libc::PR_SET_NAME as u64)])?, rule(&[(0, Dword, Eq, PR_SET_VMA)])?],
        ),
        (libc::SYS_prlimit64, vec![rule(&[(0, Dword, Eq, 0)])?]),
        (
            libc::SYS_fcntl,
            vec![rule(&[(1, Dword, Eq, libc::F_GETFD as u64)])?, rule(&[(1, Dword, Eq, libc::F_GETFL as u64)])?],
        ),
    ]);
    let refused = SeccompAction::Errno(libc::ENOSYS as u32);
    SeccompFilter::new(rules.into_iter().collect(), refused, SeccompAction::Allow, std::env::consts::ARCH.try_into()?)?
        .try_into()
}

/// Names a mapping, as the C library does with its arenas.
const PR_SET_VMA: u64 = 0x5356_4d41;
