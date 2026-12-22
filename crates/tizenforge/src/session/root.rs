use crate::error::{Error, Result};
use crate::paths::SDK_TMP;
use crate::session::SdkOutput;
use crate::session::lock;
use crate::session::quote;
use crate::session::sdb::{self, StreamIo};
use rand_core::{OsRng, RngCore};
use serde::Serialize;
use serde_json::Value;
use std::fs;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tizenforge_root_core::bootstrap::staging::valid_package_name;
use tizenforge_root_core::bootstrap::{Runtime, archive_host_deps, archive_host_runtime_config, build_package};
use tizenforge_root_core::session::{
    EXEC_REPLY_HEADER_BYTES, EXEC_REQUEST_HEADER_BYTES, KEY_BYTES, MAX_COMMAND_LEN, MAX_IDLE_SECONDS, MAX_PATH_LEN, MAX_PORT,
    MAX_TIMEOUT_SECONDS, MIN_IDLE_SECONDS, MIN_PORT, MIN_TIMEOUT_SECONDS, OP_PING, OP_STOP, PING_REPLY_BYTES, PULL_REPLY_HEADER_BYTES,
    PULL_REQUEST_HEADER_BYTES, PullReplyHeader, exec_header, parse_exec_reply_header, parse_ping_reply, parse_pull_reply_header,
    pull_header, simple_request,
};
use tizenforge_sdb::{Sdb, SdbStream, capture, dotnet_gate_refused};

/// Default idle timeout of the TV session in seconds.
pub const DEFAULT_IDLE_SECONDS: u64 = 900;

/// The state of one running TV session.
#[derive(Clone, Debug)]
pub struct SessionInfo {
    /// Loopback port of the session daemon.
    pub port: u16,
    /// Per-session 32-byte key.
    pub key: [u8; 32],
    /// Lowercase hex form of the key.
    pub key_hex: String,
    /// Staging directory on the TV.
    pub dir: String,
    /// Idle timeout in seconds.
    pub idle: u64,
    /// Start time in Unix seconds.
    pub started: u64,
}

/// Raw output of one session command.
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

struct Active {
    sdb: Sdb,
    stream: SdbStream,
    session: SessionInfo,
}

fn random_bytes<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0u8; N];
    OsRng.try_fill_bytes(&mut bytes).map_err(|error| Error::message(format!("random: {error}")))?;
    Ok(bytes)
}

fn cache_dir() -> Result<PathBuf> {
    let path = crate::paths::cache_root().join("tv-sdb");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&path)
        .or_else(|error| if error.kind() == std::io::ErrorKind::AlreadyExists { Ok(()) } else { Err(error) })?;
    Ok(path)
}

fn session_state_path(host: &str) -> Result<PathBuf> {
    Ok(cache_dir()?.join(format!("session-{}.json", crate::paths::safe_name(host))))
}

fn parse_session_info(text: &str) -> Option<SessionInfo> {
    let value: Value = serde_json::from_str(text).ok()?;
    let object = value.as_object()?;
    let port = object.get("port")?.as_u64()?;
    if !(u64::from(MIN_PORT)..=u64::from(MAX_PORT)).contains(&port) {
        return None;
    }
    let key_hex = object.get("key")?.as_str()?;
    if key_hex.len() != KEY_BYTES * 2 {
        return None;
    }
    let key: [u8; KEY_BYTES] = hex::decode(key_hex).ok()?.try_into().ok()?;
    let dir = object.get("dir").and_then(Value::as_str).unwrap_or("").to_string();
    let idle = object.get("idle").and_then(Value::as_u64).unwrap_or(DEFAULT_IDLE_SECONDS);
    let started = object.get("started").and_then(Value::as_u64).unwrap_or(0);
    Some(SessionInfo { port: port as u16, key, key_hex: key_hex.to_string(), dir, idle, started })
}

/// Loads the saved session for a host from the cache.
pub fn load_session(host: &str) -> Option<SessionInfo> {
    let path = session_state_path(host).ok()?;
    let text = fs::read_to_string(path).ok()?;
    parse_session_info(&text)
}

