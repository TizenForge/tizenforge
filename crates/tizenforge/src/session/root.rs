//! Operations over SSH (Root) on port 22, SSH (User) on port 2222, and SDB operations that need no root.

use crate::error::{Error, Result, tail_chars};
use crate::session::lock;
use crate::session::quote as q;
use crate::session::sdb;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// Default idle timeout of the TV session in seconds.
pub const DEFAULT_IDLE_SECONDS: u64 = 900;
/// The port of SSH (Root).
pub const SSH_PORT: u16 = 22;
/// The SSH user of SSH (Root).
pub const SSH_USER: &str = "root";
/// The port of SSH (User).
pub const USER_PORT: u16 = 2222;
/// The SSH user of SSH (User).
pub const USER_NAME: &str = "owner";

/// One SSH login target on the TV.
#[derive(Clone, Copy)]
struct SshLogin {
    user: &'static str,
    port: u16,
    label: &'static str,
}

const ROOT_LOGIN: SshLogin = SshLogin { user: SSH_USER, port: SSH_PORT, label: "SSH (Root)" };
const USER_LOGIN: SshLogin = SshLogin { user: USER_NAME, port: USER_PORT, label: "SSH (User)" };

mod embedded {
    include!(concat!(env!("OUT_DIR"), "/assets.rs"));
}

/// Returns a file from the embedded assets, or from `TIZENFORGE_ASSETS_DIR`.
pub fn asset(name: &str) -> Result<Vec<u8>> {
    if cfg!(test) {
        return Ok(name.as_bytes().to_vec());
    }
    if let Some(directory) = std::env::var_os("TIZENFORGE_ASSETS_DIR").filter(|value| !value.is_empty()) {
        let path = std::path::Path::new(&directory).join(name);
        return std::fs::read(&path).map_err(|error| Error::message(format!("missing asset {}: {error}", path.display())));
    }
    if let Some((_, data)) = embedded::EMBEDDED.iter().find(|(file, _)| *file == name) {
        return Ok(data.to_vec());
    }
    Err(Error::message("this tizenforge has no assets; use the release binary or the Nix package, or set TIZENFORGE_ASSETS_DIR"))
}

struct Capture {
    code: i32,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    timed_out: bool,
}

fn wait_with_timeout(mut child: Child, input: Option<&[u8]>, timeout: Duration) -> Result<Capture> {
    let stdin = child.stdin.take();
    if let Some(mut pipe) = stdin
        && let Some(data) = input.map(|data| data.to_vec())
    {
        std::thread::spawn(move || {
            let _ = pipe.write_all(&data);
        });
    }
    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();
    let stdout_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(pipe) = stdout_pipe.as_mut() {
            let _ = pipe.read_to_end(&mut bytes);
        }
        bytes
    });
    let stderr_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(pipe) = stderr_pipe.as_mut() {
            let _ = pipe.read_to_end(&mut bytes);
        }
        bytes
    });
    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break Some(status);
        }
        if Instant::now() >= deadline {
            timed_out = true;
            let _ = child.kill();
            break child.wait().ok();
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let stdout = stdout_reader.join().unwrap_or_default();
    let stderr = stderr_reader.join().unwrap_or_default();
    let code = status.and_then(|status| status.code()).unwrap_or(255);
    Ok(Capture { code, stdout, stderr, timed_out })
}

fn ssh_command(host: &str, login: SshLogin, script: &str) -> Command {
    let mut command = Command::new("ssh");
    command
        .args(["-p", &login.port.to_string()])
        .args(["-o", "BatchMode=yes"])
        .args(["-o", "ConnectTimeout=10"])
        .args(["-o", "StrictHostKeyChecking=accept-new"])
        .args(["-o", "LogLevel=ERROR"])
        .arg(format!("{}@{host}", login.user))
        .arg(script)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

fn host_key_changed(capture: &Capture) -> bool {
    let stderr = String::from_utf8_lossy(&capture.stderr);
    capture.code == 255 && (stderr.contains("Host key verification failed") || stderr.contains("REMOTE HOST IDENTIFICATION HAS CHANGED"))
}

/// Asks one time in a terminal. A changed key can also mean that another device answers, so the default is no.
fn offer_to_forget_host_key(host: &str, login: SshLogin) -> Result<bool> {
    static ASKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !crate::setup::ui::interactive() || ASKED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return Ok(false);
    }
    eprintln!("The host key of {} at {host} changed. This is normal after a new installation of {0}.", login.label);
    Ok(crate::setup::ui::yes_no("Remove the old key from known_hosts?", false)? && crate::setup::forget_host_key(host, login.port))
}

