//! Checks if a TV can run TizenForge. The checks need no root and change no setting.
//! Over SDB, the full check installs the probe app briefly and removes it again.

use super::manifest::Package;
use super::probe::{self, ProbeResult, RuntimeState};
use super::tv;
use crate::error::{Error, Result};
use crate::paths::{PARSER_DB, ROOT_BOOT_SCRIPT, SDK_TMP};
use crate::session::{Host, quote as q};
use rand_core::{OsRng, RngCore};
use std::collections::HashMap;
use std::io::IsTerminal;
use std::time::{SystemTime, UNIX_EPOCH};
use tizenforge_root_core::service::{self, ServiceStatus};

/// The space for the ATL runtime, its package file and one app.
const ANDROID_SPACE: u64 = 600 << 20;
/// The space for each other package.
const PACKAGE_SPACE: u64 = 100 << 20;
/// More than this makes TLS certificates invalid.
const CLOCK_LIMIT: u64 = 24 * 60 * 60;
/// The apps link to these libraries or open them at their start.
const LIBRARIES: &[&str] = &[
    "ld-linux.so.3",
    "libc.so.6",
    "libm.so.6",
    "libdl.so.2",
    "libpthread.so.0",
    "libglib-2.0.so.0",
    "libgio-2.0.so.0",
    "libgobject-2.0.so.0",
    "libvconf.so.0",
    "libpkgmgr-info.so.0",
    "libcapi-appfw-application.so.0",
    "libcapi-appfw-app-control.so.0",
    "libcapi-appfw-app-manager.so.0",
];
const ROOT: &str = "Root";
const ROOT_BOOT_SCRIPT_MARKER: &str = "TIZENFORGE-ROOT-HOOK";
const STATUS_BEGIN: &str = "__TIZENFORGE_ROOT_STATUS_BEGIN__";
const STATUS_END: &str = "__TIZENFORGE_ROOT_STATUS_END__";
const GRAPHICS: &[&str] = &["libEGL.so.1", "libGLESv2.so.2", "libwayland-client.so.0", "libtbm.so.1", "libwayland-tbm-client.so.0"];
/// The class and the byte order, the machine and the float ABI of a 32-bit ARM library with soft-float calls.
const ARM_SOFT_FLOAT: (&str, &str, &str) = ("7f454c460101", "2800", "00020005");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Passed,
    Warning,
    Failed,
    /// A stub, or a check that needs the result of a failed one.
    NotChecked,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub name: &'static str,
    pub status: Status,
    pub text: String,
}

impl Finding {
    fn new(name: &'static str, status: Status, text: impl Into<String>) -> Finding {
        Finding { name, status, text: text.into() }
    }

    pub fn line(&self) -> String {
        let status = match self.status {
            Status::Passed => "passed",
            Status::Warning => "warning",
            Status::Failed => "FAILED",
            Status::NotChecked => "not checked",
        };
        format!("{:<11}  {:<13} {}", status, self.name, self.text)
    }

    /// What the check tests, and what the user can do when it does not pass.
    fn help(&self) -> (&'static str, &'static str) {
        const REPORT: &str = "Run `tizenforge report` and open an issue with the file";
        const RESTART: &str = "Restart the TV with a long press of the power button, then try again";
        match self.name {
            "Commands" => (
                "Run a command",
                "Restart the TV with a long press of the power button, then try again. Rules of a removed firewall can block the output until then",
            ),
            "Upload" => ("Upload a file", RESTART),
            "Installer" => ("App installer", RESTART),
            "TV" => ("Firmware", "It can still work. Send us the result with `tizenforge report`"),
            ".NET" => (".NET runtime", REPORT),
            "Space" => ("Free space", "Uninstall apps that you do not use"),
            "Clock" => ("Date and time", "Set the date and the time in the settings of the TV"),
            "Screen" => ("Screen", "Turn the TV on with the remote"),
            "Libraries" => ("System libraries", REPORT),
            "Graphics" => ("Graphics", REPORT),
            "Installed" => ("Package database", REPORT),
            "Switch host" => ("Root helper", "Only root can fail because of this. Test it with `tizenforge check --root`"),
            "ELF loader" => ("Rust programs", REPORT),
            ROOT => ("Root access", "`tizenforge setup` installs SSH (Root). Restart the TV after the setup, then try again"),
            "TFR1" => ("TFR1 root service", "Run `tizenforge setup` on the Tizen 3 TV"),
            "Probe" => ("Probe app", "Tizen 3 does not use the probe app"),
            name => (name, REPORT),
        }
    }

    /// The lines for a person: a mark, what is tested and the detail. A problem also has its fix.
    fn marked(&self, color: bool) -> String {
        let paint = |code, text: &str| super::ui::paint(color, code, text);
        let (title, fix) = self.help();
        let title = format!("{title:<17}");
        let (mark, code) = match self.status {
            Status::Passed => return format!("  {} {title} {}", paint(32, "✓"), paint(2, &self.text)),
            Status::NotChecked => return paint(2, &format!("  - {title} {}", self.text)),
            Status::Warning => ("!", 33),
            Status::Failed => ("✗", 31),
        };
        format!("  {} {} {}\n    {:<17} {} {fix}", paint(code, mark), paint(code, &title), self.text, "", paint(2, "→"))
    }
}

/// Prints the checks: marks and fixes in a terminal, and one plain line for each check in a pipe or a file.
pub fn print(findings: &[Finding]) {
    let terminal = std::io::stdout().is_terminal();
    let color = super::ui::color();
    for finding in findings {
        println!("{}", if terminal { finding.marked(color) } else { finding.line() });
    }
}

/// Prints the checks to standard error, for a command whose standard output is its result.
pub fn eprint(findings: &[Finding]) {
    let terminal = std::io::stderr().is_terminal();
    let color = super::ui::error_color();
    for finding in findings {
        eprintln!("{}", if terminal { finding.marked(color) } else { finding.line() });
    }
}

/// The first failed check as an error.
pub fn require(findings: &[Finding]) -> Result<()> {
    match findings.iter().find(|finding| finding.status == Status::Failed) {
        Some(finding) => Err(Error::message(format!("this TV cannot run TizenForge: {}: {}", finding.name, finding.text))),
        None => Ok(()),
    }
}

/// Android apps need no root, so only the other checks count.
pub fn android_works(findings: &[Finding]) -> bool {
    !findings.iter().any(|finding| finding.status == Status::Failed && finding.name != ROOT)
}

/// The result in one or two sentences.
pub fn summary(findings: &[Finding]) -> String {
    let has = |status: Status| findings.iter().any(|finding| finding.status == status);
    if !android_works(findings) {
        // A failed root check does not make a TV unsupported: the setup installs SSH (Root), and `android_works`
        // above ignores it. The reason line names only the checks that stop TizenForge.
        let failed: Vec<&str> = findings
            .iter()
            .filter(|finding| finding.status == Status::Failed && finding.name != ROOT)
            .map(|finding| finding.help().0)
            .collect();
        if findings.iter().any(|finding| finding.status == Status::Failed && finding.name == "Commands") {
            return "Not checked: the TV did not return the output of a test command.".into();
        }
        return format!("Not supported: TizenForge does not work on this TV. Failed: {}.", failed.join(", "));
    }
    match (has(Status::Failed), has(Status::Warning)) {
        (true, _) => "Ready for Android apps. SSH (Root), Firewall and the full setup do not work, because the root service did not start.",
        (false, true) => "Ready, with warnings.",
        (false, false) => "Ready.",
    }
    .into()
}