#[derive(Serialize)]
struct SavedSession<'a> {
    host: &'a str,
    port: u16,
    key: &'a str,
    dir: &'a str,
    idle: u64,
    started: u64,
}

/// Saves the session for a host to the cache with mode 0600.
pub fn save_session(host: &str, session: &SessionInfo) -> Result<()> {
    let path = session_state_path(host)?;
    let parent = path.parent().ok_or_else(|| Error::message("session cache path has no parent"))?;
    let saved =
        SavedSession { host, port: session.port, key: &session.key_hex, dir: &session.dir, idle: session.idle, started: session.started };
    let mut text = serde_json::to_string_pretty(&saved).map_err(|error| Error::message(error.to_string()))?;
    text.push('\n');
    let mut file = tempfile::Builder::new().prefix(".session-").tempfile_in(parent)?;
    fs::set_permissions(file.path(), fs::Permissions::from_mode(0o600))?;
    file.write_all(text.as_bytes())?;
    file.as_file_mut().sync_all()?;
    file.persist(&path).map_err(|error| Error::Io(error.error))?;
    Ok(())
}

/// Removes the saved session for a host and ignores a missing file.
pub fn clear_session(host: &str) -> Result<()> {
    let path = session_state_path(host)?;
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(Error::Io(error)),
    }
}

mod embedded {
    include!(concat!(env!("OUT_DIR"), "/payload.rs"));
}

/// The folder in `TIZENFORGE_PAYLOAD_DIR` comes first, then the files in the binary.
pub fn payload(name: &str) -> Result<Vec<u8>> {
    // The unit tests run without the Nix package, so they get the name as the content.
    if cfg!(test) {
        return Ok(name.as_bytes().to_vec());
    }
    if let Some(directory) = std::env::var_os("TIZENFORGE_PAYLOAD_DIR").filter(|value| !value.is_empty()) {
        let path = Path::new(&directory).join(name);
        return fs::read(&path).map_err(|error| Error::message(format!("missing payload {}: {error}", path.display())));
    }
    if let Some((_, data)) = embedded::EMBEDDED.iter().find(|(file, _)| *file == name) {
        return Ok(data.to_vec());
    }
    Err(Error::message("this tizenforge has no root payload; use the release binary or the Nix package, or set TIZENFORGE_PAYLOAD_DIR"))
}

fn ping_unlocked(host: &str, session: &SessionInfo, timeout: u64) -> Result<()> {
    let sdb = sdb::connect(host, Duration::from_secs(timeout))?;
    let result = (|| -> Result<()> {
        let stream = sdb::open_stream(host, &sdb, &format!("tcp:{}", session.port))?;
        let deadline = Instant::now() + Duration::from_secs(timeout);
        let mut io = StreamIo::new(&stream, host, deadline);
        io.write_all(&simple_request(&session.key, &OP_PING))?;
        let reply = io.read_exact(PING_REPLY_BYTES)?;
        let Ok(reply) = <[u8; PING_REPLY_BYTES]>::try_from(reply) else {
            return Err(Error::link(host, "Unexpected session ping reply length"));
        };
        let reply = parse_ping_reply(&reply).map_err(|error| Error::link(host, format!("Unexpected session ping reply: {error}")))?;
        if reply.uid != 0 {
            return Err(Error::link(host, format!("Unexpected session ping reply: uid={}", reply.uid)));
        }
        Ok(())
    })();
    sdb::close(sdb);
    result
}

fn stop_unlocked(host: &str, session: &SessionInfo, timeout: u64) {
    let Ok(sdb) = sdb::connect(host, Duration::from_secs(timeout)) else {
        return;
    };
    let _ = (|| -> Result<()> {
        let stream = sdb::open_stream(host, &sdb, &format!("tcp:{}", session.port))?;
        let deadline = Instant::now() + Duration::from_secs(timeout);
        let mut io = StreamIo::new(&stream, host, deadline);
        io.write_all(&simple_request(&session.key, &OP_STOP))?;
        let _ = io.read_exact(4)?;
        Ok(())
    })();
    sdb::close(sdb);
}