fn ssh_error(host: &str, login: SshLogin, capture: &Capture) -> Option<Error> {
    if capture.timed_out {
        return Some(Error::message(format!("the SSH command on {host} timed out")));
    }
    if host_key_changed(capture) {
        return Some(Error::message(format!(
            "the SSH host key of {host} changed. Remove the old key with `ssh-keygen -R '{}'`, then try again",
            crate::setup::known_host(host, login.port)
        )));
    }
    None
}

fn transport_hint(host: &str, login: SshLogin, capture: &Capture) -> String {
    if capture.code == 255 {
        let stderr = String::from_utf8_lossy(&capture.stderr);
        if stderr.contains("Permission denied") || stderr.contains("No more authentication methods") {
            return format!(
                "cannot log in to {} on {host}. Setup copies the public keys in ~/.ssh or --ssh-key. Check the private key, then run `tizenforge setup` again; you can also add a key in TizenForge {} on the TV",
                login.label, login.label
            );
        }
        if stderr.contains("Connection refused") || stderr.contains("Connection timed out") || stderr.contains("No route to host") {
            let install = if login.port == SSH_PORT { "tizenforge setup" } else { "tizenforge install ssh-user" };
            return format!("{} on {host} does not answer on port {}. To set it up:\n  {install}", login.label, login.port);
        }
        if !stderr.trim().is_empty() {
            return format!("the SSH connection to {host} failed: {}", stderr.trim());
        }
    }
    format!("the SSH command on {host} failed with exit code {}", capture.code)
}

fn transport_error(host: &str, login: SshLogin, capture: &Capture) -> Option<Error> {
    if capture.code != 255 {
        return None;
    }
    let stderr = String::from_utf8_lossy(&capture.stderr);
    let transport = stderr.starts_with("ssh:")
        || stderr.contains("Permission denied")
        || stderr.contains("No more authentication methods")
        || stderr.contains("Host key verification failed")
        || stderr.contains("REMOTE HOST IDENTIFICATION HAS CHANGED")
        || stderr.contains("Connection refused")
        || stderr.contains("Connection timed out")
        || stderr.contains("No route to host");
    transport.then(|| Error::message(transport_hint(host, login, capture)))
}

fn ssh_run(host: &str, login: SshLogin, script: &str, timeout: u64) -> Result<Capture> {
    let child = ssh_command(host, login, script).spawn().map_err(|error| Error::message(format!("cannot run ssh: {error}")))?;
    let capture = wait_with_timeout(child, None, Duration::from_secs(timeout))?;
    if host_key_changed(&capture) && offer_to_forget_host_key(host, login)? {
        return ssh_run(host, login, script, timeout);
    }
    if let Some(error) = ssh_error(host, login, &capture) {
        return Err(error);
    }
    Ok(capture)
}

fn ssh_ok(host: &str, login: SshLogin, script: &str, timeout: u64) -> Result<Vec<u8>> {
    let capture = ssh_run(host, login, script, timeout)?;
    if let Some(error) = transport_error(host, login, &capture) {
        return Err(error);
    }
    if capture.code != 0 {
        let stderr = String::from_utf8_lossy(&capture.stderr);
        let detail = stderr.trim();
        return Err(Error::message(if detail.is_empty() {
            format!("the {} command on {host} failed with exit code {}", login.label, capture.code)
        } else {
            detail.to_string()
        }));
    }
    Ok(capture.stdout)
}

fn ssh_identity(host: &str, login: SshLogin, command: &str, expected: &str) -> Result<bool> {
    let capture = ssh_run(host, login, command, 15)?;
    Ok(capture.code == 0 && String::from_utf8_lossy(&capture.stdout).trim() == expected)
}

/// Returns true when SSH (Root) logs in and the session is root.
pub fn has_root(host: &str) -> Result<bool> {
    ssh_identity(host, ROOT_LOGIN, "id -u", "0")
}

/// Returns true when SSH (User) logs in as the owner user.
pub fn has_user(host: &str) -> Result<bool> {
    ssh_identity(host, USER_LOGIN, "id -un", USER_NAME)
}

/// Runs one command as root over SSH.
pub fn execute(host: &str, command: &str, timeout: u64) -> Result<crate::session::ExecOutput> {
    let capture = ssh_run(host, ROOT_LOGIN, command, timeout.max(1))?;
    if let Some(error) = transport_error(host, ROOT_LOGIN, &capture) {
        return Err(error);
    }
    Ok(crate::session::ExecOutput { code: capture.code, stdout: capture.stdout, stderr: capture.stderr, flags: 0 })
}

