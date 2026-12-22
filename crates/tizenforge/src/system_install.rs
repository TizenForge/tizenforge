//! Installs an APK through TizenForge System on the TV. System builds the wrapper package, so the PC needs no Nix.

use crate::error::{Error, Result};
use crate::session::{Host, quote as q};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const SYSTEM_PACKAGE: &str = "io.github.tizenforge.system";
pub const SERVICE_APP: &str = "io.github.tizenforge.system";
const DATA: &str = "/home/owner/apps_rw/io.github.tizenforge.system/data";
/// The System service reads only files with its own label.
const LABEL: &str = "User::Pkg::io.github.tizenforge.system";
const TIMEOUT: Duration = Duration::from_secs(600);

/// The install record of System. Each field is one line.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Record {
    pub job: String,
    pub phase: String,
    pub percent: String,
    pub package: String,
    pub label: String,
    pub action: String,
    pub android_package: String,
    pub version: String,
    pub caller: String,
    pub error: String,
    pub detail: String,
}

impl Record {
    pub fn parse(text: &str) -> Self {
        let mut lines = text.lines().map(str::to_string);
        let mut next = || lines.next().unwrap_or_default();
        Record {
            job: next(),
            phase: next(),
            percent: next(),
            package: next(),
            label: next(),
            action: next(),
            android_package: next(),
            version: next(),
            caller: next(),
            error: next(),
            detail: next(),
        }
    }

    pub fn is_final(&self) -> bool {
        self.phase == "done" || self.phase == "failed"
    }
}

#[derive(Debug, Serialize)]
pub struct InstallResult {
    pub package: String,
    pub label: String,
    pub android_package: String,
    pub version: String,
}

pub fn caller(nonce: u64) -> String {
    format!("root:{nonce}")
}

/// Names each APK with its SHA-256, the base first.
pub fn request_text(nonce: u64, apks: &[(String, String)]) -> String {
    let mut text = format!("tizenforge-install 1\nnonce {nonce}\n");
    for (path, sha256) in apks {
        text.push_str(&format!("apk {path} {sha256}\n"));
    }
    text
}

/// Returns true when System is installed. The check needs root.
pub fn available(host: &dyn Host) -> Result<bool> {
    if !host.has_root()? {
        return Ok(false);
    }
    let script = format!("test -d {} && echo yes; true", q(&format!("/opt/usr/apps/{SYSTEM_PACKAGE}")));
    Ok(host.run(&script, 30, false)?.trim() == "yes")
}

/// Installs with System, or tells the user how to get System or to use `--build`. The splits are the other APKs of an
/// app from a store that sends split APKs.
pub fn install_apk(host: &dyn Host, apk: &Path, splits: &[&Path]) -> Result<InstallResult> {
    if !available(host)? {
        return Err(Error::message(
            "TizenForge System is not installed; install it with `tizenforge setup`, or build the app here with --build",
        ));
    }
    install(host, apk, splits)
}

fn nonce() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    now.as_secs() * 1_000_000 + u64::from(now.subsec_micros())
}

pub fn install(host: &dyn Host, apk: &Path, splits: &[&Path]) -> Result<InstallResult> {
    let nonce = nonce();
    let folder = format!("{DATA}/root/{nonce}");
    let mut files = vec![(format!("{folder}/base.apk"), std::fs::read(apk)?)];
    for (index, split) in splits.iter().enumerate() {
        files.push((format!("{folder}/split_{index}.apk"), std::fs::read(split)?));
    }
    let parent = format!("{DATA}/root");
    host.run(
        &format!("umask 077 && mkdir -p {f} && chown root:root {p} {f} && chmod 700 {p} {f}", p = q(&parent), f = q(&folder)),
        30,
        true,
    )?;
    let result = (|| {
        let mut apks = Vec::new();
        for (remote, data) in &files {
            host.push(data, remote, 0o600)?;
            apks.push((remote.clone(), hex::encode(Sha256::digest(data))));
        }
        let request = request_text(nonce, &apks);
        let script = format!(
            "chown -R root:root {f} && cd {d} && printf %s {r} > .install.request.tmp && chown root:root .install.request.tmp && \
             chmod 644 .install.request.tmp && chsmack -a {l} .install.request.tmp && mv -f .install.request.tmp install.request && \
             app_launcher -s {s} >/dev/null 2>&1; true",
            f = q(&folder),
            d = q(DATA),
            l = q(LABEL),
            r = q(&request),
            s = q(SERVICE_APP)
        );
        host.run(&script, 30, true)?;
        eprintln!("tizenforge: TizenForge System installs {}", apk.display());
        wait(host, &caller(nonce))
    })();
    let _ = host.run(&format!("rm -rf {}", q(&folder)), 30, false);
    result
}

fn wait(host: &dyn Host, caller: &str) -> Result<InstallResult> {
    let start = Instant::now();
    let mut shown = String::new();
    loop {
        let record = Record::parse(&host.run(&format!("cat {} 2>/dev/null; true", q(&format!("{DATA}/install"))), 30, false)?);
        if record.caller == caller {
            if record.phase != shown {
                eprintln!("tizenforge: {}", record.phase);
                shown = record.phase.clone();
            }
            if record.phase == "done" {
                return Ok(InstallResult {
                    package: record.package,
                    label: record.label,
                    android_package: record.android_package,
                    version: record.version,
                });
            }
            if record.is_final() {
                let hint = if record.error == "no-runtime" { "; install it with `tizenforge setup --with atl`" } else { "" };
                return Err(Error::message(format!(
                    "TizenForge System did not install the app: {}: {}{hint}",
                    record.error, record.detail
                )));
            }
        }
        if start.elapsed() > TIMEOUT {
            return Err(Error::message("TizenForge System did not finish the install in 10 minutes"));
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_record_has_one_field_per_line() {
        let text = "17\ndone\n100\norg.videolan.vlc\nVLC\ninstall\norg.videolan.vlc\n3.6\nroot:5\n\n\n";
        let record = Record::parse(text);
        assert_eq!(record.package, "org.videolan.vlc");
        assert_eq!(record.caller, caller(5));
        assert!(record.is_final());
        assert!(!Record::parse("").is_final());
    }

    #[test]
    fn the_request_has_the_version_the_nonce_and_each_apk() {
        assert_eq!(request_text(5, &[("/d/base.apk".into(), "ab".into())]), "tizenforge-install 1\nnonce 5\napk /d/base.apk ab\n");
        assert_eq!(
            request_text(5, &[("/d/base.apk".into(), "ab".into()), ("/d/split_0.apk".into(), "cd".into())]),
            "tizenforge-install 1\nnonce 5\napk /d/base.apk ab\napk /d/split_0.apk cd\n"
        );
    }
}