fn trace(message: impl AsRef<str>) {
    if std::env::var_os("TIZENFORGE_TRACE").is_some() {
        eprintln!("tizenforge: {}", message.as_ref());
    }
}

fn detect_runtime_unlocked(host: &str) -> Result<Runtime> {
    let sdb = sdb::connect(host, Duration::from_secs(15))?;
    let result = (|| -> Result<Runtime> {
        let timeout = Duration::from_secs(15);
        let probe = capture::run(&sdb, crate::runtime::LIST_RUNTIMES, timeout).map_err(|error| Error::link(host, error))?;
        let output = String::from_utf8_lossy(&probe.output).into_owned();
        if probe.code == 0 {
            return crate::runtime::parse_listing(&output).ok_or_else(|| {
                Error::message(format!(
                    "the TV has no supported .NET runtime for the archive host: {}",
                    crate::error::tail_chars(output.trim(), 500)
                ))
            });
        }
        if probe.code != 255 || !output.contains(crate::runtime::LIST_FAILURE) {
            return Err(Error::message(format!(
                "cannot determine the .NET runtime on the TV: dotnet --list-runtimes exited {}: {}",
                probe.code,
                crate::error::tail_chars(output.trim(), 500)
            )));
        }
        let fallback = capture::run(&sdb, crate::runtime::FALLBACK_PROBE, timeout).map_err(|error| Error::link(host, error))?;
        let output = String::from_utf8_lossy(&fallback.output);
        if fallback.code != 0 {
            return Err(Error::message(format!(
                "cannot determine the .NET runtime on the TV: fallback exited {}: {}",
                fallback.code,
                crate::error::tail_chars(output.trim(), 500)
            )));
        }
        crate::runtime::parse_fallback(&output).ok_or_else(|| {
            Error::message(format!(
                "the TV has no supported .NET runtime for the archive host: {}",
                crate::error::tail_chars(output.trim(), 500)
            ))
        })
    })();
    sdb::close(sdb);
    result
}

fn cleanup_stage(host: &str, directory: &str, job: &str) {
    let Ok(client) = sdb::connect(host, Duration::from_secs(15)) else {
        return;
    };
    let command = format!("rm -rf {} {SDK_TMP}/on-demand/{job}.tar.gz {SDK_TMP}/on-demand/{job}.tar.gz.signature", quote(directory));
    let _ = sdb::execute_sdk(host, &client, &command);
    sdb::close(client);
}

fn cleanup_old_session(host: &str, directory: &str) {
    let prefix = format!("{SDK_TMP}/");
    let Some(name) = directory.strip_prefix(&prefix) else {
        return;
    };
    if !valid_package_name(name) {
        return;
    }
    cleanup_stage(host, directory, name);
}

fn remote_file(sdb: &Sdb, path: &str) -> Option<String> {
    let command = format!("cat {}", quote(path));
    let capture = capture::run(sdb, &command, Duration::from_secs(5)).ok()?;
    if capture.code != 0 {
        return None;
    }
    Some(String::from_utf8_lossy(&capture.output).into_owned())
}

fn stage_logs(host: &str, directory: &str) -> String {
    let Ok(sdb) = sdb::connect(host, Duration::from_secs(5)) else {
        return String::new();
    };
    let mut logs = String::new();
    for name in ["bootstrap.log", "launcher.log", "session.log"] {
        let path = format!("{directory}/{name}");
        if let Some(text) = remote_file(&sdb, &path)
            && !text.trim().is_empty()
        {
            logs.push_str(&format!("{name}: {}\n", crate::error::tail_chars(text.trim(), 2000)));
        }
    }
    sdb::close(sdb);
    logs
}