/// Runs one command as the owner user over SSH (User).
pub fn user_execute(host: &str, command: &str, timeout: u64) -> Result<crate::session::ExecOutput> {
    let capture = ssh_run(host, USER_LOGIN, command, timeout.max(1))?;
    if let Some(error) = transport_error(host, USER_LOGIN, &capture) {
        return Err(error);
    }
    Ok(crate::session::ExecOutput { code: capture.code, stdout: capture.stdout, stderr: capture.stderr, flags: 0 })
}

/// Reads one absolute file as root over SSH.
pub fn pull_file(host: &str, remote_path: &str, timeout: u64) -> Result<Vec<u8>> {
    ssh_ok(host, ROOT_LOGIN, &format!("cat -- {}", q(remote_path)), timeout.max(1))
}

/// Reads one absolute file as the owner user over SSH (User).
pub fn user_pull_file(host: &str, remote_path: &str, timeout: u64) -> Result<Vec<u8>> {
    ssh_ok(host, USER_LOGIN, &format!("cat -- {}", q(remote_path)), timeout.max(1))
}

/// Writes one file over SSH and verifies its SHA-256 digest.
fn write_file(host: &str, login: SshLogin, data: &[u8], remote_path: &str, mode: u32, timeout: u64) -> Result<()> {
    let digest = hex::encode(Sha256::digest(data));
    let script = format!(
        "set -e\ntarget={target}\ndir=$(dirname -- \"$target\")\nbase=$(basename -- \"$target\")\ntmp=\"$dir/.tizenforge-push-$$\"\ntrap 'rm -f \"$tmp\"' EXIT\ncat > \"$tmp\"\nchmod {mode:o} \"$tmp\"\ngot=$(sha256sum \"$tmp\" | cut -d' ' -f1)\n[ \"$got\" = {digest} ] || {{ echo \"checksum mismatch\" >&2; exit 1; }}\nmv -f \"$tmp\" \"$target\"\ntrap - EXIT\nsync\n",
        target = q(remote_path),
        digest = q(&digest),
    );
    let child = ssh_command(host, login, &script).spawn().map_err(|error| Error::message(format!("cannot run ssh: {error}")))?;
    let capture = wait_with_timeout(child, Some(data), Duration::from_secs(timeout.max(1)))?;
    if let Some(error) = ssh_error(host, login, &capture) {
        return Err(error);
    }
    if capture.code != 0 {
        if capture.code == 255 {
            return Err(Error::message(transport_hint(host, login, &capture)));
        }
        let stderr = String::from_utf8_lossy(&capture.stderr);
        return Err(Error::message(format!("cannot write {remote_path} on {host}: {}", tail_chars(stderr.trim(), 300))));
    }
    Ok(())
}

/// Writes one file as root over SSH and verifies its SHA-256 digest.
pub fn push_file(host: &str, data: &[u8], remote_path: &str, mode: u32, timeout: u64) -> Result<()> {
    write_file(host, ROOT_LOGIN, data, remote_path, mode, timeout)
}

/// Writes one file as the owner user over SSH (User) and verifies its SHA-256 digest.
pub fn user_push_file(host: &str, data: &[u8], remote_path: &str, mode: u32, timeout: u64) -> Result<()> {
    write_file(host, USER_LOGIN, data, remote_path, mode, timeout)
}

/// Pushes data to a TV path over SDB `sync:` as the SDK user.
pub fn sdk_sync_push(host: &str, data: &[u8], remote: &str, mode: u32) -> Result<()> {
    sdb_operation(host, 120, SDB_ATTEMPTS, |sdb| sdb::sync_push(host, sdb, data, remote, mode))
}

/// Returns the metadata of a TV path over SDB `sync:` STAT.
pub fn sdk_stat(host: &str, remote: &str) -> Result<Option<tizenforge_sdb::SyncStat>> {
    sdb_operation(host, 30, SDB_ATTEMPTS, |sdb| sdb.sync_stat(remote).map_err(|error| Error::link(host, error)))
}

/// Returns true when a TV path exists, over SDB `sync:` STAT.
pub fn sdk_exists(host: &str, remote: &str) -> Result<bool> {
    Ok(sdk_stat(host, remote)?.is_some())
}

