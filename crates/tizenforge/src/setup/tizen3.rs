//! Tizen 3 setup, checks and teardown.
//!
//! Tizen 3 cannot install a TPK as the owner user. The CLI therefore builds a
//! root chain through the SDB `appcmd` owner shell first and then runs the
//! signed `tizen-3-host` flow of [`setup-plan.json`]. Root jobs run the package
//! manager and copy the SSH keys.

use super::check::{self, Finding, Status};
use super::manifest::{self, manifest};
use super::record::{self, Change, Record, State, StepRecord};
use super::source;
use super::tv;
use super::{Options, manifest::Package};
use crate::error::{Error, Result, tail_chars};
use crate::paths::{PARSER_DB, SDK_TMP};
use crate::session::{Host, Session, asset, file_digest, lock, quote as q, sdb};
use rand_core::{OsRng, RngCore};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tizenforge_root_tizen3::{APPCMD_PREFIX, AssetFile, Config, Tizen3, Transport};
use tizenforge_sdb::SdbStreamEvent;
use tizenforge_setup_plan::{
    Action, Autostart, DeviceInfo, Flow, PackageFact, Plan, Resolution, Step, TrustedKeys, condition_holds, installed_satisfies, resolve,
    select_flow, verify_envelope_bytes,
};

pub const FLOW_ID: &str = "tizen-3-host";
const SETUP_PLAN: &[u8] = include_bytes!("../../../../setup-plan.json");
const ROOT_SERVICE_LIBRARY: &str = "libtizenforge_root_service.so";
const ROOT_HOST_BINARY: &str = "tfhost";
const MIN_FREE_BYTES: u64 = 256 << 20;
const SSH_ROOT_PACKAGE: &str = "ssh-root";
const TIZEN3_HOME: &str = "/opt/usr/home/owner";

/// True when the text of `/etc/os-release` names Tizen 3.
pub fn is_tizen3_text(text: &str) -> bool {
    os_release_version(text).is_some_and(|version| is_tizen3_version(&version))
        || text.lines().any(|line| line.trim().starts_with("PRETTY_NAME=") && line.contains("Tizen 3"))
}

/// Returns the `VERSION_ID` value of `/etc/os-release`.
pub fn os_release_version(text: &str) -> Option<String> {
    text.lines()
        .find_map(|line| {
            let (key, value) = line.split_once('=')?;
            (key.trim() == "VERSION_ID").then(|| value.trim().trim_matches('"').trim().to_string())
        })
        .filter(|version| !version.is_empty())
}

/// Returns the major version number of a dotted Tizen version.
pub fn major_version(version: &str) -> Option<u32> {
    version.trim().trim_matches('"').split('.').next()?.trim().parse().ok()
}

/// True for Tizen 3 versions.
pub fn is_tizen3_version(version: &str) -> bool {
    major_version(version) == Some(3)
}

/// Maps a `uname -m` value to the architecture name of the setup plan.
pub fn normalize_arch(arch: &str) -> String {
    match arch.trim() {
        "armv7l" | "armv7" | "armv8l" | "arm" => "armv7".into(),
        "aarch64" | "arm64" => "aarch64".into(),
        other => other.into(),
    }
}

/// Detects Tizen 3 over SDB. A failed read is false, so Tizen 4+ keeps its flow.
pub fn is_tizen3(address: &str) -> bool {
    let session = Session::new(address);
    if let Ok(text) = session.sdb_service("shell:0 cat /etc/os-release 2>/dev/null", 30)
        && (os_release_version(&text).is_some() || text.contains("Tizen"))
    {
        return is_tizen3_text(&text);
    }
    if let Ok(client) = client(address)
        && let Ok(output) = client.shell("cat /etc/os-release 2>/dev/null")
        && (os_release_version(&output.output).is_some() || output.output.contains("Tizen"))
    {
        return is_tizen3_text(&output.output);
    }
    false
}

/// The shell transport over one SDB connection for each `appcmd` command.
struct SdbAppcmd {
    host: String,
}

impl SdbAppcmd {
    fn new(host: impl Into<String>) -> SdbAppcmd {
        SdbAppcmd { host: host.into() }
    }

    fn command(&self, command: &str, timeout: Duration) -> std::result::Result<String, String> {
        let _guard = lock::exclusive().map_err(|error| error.to_string())?;
        let sdb = sdb::connect(&self.host, Duration::from_secs(10)).map_err(|error| error.to_string())?;
        let service = format!("{APPCMD_PREFIX}{command}");
        let result = (|| {
            let stream = sdb.open_stream(&service).map_err(|error| format!("cannot open the SDB appcmd stream: {error}"))?;
            let deadline = Instant::now() + timeout;
            let mut raw = Vec::new();
            loop {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    if exitcode_digits(&raw) {
                        return Ok(String::from_utf8_lossy(&raw).into_owned());
                    }
                    return Err(format!("appcmd command timed out after {} ms", timeout.as_millis()));
                }
                match stream.next_event(remaining).map_err(|error| format!("SDB appcmd stream error: {error}"))? {
                    Some(SdbStreamEvent::Data(data)) => {
                        raw.extend_from_slice(&data);
                        if exitcode_line(&raw) {
                            break;
                        }
                    }
                    Some(SdbStreamEvent::Closed) => break,
                    None => {
                        if exitcode_digits(&raw) {
                            break;
                        }
                    }
                }
            }
            Ok(String::from_utf8_lossy(&raw).into_owned())
        })();
        sdb::close(sdb);
        result
    }
}

impl Transport for SdbAppcmd {
    fn appcmd(&self, command: &str, timeout: Duration) -> std::result::Result<String, String> {
        self.command(command, timeout)
    }
}

fn exitcode_suffix(raw: &[u8]) -> Option<(bool, bool)> {
    let text = String::from_utf8_lossy(raw);
    let index = text.rfind("appcmd_exitcode:")?;
    let suffix = &text[index + "appcmd_exitcode:".len()..];
    let trimmed = suffix.trim_matches(|ch: char| ch.is_whitespace() || ch == '\0');
    let digits = !trimmed.is_empty() && trimmed.strip_prefix('-').unwrap_or(trimmed).bytes().all(|byte| byte.is_ascii_digit());
    let line = digits && suffix.contains('\n');
    Some((digits, line))
}