fn script() -> String {
    let libraries: Vec<&str> = LIBRARIES.iter().chain(GRAPHICS).copied().collect();
    let packages = "select 'package=' || package || ' ' || package_version from package_info where package like 'io.github.tizenforge.%' order by package";
    format!(
        r#"for l in {}; do for d in /lib /usr/lib; do [ -e $d/$l ] && echo "lib.$l=$(od -An -tx1 -N40 $d/$l 2>/dev/null | tr -d ' \n')" && break; done; done
echo "free=$(df -k /opt/usr 2>/dev/null | tail -n 1 | awk '{{print $4}}')"
[ -x /run/tizenforge-root-view/tfdotnet ] && echo "host.tfdotnet-view=yes"
for d in /opt/usr/apps/io.github.tizenforge.*; do [ -x "$d/bin/tfdotnet" ] && echo "host.tfdotnet-package=yes" && break; done
[ -x /usr/share/dotnet.tizen/netcoreapp/corerun ] && echo "host.corerun=yes"
[ -x /usr/bin/dotnet-inhouse ] && echo "host.inhouse=yes"
[ -x /usr/bin/dotnet ] && echo "host.dotnet=yes"
[ -x /lib/ld-linux.so.3 ] && echo "host.ld=yes"
[ -x /lib/ld-linux-armhf.so.3 ] && echo "host.ldhf=yes"
echo "host.tfdotnet-view-label=$(ls -Zl /run/tizenforge-root-view/tfdotnet 2>/dev/null | awk '{{print $5}}')"
echo "host.corerun-label=$(ls -Zl /usr/share/dotnet.tizen/netcoreapp/corerun 2>/dev/null | awk '{{print $5}}')"
echo "time=$(date +%s)"
echo "screen=$(vconftool get memory/pm/state 2>/dev/null | sed -n 's/.*value = \([0-9]*\).*/\1/p')"
[ -S /run/wayland-0 ] && echo "wayland=yes"
sqlite3 -readonly {PARSER_DB} {} 2>/dev/null && echo "database=yes"
echo "end=yes""#,
        libraries.join(" "),
        q(packages)
    )
}

fn library_problem(name: &str, facts: &HashMap<&str, &str>) -> Option<String> {
    let Some(header) = facts.get(format!("lib.{name}").as_str()) else {
        return Some(format!("{name} is missing"));
    };
    let (class, machine, flags) = ARM_SOFT_FLOAT;
    let fits = header.starts_with(class) && header.get(36..40) == Some(machine) && header.get(72..80) == Some(flags);
    (!fits).then(|| format!("{name} is not a 32-bit ARM library with soft-float calls"))
}

fn libraries(name: &'static str, list: &[&str], facts: &HashMap<&str, &str>) -> Finding {
    let problems: Vec<String> = list.iter().filter_map(|library| library_problem(library, facts)).collect();
    if problems.is_empty() {
        Finding::new(name, Status::Passed, format!("{} libraries found", list.len()))
    } else {
        Finding::new(name, Status::Failed, problems.join(", "))
    }
}

/// The .NET host of the root switch: the tfdotnet view host and corerun keep the Smack label, and the other hosts can
/// change the identity.
fn switch_host(facts: &HashMap<&str, &str>) -> Finding {
    let label = |key: &str| facts.get(key).copied().unwrap_or("");
    if facts.contains_key("host.tfdotnet-view") && label("host.tfdotnet-view-label") == "_" {
        return Finding::new("Switch host", Status::Passed, "tfdotnet view host, label _");
    }
    if facts.contains_key("host.corerun") && label("host.corerun-label") == "_" {
        return Finding::new("Switch host", Status::Passed, "corerun, label _");
    }
    if facts.contains_key("host.tfdotnet-view") {
        return match label("host.tfdotnet-view-label") {
            "" => Finding::new(
                "Switch host",
                Status::Warning,
                "the switch uses the tfdotnet view host, but the TV does not show its Smack label",
            ),
            value => Finding::new(
                "Switch host",
                Status::Warning,
                format!("the switch uses the tfdotnet view host with Smack label {value}, not _. A Smack label change can fail"),
            ),
        };
    }
    if facts.contains_key("host.tfdotnet-package") {
        return Finding::new(
            "Switch host",
            Status::Warning,
            "the TV has a tfdotnet host in the package, but no floor-label view host. The switch can change the Smack label",
        );
    }
    if facts.contains_key("host.corerun") {
        return match label("host.corerun-label") {
            "" => Finding::new("Switch host", Status::Warning, "the switch uses corerun, but the TV does not show its Smack label"),
            value => Finding::new(
                "Switch host",
                Status::Warning,
                format!("the switch uses corerun with Smack label {value}, not _. A Smack label change can fail"),
            ),
        };
    }
    if facts.contains_key("host.inhouse") {
        Finding::new(
            "Switch host",
            Status::Warning,
            "the TV has no floor-label tfdotnet or corerun host. The switch uses dotnet-inhouse and can change the Smack label",
        )
    } else if (facts.contains_key("host.ld") || facts.contains_key("host.ldhf")) && facts.contains_key("host.dotnet") {
        Finding::new(
            "Switch host",
            Status::Warning,
            "the TV has no floor-label tfdotnet or corerun host. The switch uses the dynamic loader and dotnet, and can change the identity",
        )
    } else if facts.contains_key("host.dotnet") {
        Finding::new(
            "Switch host",
            Status::Warning,
            "the TV has no floor-label tfdotnet or corerun host. The switch uses /usr/bin/dotnet directly, and can change the identity",
        )
    } else {
        Finding::new("Switch host", Status::Warning, "the TV has no .NET host for a root switch")
    }
}

fn space_finding(free: Option<u64>, android: bool) -> Finding {
    let needed = if android { ANDROID_SPACE } else { PACKAGE_SPACE };
    match free {
        Some(free) if free >= ANDROID_SPACE => Finding::new("Space", Status::Passed, format!("{} MB free", free >> 20)),
        Some(free) if free >= PACKAGE_SPACE && !android => {
            Finding::new("Space", Status::Warning, format!("{} MB are free. Android apps need {} MB", free >> 20, ANDROID_SPACE >> 20))
        }
        Some(free) => Finding::new("Space", Status::Failed, format!("{} MB are free, and {} MB are necessary", free >> 20, needed >> 20)),
        None => Finding::new("Space", Status::Warning, "the TV does not tell its free space"),
    }
}

