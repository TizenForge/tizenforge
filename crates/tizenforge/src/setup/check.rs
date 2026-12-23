//! Checks if a TV can run TizenForge. The checks need no root, install nothing and change no setting.

use super::manifest::Package;
use super::tv::{self, TESTED_FIRMWARE};
use crate::error::{Error, Result};
use crate::paths::{PARSER_DB, SDK_TMP};
use crate::session::{Host, quote as q};
use rand_core::{OsRng, RngCore};
use std::collections::HashMap;
use std::io::IsTerminal;
use std::time::{SystemTime, UNIX_EPOCH};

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
                "Disconnect the TV from power for 30 seconds, then try again. Rules of a removed firewall can block the output until then",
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
            ROOT => ("Root access", RESTART),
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
        let failed: Vec<&str> =
            findings.iter().filter(|finding| finding.status == Status::Failed).map(|finding| finding.help().0).collect();
        if findings.iter().any(|finding| finding.status == Status::Failed && finding.name == "Commands") {
            return "Not checked: the TV did not return the output of a test command.".into();
        }
        return format!("Not supported: TizenForge does not work on this TV. Failed: {}.", failed.join(", "));
    }
    match (has(Status::Failed), has(Status::Warning)) {
        (true, _) => "Ready for Android apps. SSH (Root), Firewall and the full setup do not work, because the root session did not start.",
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
[ -x /usr/share/dotnet.tizen/netcoreapp/corerun ] && echo "host.corerun=yes"
[ -x /usr/bin/dotnet-inhouse ] && echo "host.inhouse=yes"
[ -x /usr/bin/dotnet ] && echo "host.dotnet=yes"
[ -x /lib/ld-linux.so.3 ] && echo "host.ld=yes"
[ -x /lib/ld-linux-armhf.so.3 ] && echo "host.ldhf=yes"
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

/// The .NET host of the root switch: corerun keeps the Smack label, and the other hosts can change the identity.
fn switch_host(facts: &HashMap<&str, &str>) -> Finding {
    if facts.contains_key("host.corerun") {
        match facts.get("host.corerun-label").copied().unwrap_or("") {
            "_" => Finding::new("Switch host", Status::Passed, "corerun, label _"),
            "" => Finding::new("Switch host", Status::Warning, "the switch uses corerun, but the TV does not show its Smack label"),
            label => Finding::new(
                "Switch host",
                Status::Warning,
                format!("the switch uses corerun with Smack label {label}, not _. A Smack label change can fail"),
            ),
        }
    } else if facts.contains_key("host.inhouse") {
        Finding::new("Switch host", Status::Warning, "the TV has no corerun. The switch uses dotnet-inhouse and can change the Smack label")
    } else if (facts.contains_key("host.ld") || facts.contains_key("host.ldhf")) && facts.contains_key("host.dotnet") {
        Finding::new(
            "Switch host",
            Status::Warning,
            "the TV has no corerun. The switch uses the dynamic loader and dotnet, and can change the identity",
        )
    } else if facts.contains_key("host.dotnet") {
        Finding::new(
            "Switch host",
            Status::Warning,
            "the TV has no corerun. The switch uses /usr/bin/dotnet directly, and can change the identity",
        )
    } else {
        Finding::new("Switch host", Status::Warning, "the TV has no .NET host for a root switch")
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
    let needed = if android { ANDROID_SPACE } else { PACKAGE_SPACE };
    findings.push(match free {
        Some(free) if free >= ANDROID_SPACE => Finding::new("Space", Status::Passed, format!("{} MB free", free >> 20)),
        Some(free) if free >= PACKAGE_SPACE && !android => {
            Finding::new("Space", Status::Warning, format!("{} MB are free. Android apps need {} MB", free >> 20, ANDROID_SPACE >> 20))
        }
        Some(free) => Finding::new("Space", Status::Failed, format!("{} MB are free, and {} MB are necessary", free >> 20, needed >> 20)),
        None => Finding::new("Space", Status::Warning, "the TV does not tell its free space"),
    });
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

fn installer(host: &dyn Host) -> Finding {
    match host.sdb_service("appcmd:appinfo:tizenforge.check", 30) {
        Ok(text) if text.contains("appcmd_exitcode") => Finding::new("Installer", Status::Passed, "answers"),
        Ok(_) => Finding::new("Installer", Status::Failed, "the app service of the TV gives no answer"),
        Err(error) => Finding::new("Installer", Status::Failed, error.to_string()),
    }
}

fn firmware(info: &tv::TvInfo) -> Finding {
    let text = format!("Tizen {}, firmware {}", info.tizen, info.firmware);
    if info.tizen.is_empty() {
        Finding::new("TV", Status::Warning, "the TV does not tell its Tizen version")
    } else if info.firmware == TESTED_FIRMWARE {
        Finding::new("TV", Status::Passed, text)
    } else {
        Finding::new("TV", Status::Warning, format!("{text}. The project tested only {TESTED_FIRMWARE}"))
    }
}

/// All checks after the connection.
pub fn run(host: &dyn Host) -> Vec<Finding> {
    run_for(host, false, false)
}

/// All checks after the connection, with an explicit root test when `root_requested` is true.
pub fn run_with_root(host: &dyn Host, root_requested: bool) -> Vec<Finding> {
    run_for(host, false, root_requested)
}

fn run_for(host: &dyn Host, android: bool, root_requested: bool) -> Vec<Finding> {
    let mut findings = Vec::new();
    match host.read("echo tizenforge-$((40 + 2))") {
        Ok(text) if text.trim() == "tizenforge-42" => findings.push(Finding::new("Commands", Status::Passed, "runs over SDB")),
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
            Finding::new("ELF loader", Status::Passed, format!("{libraries} libraries, {symbols} functions"))
        }
        Err(error) => Finding::new("ELF loader", Status::Failed, error.to_string()),
    }
}

// A check without `--root` must not start a root session.
fn root(host: &dyn Host, requested: bool) -> Finding {
    match host.has_root() {
        Ok(true) => Finding::new(ROOT, Status::Passed, "works"),
        Ok(false) if requested => Finding::new(ROOT, Status::Failed, "the root session did not start. The TV can need another root method"),
        Ok(false) => Finding::new(ROOT, Status::NotChecked, "add --root to test it. Android apps do not need it"),
        Err(error) if requested => Finding::new(ROOT, Status::Failed, error.to_string()),
        Err(error) => Finding::new(ROOT, Status::Warning, error.to_string()),
    }
}

/// Stops an install on a TV that cannot run it, and shows only the warnings that matter for the package.
pub fn before_install(host: &dyn Host, package: &Package) -> Result<()> {
    let findings = run_for(host, package.name == "atl", false);
    require(&findings)?;
    let known = findings.iter().any(|finding| finding.name == "TV" && finding.status == Status::Passed);
    if package.root && !known && !host.has_root()? {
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
    use crate::session::SdkOutput;

    struct MockHost {
        home: std::result::Result<&'static str, &'static str>,
        root: std::result::Result<bool, &'static str>,
    }

    impl Default for MockHost {
        fn default() -> MockHost {
            MockHost { home: Ok(r#"{"libraries":18,"symbols":120}"#), root: Ok(false) }
        }
    }

    impl Host for MockHost {
        fn run(&self, _script: &str, _timeout: u64, _check: bool) -> Result<String> {
            Err(Error::message("the check must not use the root session"))
        }

        fn pull(&self, _remote: &str, _local: &str) -> Result<String> {
            Ok(String::new())
        }

        fn push(&self, _data: &[u8], _remote: &str, _mode: u32) -> Result<()> {
            Ok(())
        }

        fn push_to_sdk_tmp(&self, _data: &[u8], _remote: &str, _mode: u32) -> Result<()> {
            Ok(())
        }

        fn sdb_service(&self, _name: &str, _timeout: u64) -> Result<String> {
            Ok(String::new())
        }

        fn has_root(&self) -> Result<bool> {
            self.root.map_err(Error::message)
        }

        fn run_sdk(&self, _command: &str, _timeout: u64) -> Result<()> {
            Ok(())
        }

        fn run_sdk_output(&self, command: &str, _timeout: u64) -> Result<SdkOutput> {
            if command.contains("--list-runtimes") {
                return Ok(SdkOutput { output: "Microsoft.NETCore.App 6.0.9 [/usr/share/dotnet]\n__tizenforge_exit:0\n".into(), code: 0 });
            }
            let output = match self.home {
                Ok(state) => format!(r#"{{"ok":true,"state":{state}}}"#),
                Err(error) => format!(r#"{{"ok":false,"error":"{error}"}}"#),
            };
            Ok(SdkOutput { output, code: 0 })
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

    const NOW: u64 = 1_800_000_000;
    const HEADER: &str = "7f454c4601010100000000000000000003002800010000000000000034000000000000000002000534000000";

    fn facts(change: impl Fn(&str) -> Option<String>) -> Vec<Finding> {
        let mut lines: Vec<String> = LIBRARIES.iter().chain(GRAPHICS).map(|name| format!("lib.{name}={}", &HEADER[..80])).collect();
        for line in [
            "free=2000000",
            "time=1800000100",
            "screen=1",
            "wayland=yes",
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
            if line.starts_with("host.corerun") {
                None
            } else if line == "host.dotnet=yes" {
                Some("host.dotnet=yes\nhost.inhouse=yes".into())
            } else {
                Some(line.into())
            }
        });
        assert_eq!(status(&no_corerun, "Switch host"), Status::Warning);
        let wrong_label = facts(|line| Some(line.replace("host.corerun-label=_", "host.corerun-label=System")));
        assert_eq!(status(&wrong_label, "Switch host"), Status::Warning);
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
    fn the_upload_must_arrive_and_go_away() {
        let status = |text| upload_result(text, "abc", "/tmp/x").status;
        assert_eq!((status("abc gone\n"), status("abc"), status("abd gone")), (Status::Passed, Status::Warning, Status::Failed));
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
        for host in ["/usr/share/dotnet.tizen/netcoreapp/corerun", "/usr/bin/dotnet-inhouse", "/usr/bin/dotnet", "/lib/ld-linux.so.3"] {
            assert!(script.contains(&format!("[ -x {host} ]")), "{host}");
        }
    }
}