fn exitcode_digits(raw: &[u8]) -> bool {
    exitcode_suffix(raw).is_some_and(|(digits, _)| digits)
}

fn exitcode_line(raw: &[u8]) -> bool {
    exitcode_suffix(raw).is_some_and(|(_, line)| line)
}

/// Returns a Tizen 3 client with the CLI SDB `appcmd` transport.
pub fn client(address: &str) -> std::result::Result<Tizen3, String> {
    let config = Config { service_timeout: Some(Duration::from_secs(45)), ..Config::new(address, crate::session::sdb::SDB_PORT) };
    Ok(Tizen3::with_transport(SdbAppcmd::new(address), config))
}

/// A `Host` over root jobs for the installed Tizen 3 root chain.
pub struct RootHost {
    address: String,
    client: Tizen3,
}

impl RootHost {
    pub fn new(address: &str) -> Result<RootHost> {
        Ok(RootHost { address: address.to_string(), client: client(address).map_err(Error::message)? })
    }
}

impl Host for RootHost {
    fn host(&self) -> &str {
        &self.address
    }

    fn run(&self, script: &str, timeout: u64, check: bool) -> Result<String> {
        let output = self
            .client
            .job_timeout(script, Duration::from_secs(timeout.max(1)))
            .map_err(|error| Error::message(format!("the Tizen 3 root job failed: {error}")))?;
        if check && output.code != 0 {
            return Err(Error::message(format!("exit {}: {}", output.code, tail_chars(output.output.trim(), 500))));
        }
        Ok(output.output)
    }

    fn pull(&self, remote: &str, local: &str) -> Result<String> {
        let data = self.client.pull(remote, None).map_err(Error::message)?;
        std::fs::write(local, &data)?;
        Ok(hex::encode(<sha2::Sha256 as sha2::Digest>::digest(&data)))
    }

    fn push(&self, data: &[u8], remote: &str, mode: u32) -> Result<()> {
        self.client.push(data, remote, Some(mode)).map(drop).map_err(Error::message)
    }

    fn push_to_sdk_tmp(&self, data: &[u8], remote: &str, mode: u32) -> Result<()> {
        if !remote.starts_with(&format!("{SDK_TMP}/")) {
            return Err(Error::message(format!("{remote} is not below {SDK_TMP}")));
        }
        Host::push(self, data, remote, mode)
    }

    fn sdb_service(&self, name: &str, timeout: u64) -> Result<String> {
        Session::new(self.address.clone()).sdb_service(name, timeout)
    }

    fn has_root(&self) -> Result<bool> {
        self.client.rootd_pid().map(|pid| pid.is_some()).map_err(Error::message)
    }

    fn exists(&self, remote: &str) -> Result<bool> {
        self.client.exists(remote).map_err(Error::message)
    }

    fn size(&self, remote: &str) -> Result<Option<u64>> {
        Ok(self.client.stat(remote).map_err(Error::message)?.map(|stat| stat.size))
    }

    fn list(&self, folder: &str) -> Result<Vec<String>> {
        self.client.list(folder).map_err(Error::message)
    }

    fn reachable(&self, timeout: u64) -> bool {
        Session::new(self.address.clone()).reachable(timeout)
    }
}

fn parse_package_map(text: &str) -> BTreeMap<String, String> {
    text.lines()
        .filter_map(|line| line.trim().split_once('|'))
        .filter(|(id, _)| id.trim().starts_with("io.github.tizenforge.") && crate::validate::valid_id(id.trim()))
        .map(|(id, version)| (id.trim().to_string(), version.trim().to_string()))
        .collect()
}

/// Reads the installed TizenForge packages. The owner shell can read the database on some images;
/// otherwise the root job reads it.
fn query_packages(client: &Tizen3) -> Result<BTreeMap<String, String>> {
    let query = "select package||'|'||package_version from package_info where package like 'io.github.tizenforge.%'";
    let command = format!("sqlite3 -readonly {} {} 2>/dev/null; echo __tizenforge_rc=$?", q(PARSER_DB), q(query));
    if let Ok(output) = client.shell(&command)
        && output.output.lines().any(|line| line.trim() == "__tizenforge_rc=0")
    {
        return Ok(parse_package_map(&output.output));
    }
    if client.rootd_pid().ok().flatten().is_some() {
        let job = client
            .job_timeout(&format!("sqlite3 -readonly {} {}", q(PARSER_DB), q(query)), Duration::from_secs(20))
            .map_err(Error::message)?;
        if job.code == 0 {
            return Ok(parse_package_map(&job.output));
        }
        return Err(Error::message(format!("the package database is not readable: {}", tail_chars(job.output.trim(), 200))));
    }
    Err(Error::message("the package database needs root on Tizen 3"))
}

fn free_bytes(client: &Tizen3) -> Option<u64> {
    let output = client.shell("df -k /opt/usr 2>/dev/null | tail -n 1 | awk '{print $4}'").ok()?;
    let value: u64 = output.output.trim().parse().ok()?;
    Some(value.saturating_mul(1024))
}

fn read_tv_info(client: &Tizen3) -> tv::TvInfo {
    let mut info = client.shell(tv::INFO_SCRIPT).map(|output| tv::parse_info(&output.output)).unwrap_or_default();
    if info.tizen.is_empty()
        && let Ok(output) = client.shell("cat /etc/os-release 2>/dev/null")
        && let Some(version) = os_release_version(&output.output)
    {
        info.tizen = version;
    }
    info
}

fn read_arch(client: &Tizen3) -> String {
    client.shell("uname -m 2>/dev/null").map(|output| normalize_arch(&output.output)).unwrap_or_default()
}

/// Returns the checks of a Tizen 3 TV. The root checks stay unchecked before the root setup.
pub fn checks(address: &str, root_requested: bool) -> Vec<Finding> {
    match client(address) {
        Ok(client) => checks_with_client(address, &client, root_requested),
        Err(error) => vec![Finding { name: "Commands", status: Status::Failed, text: error }],
    }
}

