//! Runs the probe app through SDB before setup installs the TizenForge packages.
//!
//! The probe app is a small TizenForge app. It runs in the owner context and loads the
//! system libraries and functions that TizenForge apps need. The app and the PC exchange
//! files in the SDK staging folder, because SDB cannot read file content on newer firmware.

use crate::error::{Error, Result};
use crate::home::CHECK_LIBRARIES;
use crate::paths::SDK_TMP;
use crate::session::Host;
use rand_core::{OsRng, RngCore};
use std::fs;
use std::time::{Duration, Instant};

/// The package ID and the app ID of the probe app.
pub const PACKAGE: &str = "io.github.tizenforge.probe";
/// The request file in the SDK staging folder.
pub const REQUEST_NAME: &str = "tizenforge-probe.request";
/// The prefix of the result files in the SDK staging folder.
pub const RESULT_PREFIX: &str = "tizenforge-probe.";
/// The wait for the first answer of the probe app.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(45);
/// The wait between two checks of the result files.
pub const POLL_INTERVAL: Duration = Duration::from_millis(500);

/// What the probe app verified in the owner context.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProbeResult {
    pub libraries: u64,
    pub symbols: u64,
}

/// Installs the probe app, runs the library check and removes the app again.
pub fn run(host: &dyn Host) -> Result<ProbeResult> {
    let package = crate::session::asset("probe.tpk")?;
    run_package(host, &package, PROBE_TIMEOUT, POLL_INTERVAL)
}

fn run_package(host: &dyn Host, package: &[u8], timeout: Duration, poll: Duration) -> Result<ProbeResult> {
    let temporary = tempfile::Builder::new().suffix(".tpk").tempfile()?;
    fs::write(temporary.path(), package)?;
    let options = crate::install::Options { sign_dir: None, autostart: crate::install::Autostart::Off, confirm: None };
    if crate::install::pkgmgr_has(host, PACKAGE)? {
        let _ = crate::install::uninstall(host, PACKAGE);
    }
    if let Err(error) = crate::install::install_package(host, temporary.path(), &options) {
        let _ = uninstall(host);
        return Err(error);
    }
    let token = random_token()?;
    let request = request_text(&token, CHECK_LIBRARIES);
    let request_path = format!("{SDK_TMP}/{REQUEST_NAME}");
    let started = host
        .push_to_sdk_tmp(request.as_bytes(), &request_path, 0o644)
        .and_then(|()| host.sdb_service(&format!("appcmd:runapp:{PACKAGE}"), 60))
        .and_then(|output| {
            if output.contains("successfully launched") || output.contains("already running") {
                Ok(())
            } else {
                Err(Error::message(format!("the probe app did not start: {}", output.trim())))
            }
        });
    let result = started.and_then(|()| wait_result(host, &token, timeout, poll));
    let cleanup = uninstall(host);
    match (result, cleanup) {
        (Ok(result), Ok(())) => Ok(result),
        (Ok(_), Err(error)) => Err(error),
        (Err(error), _) => Err(error),
    }
}

fn uninstall(host: &dyn Host) -> Result<()> {
    if !crate::install::pkgmgr_has(host, PACKAGE)? {
        return Ok(());
    }
    if let Err(error) = crate::install::uninstall(host, PACKAGE) {
        return Err(Error::message(format!("the removal of {PACKAGE} failed after the probe: {error}")));
    }
    if crate::install::pkgmgr_has(host, PACKAGE)? {
        return Err(Error::message(format!("{PACKAGE} is still installed after the probe")));
    }
    Ok(())
}

fn random_token() -> Result<String> {
    let mut bytes = [0u8; 16];
    OsRng.try_fill_bytes(&mut bytes).map_err(|error| Error::message(format!("cannot make a probe token: {error}")))?;
    Ok(hex::encode(bytes))
}

fn request_text(token: &str, libraries: &[(&str, &[&str])]) -> String {
    let mut text = format!("{token}\n");
    for (library, symbols) in libraries {
        text.push_str(library);
        for symbol in *symbols {
            text.push(' ');
            text.push_str(symbol);
        }
        text.push('\n');
    }
    text
}

