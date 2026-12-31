//! Host-side TV session on a Samsung Tizen TV.

/// The host lock for commands that use the TV.
pub mod lock;
mod root;
/// Typed wrappers around the SDB operations used by the session.
pub mod sdb;

pub use root::asset;

use crate::error::{Error, Result, tail_chars};
use crate::paths::SDK_TMP;
use rand_core::{OsRng, RngCore};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Shell snippet that stores the Home application ID in `h`.
pub const READ_HOME_APP: &str = "h=$(vconftool get db/appfw/home_appid | sed -n 's/.*value = \\([^ ]*\\).*/\\1/p')";
/// Transfer chunk size in bytes.
pub const CHUNK: usize = 30 * 1024 * 1024;

const NEEDS_ROOT: &str = "this operation needs root; run the command again with --root";

/// Client for the TV session on one TV address.
#[derive(Clone, Debug)]
pub struct Session {
    host: String,
    root: bool,
}

/// Output of one command in the TV session.
#[derive(Debug)]
pub struct ExecOutput {
    /// Exit code of the command.
    pub code: i32,
    /// Standard output bytes.
    pub stdout: Vec<u8>,
    /// Standard error bytes.
    pub stderr: Vec<u8>,
    /// Reply flags that mark a timeout, truncation or drain timeout.
    pub flags: u32,
}

impl Session {
    /// Creates a client that uses only SDB. It refuses each operation that needs root.
    pub fn new(host: impl Into<String>) -> Session {
        Session { host: host.into(), root: false }
    }

    /// Creates a client that can also use SSH (Root).
    pub fn with_root(host: impl Into<String>) -> Session {
        Session { host: host.into(), root: true }
    }

    fn need_root(&self) -> Result<()> {
        if self.root { Ok(()) } else { Err(Error::message(NEEDS_ROOT)) }
    }

    /// Returns the TV address.
    pub fn host(&self) -> &str {
        &self.host
    }

    /// Runs a shell script and returns its standard output. A nonzero exit code is an error when `check` is true.
    pub fn run(&self, script: &str, timeout: u64, check: bool) -> Result<String> {
        let output = self.execute(script, timeout.min(300), true, root::DEFAULT_IDLE_SECONDS)?;
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        if check && output.code != 0 {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(Error::message(format!("exit {}: {}", output.code, tail_chars(&stderr, 500))));
        }
        Ok(stdout)
    }

    /// Runs a shell script and returns its captured output with the default idle timeout.
    pub fn run_output(&self, script: &str, timeout: u64) -> Result<ExecOutput> {
        self.execute(script, timeout.min(300), true, root::DEFAULT_IDLE_SECONDS)
    }

    /// Runs a command in the TV session and returns its captured output. The timeout is at most 300 s.
    pub fn execute(&self, command: &str, timeout: u64, auto_start: bool, idle: u64) -> Result<ExecOutput> {
        self.need_root()?;
        // Something on the TV can remove the staging folder that the session starts in. Then each child shell writes a
        // getcwd error, and commands that capture 2>&1 get that text in their output.
        let command = format!("pwd -P > /dev/null 2>&1 || cd /\n{command}");
        let _ = (auto_start, idle);
        let output = root::execute(&self.host, &command, timeout.min(300))?;
        Ok(ExecOutput { code: output.code, stdout: output.stdout, stderr: output.stderr, flags: output.flags })
    }

    /// Reads one TV file through the session. The timeout is in seconds.
    pub fn pull_file(&self, remote_path: &str, timeout: u64, auto_start: bool, idle: u64) -> Result<Vec<u8>> {
        self.need_root()?;
        let _ = (auto_start, idle);
        root::pull_file(&self.host, remote_path, timeout)
    }

    /// Writes one file to the TV as root over SSH, with a 120 s timeout.
    pub fn push_file(&self, data: &[u8], remote_path: &str, mode: u32) -> Result<()> {
        self.need_root()?;
        root::push_file(&self.host, data, remote_path, mode, 120)
    }