fn upload_result(text: &str, data: &str, remote: &str) -> Finding {
    match text.trim().strip_prefix(data).map(str::trim) {
        Some("gone") => Finding { name: "Upload", status: Status::Passed, text: "appcmd push works".into() },
        Some(_) => Finding { name: "Upload", status: Status::Warning, text: format!("the TV did not delete the test file {remote}") },
        None => Finding { name: "Upload", status: Status::Failed, text: "a file did not arrive unchanged".into() },
    }
}

fn upload_check(client: &Tizen3) -> Finding {
    let mut random = [0u8; 16];
    OsRng.fill_bytes(&mut random);
    let data = hex::encode(random);
    let remote = format!("/tmp/tizenforge-check-{}", &data[..8]);
    let result = (|| -> std::result::Result<String, String> {
        client.push(data.as_bytes(), &remote, Some(0o644))?;
        let output = client.shell(&format!("cat {0} 2>/dev/null; rm -f {0}; [ -e {0} ] || echo ' gone'", q(&remote)))?;
        Ok(output.output)
    })();
    match result {
        Ok(text) => upload_result(&text, &data, &remote),
        Err(error) => Finding { name: "Upload", status: Status::Failed, text: error },
    }
}

fn checks_with_client(address: &str, client: &Tizen3, root_requested: bool) -> Vec<Finding> {
    let mut findings = Vec::new();
    match client.shell("echo tizenforge-$((40 + 2))") {
        Ok(output) if output.output.trim() == "tizenforge-42" => {
            findings.push(Finding { name: "Commands", status: Status::Passed, text: "appcmd answers".into() })
        }
        Ok(output) if output.output.contains("tizenforge-42") => {
            findings.push(Finding { name: "Commands", status: Status::Passed, text: "appcmd answers".into() })
        }
        Ok(output) => findings.push(Finding {
            name: "Commands",
            status: Status::Failed,
            text: format!("the TV gives no output for a command: {}", tail_chars(output.output.trim(), 200)),
        }),
        Err(error) => findings.push(Finding { name: "Commands", status: Status::Failed, text: error }),
    }
    if findings[0].status == Status::Failed {
        return findings;
    }
    findings.push(upload_check(client));
    let info = read_tv_info(client);
    let tv_finding = if info.tizen.is_empty() {
        Finding { name: "TV", status: Status::Warning, text: "the TV does not tell its Tizen version".into() }
    } else if !is_tizen3_version(&info.tizen) {
        Finding {
            name: "TV",
            status: Status::Failed,
            text: format!("Tizen {} is not Tizen 3; use `tizenforge setup` for this TV", info.tizen),
        }
    } else {
        let mut text = format!("Tizen {}", info.tizen);
        if !info.firmware.is_empty() {
            text.push_str(&format!(", firmware {}", info.firmware));
        }
        if !info.build.is_empty() {
            text.push_str(&format!(", build {}", info.build));
        }
        Finding { name: "TV", status: Status::Passed, text }
    };
    findings.push(tv_finding);
    findings.push(match free_bytes(client) {
        Some(free) if free >= MIN_FREE_BYTES => Finding { name: "Space", status: Status::Passed, text: format!("{} MB free", free >> 20) },
        Some(free) => Finding {
            name: "Space",
            status: Status::Failed,
            text: format!("{} MB are free, and {} MB are necessary", free >> 20, MIN_FREE_BYTES >> 20),
        },
        None => Finding { name: "Space", status: Status::Warning, text: "the TV does not tell its free space".into() },
    });
    let chain = client.status();
    let rootd_pid = chain.as_ref().ok().and_then(|status| status.rootd_pid);
    match &chain {
        Ok(status) if status.rootd_pid.is_some() => {
            let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs());
            let service = status.root_service.as_ref();
            let ready = service.is_some_and(|service| service.uid == Some(0) && service.socket && service.fresh(now, 45));
            if ready {
                let pid = service.and_then(|service| service.pid).unwrap_or(0);
                findings.push(Finding {
                    name: "TFR1",
                    status: Status::Passed,
                    text: format!("the TFR1 root service is active (pid {pid})"),
                });
            } else {
                findings.push(Finding {
                    name: "TFR1",
                    status: Status::Warning,
                    text: "rootd runs, but the TFR1 root service is not ready".into(),
                });
            }
            let root_text = if ready {
                format!("the Tizen 3 root chain is active (rootd pid {})", status.rootd_pid.unwrap_or(0))
            } else {
                format!("rootd runs (pid {})", status.rootd_pid.unwrap_or(0))
            };
            if root_requested {
                let session = Session::with_root(address.to_string());
                match session.has_root() {
                    Ok(true) => findings.push(Finding { name: "Root", status: Status::Passed, text: "SSH (Root) works".into() }),
                    Ok(false) => findings.push(Finding {
                        name: "Root",
                        status: Status::Failed,
                        text: "the Tizen 3 root chain runs, but SSH (Root) did not log in".into(),
                    }),
                    Err(error) => findings.push(Finding { name: "Root", status: Status::Failed, text: error.to_string() }),
                }
            } else {
                findings.push(Finding { name: "Root", status: Status::Passed, text: root_text });
            }
        }
        Ok(status) => {
            findings.push(Finding {
                name: "TFR1",
                status: Status::NotChecked,
                text: "the root chain is not set up; run `tizenforge setup`".into(),
            });
            findings.push(Finding {
                name: "Root",
                status: if root_requested { Status::Failed } else { Status::NotChecked },
                text: if root_requested {
                    format!("TizenForge root is not set up ({}). Run `tizenforge setup`", status.unit_state)
                } else {
                    "not set up; run `tizenforge setup`".into()
                },
            });
        }
        Err(error) => {
            findings.push(Finding { name: "TFR1", status: Status::NotChecked, text: format!("cannot read the root chain state: {error}") });
            findings.push(Finding {
                name: "Root",
                status: if root_requested { Status::Failed } else { Status::NotChecked },
                text: error.clone(),
            });
        }
    }
    findings.push(match query_packages(client) {
        Ok(packages) => {
            Finding { name: "Installed", status: Status::Passed, text: super::ui::count(packages.len() as u64, "TizenForge package") }
        }
        Err(_) if rootd_pid.is_none() => {
            Finding { name: "Installed", status: Status::NotChecked, text: "the package database needs root on Tizen 3".into() }
        }
        Err(error) => Finding { name: "Installed", status: Status::Failed, text: error.to_string() },
    });
    findings.push(Finding { name: "Probe", status: Status::NotChecked, text: "Tizen 3 uses the native host, not the probe app".into() });
    findings
}