fn start_unlocked(host: &str, idle: u64) -> Result<SessionInfo> {
    if !(MIN_IDLE_SECONDS..=MAX_IDLE_SECONDS).contains(&idle) {
        return Err(Error::message("idle timeout must be 10–86400 seconds"));
    }
    let began = Instant::now();
    trace("session: detecting the .NET runtime");
    let runtime = detect_runtime_unlocked(host)?;
    trace(format!("session: runtime {runtime:?} ({} ms)", began.elapsed().as_millis()));
    let job = format!("archive-root-{}", hex::encode(random_bytes::<8>()?));
    let directory = format!("{SDK_TMP}/{job}");
    let port = 22000 + (u32::from_le_bytes(random_bytes::<4>()?) % 4000) as u16;
    let key = random_bytes::<KEY_BYTES>()?;
    let key_hex = hex::encode(key);
    let launch = format!(
        "D={directory}\n\
         if ! mkdir \"$D/run.once\" 2>/dev/null; then exit 0; fi\n\
         (cd \"$D\" && nohup /usr/bin/dotnet TizenForge.Loader.dll --library libtizenforge_root_session.so -- \"$D\" {port} {idle} < /dev/null > \"$D/session.log\" 2>&1 &)\n\
         exit 0\n"
    );
    let built = build_package(launch.as_bytes()).map_err(|error| Error::message(error.to_string()))?;
    let files = vec![
        ("TizenForge.Loader.dll".to_string(), payload("TizenForge.Loader.dll")?, 0o644),
        ("TizenForge.Loader.deps.json".to_string(), archive_host_deps(runtime), 0o644),
        ("TizenForge.Loader.runtimeconfig.json".to_string(), archive_host_runtime_config(runtime).to_vec(), 0o644),
        ("libtfloader.so".to_string(), payload("libtfloader.so")?, 0o644),
        ("res/app/libtizenforge_root_archive.so".to_string(), payload("res/app/libtizenforge_root_archive.so")?, 0o644),
        ("res/app/libtizenforge_root_session.so".to_string(), payload("res/app/libtizenforge_root_session.so")?, 0o644),
        ("public.pem".to_string(), built.public_pem, 0o644),
        ("passwd".to_string(), built.passwd, 0o644),
        ("session.key".to_string(), key.to_vec(), 0o600),
    ];
    trace(format!("session: staging {directory}"));
    let client = sdb::connect(host, Duration::from_secs(15))?;
    let push_result = (|| -> Result<()> {
        sdb::execute_sdk(host, &client, &format!("mkdir -p {directory}/res/app {directory} {SDK_TMP}/on-demand"))?;
        for (name, data, mode) in &files {
            sdb::sync_push(host, &client, data, &format!("{directory}/{name}"), *mode)?;
        }
        sdb::sync_push(host, &client, &built.archive, &format!("{SDK_TMP}/on-demand/{job}.tar.gz"), 0o644)?;
        sdb::sync_push(host, &client, &built.signature, &format!("{SDK_TMP}/on-demand/{job}.tar.gz.signature"), 0o644)?;
        Ok(())
    })();
    sdb::close(client);
    if let Err(error) = push_result {
        cleanup_stage(host, &directory, &job);
        return Err(error);
    }
    trace(format!("session: staged in {} ms", began.elapsed().as_millis()));
    let client = match sdb::connect(host, Duration::from_secs(30)) {
        Ok(client) => client,
        Err(error) => {
            cleanup_stage(host, &directory, &job);
            return Err(error);
        }
    };
    trace("session: launching the bootstrap host");
    let launch_command = format!(
        "cd {directory} && /usr/bin/dotnet TizenForge.Loader.dll --library libtizenforge_root_archive.so -- {job} >bootstrap.log 2>&1"
    );
    let launch_result = sdb::execute_sdk_output(host, &client, &launch_command, Duration::from_secs(30));
    sdb::close(client);
    let launch_output = match launch_result {
        Ok(output) => output,
        Err(error) => {
            cleanup_stage(host, &directory, &job);
            return Err(error);
        }
    };
    if dotnet_gate_refused(&launch_output) {
        cleanup_stage(host, &directory, &job);
        return Err(Error::message("the TV refuses .NET appinstall"));
    }
    if !launch_output.is_empty() {
        trace(format!("session: bootstrap output: {}", String::from_utf8_lossy(&launch_output)));
    }
    trace(format!("session: bootstrap returned after {} ms", began.elapsed().as_millis()));
    let started = SystemTime::now().duration_since(UNIX_EPOCH).map(|duration| duration.as_secs()).unwrap_or(0);
    let session = SessionInfo { port, key, key_hex, dir: directory, idle, started };
    let deadline = Instant::now() + Duration::from_secs(25);
    let mut last_error = String::new();
    let mut attempts = 0u32;
    while Instant::now() < deadline {
        attempts += 1;
        match ping_unlocked(host, &session, 5) {
            Ok(_) => {
                trace(format!("session: ready after {} attempts, {} ms", attempts, began.elapsed().as_millis()));
                if let Err(error) = save_session(host, &session) {
                    stop_unlocked(host, &session, 5);
                    cleanup_stage(host, &session.dir, &job);
                    return Err(error);
                }
                return Ok(session);
            }
            Err(error) => {
                last_error = error.to_string();
                trace(format!("session: ping attempt {attempts} failed: {last_error}"));
                std::thread::sleep(Duration::from_millis(150));
            }
        }
    }
    let logs = stage_logs(host, &session.dir);
    if std::env::var_os("TIZENFORGE_KEEP_STAGE").is_none() {
        cleanup_stage(host, &session.dir, &job);
    }
    let detail = if logs.is_empty() { String::new() } else { format!("; logs:\n{logs}") };
    Err(Error::message(format!("tizenforge-root-session did not start ({job}); last error: {last_error}{detail}")))
}