    /// Copies a remote file to a local path in chunks and checks its SHA-256 digest. Returns the digest.
    pub fn pull(&self, remote: &str, local: &str) -> Result<String> {
        let _guard = lock::exclusive()?;
        let (directory, name) = split_remote(remote);
        let staging = remote_staging(&format!("{SDK_TMP}/.tizenforge-pull"))?;
        let (script, cleanup_command) = pull_commands(directory, name, &staging);
        let cleanup = || {
            let _ = self.run(&cleanup_command, 60, false);
        };
        let output = match self.execute(&script, 280, true, root::DEFAULT_IDLE_SECONDS) {
            Ok(output) if output.code == 0 => output,
            Ok(output) => {
                cleanup();
                let stderr = String::from_utf8_lossy(&output.stderr);
                return Err(Error::message(format!("exit {}: {}", output.code, tail_chars(&stderr, 500))));
            }
            Err(error) => {
                cleanup();
                return Err(error);
            }
        };
        let result = (|| -> Result<String> {
            let mut fields = output.stdout.split(|byte| *byte == 0);
            let field_text = |field: Option<&[u8]>, what: &str| -> Result<String> {
                let field = field.ok_or_else(|| Error::message(format!("unexpected split output for {remote}: missing {what}")))?;
                String::from_utf8(field.to_vec()).map_err(|_| Error::message(format!("unexpected split output for {remote}")))
            };
            let _base = field_text(fields.next(), "base")?;
            let size: u64 = field_text(fields.next(), "size")?
                .trim()
                .parse()
                .map_err(|_| Error::message(format!("unexpected split output for {remote}")))?;
            let digest = field_text(fields.next(), "digest")?;
            if digest.is_empty() || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return Err(Error::message(format!("unexpected split output for {remote}")));
            }
            let parts: Vec<String> = fields
                .filter(|field| !field.is_empty())
                .map(|field| String::from_utf8(field.to_vec()).map_err(|_| Error::message(format!("unexpected split output for {remote}"))))
                .collect::<Result<Vec<String>>>()?;
            let expected_parts = size.div_ceil(CHUNK as u64) as usize;
            if parts.len() != expected_parts {
                return Err(Error::message(format!("unexpected split output for {remote}")));
            }
            let target = Path::new(local);
            let parent = target.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or(Path::new("."));
            let mut temporary = tempfile::Builder::new().prefix(".tizenforge-pull-").tempfile_in(parent)?;
            for part in &parts {
                let data = self.pull_file(part, 120, true, root::DEFAULT_IDLE_SECONDS)?;
                temporary.write_all(&data)?;
            }
            temporary.as_file_mut().sync_all()?;
            let actual = file_digest(temporary.path())?;
            if actual != digest {
                return Err(Error::message(format!("checksum mismatch for {remote}")));
            }
            temporary.persist(target).map_err(|error| Error::Io(error.error))?;
            Ok(digest.clone())
        })();
        cleanup();
        result
    }

    /// Writes data to a remote path and checks its SHA-256 digest for data over the chunk size.
    pub fn push(&self, data: &[u8], remote: &str, mode: u32) -> Result<()> {
        self.need_root()?;
        let _guard = lock::exclusive()?;
        let staged = remote_staging(&format!("{SDK_TMP}/.tizenforge-push"))?;
        let part = format!("{staged}.part");
        let result = (|| -> Result<()> {
            if data.len() <= CHUNK {
                self.push_file(data, &staged, mode)?;
                self.run(&format!("mv {} {}", quote(&staged), quote(remote)), 60, true)?;
                return Ok(());
            }
            for chunk in data.chunks(CHUNK) {
                self.push_file(chunk, &part, mode)?;
                self.run(&format!("cat {} >> {} && rm -f {}", quote(&part), quote(&staged), quote(&part)), 120, true)?;
            }
            let output = self.run(&format!("sha256sum {}", quote(&staged)), 120, true)?;
            let digest = output.split_whitespace().next().unwrap_or("");
            let expected = hex::encode(Sha256::digest(data));
            if digest != expected {
                return Err(Error::message(format!("checksum mismatch for {remote}")));
            }
            self.run(&format!("chmod {:o} {} && mv {} {}", mode, quote(&staged), quote(&staged), quote(remote)), 60, true)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = self.run(&format!("rm -f {} {}", quote(&staged), quote(&part)), 60, false);
        }
        result
    }

    /// Writes data below the SDK staging folder.
    pub fn push_to_sdk_tmp(&self, data: &[u8], remote: &str, mode: u32) -> Result<()> {
        let _guard = lock::exclusive()?;
        push_to_sdk_tmp(&self.host, data, remote, mode)
    }

    /// Reads the output of a named SDB service.
    pub fn sdb_service(&self, name: &str, timeout: u64) -> Result<String> {
        root::service(&self.host, name, timeout)
    }

    /// Reads the output of named SDB services, all streams over one connection.
    pub fn sdb_services(&self, names: &[String], timeout: u64) -> Result<Vec<String>> {
        root::services(&self.host, names, timeout)
    }

    /// Returns whether a command can run in the TV session.
    pub fn has_root(&self) -> Result<bool> {
        if !self.root {
            return Ok(false);
        }
        root::has_root(&self.host)
    }

    /// Returns the metadata of a TV path over SDB `sync:` STAT.
    pub fn stat(&self, remote: &str) -> Result<Option<tizenforge_sdb::SyncStat>> {
        root::sdk_stat(&self.host, remote)
    }

    /// Returns whether a path exists on the TV, read over SDB `sync:` STAT.
    pub fn exists(&self, remote: &str) -> Result<bool> {
        root::sdk_exists(&self.host, remote)
    }

    /// Returns whether each path exists on the TV, read over SDB `sync:` STAT with one connection.
    pub fn exist_many(&self, paths: &[String]) -> Result<Vec<bool>> {
        root::sdk_exist_many(&self.host, paths)
    }

    /// Returns whether the TV accepts a TV session connection.
    pub fn reachable(&self, timeout: u64) -> bool {
        root::reachable(&self.host, timeout)
    }
}