pub fn is_feature_name(name: &str) -> bool {
    ["ssh-root", "python3", "strace", "tizen3-ssh-root"].contains(&name)
}

fn feature_selection(options: &Options) -> Result<Option<Vec<String>>> {
    match &options.optional {
        None => Ok(None),
        Some(names) if names.is_empty() => Ok(None),
        Some(names) => {
            for name in names {
                if !is_feature_name(name) {
                    return Err(Error::usage(format!(
                        "{name} is not available in the Tizen 3 setup plan; Tizen 3 installs SSH (Root), Python 3 and strace"
                    )));
                }
            }
            Ok(Some(vec!["tizen3-ssh-root".into()]))
        }
    }
}

fn device_info(client: &Tizen3) -> DeviceInfo {
    let info = read_tv_info(client);
    let installed = query_packages(client).unwrap_or_default();
    DeviceInfo {
        model: info.model,
        tizen_version: if info.tizen.is_empty() { "3.0.0".into() } else { info.tizen },
        firmware: info.firmware,
        architecture: read_arch(client),
        developer_mode: true,
        sdb_connected: true,
        certificates_ok: true,
        free_bytes: free_bytes(client).unwrap_or(0),
        home_app: None,
        installed_packages: installed,
        capabilities: BTreeSet::new(),
        probe_ok: false,
    }
}

fn print_plan_header(plan: &Plan, key_id: &str, flow: &Flow) {
    println!("Setup plan {} from {} ({}).", plan.plan_version, plan.publisher, key_id);
    println!("Flow: {}", flow.title);
}

fn active_steps<'a>(flow: &'a Flow, resolution: &Resolution, device: &DeviceInfo) -> Result<Vec<&'a Step>> {
    let mut steps = Vec::new();
    for step in &flow.steps {
        let active = match &step.when {
            None => true,
            Some(condition) => condition_holds(condition, resolution, device).map_err(|error| Error::message(error.to_string()))?,
        };
        if active {
            steps.push(step);
        }
    }
    Ok(steps)
}

/// True when the last recorded Tizen 3 setup step completed.
pub fn record_complete(record: &Record) -> bool {
    record.steps.last().is_some_and(|entry| entry.state == State::Done)
}

struct Executor<'a> {
    address: &'a str,
    client: &'a Tizen3,
    options: &'a Options,
    plan: &'a Plan,
    keys: &'a [PathBuf],
    chain_installed: bool,
}

struct StepOutcome {
    change: Option<Change>,
    check: String,
}

