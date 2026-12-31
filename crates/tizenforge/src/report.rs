//! `tizenforge report`: one file with the facts for a bug report, without personal values.

use crate::error::Result;
use crate::paths::{APPS_RW, INSTALLER_LOG, PARSER_DB};
use crate::session::{Host, Session, quote as q};
use crate::setup::{manifest::manifest, record, tv};
use regex::Regex;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

const LOG_LINES: usize = 80;

/// Removes the personal values from the report text.
pub struct Redactor {
    words: Vec<(String, &'static str)>,
}

impl Redactor {
    pub fn new(host: &str, duid: Option<&str>) -> Redactor {
        let mut words: Vec<(String, &'static str)> = Vec::new();
        if let Some(duid) = duid.filter(|duid| duid.len() >= 4) {
            words.push((duid.to_string(), "<duid>"));
            words.push((tv::duid_hash(duid), "<tv>"));
        }
        if !host.is_empty() {
            words.push((host.to_string(), "<tv-address>"));
        }
        if let Some(home) = std::env::var_os("HOME").map(|home| home.to_string_lossy().into_owned()).filter(|home| home.len() > 1) {
            words.push((home, "~"));
        }
        for variable in ["USER", "LOGNAME"] {
            if let Ok(user) = std::env::var(variable)
                && user.len() >= 3
            {
                words.push((user, "<user>"));
            }
        }
        if let Some(name) = hostname() {
            words.push((name, "<pc>"));
        }
        // Replace the longest values first, so that a short value does not break a long one.
        words.sort_by_key(|(word, _)| std::cmp::Reverse(word.len()));
        words.dedup_by(|a, b| a.0 == b.0);
        Redactor { words }
    }

    pub fn clean(&self, text: &str) -> String {
        let mut text = text.to_string();
        for (word, label) in &self.words {
            text = text.replace(word.as_str(), label);
        }
        let email = Regex::new(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}").expect("valid regex");
        let text = email.replace_all(&text, "<email>");
        let mac = Regex::new(r"(?i)\b[0-9a-f]{2}(?:[:-][0-9a-f]{2}){5}\b").expect("valid regex");
        let text = mac.replace_all(&text, "<mac>");
        let ipv4 = Regex::new(r"\b(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})\b").expect("valid regex");
        let text = ipv4.replace_all(&text, |caps: &regex::Captures| {
            let whole = &caps[0];
            let first: u32 = caps[1].parse().unwrap_or(0);
            let octets_ok = (1..=4).all(|index| caps[index].parse::<u32>().is_ok_and(|value| value <= 255));
            if !octets_ok || first == 127 || whole == "0.0.0.0" || whole == "255.255.255.255" {
                whole.to_string()
            } else {
                "<ip>".to_string()
            }
        });
        let ipv6 = Regex::new(r"(?i)\b(?:[0-9a-f]{1,4}:){3,7}[0-9a-f]{1,4}\b").expect("valid regex");
        ipv6.replace_all(&text, "<ipv6>").into_owned()
    }
}

fn hostname() -> Option<String> {
    let name = std::fs::read_to_string("/proc/sys/kernel/hostname").ok()?;
    let name = name.trim();
    (name.len() >= 3 && name != "localhost").then(|| name.to_string())
}

fn section(out: &mut String, title: &str, body: &str) {
    let _ = write!(out, "\n## {title}\n\n```\n{}\n```\n", body.trim_end());
}

fn pc_system() -> String {
    std::process::Command::new("uname")
        .arg("-srm")
        .output()
        .ok()
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .unwrap_or_else(|| std::env::consts::OS.to_string())
}

fn log_script(packages: &[String], system: bool) -> String {
    let mut script = String::new();
    for package in packages {
        let data = format!("{APPS_RW}/{package}/data");
        let _ = write!(
            script,
            "for f in {0}/*.log; do [ -f \"$f\" ] && {{ echo \"==> $f <==\"; tail -n {LOG_LINES} \"$f\"; }}; done 2>/dev/null; ",
            q(&data)
        );
    }
    if system {
        let _ = write!(
            script,
            "f=$(ls -t {0}/* 2>/dev/null | head -n 1); [ -n \"$f\" ] && {{ echo \"==> $f <==\"; tail -n {LOG_LINES} \"$f\"; }}; ",
            q(INSTALLER_LOG)
        );
        let _ = write!(script, "echo '==> dmesg <=='; dmesg | tail -n {LOG_LINES}; ");
    }
    script.push_str("true");
    script
}

/// The packages whose logs the report reads: the TizenForge packages and the installed Android apps.
fn log_packages(host: &dyn Host) -> Vec<String> {
    let mut packages: Vec<String> = manifest().packages.iter().map(|package| package.id.clone()).collect();
    for id in crate::apk::wrappers(host).unwrap_or_default() {
        if !packages.contains(&id) {
            packages.push(id);
        }
    }
    packages
}

/// The Logs section without root: the loader copies app logs to a folder on a USB drive.
fn no_root_logs(wrappers: &[String]) -> String {
    let mut text = String::from(
        "No logs were read: without root, SDB does not give access to the data folder of an app.\n\
         Get the logs without root with a USB drive:\n\
         1. On a PC, create the folder `tizenforge-logs` in the top folder of the USB drive.\n\
         2. Plug the drive into the TV and start the app again. Wait while the problem happens. TizenForge Loader copies host.log, <app ID>.log and art.log to `tizenforge-logs/<package>.log` on the drive while the app runs. An app installed by an older tizenforge can lack this copy; install the app again with the current tizenforge.\n\
         3. Plug the drive into the PC and attach `tizenforge-logs/<package>.log` to the issue. Read it first: logs can contain names and addresses.\n",
    );
    if !wrappers.is_empty() {
        let _ = writeln!(text, "Android apps on this TV: {}.", wrappers.join(", "));
    }
    text.push_str("The package installer log and the kernel log (dmesg) need root: `tizenforge report --root`.");
    text
}

/// Writes the report and returns its path.
pub fn report(host: Option<String>, out: Option<PathBuf>, root: bool) -> Result<PathBuf> {
    let host = host.unwrap_or_default();
    let session = (!host.is_empty()).then(|| if root { Session::with_root(host.clone()) } else { Session::new(host.clone()) });
    let duid = session.as_ref().filter(|session| session.reachable(10)).and_then(|session| tv::read_duid(session));
    let redactor = Redactor::new(&host, duid.as_deref());
    let mut text = String::from("# tizenforge report\n");
    let _ = write!(
        text,
        "\ntizenforge {} on {}. tizenforge removed the addresses, the DUID and the user names from this file. Read it before you send it.\n",
        env!("CARGO_PKG_VERSION"),
        pc_system()
    );
    if host.is_empty() {
        text.push_str("\nNo TV address: set TV_HOST or run `tizenforge setup <address>` first.\n");
    }
    match record::Record::load(&host) {
        Ok(Some(record)) => section(&mut text, "Setup record", &serde_json::to_string_pretty(&record).unwrap_or_default()),
        Ok(None) => section(&mut text, "Setup record", "none"),
        Err(error) => section(&mut text, "Setup record", &format!("cannot read it: {error}")),
    }
    if let Some(session) = session.as_ref() {
        collect_tv(&mut text, session, &host);
    }
    let text = redactor.clean(&text);
    let path = out.unwrap_or_else(|| PathBuf::from(format!("tizenforge-report-{}.md", record::now())));
    std::fs::write(&path, text)?;
    Ok(path)
}

fn collect_tv(text: &mut String, session: &Session, host: &str) {
    let link = tv::probe(host, || session.reachable(10));
    if link != tv::Link::Ready {
        section(text, "Connection", &format!("{link:?}\n{}", tv::advice(link, host, tv::pc_address(host).as_deref())));
        return;
    }
    match tv::read_info(session) {
        Ok(info) => section(
            text,
            "TV",
            &format!("model {}\nTizen {}\nfirmware {}\nbuild {}\nboard {}", info.model, info.tizen, info.firmware, info.build, info.board),
        ),
        Err(error) => section(text, "TV", &format!("cannot read it: {error}")),
    }
    let findings = crate::setup::check::run(session);
    let mut checks: Vec<String> = findings.iter().map(|finding| finding.line()).collect();
    checks.push(crate::setup::check::summary(&findings));
    section(text, "Checks", &checks.join("\n"));
    let has_root = session.has_root().unwrap_or(false);
    if !has_root {
        section(text, "TizenForge packages", "needs root access. `tizenforge report --root` reads them");
        section(text, "Home app", "needs root access. `tizenforge report --root` reads it");
        let wrappers = crate::apk::wrappers(session).unwrap_or_default();
        section(text, "Logs", &no_root_logs(&wrappers));
        return;
    }
    let query = "select package, package_version from package_info where package like 'io.github.tizenforge.%' order by package";
    let packages =
        session.read(&format!("sqlite3 -readonly {PARSER_DB} {}", q(query))).unwrap_or_else(|error| format!("cannot read them: {error}"));
    section(text, "TizenForge packages", &packages);
    let home = crate::home::home_control(session, &["get"])
        .and_then(|state| crate::home::add_choice(session, state))
        .map(|state| serde_json::to_string_pretty(&state).unwrap_or_default())
        .unwrap_or_else(|error| format!("cannot read it: {error}"));
    section(text, "Home app", &home);
    let logs =
        session.run(&log_script(&log_packages(session), true), 120, false).unwrap_or_else(|error| format!("cannot read them: {error}"));
    section(text, "Logs", &logs);
}

pub fn print_done(path: &Path) {
    println!("tizenforge wrote {}", path.display());
    println!("Read the file, then attach it to a new issue at {}", crate::setup::ISSUES);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_redactor_removes_the_personal_values() {
        let redactor = Redactor { words: vec![("192.0.2.7".into(), "<tv-address>"), ("ABCDEF123".into(), "<duid>")] };
        let text = "tv 192.0.2.7 duid ABCDEF123 mac aa:bb:cc:dd:ee:ff lan 198.51.100.4 loop 127.0.0.1 mail a.b@example.org v 1.2.3";
        assert_eq!(redactor.clean(text), "tv <tv-address> duid <duid> mac <mac> lan <ip> loop 127.0.0.1 mail <email> v 1.2.3");
    }

    #[test]
    fn the_redactor_keeps_versions_and_ids() {
        let redactor = Redactor { words: Vec::new() };
        let text = "io.github.tizenforge.system|0.1.0\nT-PTMCDEUC-2000.2\n[  12.345678] x";
        assert_eq!(redactor.clean(text), text);
    }

    use crate::error::Error;
    use crate::session::Host;

    struct MockHost {
        applist: String,
        folders: Vec<String>,
        apk_paths: Vec<String>,
    }

    impl Host for MockHost {
        fn run(&self, _script: &str, _timeout: u64, _check: bool) -> Result<String> {
            panic!("a command ran without root")
        }
        fn pull(&self, _remote: &str, _local: &str) -> Result<String> {
            panic!("a pull ran without root")
        }
        fn push(&self, _data: &[u8], _remote: &str, _mode: u32) -> Result<()> {
            panic!("a push ran without root")
        }
        fn push_to_sdk_tmp(&self, _data: &[u8], _remote: &str, _mode: u32) -> Result<()> {
            panic!("a push ran without root")
        }
        fn sdb_service(&self, name: &str, _timeout: u64) -> Result<String> {
            if name == "shell:0 applist" { Ok(self.applist.clone()) } else { Err(Error::message("unexpected service")) }
        }
        fn has_root(&self) -> Result<bool> {
            Ok(false)
        }
        fn list(&self, folder: &str) -> Result<Vec<String>> {
            Ok(if folder == "/opt/usr/apps" { self.folders.clone() } else { Vec::new() })
        }
        fn exist_many(&self, paths: &[String]) -> Result<Vec<bool>> {
            Ok(paths.iter().map(|path| self.apk_paths.contains(path)).collect())
        }
        fn reachable(&self, _timeout: u64) -> bool {
            true
        }
    }

    #[test]
    fn the_log_script_reads_tizenforge_packages_and_android_apps() {
        let packages = ["org.example.app".to_string()];
        let script = log_script(&packages, true);
        assert!(script.contains("/home/owner/apps_rw/org.example.app/data"), "{script}");
        assert!(script.contains("app-installers"), "{script}");
        assert!(script.contains("==> dmesg <=="), "{script}");
        assert!(script.ends_with("true"), "{script}");
        let app_only = log_script(&packages, false);
        assert!(app_only.contains("/home/owner/apps_rw/org.example.app/data"), "{app_only}");
        assert!(!app_only.contains("app-installers"), "{app_only}");
        assert!(!app_only.contains("dmesg"), "{app_only}");
    }

    #[test]
    fn the_log_packages_add_the_android_apps() {
        let host = MockHost {
            applist: "\tApplication List for user 5001\n\t'Example'\t 'org.example.app'\n".into(),
            folders: vec!["org.example.app".into()],
            apk_paths: vec!["/opt/usr/apps/org.example.app/shared/res/app/org.example.app.apk".into()],
        };
        let packages = log_packages(&host);
        assert!(packages.contains(&"io.github.tizenforge.atl".to_string()), "{packages:?}");
        assert!(packages.contains(&"org.example.app".to_string()), "{packages:?}");
        assert_eq!(packages.iter().filter(|id| *id == "org.example.app").count(), 1);
    }

    #[test]
    fn a_report_without_root_explains_the_usb_log_copy() {
        let text = no_root_logs(&["org.example.app".to_string(), "org.other.app".to_string()]);
        assert!(text.starts_with("No logs were read"), "{text}");
        assert!(text.contains("`tizenforge-logs`"), "{text}");
        assert!(text.contains("`tizenforge-logs/<package>.log`"), "{text}");
        assert!(text.contains("host.log, <app ID>.log and art.log"), "{text}");
        assert!(text.contains("Android apps on this TV: org.example.app, org.other.app."), "{text}");
        assert!(text.contains("`tizenforge report --root`"), "{text}");
        let no_apps = no_root_logs(&[]);
        assert!(!no_apps.contains("Android apps on this TV"), "{no_apps}");
    }
}