fn open_tcp(host: &str, timeout: u64, port: u16) -> Result<(Sdb, SdbStream)> {
    let sdb = sdb::connect(host, Duration::from_secs(timeout))?;
    match sdb.open_stream(&format!("tcp:{port}")) {
        Ok(stream) => Ok((sdb, stream)),
        Err(error) => {
            sdb::close(sdb);
            Err(Error::link(host, error))
        }
    }
}

fn connect_session_unlocked(host: &str, timeout: u64, auto_start: bool, idle: u64) -> Result<Active> {
    if let Some(existing) = load_session(host) {
        let result = match ping_unlocked(host, &existing, timeout) {
            Ok(()) => match open_tcp(host, timeout, existing.port) {
                Ok(active) => Ok(active),
                Err(error) => {
                    stop_unlocked(host, &existing, 5);
                    Err(error)
                }
            },
            Err(error) => Err(error),
        };
        match result {
            Ok((sdb, stream)) => return Ok(Active { sdb, stream, session: existing }),
            Err(error) => {
                let _ = clear_session(host);
                cleanup_old_session(host, &existing.dir);
                if !auto_start {
                    return Err(error);
                }
            }
        }
    } else if !auto_start {
        return Err(Error::link(host, "No active TV session"));
    }
    let session = start_unlocked(host, idle)?;
    match open_tcp(host, timeout, session.port) {
        Ok((sdb, stream)) => Ok(Active { sdb, stream, session }),
        Err(error) => {
            let _ = clear_session(host);
            stop_unlocked(host, &session, 5);
            cleanup_old_session(host, &session.dir);
            Err(error)
        }
    }
}

/// Starts or reuses the TV session and runs one command.
pub fn execute(host: &str, command: &str, timeout: u64, auto_start: bool, idle: u64) -> Result<ExecOutput> {
    if !(u64::from(MIN_TIMEOUT_SECONDS)..=u64::from(MAX_TIMEOUT_SECONDS)).contains(&timeout) {
        return Err(Error::message("timeout must be 1–300"));
    }
    let command_bytes = command.as_bytes();
    if command_bytes.len() > MAX_COMMAND_LEN || command_bytes.contains(&0) {
        return Err(Error::message("command must be NUL-free and <= 64 KiB"));
    }
    let _guard = lock::exclusive()?;
    let active = connect_session_unlocked(host, timeout + 20, auto_start, idle)?;
    let Active { sdb, stream, session } = active;
    let result = (|| -> Result<ExecOutput> {
        let deadline = Instant::now() + Duration::from_secs(std::cmp::max(90, timeout + 50));
        let mut io = StreamIo::new(&stream, host, deadline);
        let mut frame = Vec::with_capacity(EXEC_REQUEST_HEADER_BYTES + command_bytes.len());
        let header =
            exec_header(&session.key, timeout as u32, command_bytes.len() as u32).map_err(|error| Error::message(error.to_string()))?;
        frame.extend_from_slice(&header);
        frame.extend_from_slice(command_bytes);
        io.write_all(&frame)?;
        let header = io.read_exact(EXEC_REPLY_HEADER_BYTES)?;
        let Ok(header) = <[u8; EXEC_REPLY_HEADER_BYTES]>::try_from(header) else {
            return Err(Error::link(host, "Invalid session response header length"));
        };
        let header = parse_exec_reply_header(&header).map_err(|error| Error::link(host, format!("Invalid session response: {error}")))?;
        if header.uid != 0 {
            return Err(Error::link(host, format!("Invalid session response: uid={}", header.uid)));
        }
        let stdout = io.read_exact(header.stdout_len as usize)?;
        let stderr = io.read_exact(header.stderr_len as usize)?;
        Ok(ExecOutput { code: header.code, stdout, stderr, flags: header.flags })
    })();
    drop(stream);
    sdb::close(sdb);
    result
}