impl Executor<'_> {
    fn fact(&self, name: &str) -> Result<&PackageFact> {
        self.plan.package(name).ok_or_else(|| Error::message(format!("the setup plan has no package {name}")))
    }

    fn installed_version(&self, id: &str) -> Result<Option<String>> {
        let query = format!("select package_version from package_info where package={}", crate::install::sql_literal(id));
        let job = self
            .client
            .job_timeout(&format!("sqlite3 -readonly {} {}", q(PARSER_DB), q(&query)), Duration::from_secs(20))
            .map_err(Error::message)?;
        if job.code != 0 {
            return Err(Error::message(format!("cannot read the installed version of {id}: {}", tail_chars(job.output.trim(), 200))));
        }
        Ok(job.output.lines().map(str::trim).find(|line| !line.is_empty()).map(str::to_string))
    }

    fn install_chain(&mut self) -> Result<String> {
        let tfhost = asset(ROOT_HOST_BINARY)?;
        let library = asset(ROOT_SERVICE_LIBRARY)?;
        let assets =
            [AssetFile::new(ROOT_HOST_BINARY, tfhost).with_mode(0o755), AssetFile::new(ROOT_SERVICE_LIBRARY, library).with_mode(0o644)];
        println!("  Staging the root helper with SDB appcmd and starting TFR1…");
        let report = self.client.install_root_chain(&assets).map_err(Error::message)?;
        for warning in &report.warnings {
            println!("  {} {warning}", super::ui::warning());
        }
        if report.service_ready == Some(false) {
            return Err(Error::message("the TFR1 root service did not start. Read /opt/usr/home/owner/rootinject.log on the TV"));
        }
        self.chain_installed = true;
        Ok(format!("the root chain is active (rootd pid {}, unit {}, {} hook(s))", report.rootd_pid, report.unit_state, report.hooks.len()))
    }

    fn host_only(&mut self, operation: &str, parameters: &serde_json::Map<String, Value>) -> Result<StepOutcome> {
        let check =
            match operation {
                "sdb-appcmd" | "install-systemd-user-unit" | "jpmsd-rootd" | "start-tfr1" | "bind-readonly-vfs" => {
                    if !self.chain_installed { self.install_chain()? } else { format!("{operation} done with the root chain") }
                }
                "copy-ssh-keys" => {
                    let name = parameters.get("package").and_then(Value::as_str).unwrap_or(SSH_ROOT_PACKAGE);
                    let package = manifest::find(name)?;
                    let file = tizen3_authorized_keys(&package.id);
                    if self.keys.is_empty() {
                        return Err(Error::message("no SSH public key was chosen for SSH (Root)"));
                    }
                    copy_keys(self.client, package, self.keys)?;
                    return Ok(StepOutcome { change: Some(Change::Keys { file }), check: "the public keys are in authorized_keys".into() });
                }
                other => return Err(Error::message(format!("the setup plan uses the unknown host operation {other}"))),
            };
        Ok(StepOutcome { change: None, check })
    }

    fn install_package(&mut self, name: &str, autostart: Autostart) -> Result<StepOutcome> {
        let fact = self.fact(name)?.clone();
        let package = manifest::find(name)?;
        if package.id != fact.id {
            return Err(Error::message(format!("the setup plan names {} for {name}, but the manifest names {}", fact.id, package.id)));
        }
        let installed = self.installed_version(&fact.id)?;
        if installed.as_deref().is_some_and(|version| installed_satisfies(version, &fact.version)) {
            if autostart == Autostart::On {
                let host = RootHost::new(self.address)?;
                crate::install::enable_boot_services(&host, &fact.id)?;
            }
            let version = installed.unwrap_or_else(|| fact.version.clone());
            return Ok(StepOutcome { change: None, check: format!("Version {version} is already on the TV") });
        }
        let owner = &manifest().owner;
        let path = self.options.sources.obtain(owner, package)?;
        let (id, _) = crate::install::package_ids(&path)?;
        if id != fact.id {
            return Err(Error::message(format!("{} has the package {id}, not {}", path.display(), fact.id)));
        }
        let version = source::tpk_version(&path)?;
        let default_source =
            self.options.sources.folder.is_none() && !self.options.sources.from_source && !self.options.sources.flakes.contains_key(name);
        if default_source {
            let digest = file_digest(&path)?;
            if digest != fact.sha256 {
                return Err(Error::message(format!(
                    "the SHA-256 of {} is {digest}, but the signed setup plan gives {}",
                    path.display(),
                    fact.sha256
                )));
            }
        }
        let data = crate::install::signed_bytes(&path, None)?;
        let remote = format!("/tmp/tizenforge-{}.tpk", fact.id);
        println!("  Uploading {} {} to the TV…", package.title, version);
        self.client.push(&data, &remote, Some(0o644)).map_err(Error::message)?;
        let script = format!(
            "/usr/bin/pkgcmd -i -t tpk -p {0} < /dev/null 2>&1; rc=$?; rm -f {0}; echo tizenforge-pkgcmd-rc=$rc; exit $rc",
            q(&remote)
        );
        let job = self.client.job_timeout(&script, Duration::from_secs(330)).map_err(Error::message)?;
        if job.code != 0 {
            return Err(Error::message(format!("pkgcmd could not install {}: {}", fact.id, tail_chars(job.output.trim(), 300))));
        }
        let after = self.installed_version(&fact.id)?;
        if !after.as_deref().is_some_and(|installed| installed_satisfies(installed, &fact.version)) {
            return Err(Error::message(format!(
                "pkgcmd reported success, but {} is not in the package database: {}",
                fact.id,
                tail_chars(job.output.trim(), 300)
            )));
        }
        if autostart == Autostart::On {
            let host = RootHost::new(self.address)?;
            crate::install::enable_boot_services(&host, &fact.id)?;
        }
        let change = Change::Package { id: fact.id.clone(), version: after.clone().unwrap_or(version), previous: installed };
        Ok(StepOutcome { change: Some(change), check: format!("Version {} is installed", after.unwrap_or_default()) })
    }

    fn verify_package(&self, name: &str) -> Result<StepOutcome> {
        let fact = self.fact(name)?;
        let version = self.installed_version(&fact.id)?.ok_or_else(|| Error::message(format!("{} is not installed on the TV", fact.id)))?;
        if !installed_satisfies(&version, &fact.version) {
            return Err(Error::message(format!(
                "{} is version {version}, and the signed setup plan needs {} or later",
                fact.id, fact.version
            )));
        }
        Ok(StepOutcome { change: None, check: format!("Version {version}") })
    }

    fn start_service(&self, name: &str, service: Option<&str>) -> Result<StepOutcome> {
        let fact = self.fact(name)?;
        let service = service.map_or_else(|| format!("{}.service", fact.id), str::to_string);
        let script = format!(
            "for i in $(seq 20); do out=$(app_launcher -s {0} 2>&1); echo \"$out\"; echo \"$out\" | grep -qE 'successfully launched|already running|result: running' && exit 0; sleep 1; done; exit 1",
            q(&service)
        );
        let job = self.client.job_timeout(&script, Duration::from_secs(60)).map_err(Error::message)?;
        if job.code != 0 {
            return Err(Error::message(format!("the service {service} did not start: {}", tail_chars(job.output.trim(), 300))));
        }
        Ok(StepOutcome { change: None, check: format!("{service} runs") })
    }

    fn verify_service(
        &self,
        name: &str,
        service: Option<&str>,
        port: Option<u16>,
        login: Option<&str>,
        timeout: u64,
    ) -> Result<StepOutcome> {
        let fact = self.fact(name)?;
        let service_name = service.map_or_else(|| format!("{}.service", fact.id), str::to_string);
        let port = port.unwrap_or(22);
        let timeout = Duration::from_secs(timeout.max(1));
        crate::session::wait_port(self.address, port, timeout)?;
        if login == Some("root") {
            let session = Session::with_root(self.address.to_string());
            let deadline = Instant::now() + timeout;
            loop {
                match session.has_root() {
                    Ok(true) => break,
                    Ok(false) if Instant::now() >= deadline => {
                        return Err(Error::message(format!(
                            "port {port} of {} answers, but SSH (Root) did not log in with the copied keys",
                            self.address
                        )));
                    }
                    Err(error) if Instant::now() >= deadline => {
                        return Err(Error::message(format!("port {port} of {} answers, but SSH (Root) failed: {error}", self.address)));
                    }
                    _ => std::thread::sleep(Duration::from_millis(500)),
                }
            }
            Ok(StepOutcome { change: None, check: format!("{service_name} runs and SSH (Root) logs in on port {port}") })
        } else {
            Ok(StepOutcome { change: None, check: format!("{service_name} answers on port {port}") })
        }
    }

    fn execute(&mut self, step: &Step) -> Result<StepOutcome> {
        match &step.action {
            Action::Preflight { .. } => Ok(StepOutcome { change: None, check: "the preflight checks passed".into() }),
            Action::HostOnly { operation, parameters, .. } => self.host_only(operation, parameters),
            Action::InstallPackage { package, autostart } => self.install_package(package, *autostart),
            Action::VerifyPackage { package } => self.verify_package(package),
            Action::StartService { package, service } => self.start_service(package, service.as_deref()),
            Action::VerifyService { package, service, port, login, timeout_seconds } => {
                self.verify_service(package, service.as_deref(), *port, login.as_deref(), *timeout_seconds)
            }
            Action::VerifyRootService { timeout_seconds } => {
                let ready = self.client.wait_root_service(Duration::from_secs((*timeout_seconds).max(1))).map_err(Error::message)?;
                if !ready {
                    return Err(Error::message("the TFR1 root service did not become ready"));
                }
                Ok(StepOutcome { change: None, check: "the TFR1 root service is ready".into() })
            }
            Action::Wait { seconds, .. } => {
                std::thread::sleep(Duration::from_secs(*seconds));
                Ok(StepOutcome { change: None, check: "waited".into() })
            }
            Action::LaunchApp { .. }
            | Action::RequireRestart { .. }
            | Action::SetHome { .. }
            | Action::VerifyHome { .. }
            | Action::UserAction { .. } => {
                Err(Error::message(format!("the Tizen 3 setup flow does not support the action {}", step.action.type_name())))
            }
        }
    }
}

