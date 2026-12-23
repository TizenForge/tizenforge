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

fn log_script() -> String {
    let mut script = String::new();
    for package in &manifest().packages {
        let data = format!("{APPS_RW}/{}/data", package.id);
        let _ = write!(
            script,
            "for f in {0}/*.log; do [ -f \"$f\" ] && {{ echo \"==> $f <==\"; tail -n {LOG_LINES} \"$f\"; }}; done 2>/dev/null; ",
            q(&data)
        );
    }
    let _ = write!(
        script,
        "f=$(ls -t {0}/* 2>/dev/null | head -n 1); [ -n \"$f\" ] && {{ echo \"==> $f <==\"; tail -n {LOG_LINES} \"$f\"; }}; ",
        q(INSTALLER_LOG)
    );
    let _ = write!(script, "echo '==> dmesg <=='; dmesg | tail -n {LOG_LINES}; true");
    script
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
    let findings = crate::setup::check::run_quick(session);
    let mut checks: Vec<String> = findings.iter().map(|finding| finding.line()).collect();
    checks.push(crate::setup::check::summary(&findings));
    section(text, "Checks", &checks.join("\n"));
    let has_root = session.has_root().unwrap_or(false);
    if !has_root {
        section(text, "TizenForge packages", "needs root access. `tizenforge report --root` reads them");
        section(text, "Home app", "needs root access. `tizenforge report --root` reads it");
        section(text, "Logs", "none, because the report has no root access. `tizenforge report --root` adds the logs");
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
    let logs = session.run(&log_script(), 120, false).unwrap_or_else(|error| format!("cannot read them: {error}"));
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
}