fn expected() -> ProbeResult {
    let symbols = CHECK_LIBRARIES.iter().map(|(_, symbols)| symbols.len() as u64).sum();
    ProbeResult { libraries: CHECK_LIBRARIES.len() as u64 + 1, symbols }
}

fn wait_result(host: &dyn Host, token: &str, timeout: Duration, poll: Duration) -> Result<ProbeResult> {
    let ok = format!("{SDK_TMP}/{RESULT_PREFIX}{token}.ok");
    let failed = format!("{SDK_TMP}/{RESULT_PREFIX}{token}.failed");
    let deadline = Instant::now() + timeout;
    loop {
        let found = host.exist_many(&[ok.clone(), failed.clone()])?;
        if found[0] {
            return Ok(expected());
        }
        if found[1] {
            let detail = failure_detail(host, token);
            return Err(Error::message(match detail {
                Some(detail) => format!("the probe app failed on the TV: {detail}"),
                None => "the probe app failed on the TV".into(),
            }));
        }
        if Instant::now() >= deadline {
            return Err(Error::message(format!(
                "the probe app gave no answer within {} s. The TV cannot run TizenForge apps",
                timeout.as_secs()
            )));
        }
        std::thread::sleep(poll);
    }
}

fn failure_detail(host: &dyn Host, token: &str) -> Option<String> {
    let prefix = format!("{RESULT_PREFIX}{token}.why.");
    let names = host.list(SDK_TMP).ok()?;
    let name = names.iter().find_map(|name| name.strip_prefix(&prefix))?;
    Some(name.replace('_', " ").trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    const TPK: &str = r#"<manifest xmlns="http://tizen.org/ns/packages" package="io.github.tizenforge.probe">
    <service-application appid="io.github.tizenforge.probe"/>
</manifest>"#;

    struct MockHost {
        installed: RefCell<bool>,
        pushes: RefCell<Vec<(Vec<u8>, String)>>,
        services: RefCell<Vec<String>>,
        request: RefCell<String>,
        result: RefCell<String>,
        lists: RefCell<Vec<String>>,
    }

    impl Default for MockHost {
        fn default() -> MockHost {
            MockHost {
                installed: RefCell::new(false),
                pushes: RefCell::new(Vec::new()),
                services: RefCell::new(Vec::new()),
                request: RefCell::new(String::new()),
                result: RefCell::new(String::new()),
                lists: RefCell::new(Vec::new()),
            }
        }
    }

    impl Host for MockHost {
        fn run(&self, _script: &str, _timeout: u64, _check: bool) -> Result<String> {
            Ok(String::new())
        }
        fn pull(&self, _remote: &str, _local: &str) -> Result<String> {
            Ok(String::new())
        }
        fn push(&self, _data: &[u8], _remote: &str, _mode: u32) -> Result<()> {
            Ok(())
        }
        fn push_to_sdk_tmp(&self, data: &[u8], remote: &str, _mode: u32) -> Result<()> {
            self.pushes.borrow_mut().push((data.to_vec(), remote.to_string()));
            if remote.ends_with(REQUEST_NAME) {
                *self.request.borrow_mut() = String::from_utf8_lossy(data).into_owned();
                let token = self.request.borrow().lines().next().unwrap_or("").to_string();
                let marker = self.result.borrow().replace("%s", &token);
                *self.result.borrow_mut() = marker;
            }
            Ok(())
        }
        fn sdb_service(&self, name: &str, _timeout: u64) -> Result<String> {
            self.services.borrow_mut().push(name.to_string());
            if name == "shell:0 vd_appinstall io.github.tizenforge.probe /home/owner/share/tmp/sdk_tools/tmp/io.github.tizenforge.probe.tpk"
            {
                *self.installed.borrow_mut() = true;
                return Ok("install completed".into());
            }
            if name == "shell:0 vd_appuninstall io.github.tizenforge.probe" {
                *self.installed.borrow_mut() = false;
                return Ok("uninstall completed".into());
            }
            if name == "appcmd:runapp:io.github.tizenforge.probe" {
                *self.lists.borrow_mut() = vec![self.result.borrow().clone()];
                return Ok("successfully launched".into());
            }
            if name == "appcmd:appinfo:io.github.tizenforge.probe" {
                if *self.installed.borrow() {
                    return Ok(
                        "appcmd_exitcode:0\nappcmd_returnstr:io.github.tizenforge.probe:service:io.github.tizenforge.probe:service\n"
                            .into(),
                    );
                }
                return Ok("appcmd_exitcode:-1\n".into());
            }
            Ok(String::new())
        }
        fn has_root(&self) -> Result<bool> {
            Ok(false)
        }
        fn exist_many(&self, paths: &[String]) -> Result<Vec<bool>> {
            let names = self.lists.borrow();
            Ok(paths.iter().map(|path| path.rsplit('/').next().is_some_and(|name| names.iter().any(|known| known == name))).collect())
        }
        fn list(&self, _folder: &str) -> Result<Vec<String>> {
            Ok(self.lists.borrow().clone())
        }
        fn reachable(&self, _timeout: u64) -> bool {
            true
        }
    }

    fn signed_tpk() -> Vec<u8> {
        let mut output = std::io::Cursor::new(Vec::new());
        {
            let mut archive = zip::ZipWriter::new(&mut output);
            let options = SimpleFileOptions::default();
            archive.start_file("tizen-manifest.xml", options).unwrap();
            archive.write_all(TPK.as_bytes()).unwrap();
            archive.start_file("author-signature.xml", options).unwrap();
            archive.write_all(b"").unwrap();
            archive.start_file("signature1.xml", options).unwrap();
            archive.write_all(b"").unwrap();
            archive.finish().unwrap();
        }
        output.into_inner()
    }

    #[test]
    fn a_probe_request_carries_the_token_and_the_libraries() {
        let text = request_text("0123456789abcdef0123456789abcdef", &[("libc.so.6", &["getuid", "open"])]);
        assert_eq!(text, "0123456789abcdef0123456789abcdef\nlibc.so.6 getuid open\n");
        let expected = expected();
        assert_eq!(expected.libraries, CHECK_LIBRARIES.len() as u64 + 1);
        assert!(expected.symbols > 0);
    }

    #[test]
    fn the_probe_app_runs_and_is_removed() {
        let host = MockHost::default();
        *host.result.borrow_mut() = format!("{RESULT_PREFIX}%s.ok");
        let result = run_package(&host, &signed_tpk(), Duration::ZERO, Duration::ZERO).unwrap();
        assert_eq!(result, expected());
        let services = host.services.borrow().clone();
        assert!(
            services.iter().any(|name| name
                == "shell:0 vd_appinstall io.github.tizenforge.probe /home/owner/share/tmp/sdk_tools/tmp/io.github.tizenforge.probe.tpk"),
            "{services:?}"
        );
        assert!(services.iter().any(|name| name == "appcmd:runapp:io.github.tizenforge.probe"), "{services:?}");
        assert!(services.iter().any(|name| name == "shell:0 vd_appuninstall io.github.tizenforge.probe"), "{services:?}");
        assert!(!*host.installed.borrow());
        let pushes = host.pushes.borrow();
        assert!(pushes.iter().any(|(_, remote)| remote.ends_with(REQUEST_NAME)));
    }

    #[test]
    fn a_failed_probe_removes_the_app() {
        let host = MockHost::default();
        *host.result.borrow_mut() = format!("{RESULT_PREFIX}%s.failed");
        let error = run_package(&host, &signed_tpk(), Duration::ZERO, Duration::ZERO).unwrap_err().to_string();
        assert!(error.contains("probe app failed"), "{error}");
        assert!(!*host.installed.borrow());
    }

    #[test]
    fn a_failed_probe_reports_the_reason() {
        let token = "0123456789abcdef0123456789abcdef";
        let host = MockHost {
            lists: RefCell::new(vec![format!("{RESULT_PREFIX}{token}.failed"), format!("{RESULT_PREFIX}{token}.why.libc.so.6_not_found")]),
            ..MockHost::default()
        };
        let error = wait_result(&host, token, Duration::ZERO, Duration::ZERO).unwrap_err().to_string();
        assert!(error.contains("libc.so.6 not found"), "{error}");
    }

    #[test]
    fn a_probe_without_an_answer_times_out() {
        let host = MockHost::default();
        let error = wait_result(&host, "0123456789abcdef0123456789abcdef", Duration::ZERO, Duration::ZERO).unwrap_err().to_string();
        assert!(error.contains("gave no answer"), "{error}");
    }
}