fn tizen3_authorized_keys(package: &str) -> String {
    format!("{TIZEN3_HOME}/apps_rw/{package}/data/authorized_keys")
}

fn copy_keys(client: &Tizen3, package: &Package, keys: &[PathBuf]) -> Result<()> {
    let lines = crate::bootstrap::public_key_lines(keys)?;
    if lines.is_empty() {
        return Err(Error::message("no SSH public key found in the selected files"));
    }
    let file = tizen3_authorized_keys(&package.id);
    let dir = format!("{TIZEN3_HOME}/apps_rw/{}/data", package.id);
    let stage = format!("/tmp/tizenforge-authorized_keys-{}", package.id);
    let mut text = lines.join("\n");
    text.push('\n');
    client.push(text.as_bytes(), &stage, Some(0o600)).map_err(Error::message)?;
    let script = format!(
        "dir={dir}\nfile={file}\nstage={stage}\nmkdir -p \"$dir\" || exit 1\ntouch \"$file\" || exit 1\ncat \"$file\" \"$stage\" | awk 'NF && !seen[$0]++' > \"$file.tmp\" || exit 1\nmv \"$file.tmp\" \"$file\" || exit 1\nrm -f \"$stage\"\nchown owner:users \"$file\" && chmod 600 \"$file\" && chsmack -a User::Pkg::{id} \"$file\"",
        dir = q(&dir),
        file = q(&file),
        stage = q(&stage),
        id = package.id
    );
    let job = client.job_timeout(&script, Duration::from_secs(60)).map_err(Error::message)?;
    if job.code != 0 {
        return Err(Error::message(format!("cannot copy the SSH keys to {file}: {}", tail_chars(job.output.trim(), 300))));
    }
    Ok(())
}