/// Returns whether each TV path exists, over SDB `sync:` STAT with one connection.
pub fn sdk_exist_many(host: &str, paths: &[String]) -> Result<Vec<bool>> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    sdb_operation(host, 30, SDB_ATTEMPTS, |sdb| {
        // Each answer takes about 0.1 s, so the paths share a few parallel streams.
        let workers = paths.len().min(8);
        let mut found = vec![false; paths.len()];
        std::thread::scope(|scope| -> Result<()> {
            let threads: Vec<_> = (0..workers)
                .map(|first| {
                    let paths = paths.iter().enumerate().skip(first).step_by(workers);
                    scope.spawn(move || {
                        paths.map(|(index, path)| sdb.sync_stat(path).map(|stat| (index, stat.is_some()))).collect::<Vec<_>>()
                    })
                })
                .collect();
            for answer in threads.into_iter().flat_map(|thread| thread.join().expect("a STAT thread does not panic")) {
                let (index, present) = answer.map_err(|error: tizenforge_sdb::Error| Error::link(host, error))?;
                found[index] = present;
            }
            Ok(())
        })?;
        Ok(found)
    })
}

/// Returns the names in a TV folder over SDB `sync:` LIST.
pub fn sdk_list(host: &str, folder: &str) -> Result<Vec<String>> {
    sdb_operation(host, 30, SDB_ATTEMPTS, |sdb| {
        let entries = sdb.sync_list(folder).map_err(|error| Error::link(host, error))?;
        Ok(entries.into_iter().map(|entry| entry.name).filter(|name| name != "." && name != "..").collect())
    })
}

/// Reads output from a named SDB service under the host lock.
pub fn service(host: &str, name: &str, timeout: u64) -> Result<String> {
    // An uninstall reply can be lost after the TV removed the package, so do not repeat it.
    let attempts = if name.contains("vd_appuninstall") { 1 } else { SDB_ATTEMPTS };
    sdb_operation(host, timeout, attempts, |sdb| {
        let deadline = Instant::now() + Duration::from_secs(timeout.max(1) + 30);
        sdb::read_service(host, sdb, name, deadline)
    })
}

/// Reads the output of named SDB services, all streams over one connection. The answers keep the order of `names`.
pub fn services(host: &str, names: &[String], timeout: u64) -> Result<Vec<String>> {
    if names.is_empty() {
        return Ok(Vec::new());
    }
    // An uninstall reply can be lost after the TV removed the package, so do not repeat it.
    let attempts = if names.iter().any(|name| name.contains("vd_appuninstall")) { 1 } else { SDB_ATTEMPTS };
    sdb_operation(host, timeout, attempts, |sdb| {
        // One connection carries many streams, so the services answer while the others wait.
        let workers = names.len().min(8);
        std::thread::scope(|scope| -> Result<Vec<String>> {
            let threads: Vec<_> = (0..workers)
                .map(|first| {
                    scope.spawn(move || -> Vec<(usize, Result<String>)> {
                        names
                            .iter()
                            .enumerate()
                            .skip(first)
                            .step_by(workers)
                            .map(|(index, name)| {
                                let deadline = Instant::now() + Duration::from_secs(timeout.max(1) + 30);
                                (index, sdb::read_service(host, sdb, name, deadline))
                            })
                            .collect()
                    })
                })
                .collect();
            let mut answers: Vec<Option<Result<String>>> = (0..names.len()).map(|_| None).collect();
            for thread in threads {
                for (index, answer) in thread.join().expect("a service thread does not panic") {
                    answers[index] = Some(answer);
                }
            }
            answers.into_iter().map(|answer| answer.expect("each name is read")).collect()
        })
    })
}

const SDB_ATTEMPTS: u32 = 3;
const SDB_RETRY_DELAY: Duration = Duration::from_millis(400);

fn is_sdb_reset(error: &Error) -> bool {
    let Error::Link(text) = error else {
        return false;
    };
    let text = text.to_ascii_lowercase();
    ["connection reset", "broken pipe", "os error 104", "os error 32"].iter().any(|part| text.contains(part))
}

fn retry_sdb<T>(attempts: u32, delay: Duration, mut attempt: impl FnMut() -> Result<T>) -> Result<T> {
    let attempts = attempts.max(1);
    let mut last = None;
    for index in 0..attempts {
        if index > 0 {
            std::thread::sleep(delay * index);
        }
        match attempt() {
            Ok(value) => return Ok(value),
            Err(error) if is_sdb_reset(&error) && index + 1 < attempts => last = Some(error),
            Err(error) => return Err(error),
        }
    }
    Err(last.expect("at least one attempt"))
}