fn push_to_sdk_tmp(host: &str, data: &[u8], remote: &str, mode: u32) -> Result<()> {
    if !remote.starts_with(&format!("{SDK_TMP}/")) {
        return Err(Error::message(format!("{remote} is not below {SDK_TMP}")));
    }
    root::sdk_sync_push(host, data, remote, mode)
}

/// Client for SSH (User) on port 2222. Its shells run as the owner user and have no root.
#[derive(Clone, Debug)]
pub struct UserSession {
    host: String,
}

impl UserSession {
    /// Creates a client for SSH (User).
    pub fn new(host: impl Into<String>) -> UserSession {
        UserSession { host: host.into() }
    }

    /// Returns the TV address.
    pub fn host(&self) -> &str {
        &self.host
    }

    /// Returns whether SSH (User) logs in as the owner user.
    pub fn has_user(&self) -> Result<bool> {
        root::has_user(&self.host)
    }
}

impl Host for UserSession {
    fn host(&self) -> &str {
        &self.host
    }

    fn run(&self, script: &str, timeout: u64, check: bool) -> Result<String> {
        let output = root::user_execute(&self.host, script, timeout.min(300))?;
        if check && output.code != 0 {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(Error::message(format!("exit {}: {}", output.code, tail_chars(&stderr, 500))));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    fn pull(&self, remote: &str, local: &str) -> Result<String> {
        let _guard = lock::exclusive()?;
        let data = root::user_pull_file(&self.host, remote, 280)?;
        fs::write(local, &data)?;
        Ok(hex::encode(Sha256::digest(&data)))
    }

    fn push(&self, data: &[u8], remote: &str, mode: u32) -> Result<()> {
        let _guard = lock::exclusive()?;
        root::user_push_file(&self.host, data, remote, mode, 120)
    }

    fn push_to_sdk_tmp(&self, data: &[u8], remote: &str, mode: u32) -> Result<()> {
        let _guard = lock::exclusive()?;
        push_to_sdk_tmp(&self.host, data, remote, mode)
    }

    fn sdb_service(&self, name: &str, timeout: u64) -> Result<String> {
        root::service(&self.host, name, timeout)
    }

    fn sdb_services(&self, names: &[String], timeout: u64) -> Result<Vec<String>> {
        root::services(&self.host, names, timeout)
    }

    fn has_root(&self) -> Result<bool> {
        Ok(false)
    }

    // SDB needs one connection for all paths, and SSH needs one login for each.
    fn exist_many(&self, paths: &[String]) -> Result<Vec<bool>> {
        root::sdk_exist_many(&self.host, paths)
    }

    fn list(&self, folder: &str) -> Result<Vec<String>> {
        root::sdk_list(&self.host, folder)
    }

    fn reachable(&self, timeout: u64) -> bool {
        root::reachable(&self.host, timeout)
    }
}

/// TV operations used by the commands and the state code.
pub trait Host {
    /// Returns the TV address when the host knows it.
    fn host(&self) -> &str {
        ""
    }
    /// Runs a shell script. A nonzero exit code is an error when `check` is true.
    fn run(&self, script: &str, timeout: u64, check: bool) -> Result<String>;
    /// Copies a remote file to a local path and returns its digest.
    fn pull(&self, remote: &str, local: &str) -> Result<String>;
    /// Writes data to a remote path with a mode.
    fn push(&self, data: &[u8], remote: &str, mode: u32) -> Result<()>;
    /// Writes data below the SDK staging folder.
    fn push_to_sdk_tmp(&self, data: &[u8], remote: &str, mode: u32) -> Result<()>;
    /// Reads the output of a named SDB service.
    fn sdb_service(&self, name: &str, timeout: u64) -> Result<String>;
    /// Reads the output of named SDB services. An SDB host uses one connection for all of them.
    fn sdb_services(&self, names: &[String], timeout: u64) -> Result<Vec<String>> {
        names.iter().map(|name| self.sdb_service(name, timeout)).collect()
    }
    /// Returns whether a command can run in the TV session.
    fn has_root(&self) -> Result<bool>;
    /// Reads the output of a command on the TV through SSH (Root).
    fn read(&self, script: &str) -> Result<String> {
        self.run(script, 30, true)
    }
    /// Returns whether a path exists on the TV.
    fn exists(&self, remote: &str) -> Result<bool> {
        Ok(self.read(&format!("[ -e {} ] && echo yes || echo no", quote(remote)))?.trim() == "yes")
    }
    /// Returns the size of a TV file in bytes.
    fn size(&self, remote: &str) -> Result<Option<u64>> {
        let output = self.read(&format!("wc -c < {} 2>/dev/null || true", quote(remote)))?;
        Ok(output.trim().parse().ok())
    }
    /// Returns whether each path exists on the TV.
    fn exist_many(&self, paths: &[String]) -> Result<Vec<bool>> {
        paths.iter().map(|path| self.exists(path)).collect()
    }
    /// Returns the names in a TV folder.
    fn list(&self, folder: &str) -> Result<Vec<String>> {
        Ok(self.read(&format!("ls -A {}", quote(folder)))?.lines().map(str::to_string).collect())
    }
    /// Returns whether the TV accepts a TV session connection.
    fn reachable(&self, timeout: u64) -> bool;
}

impl Host for Session {
    fn host(&self) -> &str {
        &self.host
    }

    fn run(&self, script: &str, timeout: u64, check: bool) -> Result<String> {
        Session::run(self, script, timeout, check)
    }

    fn pull(&self, remote: &str, local: &str) -> Result<String> {
        Session::pull(self, remote, local)
    }

    fn push(&self, data: &[u8], remote: &str, mode: u32) -> Result<()> {
        Session::push(self, data, remote, mode)
    }

    fn push_to_sdk_tmp(&self, data: &[u8], remote: &str, mode: u32) -> Result<()> {
        Session::push_to_sdk_tmp(self, data, remote, mode)
    }

    fn sdb_service(&self, name: &str, timeout: u64) -> Result<String> {
        Session::sdb_service(self, name, timeout)
    }

    fn sdb_services(&self, names: &[String], timeout: u64) -> Result<Vec<String>> {
        Session::sdb_services(self, names, timeout)
    }

    fn has_root(&self) -> Result<bool> {
        Session::has_root(self)
    }

    fn exists(&self, remote: &str) -> Result<bool> {
        Session::exists(self, remote)
    }

    fn size(&self, remote: &str) -> Result<Option<u64>> {
        Ok(Session::stat(self, remote)?.map(|stat| u64::from(stat.size)))
    }

    fn exist_many(&self, paths: &[String]) -> Result<Vec<bool>> {
        Session::exist_many(self, paths)
    }

    fn list(&self, folder: &str) -> Result<Vec<String>> {
        root::sdk_list(&self.host, folder)
    }

    fn reachable(&self, timeout: u64) -> bool {
        Session::reachable(self, timeout)
    }
}

/// Waits until `port` of `host` accepts a TCP connection.
pub(crate) fn wait_port(host: &str, port: u16, wait: Duration) -> Result<()> {
    let address = (host, port)
        .to_socket_addrs()
        .ok()
        .and_then(|mut addresses| addresses.next())
        .ok_or_else(|| Error::message(format!("{host} is not an address")))?;
    let deadline = Instant::now() + wait;
    loop {
        match TcpStream::connect_timeout(&address, Duration::from_secs(2)) {
            Ok(_) => return Ok(()),
            Err(error) if Instant::now() >= deadline => {
                return Err(Error::message(format!("port {port} of {host} does not answer: {error}")));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(500)),
        }
    }
}

/// Returns a shell-safe form of a string.
pub fn quote(value: &str) -> String {
    if !value.is_empty()
        && !value.starts_with('-')
        && value.chars().all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '@' | '%' | '+' | '=' | ':' | ',' | '.' | '/' | '-'))
    {
        return value.to_string();
    }
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn split_remote(remote: &str) -> (&str, &str) {
    match remote.rfind('/') {
        Some(0) => ("/", &remote[1..]),
        Some(index) => (&remote[..index], &remote[index + 1..]),
        None => ("", remote),
    }
}

fn remote_staging(prefix: &str) -> Result<String> {
    let mut random = [0u8; 8];
    OsRng.try_fill_bytes(&mut random).map_err(|error| Error::message(format!("random: {error}")))?;
    let nanosecond = SystemTime::now().duration_since(UNIX_EPOCH).map(|duration| duration.subsec_nanos()).unwrap_or(0);
    Ok(format!("{prefix}-{}-{nanosecond}-{}", std::process::id(), hex::encode(random)))
}

fn pull_commands(directory: &str, name: &str, staging: &str) -> (String, String) {
    let cd = if directory.is_empty() { "." } else { directory };
    let source = format!("./{name}");
    let prefix = format!("{staging}/{name}.part.");
    let qstaging = quote(staging);
    let qsource = quote(&source);
    let qprefix = quote(&prefix);
    let script = format!(
        "cd {} && rm -rf {} && mkdir -p {} && if [ -s {} ]; then split -b {} -d -a 3 {} {} || exit 1; fi; base=$(pwd -P) && printf '%s\\0%s\\0%s\\0' \"$base\" \"$(stat -c %s {})\" \"$(sha256sum < {} | cut -d' ' -f1)\" && if [ -s {} ]; then printf '%s\\0' {}*; fi",
        quote(cd),
        qstaging,
        qstaging,
        qsource,
        CHUNK,
        qsource,
        qprefix,
        qsource,
        qsource,
        qsource,
        qprefix
    );
    let cleanup = format!("rm -rf {}", quote(staging));
    (script, cleanup)
}

/// Returns the lowercase SHA-256 digest of a file.
pub fn file_digest(path: impl AsRef<Path>) -> Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    Ok(hex::encode(hasher.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_quotes_safe_and_unsafe_words() {
        assert_eq!(quote("/tmp/a-1.bin"), "/tmp/a-1.bin");
        assert_eq!(quote("a b"), "'a b'");
        assert_eq!(quote("it's"), "'it'\\''s'");
        assert_eq!(quote(""), "''");
        assert_eq!(quote("-rf"), "'-rf'");
    }

    #[test]
    fn pull_handles_dash_prefixed_names_with_a_real_shell() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("-x"), b"hello").unwrap();
        let work = tempfile::tempdir().unwrap();
        let staging = work.path().join("staging");
        let (script, cleanup) = pull_commands("", "-x", &staging.to_string_lossy());
        let output = std::process::Command::new("/bin/sh").arg("-c").arg(&script).current_dir(dir.path()).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let fields: Vec<String> = output
            .stdout
            .split(|byte| *byte == 0)
            .filter(|field| !field.is_empty())
            .map(|field| String::from_utf8_lossy(field).into_owned())
            .collect();
        assert_eq!(fields[0], dir.path().to_string_lossy());
        assert_eq!(fields[1], "5");
        assert_eq!(fields[2], "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824");
        assert_eq!(fields[3], format!("{}/-x.part.000", staging.display()));
        assert!(!dir.path().join("-x.part.000").exists());
        let status = std::process::Command::new("/bin/sh").arg("-c").arg(&cleanup).current_dir(dir.path()).status().unwrap();
        assert!(status.success());
        assert!(dir.path().join("-x").exists());
        assert!(!staging.exists());
    }

    #[test]
    fn remote_paths_split_like_posix_paths() {
        assert_eq!(split_remote("/tmp/a"), ("/tmp", "a"));
        assert_eq!(split_remote("/a"), ("/", "a"));
        assert_eq!(split_remote("a"), ("", "a"));
    }

    #[test]
    fn a_file_digest_is_lowercase_sha256() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data");
        fs::write(&path, b"abc").unwrap();
        assert_eq!(file_digest(&path).unwrap(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
}