/// Runs the signed `tizen-3-host` setup flow.
pub fn setup(address: String, options: &Options) -> Result<i32> {
    if options.no_root {
        return Err(Error::usage("Tizen 3 setup always uses root; --no-root is not supported on Tizen 3"));
    }
    let selection = feature_selection(options)?;
    if options.dry_run {
        let device = DeviceInfo { tizen_version: "3.0.0".into(), architecture: "armv7".into(), ..Default::default() };
        let trusted = TrustedKeys::tizenforge_developer();
        let verified = verify_envelope_bytes(SETUP_PLAN, &trusted)
            .map_err(|error| Error::message(format!("the embedded setup plan is not valid: {error}")))?;
        let plan = verified.plan();
        let flow = select_flow(plan, &device).map_err(|error| Error::message(error.to_string()))?;
        if flow.id != FLOW_ID {
            return Err(Error::message(format!("the signed setup plan gives flow {} for Tizen 3", flow.id)));
        }
        let resolution = resolve(plan, flow, &device, selection.as_deref()).map_err(|error| Error::message(error.to_string()))?;
        println!("Preview for the TV at {address}. This changes nothing.");
        println!();
        print_plan_header(plan, verified.key_id(), flow);
        println!("Setup first builds the Tizen 3 root chain, then it does these steps:");
        for (number, step) in active_steps(flow, &resolution, &device)?.iter().enumerate() {
            println!("  {}. {}", number + 1, step.title);
        }
        println!();
        println!("Packages:");
        for name in &resolution.needed_packages {
            if let Some(fact) = plan.package(name) {
                println!("  - {} {} from {}", name, fact.version, fact.source.description());
            }
        }
        println!();
        println!("To start, run the same command without --dry-run.");
        println!("Setup saves its progress in {}", record::path(&address).display());
        return Ok(0);
    }
    let session = Session::new(address.clone());
    super::check_link(&address, &session)?;
    let client = client(&address).map_err(Error::message)?;
    println!();
    println!("Checking the Tizen 3 TV");
    let findings = checks_with_client(&address, &client, false);
    let mut record = Record::load(&address)?.unwrap_or_default();
    record.flow = Some(FLOW_ID.into());
    if let Err(error) = check::require(&findings) {
        record.push(StepRecord {
            step: "preflight".into(),
            state: State::Failed,
            time: record::now(),
            release: None,
            change: None,
            check: None,
            error: Some(error.to_string()),
        });
        record.save(&address)?;
        check::print(&findings);
        return Err(error);
    }
    check::print(&findings);
    println!();
    crate::config::save_host(&address)?;
    let device = device_info(&client);
    let trusted = TrustedKeys::tizenforge_developer();
    let verified = verify_envelope_bytes(SETUP_PLAN, &trusted)
        .map_err(|error| Error::message(format!("the embedded setup plan is not valid: {error}")))?;
    let plan = verified.plan();
    let flow = select_flow(plan, &device).map_err(|error| Error::message(error.to_string()))?;
    if flow.id != FLOW_ID {
        return Err(Error::message(format!(
            "the signed setup plan gives flow {} for Tizen {} on {}",
            flow.id, device.tizen_version, device.architecture
        )));
    }
    let resolution = resolve(plan, flow, &device, selection.as_deref()).map_err(|error| Error::message(error.to_string()))?;
    let steps = active_steps(flow, &resolution, &device)?;
    println!();
    print_plan_header(plan, verified.key_id(), flow);
    println!("Setup will do these steps:");
    for (number, step) in steps.iter().enumerate() {
        println!("  {}. {}", number + 1, step.title);
    }
    println!();
    let copy_keys_step =
        steps.iter().any(|step| matches!(&step.action, Action::HostOnly { operation, .. } if operation == "copy-ssh-keys"));
    let keys =
        if copy_keys_step { crate::bootstrap::choose_public_keys(options.ssh_keys.as_deref(), "root", !options.yes)? } else { Vec::new() };
    if super::ui::interactive() && !options.yes && !super::ui::yes_no("Start now?", true)? {
        println!("Setup installed nothing. To start again, run `tizenforge setup`.");
        return Ok(1);
    }
    let info = read_tv_info(&client);
    record.no_root = false;
    record.info = Some(info);
    record.optional =
        resolution.needed_packages.iter().filter(|name| plan.package(name).is_some_and(|fact| fact.optional)).cloned().collect();
    if let Some(duid) = tv::read_duid(&session) {
        let hash = tv::duid_hash(&duid);
        if let Some(known) = &record.tv
            && *known != hash
        {
            return Err(Error::message(format!(
                "the setup record {} belongs to another TV; move it away to start a new setup",
                record::path(&address).display()
            )));
        }
        record.tv = Some(hash);
    }
    record.save(&address)?;
    let started = Instant::now();
    let mut executor = Executor { address: &address, client: &client, options, plan, keys: &keys, chain_installed: false };
    for (number, step) in steps.iter().enumerate() {
        println!();
        println!("{} {}", super::ui::dim(&format!("[{}/{}]", number + 1, steps.len())), step.title);
        let step_started = Instant::now();
        let outcome = executor.execute(step);
        let release = match &step.action {
            Action::InstallPackage { package, .. } | Action::VerifyPackage { package } => {
                plan.package(package).map(|fact| fact.version.clone())
            }
            _ => None,
        };
        match outcome {
            Ok(outcome) => {
                let change = outcome.change.clone();
                record.push(StepRecord {
                    step: step.id.clone(),
                    state: State::Done,
                    time: record::now(),
                    release,
                    change,
                    check: Some(outcome.check.clone()),
                    error: None,
                });
                record.save(&address)?;
                let elapsed = step_started.elapsed();
                let elapsed = if elapsed.as_secs() < 2 { String::new() } else { format!(" ({})", super::ui::duration(elapsed)) };
                println!("  {} {}.{}", super::ui::success(), outcome.check, super::ui::dim(&elapsed));
            }
            Err(error) => {
                record.push(StepRecord {
                    step: step.id.clone(),
                    state: State::Failed,
                    time: record::now(),
                    release,
                    change: None,
                    check: None,
                    error: Some(error.to_string()),
                });
                record.save(&address)?;
                println!("  {} {} failed: {}.", super::ui::failure(), step.title, error.to_string().trim_end_matches('.'));
                return Err(error);
            }
        }
    }
    println!();
    println!("{} TizenForge is ready. The setup took {}.", super::ui::success(), super::ui::duration(started.elapsed()));
    println!();
    println!("Next");
    if resolution.needed_packages.contains("ssh-root") {
        println!("  Open a root shell:       tizenforge ssh --root");
    }
    println!("  See what is installed:   tizenforge status");
    println!("  Remove TizenForge:       tizenforge teardown");
    Ok(0)
}

fn parse_pkgcmd_rc(output: &str) -> Option<i32> {
    output.lines().find_map(|line| {
        let value = line.trim().strip_prefix("tizenforge-pkgcmd-rc=")?;
        value.parse().ok()
    })
}