fn sdb_operation<T>(host: &str, timeout: u64, attempts: u32, mut operation: impl FnMut(&tizenforge_sdb::Sdb) -> Result<T>) -> Result<T> {
    retry_sdb(attempts, SDB_RETRY_DELAY, || {
        let _guard = lock::exclusive()?;
        let sdb = sdb::connect(host, Duration::from_secs(timeout.max(1)))?;
        let result = operation(&sdb);
        sdb::close(sdb);
        result
    })
}

/// Returns whether the TV accepts an SDB connection under the host lock.
pub fn reachable(host: &str, timeout: u64) -> bool {
    let Ok(_guard) = lock::exclusive() else {
        return false;
    };
    match sdb::connect(host, Duration::from_secs(timeout.max(1))) {
        Ok(sdb) => {
            sdb::close(sdb);
            true
        }
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failed(stderr: &str) -> Capture {
        Capture { code: 255, stdout: Vec::new(), stderr: stderr.as_bytes().to_vec(), timed_out: false }
    }

    #[test]
    fn the_transport_hint_names_the_ssh_key_setup() {
        let hint = transport_hint("192.168.64.10", ROOT_LOGIN, &failed("Permission denied (publickey)."));
        assert!(hint.contains("SSH (Root)") && hint.contains("tizenforge setup") && hint.contains("--ssh-key"), "{hint}");
        let refused =
            transport_hint("192.168.64.10", ROOT_LOGIN, &failed("ssh: connect to host 192.168.64.10 port 22: Connection refused"));
        assert!(refused.contains("port 22") && refused.contains("does not answer"));
        assert!(transport_hint("192.168.64.10", ROOT_LOGIN, &failed("")).contains("exit code 255"));
    }

    #[test]
    fn the_user_transport_hint_names_ssh_user() {
        let hint = transport_hint("192.168.64.10", USER_LOGIN, &failed("Permission denied (publickey)."));
        assert!(hint.contains("SSH (User)") && hint.contains("tizenforge setup") && hint.contains("--ssh-key"), "{hint}");
        let refused =
            transport_hint("192.168.64.10", USER_LOGIN, &failed("ssh: connect to host 192.168.64.10 port 2222: Connection refused"));
        assert!(refused.contains("port 2222") && refused.contains("does not answer"), "{refused}");
    }

    #[test]
    fn a_remote_exit_255_is_not_a_transport_error() {
        let capture = Capture { code: 255, stdout: Vec::new(), stderr: b"script failed".to_vec(), timed_out: false };
        assert!(transport_error("192.168.64.10", ROOT_LOGIN, &capture).is_none());
        assert!(transport_error("192.168.64.10", ROOT_LOGIN, &failed("Permission denied (publickey).")).is_some());
        assert!(transport_error("192.168.64.10", USER_LOGIN, &failed("Permission denied (publickey).")).is_some());
        assert!(
            transport_error("192.168.64.10", USER_LOGIN, &failed("ssh: connect to host 192.168.64.10 port 2222: Connection refused"))
                .is_some()
        );
    }

    #[test]
    fn a_changed_host_key_names_the_key_to_remove() {
        let capture = failed("Host key verification failed.");
        let error = |login| ssh_error("192.168.64.10", login, &capture).unwrap().to_string();
        assert!(error(ROOT_LOGIN).contains("ssh-keygen -R '192.168.64.10'"));
        assert!(error(USER_LOGIN).contains("ssh-keygen -R '[192.168.64.10]:2222'"));
    }

    #[test]
    fn a_transient_sdb_reset_is_tried_again() {
        let mut calls = 0;
        let result: Result<()> = retry_sdb(3, Duration::ZERO, || {
            calls += 1;
            if calls < 2 { Err(Error::link("192.0.2.1", "Connection reset by peer (os error 104)")) } else { Ok(()) }
        });
        assert!(result.is_ok());
        assert_eq!(calls, 2);
        let mut calls = 0;
        let result: Result<()> = retry_sdb(3, Duration::ZERO, || {
            calls += 1;
            Err(Error::link("192.0.2.1", "Connection reset by peer (os error 104)"))
        });
        assert!(result.is_err());
        assert_eq!(calls, 3);
        let mut calls = 0;
        let result: Result<()> = retry_sdb(3, Duration::ZERO, || {
            calls += 1;
            Err(Error::message("not a link error"))
        });
        assert!(result.is_err());
        assert_eq!(calls, 1);
        let mut calls = 0;
        let result: Result<()> = retry_sdb(3, Duration::ZERO, || {
            calls += 1;
            Err(Error::link("192.0.2.1", "Connection refused (os error 111)"))
        });
        assert!(result.is_err());
        assert_eq!(calls, 1, "a refused connection is not a transient reset");
    }
}