/// Reads the output of `script`. `now` is the time of the PC. `android` makes too little space for Android apps a failure.
fn read_facts(text: &str, now: u64, android: bool) -> Vec<Finding> {
    let pairs: Vec<(&str, &str)> = text.lines().filter_map(|line| line.split_once('=')).map(|(key, value)| (key, value.trim())).collect();
    let facts: HashMap<&str, &str> = pairs.iter().copied().collect();
    if !facts.contains_key("end") {
        return vec![Finding::new("System", Status::Failed, "the TV did not run the whole check script")];
    }
    let mut findings = Vec::new();
    let free = facts.get("free").and_then(|value| value.parse::<u64>().ok()).map(|blocks| blocks * 1024);
    findings.push(space_finding(free, android));
    findings.push(match facts.get("time").and_then(|value| value.parse::<u64>().ok()) {
        Some(time) if time.abs_diff(now) <= CLOCK_LIMIT => Finding::new("Clock", Status::Passed, "correct"),
        _ => Finding::new("Clock", Status::Warning, "the date of the TV is wrong, so downloads and logins of apps can fail"),
    });
    findings.push(match facts.get("screen") {
        Some(&"1") => Finding::new("Screen", Status::Passed, "on"),
        _ => Finding::new("Screen", Status::Warning, "the TV is in standby, so an app starts but shows no picture"),
    });
    findings.push(libraries("Libraries", LIBRARIES, &facts));
    let graphics = libraries("Graphics", GRAPHICS, &facts);
    findings.push(if graphics.status == Status::Passed && !facts.contains_key("wayland") {
        Finding::new("Graphics", Status::Failed, "the TV has no Wayland socket /run/wayland-0")
    } else {
        graphics
    });
    findings.push(if facts.contains_key("database") {
        let packages = pairs.iter().filter(|(key, _)| *key == "package").count();
        Finding::new("Installed", Status::Passed, super::ui::count(packages as u64, "TizenForge package"))
    } else {
        Finding::new("Installed", Status::Failed, "the package database is not readable")
    });
    findings.push(switch_host(&facts));
    findings
}

fn upload(host: &dyn Host) -> Finding {
    let mut random = [0u8; 16];
    OsRng.fill_bytes(&mut random);
    let data = hex::encode(random);
    let remote = format!("{SDK_TMP}/tmp/tizenforge-check-{}", &data[..8]);
    let result = host
        .push_to_sdk_tmp(data.as_bytes(), &remote, 0o644)
        .and_then(|()| host.read(&format!("cat {0}; rm -f {0}; [ -e {0} ] || echo ' gone'", q(&remote))));
    match result {
        Ok(text) => upload_result(&text, &data, &remote),
        Err(error) => Finding::new("Upload", Status::Failed, error.to_string()),
    }
}

fn upload_result(text: &str, data: &str, remote: &str) -> Finding {
    match text.trim().strip_prefix(data).map(str::trim) {
        Some("gone") => Finding::new("Upload", Status::Passed, "arrives unchanged"),
        Some(_) => Finding::new("Upload", Status::Warning, format!("the TV did not delete the test file {remote}")),
        None => Finding::new("Upload", Status::Failed, "a file did not arrive unchanged"),
    }
}

/// Tests the SDB upload with STAT and LIST. The probe app removes the test file at its start.
fn upload_sdb(host: &dyn Host) -> Finding {
    let mut random = [0u8; 16];
    OsRng.fill_bytes(&mut random);
    let token = hex::encode(random);
    let data = format!("tizenforge upload check {token}\n");
    let name = format!("tizenforge-probe.upload-{}", &token[..12]);
    let remote = format!("{SDK_TMP}/{name}");
    if let Err(error) = host.push_to_sdk_tmp(data.as_bytes(), &remote, 0o644) {
        return Finding::new("Upload", Status::Failed, error.to_string());
    }
    match host.exists(&remote) {
        Ok(true) => {}
        Ok(false) => return Finding::new("Upload", Status::Failed, "the test file did not arrive over SDB"),
        Err(error) => return Finding::new("Upload", Status::Failed, error.to_string()),
    }
    let size = match host.size(&remote) {
        Ok(size) => size,
        Err(error) => return Finding::new("Upload", Status::Failed, error.to_string()),
    };
    let Some(size) = size else {
        return Finding::new("Upload", Status::Failed, "the TV does not give the size of the test file");
    };
    if size != data.len() as u64 {
        return Finding::new("Upload", Status::Failed, format!("the test file has {size} bytes, not {}", data.len()));
    }
    match host.list(SDK_TMP) {
        Ok(names) if names.iter().any(|entry| entry == &name) => Finding::new("Upload", Status::Passed, "SDB push, STAT and LIST work"),
        Ok(_) => Finding::new("Upload", Status::Failed, "the TV folder list does not show the test file"),
        Err(error) => Finding::new("Upload", Status::Failed, error.to_string()),
    }
}

fn probe_findings(result: &ProbeResult, android: bool) -> Vec<Finding> {
    let mut findings = Vec::new();
    findings.push(match &result.firmware {
        Some(info) => firmware(&tv::TvInfo {
            model: info.model.clone(),
            tizen: info.tizen.clone(),
            firmware: info.firmware.clone(),
            build: info.build.clone(),
            board: String::new(),
        }),
        None => Finding::new("TV", Status::NotChecked, "SDB cannot read the firmware files; test with `tizenforge check --root`"),
    });
    findings.push(match result.runtime {
        RuntimeState::Supported => Finding::new(".NET", Status::Passed, "supported"),
        RuntimeState::Old => {
            Finding::new(".NET", Status::Warning, "the .NET runtime starts apps, but it is too old for the Home helper of the root setup")
        }
        RuntimeState::Missing => Finding::new(".NET", Status::Failed, "the TV has no .NET runtime, so it cannot start apps"),
        RuntimeState::Unavailable => {
            Finding::new(".NET", Status::NotChecked, "SDB cannot read the .NET runtime; test with `tizenforge check --root`")
        }
    });
    findings.push(space_finding(result.space, android));
    findings.push(match result.clock {
        Some(true) => Finding::new("Clock", Status::Passed, "correct"),
        Some(false) => Finding::new("Clock", Status::Warning, "the date of the TV is wrong, so downloads and logins of apps can fail"),
        None => Finding::new("Clock", Status::NotChecked, "the probe app did not tell the TV time; test with `tizenforge check --root`"),
    });
    findings.push(match result.screen {
        Some(true) => Finding::new("Screen", Status::Passed, "on"),
        Some(false) => Finding::new("Screen", Status::Warning, "the TV is in standby, so an app starts but shows no picture"),
        None => Finding::new("Screen", Status::NotChecked, "SDB cannot read the screen state; test with `tizenforge check --root`"),
    });
    findings.push(Finding::new("Libraries", Status::Passed, format!("{} libraries load", LIBRARIES.len())));
    findings.push(match result.wayland {
        Some(true) => Finding::new("Graphics", Status::Passed, format!("{} libraries load", GRAPHICS.len())),
        Some(false) => Finding::new("Graphics", Status::Failed, "the TV has no Wayland socket /run/wayland-0"),
        None => Finding::new(
            "Graphics",
            Status::Warning,
            format!("{} libraries load, but the check cannot read /run/wayland-0", GRAPHICS.len()),
        ),
    });
    findings.push(Finding::new(
        "ELF loader",
        Status::Passed,
        format!(
            "{} libraries, {} functions, {} load tests passed{}",
            result.libraries,
            result.symbols,
            result.loaded,
            match result.copied {
                Some(true) => ", code copied",
                Some(false) => ", code mapped",
                None => "",
            }
        ),
    ));
    findings
}

