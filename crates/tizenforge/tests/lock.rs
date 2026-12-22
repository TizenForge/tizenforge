use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_tizenforge")
}

struct TempCache {
    dir: tempfile::TempDir,
}

impl TempCache {
    fn new() -> TempCache {
        TempCache { dir: tempfile::tempdir().unwrap() }
    }

    fn lock_path(&self) -> PathBuf {
        self.dir.path().join("tv-sdb").join("lock")
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(binary());
        command
            .args(args)
            .env("XDG_CACHE_HOME", self.dir.path())
            .env_remove("TIZENFORGE_LOCK")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }
}

fn holder_pid(lock_path: &Path) -> Option<u32> {
    let inode = fs::metadata(lock_path).ok()?.ino().to_string();
    let locks = fs::read_to_string("/proc/locks").ok()?;
    for line in locks.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 6 || parts[1] != "FLOCK" {
            continue;
        }
        if parts[parts.len() - 3].rsplit(':').next() != Some(inode.as_str()) {
            continue;
        }
        return parts[parts.len() - 4].parse().ok();
    }
    None
}

fn wait_until_held(lock_path: &Path) -> u32 {
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        if let Some(pid) = holder_pid(lock_path) {
            return pid;
        }
        thread::sleep(Duration::from_millis(50));
    }
    panic!("the lock was not taken");
}

// The holder keeps the lock until the test creates the release file, or for at most about 60 s.
fn hold_until_released(cache: &TempCache) -> (Child, PathBuf) {
    let release = cache.dir.path().join("release");
    let script = format!("i=0; while [ ! -e {} ] && [ $i -lt 1200 ]; do sleep 0.05; i=$((i+1)); done", release.display());
    let holder = cache.command(&["lock", "--", "sh", "-c", &script]).spawn().unwrap();
    (holder, release)
}

// Reads the stderr of the waiter until it reports the wait, then lets the holder end. Gives the output and all of stderr.
fn release_after_wait(mut waiter: Child, release: &Path) -> (Output, String) {
    let mut stderr = BufReader::new(waiter.stderr.take().unwrap());
    let mut seen = String::new();
    while !seen.contains("waiting for the SDB lock") {
        if stderr.read_line(&mut seen).unwrap() == 0 {
            break;
        }
    }
    fs::write(release, b"").unwrap();
    stderr.read_to_string(&mut seen).unwrap();
    (waiter.wait_with_output().unwrap(), seen)
}

#[test]
fn a_nested_call_does_not_wait_for_its_own_lock() {
    let cache = TempCache::new();
    let output = cache.command(&["lock", "--", binary(), "lock", "--", "sh", "-c", "echo locked"]).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "locked");
}

#[test]
fn a_nested_lock_names_itself_in_the_variable() {
    let cache = TempCache::new();
    let output =
        cache.command(&["lock", "--", binary(), "lock", "--", "sh", "-c", "test \"$TIZENFORGE_LOCK\" = \"$PPID\""]).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}

#[test]
fn the_exit_code_of_the_command_is_kept() {
    let cache = TempCache::new();
    let status = cache.command(&["lock", "--", "sh", "-c", "exit 3"]).status().unwrap();
    assert_eq!(status.code(), Some(3));
}

#[test]
fn a_missing_command_ends_with_127() {
    let cache = TempCache::new();
    let status = cache.command(&["lock", "--", "/nonexistent/command"]).status().unwrap();
    assert_eq!(status.code(), Some(127));
}

#[test]
fn another_process_waits_and_sees_the_holder() {
    let cache = TempCache::new();
    let (mut holder, release) = hold_until_released(&cache);
    wait_until_held(&cache.lock_path());
    let script = format!("test -e {} && echo locked", release.display());
    let waiter = cache.command(&["lock", "--", "sh", "-c", &script]).spawn().unwrap();
    let (output, stderr) = release_after_wait(waiter, &release);
    let _ = holder.wait();
    assert!(stderr.contains(&format!("held by PID {}", holder.id())), "{stderr}");
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "locked");
}

#[test]
fn tizenforge_lock_variable_does_not_skip_the_lock_outside_the_job() {
    let cache = TempCache::new();
    let (mut holder, release) = hold_until_released(&cache);
    let pid = wait_until_held(&cache.lock_path());
    let script = format!("test -e {} && echo locked", release.display());
    let waiter = cache.command(&["lock", "--", "sh", "-c", &script]).env("TIZENFORGE_LOCK", pid.to_string()).spawn().unwrap();
    let (output, stderr) = release_after_wait(waiter, &release);
    let _ = holder.wait();
    assert!(stderr.contains("waiting for the SDB lock"), "{stderr}");
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "locked");
}

#[test]
fn a_tv_command_takes_the_lock_for_the_whole_command() {
    let cache = TempCache::new();
    let (mut holder, release) = hold_until_released(&cache);
    wait_until_held(&cache.lock_path());
    let waiter = cache.command(&["exec", "true"]).env("TV_HOST", "127.0.0.1").spawn().unwrap();
    let (output, stderr) = release_after_wait(waiter, &release);
    let _ = holder.wait();
    assert!(stderr.contains("waiting for the SDB lock"), "{stderr}");
    assert!(!output.status.success());
}

#[test]
fn killing_the_holder_ends_the_command_and_frees_the_lock() {
    let cache = TempCache::new();
    let marker = cache.dir.path().join("survived");
    let mut holder = cache.command(&["lock", "--", "sh", "-c", &format!("sleep 2; touch {}", marker.display())]).spawn().unwrap();
    wait_until_held(&cache.lock_path());
    let _ = holder.kill();
    let _ = holder.wait();
    let output = cache.command(&["lock", "--", "sh", "-c", "echo locked"]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "locked");
    thread::sleep(Duration::from_millis(2300));
    assert!(!marker.exists());
}

#[test]
fn sigterm_reaches_the_command() {
    let cache = TempCache::new();
    let mut holder = cache.command(&["lock", "--", "sleep", "30"]).spawn().unwrap();
    wait_until_held(&cache.lock_path());
    let status = Command::new("kill").args(["-TERM", &holder.id().to_string()]).status().unwrap();
    assert!(status.success());
    let status = holder.wait().unwrap();
    assert_eq!(status.code(), Some(143));
}

#[test]
fn sigint_reaches_the_command() {
    let cache = TempCache::new();
    let ready = cache.dir.path().join("ready");
    let script = format!("trap 'exit 42' INT; echo ready > {}; while :; do sleep 0.05; done", ready.display());
    let mut holder = cache.command(&["lock", "--", "sh", "-c", &script]).spawn().unwrap();
    wait_until_held(&cache.lock_path());
    let deadline = Instant::now() + Duration::from_secs(60);
    while !ready.exists() {
        assert!(Instant::now() < deadline, "lock command did not start");
        thread::sleep(Duration::from_millis(20));
    }
    let status = Command::new("kill").args(["-INT", &holder.id().to_string()]).status().unwrap();
    assert!(status.success());
    let status = holder.wait().unwrap();
    assert_eq!(status.code(), Some(42));
}
