use crate::error::{Error, Result};
use std::cell::RefCell;
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicI32, Ordering};

static CHILD_PID: AtomicI32 = AtomicI32::new(0);

thread_local! {
    static HELD_LOCKS: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
}

/// Holds the host lock until it goes out of scope.
pub struct Guard {
    _lock: Option<tizenforge_sdb::HostLock>,
    tracked: bool,
}

/// Takes the shared host lock for the TV SDB link. The lock is reentrant in one thread.
pub fn exclusive() -> Result<Guard> {
    let path = tizenforge_sdb::host_lock_path();
    let reentrant = HELD_LOCKS.with(|locks| locks.borrow().last().is_some_and(|held| held == &path));
    if reentrant {
        HELD_LOCKS.with(|locks| locks.borrow_mut().push(path));
        return Ok(Guard { _lock: None, tracked: true });
    }
    if held_by_ancestor(&path) {
        return Ok(Guard { _lock: None, tracked: false });
    }
    let lock = tizenforge_sdb::lock_host(|path| match lock_holder(path) {
        Some((pid, command)) => {
            // A script with long paths would fill the terminal.
            let short: String = command.chars().take(60).collect();
            let more = if short.len() < command.len() { "…" } else { "" };
            eprintln!("tizenforge: waiting for the SDB lock held by PID {pid} ({short}{more})")
        }
        None => eprintln!("tizenforge: waiting for the SDB lock held by another process"),
    })
    .map_err(|error| Error::message(error.to_string()))?;
    HELD_LOCKS.with(|locks| locks.borrow_mut().push(path));
    Ok(Guard { _lock: Some(lock), tracked: true })
}

impl Drop for Guard {
    fn drop(&mut self) {
        if self.tracked {
            HELD_LOCKS.with(|locks| {
                locks.borrow_mut().pop();
            });
        }
    }
}

fn lock_holder(path: &Path) -> Option<(String, String)> {
    let inode = fs::metadata(path).ok()?.ino().to_string();
    let locks = fs::read_to_string("/proc/locks").ok()?;
    for line in locks.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 6 || parts[1] != "FLOCK" {
            continue;
        }
        if parts[parts.len() - 3].rsplit(':').next() != Some(inode.as_str()) {
            continue;
        }
        let pid = parts[parts.len() - 4].to_string();
        let command = fs::read(format!("/proc/{pid}/cmdline"))
            .map(|bytes| String::from_utf8_lossy(&bytes).replace('\0', " ").trim().to_string())
            .unwrap_or_else(|_| "?".to_string());
        return Some((pid, command));
    }
    None
}

fn ancestors() -> Vec<String> {
    let mut result = Vec::new();
    let mut pid = unsafe { libc::getppid() } as i64;
    while pid > 1 {
        result.push(pid.to_string());
        let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
            return result;
        };
        let Some((_, rest)) = stat.rsplit_once(')') else {
            return result;
        };
        let Some(parent) = rest.split_whitespace().nth(1) else {
            return result;
        };
        match parent.parse::<i64>() {
            Ok(next) => pid = next,
            Err(_) => return result,
        }
    }
    result
}

fn held_by_ancestor(path: &Path) -> bool {
    let Some((pid, _)) = lock_holder(path) else {
        return false;
    };
    ancestors().contains(&pid)
}

extern "C" fn forward_signal(signal: libc::c_int) {
    let pid = CHILD_PID.load(Ordering::SeqCst);
    if pid > 0 {
        unsafe {
            libc::kill(-pid, signal);
        }
    }
}

/// Runs a command under the host lock. Returns its exit code, or 128 plus the signal number.
pub fn run_locked(command: &[OsString]) -> Result<i32> {
    if command.is_empty() {
        return Err(Error::message("lock needs a command after --"));
    }
    let _guard = exclusive()?;
    let parent = std::process::id() as libc::pid_t;
    let mut process = Command::new(&command[0]);
    process.args(&command[1..]);
    process.env("TIZENFORGE_LOCK", parent.to_string());
    unsafe {
        use std::os::unix::process::CommandExt;
        process.pre_exec(move || {
            if libc::setpgid(0, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            // macOS has no prctl or PR_SET_PDEATHSIG, so the command does not get SIGTERM when the parent dies there.
            #[cfg(target_os = "linux")]
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            if libc::getppid() != parent {
                libc::_exit(1);
            }
            Ok(())
        });
    }
    unsafe {
        libc::signal(libc::SIGINT, forward_signal as *const () as usize);
        libc::signal(libc::SIGTERM, forward_signal as *const () as usize);
        libc::signal(libc::SIGHUP, forward_signal as *const () as usize);
    }
    let mut child = match process.spawn() {
        Ok(child) => child,
        Err(error) => {
            eprintln!("tizenforge lock: {error}");
            return Ok(127);
        }
    };
    CHILD_PID.store(child.id() as libc::pid_t, Ordering::SeqCst);
    let status = child.wait();
    CHILD_PID.store(0, Ordering::SeqCst);
    use std::os::unix::process::ExitStatusExt;
    match status {
        Ok(status) => Ok(match status.signal() {
            Some(signal) => 128 + signal,
            None => status.code().unwrap_or(1),
        }),
        Err(error) => {
            eprintln!("tizenforge lock: {error}");
            Ok(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsRawFd;

    #[test]
    fn the_lock_is_reentrant_and_released_after_the_last_guard() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lock");
        let previous = std::env::var_os("TIZENFORGE_SDB_LOCK");
        unsafe {
            std::env::set_var("TIZENFORGE_SDB_LOCK", &path);
        }
        let outer = exclusive().unwrap();
        let inner = exclusive().unwrap();
        let probe = fs::OpenOptions::new().read(true).write(true).open(&path).unwrap();
        assert_ne!(unsafe { libc::flock(probe.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }, 0);
        drop(inner);
        assert_ne!(unsafe { libc::flock(probe.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }, 0);
        drop(outer);
        assert_eq!(unsafe { libc::flock(probe.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }, 0);
        let _ = unsafe { libc::flock(probe.as_raw_fd(), libc::LOCK_UN) };
        match previous {
            Some(value) => unsafe { std::env::set_var("TIZENFORGE_SDB_LOCK", value) },
            None => unsafe { std::env::remove_var("TIZENFORGE_SDB_LOCK") },
        }
    }
}