fn probe_failure_findings(error: &Error) -> Vec<Finding> {
    let unchecked = |title| match title {
        "TV" => Finding::new("TV", Status::NotChecked, "the probe app did not run, so the firmware is not checked"),
        ".NET" => Finding::new(".NET", Status::NotChecked, "the probe app did not run, so the .NET runtime is not checked"),
        "Space" => Finding::new("Space", Status::NotChecked, "the probe app did not run, so the free space is not checked"),
        "Clock" => Finding::new("Clock", Status::NotChecked, "the probe app did not run, so the date and time are not checked"),
        "Screen" => Finding::new("Screen", Status::NotChecked, "the probe app did not run, so the screen state is not checked"),
        "Libraries" => Finding::new("Libraries", Status::NotChecked, "the probe app did not run, so the system libraries are not checked"),
        _ => Finding::new("Graphics", Status::NotChecked, "the probe app did not run, so the graphics are not checked"),
    };
    vec![
        unchecked("TV"),
        unchecked(".NET"),
        unchecked("Space"),
        unchecked("Clock"),
        unchecked("Screen"),
        unchecked("Libraries"),
        unchecked("Graphics"),
        Finding::new("ELF loader", Status::Failed, error.to_string()),
    ]
}

fn installer(host: &dyn Host) -> Finding {
    match host.sdb_service("appcmd:appinfo:tizenforge.check", 30) {
        Ok(text) if text.contains("appcmd_exitcode") => Finding::new("Installer", Status::Passed, "answers"),
        Ok(_) => Finding::new("Installer", Status::Failed, "the app service of the TV gives no answer"),
        Err(error) => Finding::new("Installer", Status::Failed, error.to_string()),
    }
}

fn firmware(info: &tv::TvInfo) -> Finding {
    let mut text = format!("Tizen {}, firmware {}", info.tizen, info.firmware);
    if !info.build.is_empty() {
        text.push_str(&format!(", build {}", info.build));
    }
    if info.tizen.is_empty() {
        Finding::new("TV", Status::Warning, "the TV does not tell its Tizen version")
    } else if tv::firmware_is_newer(&info.build) {
        Finding::new("TV", Status::Warning, format!("{text}. The project tested firmware builds up to {}", tv::tested_build_month()))
    } else {
        Finding::new("TV", Status::Passed, text)
    }
}

/// All checks after the connection. Over SDB it installs a probe app briefly and removes it.
pub fn run(host: &dyn Host) -> Vec<Finding> {
    run_for(host, false, false, true)
}

/// All checks after the connection, with an explicit root test when `root_requested` is true.
pub fn run_with_root(host: &dyn Host, root_requested: bool) -> Vec<Finding> {
    run_for(host, false, root_requested, true)
}

/// The checks that install nothing: the link and the installer over SDB, or the full SSH check.
pub fn run_quick(host: &dyn Host) -> Vec<Finding> {
    run_for(host, false, false, false)
}

fn run_for(host: &dyn Host, android: bool, root_requested: bool, use_probe: bool) -> Vec<Finding> {
    match host.has_root() {
        Ok(true) => run_over_ssh(host, android, root_requested),
        Ok(false) => run_sdb_findings(host, android, root_requested, None, use_probe),
        Err(error) => run_sdb_findings(host, android, root_requested, Some(error), use_probe),
    }
}

/// The package with SSH (Root). The setup installs it.
const SSH_ROOT: &str = "io.github.tizenforge.sshd.root";

fn root_sdb_finding(root_requested: bool, root_error: Option<Error>, ssh_root: Option<bool>) -> Finding {
    match root_error {
        Some(error) if root_requested => Finding::new(ROOT, Status::Failed, error.to_string()),
        Some(error) => Finding::new(ROOT, Status::Warning, error.to_string()),
        // A TV without the package cannot log in: `tizenforge setup` installs it. Later runs test the login.
        None if root_requested && ssh_root == Some(false) => Finding::new(
            ROOT,
            Status::Failed,
            "SSH (Root) is not installed. `tizenforge setup` installs it, and before that this check cannot pass",
        ),
        None if root_requested => Finding::new(ROOT, Status::Failed, "SSH (Root) did not log in"),
        None => Finding::new(ROOT, Status::NotChecked, "add --root to test it. Android apps do not need it"),
    }
}

fn run_sdb_findings(host: &dyn Host, android: bool, root_requested: bool, root_error: Option<Error>, use_probe: bool) -> Vec<Finding> {
    let mut findings = Vec::new();
    match host.sdb_service("shell:0 getduid", 30) {
        Ok(text) if !text.trim().is_empty() => findings.push(Finding::new("Commands", Status::Passed, "SDB answers")),
        Ok(_) => findings.push(Finding::new("Commands", Status::Failed, "the TV gives no answer over SDB")),
        Err(error) => findings.push(Finding::new("Commands", Status::Failed, error.to_string())),
    }
    if findings[0].status == Status::Failed {
        return findings;
    }
    // Tell a TV that the setup has not installed SSH (Root) yet from one whose SSH (Root) does not log in.
    let ssh_root = if root_requested && root_error.is_none() { crate::install::pkgmgr_has(host, SSH_ROOT).ok() } else { None };
    if !use_probe {
        findings.push(installer(host));
        findings.push(root_sdb_finding(root_requested, root_error, ssh_root));
        return findings;
    }
    findings.push(upload_sdb(host));
    findings.push(installer(host));
    match probe::run(host) {
        Ok(mut result) => {
            if result.wayland.is_none()
                && let Ok(present) = host.exists("/run/wayland-0")
            {
                result.wayland = Some(present);
            }
            findings.extend(probe_findings(&result, android));
        }
        Err(error) => findings.extend(probe_failure_findings(&error)),
    }
    findings.push(Finding::new(
        "Installed",
        Status::NotChecked,
        "SDB cannot read the package database; test with `tizenforge check --root`",
    ));
    findings.push(Finding::new("Switch host", Status::NotChecked, "only needed with root; test it with `tizenforge check --root`"));
    findings.push(root_sdb_finding(root_requested, root_error, ssh_root));
    findings
}

fn run_over_ssh(host: &dyn Host, android: bool, root_requested: bool) -> Vec<Finding> {
    let mut findings = Vec::new();
    match host.read("echo tizenforge-$((40 + 2))") {
        Ok(text) if text.trim() == "tizenforge-42" => findings.push(Finding::new("Commands", Status::Passed, "runs over SSH (Root)")),
        Ok(_) => findings.push(Finding::new("Commands", Status::Failed, "the TV gives no output for a command")),
        Err(error) => findings.push(Finding::new("Commands", Status::Failed, error.to_string())),
    }
    if findings[0].status == Status::Failed {
        return findings;
    }
    findings.push(upload(host));
    findings.push(tv::read_info(host).map_or_else(|error| Finding::new("TV", Status::Failed, error.to_string()), |info| firmware(&info)));
    findings.push(installer(host));
    findings.push(match crate::home::detect_runtime(host) {
        Ok(_) => Finding::new(".NET", Status::Passed, "supported"),
        Err(error) => Finding::new(".NET", Status::Failed, error.to_string()),
    });
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs());
    match host.read(&script()) {
        Ok(text) => findings.extend(read_facts(&text, now, android)),
        Err(error) => findings.push(Finding::new("System", Status::Failed, error.to_string())),
    }
    findings.push(elf_loader(host));
    findings.push(root(host, root_requested));
    findings
}