/// Removes the Tizen 3 packages and root chain.
pub fn teardown(address: String, all: bool, dry_run: bool, yes: bool, _apps: bool) -> Result<i32> {
    let record = Record::load(&address)?.unwrap_or_default();
    let session = Session::new(address.clone());
    super::check_link(&address, &session)?;
    let client = client(&address).map_err(Error::message)?;
    let rootd = client.rootd_pid().ok().flatten();
    let hook_path = client.config().hook_path();
    let chain_present = rootd.is_some() || client.exists(&hook_path).unwrap_or(false);
    let installed = match query_packages(&client) {
        Ok(map) => map,
        Err(_) => {
            let mut map = BTreeMap::new();
            for package in &manifest().packages {
                if crate::install::pkgmgr_has(&session, &package.id).unwrap_or(false) {
                    map.insert(package.id.clone(), "installed".into());
                }
            }
            map
        }
    };
    let own: Vec<(String, String)> = installed
        .iter()
        .filter(|(id, _)| id.starts_with("io.github.tizenforge."))
        .map(|(id, version)| (id.clone(), version.clone()))
        .collect();
    let open = record.changes_to_revert();
    let record_mode = !open.is_empty();
    let full = all || !record_mode;
    let setup_installed: Vec<String> = open
        .iter()
        .filter_map(|&index| match &record.steps[index].change {
            Some(Change::Package { id, previous: None, .. }) => Some(id.clone()),
            _ => None,
        })
        .collect();
    let remove: Vec<(String, String)> =
        if full { own.clone() } else { own.iter().filter(|(id, _)| setup_installed.contains(id)).cloned().collect() };
    let keep: Vec<(String, String)> = own.iter().filter(|(id, _)| !remove.iter().any(|(selected, _)| selected == id)).cloned().collect();
    if remove.is_empty() && !chain_present {
        println!("TizenForge is not installed on the TV at {address}. There is nothing to remove.");
        if !dry_run {
            let path = record::path(&address);
            if path.exists() {
                std::fs::remove_file(&path)?;
            }
        }
        return Ok(0);
    }
    println!("{} of the TV at {address}", if dry_run { "Preview of the teardown" } else { "Teardown" });
    if !remove.is_empty() {
        println!("Removes, with their settings and data");
        for (id, version) in &remove {
            println!("  - {} {version}", super::package_name(id));
        }
    }
    if chain_present {
        println!("Removes the Tizen 3 root chain");
        println!("  - rootd, the TFR1 root service, rootinject.service and the 50-tizenforge.sh boot hook");
    }
    if !keep.is_empty() {
        println!("Keeps");
        for (id, version) in &keep {
            println!("  - {} {version}", super::package_name(id));
        }
    }
    println!("Developer Mode stays on.");
    println!();
    if dry_run {
        println!("Nothing changed. To start, run the same command without --dry-run.");
        return Ok(0);
    }
    if !yes {
        if !super::ui::interactive() {
            return Err(Error::message("the teardown deletes app data; add --yes to confirm it"));
        }
        if !super::ui::yes_no("Remove TizenForge from this TV?", false)? {
            println!("Nothing changed.");
            return Ok(1);
        }
    }
    println!();
    for (id, _) in &remove {
        println!("  Removing {}…", super::package_name(id));
        let script = format!("/usr/bin/pkgcmd -u -n {0} < /dev/null 2>&1; rc=$?; echo tizenforge-pkgcmd-rc=$rc; exit $rc", q(id));
        let job = client.job_timeout(&script, Duration::from_secs(330)).map_err(Error::message)?;
        let rc = parse_pkgcmd_rc(&job.output).unwrap_or(job.code);
        if rc != 0 {
            return Err(Error::message(format!("cannot remove {id}: {}", tail_chars(job.output.trim(), 300))));
        }
        let left = query_packages(&client)?;
        if left.contains_key(id) {
            return Err(Error::message(format!("{id} is still installed after pkgcmd")));
        }
        println!("  {} Removed {}", super::ui::success(), super::package_name(id));
    }
    if chain_present {
        println!("  Removing the Tizen 3 root chain…");
        let report = client.teardown().map_err(Error::message)?;
        for warning in &report.warnings {
            println!("  {} {warning}", super::ui::warning());
        }
        println!("  {} Removed the root chain", super::ui::success());
    }
    let path = record::path(&address);
    if path.exists() {
        std::fs::remove_file(&path)?;
    }
    println!();
    println!("{} The teardown is complete. Developer Mode stays on.", super::ui::success());
    println!(
        "Restart the TV to end the last services. Hold the power button of the remote until the logo shows. Standby is not a restart."
    );
    println!("To set up the TV again, run `tizenforge setup`.");
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tizen_3_versions_and_architectures_are_recognized() {
        let release = "NAME=Tizen\nVERSION_ID=\"3.0.0\"\nPRETTY_NAME=\"Tizen 3.0 (Tizen3/TV)\"\n";
        assert_eq!(os_release_version(release).as_deref(), Some("3.0.0"));
        assert!(is_tizen3_text(release));
        assert!(!is_tizen3_text("VERSION_ID=4.0\n"));
        assert!(!is_tizen3_text("VERSION_ID=7.0.0\n"));
        assert_eq!(major_version("3.0.0"), Some(3));
        assert_eq!(major_version("7.0"), Some(7));
        assert_eq!(normalize_arch("armv7l"), "armv7");
        assert_eq!(normalize_arch("aarch64"), "aarch64");
        assert_eq!(normalize_arch("x86_64"), "x86_64");
    }

    #[test]
    fn package_database_lines_are_parsed() {
        let text = "io.github.tizenforge.sshd.root|0.2.0\nio.github.tizenforge.sshd.tools.python3|0.2.0\norg.example.app|1.0\n";
        let map = parse_package_map(text);
        assert_eq!(map.get("io.github.tizenforge.sshd.root").map(String::as_str), Some("0.2.0"));
        assert_eq!(map.len(), 2);
        assert_eq!(parse_pkgcmd_rc("noise\ntizenforge-pkgcmd-rc=0\n"), Some(0));
        assert_eq!(parse_pkgcmd_rc("tizenforge-pkgcmd-rc=1"), Some(1));
        assert_eq!(parse_pkgcmd_rc("nothing"), None);
    }

    #[test]
    fn the_signed_plan_has_the_tizen_3_flow() {
        let trusted = TrustedKeys::tizenforge_developer();
        let verified = verify_envelope_bytes(SETUP_PLAN, &trusted).unwrap();
        let plan = verified.plan();
        let flow = plan.flow(FLOW_ID).expect("tizen-3-host flow");
        assert!(flow.host_only);
        assert_eq!(flow.store_policy.as_str(), "redirect-to-cli");
        let device = DeviceInfo { tizen_version: "3.0.0".into(), architecture: "armv7".into(), ..Default::default() };
        let selected = select_flow(plan, &device).unwrap();
        assert_eq!(selected.id, FLOW_ID);
        let resolution = resolve(plan, flow, &device, Some(&["tizen3-ssh-root".into()])).unwrap();
        assert!(resolution.needed_packages.contains("ssh-root"));
        assert!(resolution.needed_packages.contains("python3"));
        assert!(resolution.needed_packages.contains("strace"));
        assert!(!resolution.needed_packages.contains("system"));
        assert!(resolve(plan, flow, &device, Some(&["firewall".into()])).is_err());
    }

    #[test]
    fn the_tizen_3_selection_keeps_the_default_feature() {
        let options = |names: Option<Vec<&str>>| Options {
            optional: names.map(|names| names.into_iter().map(str::to_string).collect()),
            sources: Default::default(),
            dry_run: true,
            on_failure: super::super::OnFailure::Stop,
            no_root: false,
            ssh_keys: None,
            yes: true,
            sign_dir: None,
        };
        assert_eq!(feature_selection(&options(None)).unwrap(), None);
        assert_eq!(feature_selection(&options(Some(vec![]))).unwrap(), None);
        assert_eq!(feature_selection(&options(Some(vec!["ssh-root"]))).unwrap(), Some(vec!["tizen3-ssh-root".into()]));
        assert!(matches!(feature_selection(&options(Some(vec!["atl"]))), Err(Error::Usage(_))));
    }
}