/// Starts or reuses the TV session and reads one absolute file path.
pub fn pull_file(host: &str, remote_path: &str, timeout: u64, auto_start: bool, idle: u64) -> Result<Vec<u8>> {
    let path_bytes = remote_path.as_bytes();
    if path_bytes.is_empty() || path_bytes.len() > MAX_PATH_LEN || path_bytes.contains(&0) || !remote_path.starts_with('/') {
        return Err(Error::message("remote_path must be an absolute NUL-free path <= 4096 bytes"));
    }
    let _guard = lock::exclusive()?;
    let active = connect_session_unlocked(host, timeout + 20, auto_start, idle)?;
    let Active { sdb, stream, session } = active;
    let result = (|| -> Result<Vec<u8>> {
        let deadline = Instant::now() + Duration::from_secs(std::cmp::max(90, timeout + 50));
        let mut io = StreamIo::new(&stream, host, deadline);
        let mut frame = Vec::with_capacity(PULL_REQUEST_HEADER_BYTES + path_bytes.len());
        let header = pull_header(&session.key, path_bytes.len() as u32).map_err(|error| Error::message(error.to_string()))?;
        frame.extend_from_slice(&header);
        frame.extend_from_slice(path_bytes);
        io.write_all(&frame)?;
        let header = io.read_exact(PULL_REPLY_HEADER_BYTES)?;
        let Ok(header) = <[u8; PULL_REPLY_HEADER_BYTES]>::try_from(header) else {
            return Err(Error::link(host, "Invalid pull header length"));
        };
        match parse_pull_reply_header(&header).map_err(|error| Error::link(host, format!("Invalid pull header: {error}")))? {
            PullReplyHeader::File { size } => io.read_exact(size as usize),
            PullReplyHeader::Error { message_len } => {
                let message = io.read_exact(message_len as usize)?;
                let preview_len = (message_len as usize).min(4096);
                let preview = String::from_utf8_lossy(&message[..preview_len]);
                let suffix = if message_len as usize > preview_len { "..." } else { "" };
                Err(Error::link(host, format!("TV pull failed: {preview}{suffix}")))
            }
        }
    })();
    drop(stream);
    sdb::close(sdb);
    result
}

/// Stops the root session of a host and forgets it. Returns the staging folder of the session.
pub fn stop(host: &str) -> Result<Option<String>> {
    let _guard = lock::exclusive()?;
    let Some(session) = load_session(host) else {
        return Ok(None);
    };
    stop_unlocked(host, &session, 5);
    clear_session(host)?;
    Ok(Some(session.dir))
}

/// Pushes data to a TV path under the host lock.
pub fn push_file(host: &str, data: &[u8], remote_path: &str, mode: u32, timeout: u64) -> Result<()> {
    let _guard = lock::exclusive()?;
    let sdb = sdb::connect(host, Duration::from_secs(timeout))?;
    let result = sdb::sync_push(host, &sdb, data, remote_path, mode);
    sdb::close(sdb);
    result
}