fn elf_loader(host: &dyn Host) -> Finding {
    match crate::home::home_control(host, &["check"]) {
        Ok(state) => {
            let libraries = state.get("libraries").and_then(serde_json::Value::as_u64).unwrap_or(0);
            let symbols = state.get("symbols").and_then(serde_json::Value::as_u64).unwrap_or(0);
            let loaded = state.get("loaded").and_then(serde_json::Value::as_u64).unwrap_or(0);
            Finding::new("ELF loader", Status::Passed, format!("{libraries} libraries, {symbols} functions, {loaded} load tests passed"))
        }
        Err(error) => Finding::new("ELF loader", Status::Failed, error.to_string()),
    }
}

/// The state of the background root service, read from its status file.
#[derive(Debug, Clone, PartialEq, Eq)]
enum RootService {
    Active(ServiceStatus),
    Stale(ServiceStatus, u64),
    Invalid(String),
    Unavailable(String),
    Absent,
}

fn root_status_script() -> String {
    format!(
        "echo {STATUS_BEGIN}; cat {} 2>/dev/null; echo {STATUS_END}; if grep -q {marker} {boot} 2>/dev/null; then echo boot=yes; else echo boot=no; fi; echo \"now=$(date +%s)\"",
        q(service::STATUS_PATH),
        marker = q(ROOT_BOOT_SCRIPT_MARKER),
        boot = q(ROOT_BOOT_SCRIPT),
    )
}

fn parse_root_service(text: &str) -> RootService {
    let mut inside = false;
    let mut found = false;
    let mut body = Vec::new();
    let mut now = None;
    let mut boot_script = None;
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line == STATUS_BEGIN {
            inside = true;
            found = true;
            continue;
        }
        if line == STATUS_END {
            inside = false;
            continue;
        }
        if let Some(value) = line.strip_prefix("now=") {
            now = value.trim().parse::<u64>().ok();
            continue;
        }
        if let Some(value) = line.strip_prefix("boot=") {
            boot_script = Some(value.trim() == "yes");
            continue;
        }
        if inside {
            body.push(line);
        }
    }
    if !found {
        return RootService::Invalid("the TV returned no root status".into());
    }
    while body.last().is_some_and(|line| line.trim().is_empty()) {
        body.pop();
    }
    if body.is_empty() {
        return RootService::Absent;
    }
    let Some(now) = now else {
        return RootService::Invalid("the TV did not give its time".into());
    };
    let status = match ServiceStatus::parse(&body.join("\n")) {
        Ok(status) => status,
        Err(error) => {
            return if boot_script == Some(false) { RootService::Absent } else { RootService::Invalid(error.to_string()) };
        }
    };
    if status.uid != 0 {
        return if boot_script == Some(false) {
            RootService::Absent
        } else {
            RootService::Invalid(format!("the root status has uid {}", status.uid))
        };
    }
    if status.fresh(now) {
        RootService::Active(status)
    } else if boot_script == Some(false) {
        RootService::Absent
    } else {
        RootService::Stale(status, now.saturating_sub(status.heartbeat))
    }
}

fn root_service(host: &dyn Host) -> RootService {
    match host.read(&root_status_script()) {
        Ok(text) => parse_root_service(&text),
        Err(error) => RootService::Unavailable(error.to_string()),
    }
}

fn root_service_problem(service: &RootService) -> Option<String> {
    match service {
        RootService::Active(_) | RootService::Absent => None,
        RootService::Stale(_, age) if *age > 0 => Some(format!("the root service has no heartbeat for {age} s")),
        RootService::Stale(_, _) => Some("the root service has no current heartbeat".into()),
        RootService::Invalid(error) => Some(error.clone()),
        RootService::Unavailable(error) => Some(format!("cannot read the root status: {error}")),
    }
}

// A check without `--root` must not try SSH (Root).
fn root(host: &dyn Host, requested: bool) -> Finding {
    let service = root_service(host);
    if let RootService::Active(status) = &service {
        return Finding::new(ROOT, Status::Passed, format!("the root service is active (pid {})", status.pid));
    }
    let problem = root_service_problem(&service);
    match host.has_root() {
        Ok(true) => Finding::new(
            ROOT,
            Status::Passed,
            if problem.is_some() { "SSH (Root) works, but the root service is not active" } else { "SSH (Root) works" },
        ),
        Ok(false) if requested => Finding::new(
            ROOT,
            Status::Failed,
            match problem {
                Some(problem) => format!("{problem}, and SSH (Root) did not log in. The TV can need another root method"),
                None => "SSH (Root) did not log in. The TV can need another root method".into(),
            },
        ),
        Ok(false) => match problem {
            Some(problem) => Finding::new(ROOT, Status::Warning, problem),
            None => Finding::new(ROOT, Status::NotChecked, "add --root to test it. Android apps do not need it"),
        },
        Err(error) if requested => Finding::new(ROOT, Status::Failed, error.to_string()),
        Err(error) => Finding::new(ROOT, Status::Warning, error.to_string()),
    }
}

/// Stops an install on a TV that cannot run it, and shows only the warnings that matter for the package.
pub fn before_install(host: &dyn Host, package: &Package) -> Result<()> {
    if host.read("cat /etc/os-release 2>/dev/null").is_ok_and(|text| super::tizen3::is_tizen3_text(&text)) {
        let findings = super::tizen3::checks(host.host(), false);
        require(&findings)?;
        for finding in findings.iter().filter(|finding| finding.status == Status::Warning) {
            eprintln!("tizenforge: {}", finding.text);
        }
        return Ok(());
    }
    let findings = run_for(host, package.name == "atl", false, false);
    require(&findings)?;
    let untested = findings.iter().any(|finding| finding.name == "TV" && finding.status == Status::Warning);
    let root_available = findings.iter().any(|finding| finding.name == ROOT && finding.status == Status::Passed);
    if package.root && untested && !root_available {
        eprintln!("tizenforge: {} works only with root, and the project did not test root on this firmware", package.title);
    }
    for finding in findings.iter().filter(|finding| finding.status == Status::Warning) {
        eprintln!("tizenforge: {}", finding.text);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockHost {
        home: std::result::Result<&'static str, &'static str>,
        root: std::result::Result<bool, &'static str>,
        status: String,
        now: u64,
        uploads: std::cell::RefCell<std::collections::HashMap<String, Vec<u8>>>,
        upload_names: std::cell::RefCell<Vec<String>>,
        drop_upload: bool,
    }

    impl Default for MockHost {
        fn default() -> MockHost {
            MockHost {
                home: Ok(r#"{"libraries":18,"symbols":120,"loaded":17}"#),
                root: Ok(false),
                status: String::new(),
                now: NOW,
                uploads: std::cell::RefCell::new(std::collections::HashMap::new()),
                upload_names: std::cell::RefCell::new(Vec::new()),
                drop_upload: false,
            }
        }
    }

    fn root_status_output(body: &str, now: u64) -> String {
        let mut text = format!("{STATUS_BEGIN}\n");
        if !body.is_empty() {
            text.push_str(body);
            if !body.ends_with('\n') {
                text.push('\n');
            }
        }
        text.push_str(&format!("{STATUS_END}\nnow={now}\n"));
        text
    }

    fn status_body(uid: u32, pid: u32, started: u64, heartbeat: u64) -> String {
        ServiceStatus { version: service::STATUS_VERSION, uid, pid, started, heartbeat }.encode()
    }

    impl Host for MockHost {
        fn run(&self, script: &str, _timeout: u64, _check: bool) -> Result<String> {
            if script.contains("/usr/sbin/ldconfig -p") {
                return match self.home {
                    Ok(_) => Ok("ok 18 120 17\n".to_string()),
                    Err(error) => Ok(format!("err {error}\n")),
                };
            }
            if script.starts_with("cat ") && script.contains("tizenforge-root/result-") {
                return match self.home {
                    Ok(state) => Ok(format!(r#"{{"ok":true,"state":{state}}}"#)),
                    Err(error) => Ok(format!(r#"{{"ok":false,"error":"{error}"}}"#)),
                };
            }
            Ok(String::new())
        }

        fn pull(&self, _remote: &str, _local: &str) -> Result<String> {
            Ok(String::new())
        }

        fn push(&self, _data: &[u8], _remote: &str, _mode: u32) -> Result<()> {
            Ok(())
        }

        fn push_to_sdk_tmp(&self, data: &[u8], remote: &str, _mode: u32) -> Result<()> {
            if self.drop_upload {
                return Ok(());
            }
            self.uploads.borrow_mut().insert(remote.to_string(), data.to_vec());
            if let Some(name) = remote.rsplit('/').next() {
                self.upload_names.borrow_mut().push(name.to_string());
            }
            Ok(())
        }

        fn exists(&self, remote: &str) -> Result<bool> {
            Ok(self.uploads.borrow().contains_key(remote))
        }

        fn size(&self, remote: &str) -> Result<Option<u64>> {
            Ok(self.uploads.borrow().get(remote).map(|data| data.len() as u64))
        }

        fn list(&self, folder: &str) -> Result<Vec<String>> {
            Ok(if folder == SDK_TMP { self.upload_names.borrow().clone() } else { Vec::new() })
        }

        fn sdb_service(&self, name: &str, _timeout: u64) -> Result<String> {
            if name == "shell:0 getduid" {
                return Ok("TESTDUID\n".to_string());
            }
            Ok(String::new())
        }

        fn has_root(&self) -> Result<bool> {
            self.root.map_err(Error::message)
        }

        fn read(&self, command: &str) -> Result<String> {
            if command.contains(STATUS_BEGIN) {
                return Ok(root_status_output(&self.status, self.now));
            }
            if command.contains("/usr/share/dotnet.tizen/netcoreapp/corerun") {
                return Ok("yes\n".into());
            }
            if command.contains("--list-runtimes") {
                return Ok("Microsoft.NETCore.App 6.0.9 [/usr/share/dotnet]\n__tizenforge_exit:0\n".into());
            }
            let output = match self.home {
                Ok(state) => format!(r#"{{"ok":true,"state":{state}}}"#),
                Err(error) => format!(r#"{{"ok":false,"error":"{error}"}}"#),
            };
            Ok(output)
        }

        fn reachable(&self, _timeout: u64) -> bool {
            true
        }
    }

    #[test]
    fn elf_loader_passes_or_fails_with_the_helper_answer() {
        let finding = elf_loader(&MockHost::default());
        assert_eq!(finding.status, Status::Passed, "{finding:?}");
        assert!(finding.text.contains("18 libraries"), "{}", finding.text);
        assert!(finding.text.contains("17 load tests passed"), "{}", finding.text);
        let host = MockHost { home: Err("a library is not readable"), ..Default::default() };
        let finding = elf_loader(&host);
        assert_eq!(finding.status, Status::Failed);
        assert_eq!(finding.text, "a library is not readable");
    }

    #[test]
    fn root_passes_only_when_the_session_has_root() {
        let finding = root(&MockHost { root: Ok(true), ..Default::default() }, false);
        assert_eq!(finding.status, Status::Passed);
        let finding = root(&MockHost { root: Ok(false), ..Default::default() }, false);
        assert_eq!(finding.status, Status::NotChecked);
        let finding = root(&MockHost { root: Ok(false), ..Default::default() }, true);
        assert_eq!(finding.status, Status::Failed);
        let finding = root(&MockHost { root: Err("the TV refuses the session"), ..Default::default() }, true);
        assert_eq!(finding.status, Status::Failed);
        assert_eq!(finding.text, "the TV refuses the session");
        let finding = root(&MockHost { root: Err("the TV refuses the session"), ..Default::default() }, false);
        assert_eq!(finding.status, Status::Warning);
        assert_eq!(finding.text, "the TV refuses the session");
    }

    #[test]
    fn an_active_root_service_passes_without_a_session() {
        let host = MockHost {
            root: Err("the check must not start the session"),
            status: status_body(0, 4242, NOW - 100, NOW),
            ..Default::default()
        };
        let finding = root(&host, true);
        assert_eq!(finding.status, Status::Passed, "{finding:?}");
        assert_eq!(finding.text, "the root service is active (pid 4242)");
    }

    #[test]
    fn a_stale_or_invalid_status_warns_or_fails_and_names_the_problem() {
        let stale = MockHost { status: status_body(0, 4242, NOW - 300, NOW - 60), ..Default::default() };
        let finding = root(&stale, false);
        assert_eq!(finding.status, Status::Warning);
        assert_eq!(finding.text, "the root service has no heartbeat for 60 s");
        let finding = root(&stale, true);
        assert_eq!(finding.status, Status::Failed);
        assert!(finding.text.starts_with("the root service has no heartbeat for 60 s, and SSH (Root) did not log in"), "{}", finding.text);
        let wrong_uid = MockHost { status: status_body(5001, 4242, NOW - 10, NOW), ..Default::default() };
        let finding = root(&wrong_uid, false);
        assert_eq!(finding.status, Status::Warning);
        assert_eq!(finding.text, "the root status has uid 5001");
        let finding = root(&MockHost { root: Ok(true), status: stale.status, ..Default::default() }, false);
        assert_eq!(finding.status, Status::Passed);
        assert_eq!(finding.text, "SSH (Root) works, but the root service is not active");
    }

    #[test]
    fn the_root_status_parser_checks_the_markers_and_the_heartbeat() {
        assert_eq!(parse_root_service(&root_status_output("", NOW)), RootService::Absent);
        assert!(matches!(parse_root_service("bad"), RootService::Invalid(_)));
        let status = status_body(0, 7, NOW - 10, NOW);
        match parse_root_service(&root_status_output(&status, NOW)) {
            RootService::Active(parsed) => assert_eq!(parsed.pid, 7),
            other => panic!("{other:?}"),
        }
        match parse_root_service(&root_status_output(&status, NOW + 20)) {
            RootService::Stale(parsed, age) => {
                assert_eq!(parsed.pid, 7);
                assert_eq!(age, 20);
            }
            other => panic!("{other:?}"),
        }
        let stale_without_boot_script = root_status_output(&status, NOW + 20).replace("now=", "boot=no\nnow=");
        assert_eq!(parse_root_service(&stale_without_boot_script), RootService::Absent);
        let fresh_without_boot_script = root_status_output(&status, NOW).replace("now=", "boot=no\nnow=");
        assert!(matches!(parse_root_service(&fresh_without_boot_script), RootService::Active(_)));
        assert!(matches!(parse_root_service(&format!("{STATUS_BEGIN}\n{status}")), RootService::Invalid(_)));
    }

    const NOW: u64 = 1_800_000_000;
    const HEADER: &str = "7f454c4601010100000000000000000003002800010000000000000034000000000000000002000534000000";

    fn facts(change: impl Fn(&str) -> Option<String>) -> Vec<Finding> {
        let mut lines: Vec<String> = LIBRARIES.iter().chain(GRAPHICS).map(|name| format!("lib.{name}={}", &HEADER[..80])).collect();
        for line in [
            "free=2000000",
            "time=1800000100",
            "screen=1",
            "wayland=yes",
            "host.tfdotnet-view=yes",
            "host.tfdotnet-view-label=_",
            "host.corerun=yes",
            "host.dotnet=yes",
            "host.corerun-label=_",
            "package=io.github.tizenforge.atl 0.1.0",
            "database=yes",
            "end=yes",
        ] {
            lines.push(line.into());
        }
        let text: Vec<String> = lines.iter().filter_map(|line| change(line)).collect();
        read_facts(&text.join("\n"), NOW, false)
    }

    fn status(findings: &[Finding], name: &str) -> Status {
        findings.iter().find(|finding| finding.name == name).unwrap().status
    }

    fn without(part: &'static str) -> Vec<Finding> {
        facts(|line| (!line.starts_with(part)).then(|| line.to_string()))
    }

    #[test]
    fn a_good_tv_passes() {
        let findings = facts(|line| Some(line.to_string()));
        assert!(findings.iter().all(|finding| finding.status == Status::Passed), "{findings:?}");
        assert!(require(&[Finding::new("Root", Status::NotChecked, "")]).is_ok());
        assert!(require(&findings).is_ok());
        assert!(findings.iter().any(|finding| finding.text.contains("1 TizenForge package")));
    }

    #[test]
    fn missing_parts_fail_and_name_themselves() {
        for (part, name) in [
            ("lib.libc.so.6", "Libraries"),
            ("lib.libEGL", "Graphics"),
            ("wayland", "Graphics"),
            ("database", "Installed"),
            ("end", "System"),
        ] {
            assert_eq!(status(&without(part), name), Status::Failed, "{part}");
        }
        assert!(require(&without("lib.libEGL")).unwrap_err().to_string().contains("libEGL.so.1 is missing"));
        let hard_float = facts(|line| Some(if line.starts_with("lib.libc.") { line.replace("00020005", "00040005") } else { line.into() }));
        assert_eq!(status(&hard_float, "Libraries"), Status::Failed);
        let full = facts(|line| Some(if line.starts_with("free=") { "free=1000".into() } else { line.into() }));
        assert_eq!(status(&full, "Space"), Status::Failed);
    }

    #[test]
    fn a_switch_host_without_corerun_or_floor_label_warns() {
        let no_corerun = facts(|line| {
            if line.starts_with("host.corerun") || line.starts_with("host.tfdotnet") {
                None
            } else if line == "host.dotnet=yes" {
                Some("host.dotnet=yes\nhost.inhouse=yes".into())
            } else {
                Some(line.into())
            }
        });
        assert_eq!(status(&no_corerun, "Switch host"), Status::Warning);
        let wrong_label = facts(|line| {
            if line.starts_with("host.tfdotnet") { None } else { Some(line.replace("host.corerun-label=_", "host.corerun-label=System")) }
        });
        assert_eq!(status(&wrong_label, "Switch host"), Status::Warning);
    }

    #[test]
    fn a_tfdotnet_view_host_with_the_floor_label_passes() {
        let view = facts(|line| if line.starts_with("host.corerun") { None } else { Some(line.into()) });
        assert_eq!(status(&view, "Switch host"), Status::Passed);
        let package_only = facts(|line| {
            if line.starts_with("host.corerun") {
                None
            } else if line == "host.tfdotnet-view=yes" {
                Some("host.tfdotnet-package=yes".into())
            } else if line.starts_with("host.tfdotnet-view-label") {
                None
            } else {
                Some(line.into())
            }
        });
        assert_eq!(status(&package_only, "Switch host"), Status::Warning);
    }

    #[test]
    fn the_summary_follows_the_worst_result() {
        let mut findings = vec![Finding::new("Clock", Status::Passed, ""), Finding::new("Root", Status::NotChecked, "")];
        assert_eq!(summary(&findings), "Ready.");
        findings.push(Finding::new("Screen", Status::Warning, ""));
        assert!(summary(&findings).starts_with("Ready, with warnings."));
        findings.push(Finding::new("Space", Status::Failed, ""));
        assert!(summary(&findings).ends_with("Failed: Free space."));
        let silent = [Finding::new("Commands", Status::Failed, "capture timed out")];
        assert!(summary(&silent).starts_with("Not checked:"));
    }

    #[test]
    fn only_a_problem_shows_its_fix() {
        let finding = |status| Finding::new("Space", status, "80 MB free");
        assert_eq!(finding(Status::Passed).marked(false), "  ✓ Free space        80 MB free");
        assert!(finding(Status::Passed).marked(true).contains("\x1b[32m✓\x1b[0m"));
        let failed = finding(Status::Failed).marked(false);
        assert!(failed.starts_with("  ✗ Free space        80 MB free\n") && failed.contains("→ Uninstall apps"), "{failed}");
    }

    #[test]
    fn a_failure_of_only_root_keeps_android_apps() {
        let mut findings = vec![Finding::new("Clock", Status::Passed, ""), Finding::new(ROOT, Status::Failed, "")];
        let text = summary(&findings);
        assert!(text.starts_with("Ready for Android apps."), "{text}");
        assert!(require(&findings).is_err());
        findings.push(Finding::new("Space", Status::Failed, ""));
        assert!(summary(&findings).starts_with("Not supported"));
    }

    #[test]
    fn root_access_names_a_missing_install_and_keeps_the_summary_of_the_other_checks() {
        let missing = root_sdb_finding(true, None, Some(false));
        assert_eq!(missing.status, Status::Failed);
        assert!(missing.text.contains("SSH (Root) is not installed"), "{}", missing.text);
        assert!(missing.help().1.contains("tizenforge setup"), "{:?}", missing.help());
        assert_eq!(root_sdb_finding(true, None, Some(true)).text, "SSH (Root) did not log in");
        assert_eq!(root_sdb_finding(true, None, None).text, "SSH (Root) did not log in");
        assert_eq!(root_sdb_finding(false, None, None).status, Status::NotChecked);
        let findings = vec![
            Finding::new("Space", Status::Failed, "80 MB are free, and 200 MB are necessary"),
            root_sdb_finding(true, None, Some(false)),
        ];
        let text = summary(&findings);
        assert_eq!(text, "Not supported: TizenForge does not work on this TV. Failed: Free space.");
    }

    #[test]
    fn the_upload_must_arrive_and_go_away() {
        let status = |text| upload_result(text, "abc", "/tmp/x").status;
        assert_eq!((status("abc gone\n"), status("abc"), status("abd gone")), (Status::Passed, Status::Warning, Status::Failed));
    }

    #[test]
    fn an_sdb_upload_checks_push_stat_and_list() {
        let host = MockHost::default();
        let finding = upload_sdb(&host);
        assert_eq!(finding.status, Status::Passed, "{finding:?}");
        assert_eq!(finding.text, "SDB push, STAT and LIST work");
        let name = host.upload_names.borrow()[0].clone();
        assert!(name.starts_with("tizenforge-probe.upload-"), "{name}");
        assert!(host.uploads.borrow().keys().all(|path| path.starts_with(SDK_TMP)));
        let host = MockHost { drop_upload: true, ..Default::default() };
        let finding = upload_sdb(&host);
        assert_eq!(finding.status, Status::Failed);
        assert_eq!(finding.text, "the test file did not arrive over SDB");
    }

    fn good_probe() -> ProbeResult {
        ProbeResult {
            libraries: 18,
            symbols: 142,
            loaded: 17,
            firmware: Some(probe::FirmwareInfo {
                model: "T-PTMCDEUC".into(),
                tizen: "7.0.0".into(),
                firmware: "T-PTMCDEUC-2005.3".into(),
                build: "2026-11-13".into(),
            }),
            runtime: RuntimeState::Supported,
            wayland: Some(true),
            space: Some(2_000_000_000),
            clock: Some(true),
            screen: Some(true),
            copied: Some(false),
        }
    }

    #[test]
    fn the_probe_findings_pass_a_good_tv() {
        let findings = probe_findings(&good_probe(), false);
        assert!(findings.iter().all(|finding| finding.status == Status::Passed), "{findings:?}");
        let loader = findings.iter().find(|finding| finding.name == "ELF loader").unwrap();
        assert_eq!(loader.text, "18 libraries, 142 functions, 17 load tests passed, code mapped");
        let tv = findings.iter().find(|finding| finding.name == "TV").unwrap();
        assert_eq!(tv.text, "Tizen 7.0.0, firmware T-PTMCDEUC-2005.3, build 2026-11-13");
        assert!(require(&findings).is_ok());
    }

    #[test]
    fn only_firmware_builds_newer_than_tested_warn() {
        let info = |firmware: &str, build: &str| tv::TvInfo {
            model: "T-PTMCDEUC".into(),
            tizen: "7.0.0".into(),
            firmware: firmware.into(),
            build: build.into(),
            board: String::new(),
        };
        let current = firmware(&info("T-PTMCDEUC-2005.3", "2026-11-13"));
        assert_eq!(current.status, Status::Passed);
        assert_eq!(current.text, "Tizen 7.0.0, firmware T-PTMCDEUC-2005.3, build 2026-11-13");
        let older = firmware(&info("T-PTMCDEUC-2000.2", "2025-01-01"));
        assert_eq!(older.status, Status::Passed);
        let unknown = firmware(&info("T-PTMCDEUC-2000.2", ""));
        assert_eq!(unknown.status, Status::Passed);
        let newer = firmware(&info("T-PTMCDEUC-2005.3", "2026-12-01"));
        assert_eq!(newer.status, Status::Warning);
        assert!(newer.text.contains("firmware builds up to 2026-11"), "{}", newer.text);
    }

    #[test]
    fn the_probe_findings_show_unavailable_facts_and_warnings() {
        let mut result = good_probe();
        result.firmware = None;
        result.runtime = RuntimeState::Unavailable;
        result.wayland = None;
        result.space = None;
        result.clock = None;
        result.screen = None;
        let findings = probe_findings(&result, false);
        assert_eq!(status(&findings, "TV"), Status::NotChecked);
        assert_eq!(status(&findings, ".NET"), Status::NotChecked);
        assert_eq!(status(&findings, "Space"), Status::Warning);
        assert_eq!(status(&findings, "Clock"), Status::NotChecked);
        assert_eq!(status(&findings, "Screen"), Status::NotChecked);
        assert_eq!(status(&findings, "Graphics"), Status::Warning);
        assert_eq!(status(&findings, "Libraries"), Status::Passed);
        assert_eq!(status(&findings, "ELF loader"), Status::Passed);

        let mut result = good_probe();
        result.runtime = RuntimeState::Missing;
        assert_eq!(status(&probe_findings(&result, false), ".NET"), Status::Failed);
        result.runtime = RuntimeState::Old;
        result.wayland = Some(false);
        result.clock = Some(false);
        result.screen = Some(false);
        let findings = probe_findings(&result, false);
        assert_eq!(status(&findings, ".NET"), Status::Warning);
        assert_eq!(status(&findings, "Graphics"), Status::Failed);
        assert_eq!(status(&findings, "Clock"), Status::Warning);
        assert_eq!(status(&findings, "Screen"), Status::Warning);
    }

    #[test]
    fn a_failed_probe_fails_rust_programs_and_marks_the_rest_unchecked() {
        let findings = probe_failure_findings(&Error::message("a library is missing"));
        let loader = findings.iter().find(|finding| finding.name == "ELF loader").unwrap();
        assert_eq!(loader.status, Status::Failed);
        assert_eq!(loader.text, "a library is missing");
        for name in ["TV", ".NET", "Space", "Clock", "Screen", "Libraries", "Graphics"] {
            assert_eq!(status(&findings, name), Status::NotChecked, "{name}");
        }
        assert!(require(&findings).is_err());
    }

    #[test]
    fn little_space_stops_only_android_apps() {
        let space = |android| read_facts("free=300000\nend=yes", NOW, android)[0].status;
        assert_eq!((space(false), space(true)), (Status::Warning, Status::Failed));
    }

    #[test]
    fn a_wrong_clock_and_standby_only_warn() {
        let findings = facts(|line| {
            Some(match line.split_once('=').unwrap().0 {
                "time" => "time=100".into(),
                "screen" => "screen=4".into(),
                _ => line.into(),
            })
        });
        assert_eq!((status(&findings, "Clock"), status(&findings, "Screen")), (Status::Warning, Status::Warning));
        assert!(require(&findings).is_ok());
    }

    #[test]
    fn the_script_is_valid_shell() {
        let script = script();
        assert!(std::process::Command::new("sh").args(["-n", "-c", &script]).status().unwrap().success());
        for host in [
            "/run/tizenforge-root-view/tfdotnet",
            "/usr/share/dotnet.tizen/netcoreapp/corerun",
            "/usr/bin/dotnet-inhouse",
            "/usr/bin/dotnet",
            "/lib/ld-linux.so.3",
        ] {
            assert!(script.contains(&format!("[ -x {host} ]")), "{host}");
        }
        let status = root_status_script();
        assert!(std::process::Command::new("sh").args(["-n", "-c", &status]).status().unwrap().success());
        assert!(status.contains(service::STATUS_PATH), "{status}");
        assert!(status.contains(ROOT_BOOT_SCRIPT_MARKER), "{status}");
        assert!(status.contains(ROOT_BOOT_SCRIPT), "{status}");
    }
}