/// Reads output from a named SDB service under the host lock.
pub fn service(host: &str, name: &str, timeout: u64) -> Result<String> {
    let _guard = lock::exclusive()?;
    let sdb = sdb::connect(host, Duration::from_secs(timeout))?;
    let deadline = Instant::now() + Duration::from_secs(std::cmp::max(90, timeout + 30));
    let result = sdb::read_service(host, &sdb, name, deadline);
    sdb::close(sdb);
    result
}

/// Runs one command through the SDK path under the host lock.
pub fn run_sdk(host: &str, command: &str, timeout: u64) -> Result<()> {
    let _guard = lock::exclusive()?;
    let sdb = sdb::connect(host, Duration::from_secs(timeout))?;
    let result = sdb::execute_sdk_timeout(host, &sdb, command, Duration::from_secs(timeout));
    sdb::close(sdb);
    result
}

/// Runs one command as the SDK user and captures its output under the host lock.
pub fn run_sdk_output(host: &str, command: &str, timeout: u64) -> Result<SdkOutput> {
    let _guard = lock::exclusive()?;
    let sdb = sdb::connect(host, Duration::from_secs(timeout))?;
    // A newline at the end hides the exit code from the capture.
    let result = capture::run(&sdb, command.trim_end(), Duration::from_secs(timeout))
        .map(|capture| SdkOutput { output: String::from_utf8_lossy(&capture.output).into_owned(), code: capture.code })
        .map_err(|error| Error::link(host, error));
    sdb::close(sdb);
    result
}

/// Returns whether the TV accepts an SDB connection under the host lock.
pub fn reachable(host: &str, timeout: u64) -> bool {
    let Ok(_guard) = lock::exclusive() else {
        return false;
    };
    match sdb::connect(host, Duration::from_secs(timeout)) {
        Ok(sdb) => {
            sdb::close(sdb);
            true
        }
        Err(error) => {
            trace(format!("the SDB connection failed: {error}"));
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key_hex() -> String {
        (0u8..32).map(|value| format!("{value:02x}")).collect()
    }

    #[test]
    fn a_session_file_round_trips_the_expected_fields() {
        let text = format!(r#"{{"host":"192.0.2.1","port":23000,"key":"{}","dir":"/tmp/x","idle":900,"started":123}}"#, key_hex());
        let info = parse_session_info(&text).unwrap();
        assert_eq!(info.port, 23000);
        assert_eq!(info.key[0], 0);
        assert_eq!(info.key[31], 31);
        assert_eq!(info.dir, "/tmp/x");
        assert_eq!(info.idle, 900);
        assert_eq!(info.started, 123);
    }

    #[test]
    fn an_invalid_session_file_is_rejected() {
        let valid_key = key_hex();
        for text in [
            format!(r#"{{"port":80,"key":"{valid_key}"}}"#),
            r#"{"port":23000,"key":"abcd"}"#.to_string(),
            format!(r#"{{"port":23000,"key":"{}"}}"#, "zz".repeat(32)),
            r#"["not","an","object"]"#.to_string(),
        ] {
            assert!(parse_session_info(&text).is_none(), "{text}");
        }
    }

    #[test]
    fn a_session_file_defaults_the_optional_fields() {
        let text = format!(r#"{{"port":23000,"key":"{}"}}"#, key_hex());
        let info = parse_session_info(&text).unwrap();
        assert_eq!(info.dir, "");
        assert_eq!(info.idle, DEFAULT_IDLE_SECONDS);
        assert_eq!(info.started, 0);
    }

    #[test]
    fn stale_session_cleanup_ignores_other_paths() {
        cleanup_old_session("192.0.2.1", "/tmp/not-archive-root");
        cleanup_old_session("192.0.2.1", "/home/owner/share/tmp/sdk_tools/archive-root-0123456789abcdef/..");
    }

    #[test]
    fn the_host_name_is_safe_for_a_file_name() {
        assert_eq!(crate::paths::safe_name("192.0.2.10"), "192.0.2.10");
        assert_eq!(crate::paths::safe_name("tv:1/2"), "tv%3A1%2F2");
        assert_eq!(crate::paths::safe_name(""), "~empty");
        assert_eq!(crate::paths::safe_name(".."), "~..");
        assert_ne!(crate::paths::safe_name("tv:1"), crate::paths::safe_name("tv/1"));
    }
}
