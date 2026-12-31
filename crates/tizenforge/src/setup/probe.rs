//! Runs the probe app through SDB before setup installs the TizenForge packages.
//!
//! The probe app is a small TizenForge app. It runs in the owner context and loads the
//! system libraries and functions that TizenForge apps need. It also reads TV facts that
//! SDB cannot read. The app and the PC exchange files in the SDK staging folder, because
//! SDB cannot read file content on newer firmware.

use super::helper::{Helper, POLL_INTERVAL, TIMEOUT};
use crate::error::{Error, Result};
use crate::home::CHECK_LIBRARIES;
use crate::paths::SDK_TMP;
use crate::session::Host;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const PROBE: Helper = Helper { id: "io.github.tizenforge.probe", title: "the probe app", prefix: "tizenforge-probe." };

/// The TV identity that the probe reads from the fixed system files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirmwareInfo {
    pub model: String,
    pub tizen: String,
    pub firmware: String,
    pub build: String,
}

/// What the probe found for the .NET runtime.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RuntimeState {
    Supported,
    /// It starts apps, but not the Home helper of the root setup.
    Old,
    Missing,
    #[default]
    Unavailable,
}

/// What the probe app verified in the owner context.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProbeResult {
    pub libraries: u64,
    pub symbols: u64,
    pub loaded: u64,
    pub firmware: Option<FirmwareInfo>,
    pub runtime: RuntimeState,
    pub wayland: Option<bool>,
    pub space: Option<u64>,
    pub clock: Option<bool>,
    pub screen: Option<bool>,
    /// True if the loader copied the code of the app, because the TV refused a mapping of the file.
    pub copied: Option<bool>,
}

/// Installs the probe app, runs the check and removes the app again.
pub fn run(host: &dyn Host, sign_dir: Option<&str>) -> Result<ProbeResult> {
    let package = crate::session::asset("probe.tpk")?;
    run_package(host, &package, TIMEOUT, POLL_INTERVAL, sign_dir)
}

/// Forces the SDB path, so the probe always installs as owner, even when SSH (Root) works.
struct SdbHost<'a>(&'a dyn Host);

impl Host for SdbHost<'_> {
    fn run(&self, script: &str, timeout: u64, check: bool) -> Result<String> {
        self.0.run(script, timeout, check)
    }
    fn pull(&self, remote: &str, local: &str) -> Result<String> {
        self.0.pull(remote, local)
    }
    fn push(&self, data: &[u8], remote: &str, mode: u32) -> Result<()> {
        self.0.push(data, remote, mode)
    }
    fn push_to_sdk_tmp(&self, data: &[u8], remote: &str, mode: u32) -> Result<()> {
        self.0.push_to_sdk_tmp(data, remote, mode)
    }
    fn sdb_service(&self, name: &str, timeout: u64) -> Result<String> {
        self.0.sdb_service(name, timeout)
    }
    fn has_root(&self) -> Result<bool> {
        Ok(false)
    }
    fn exists(&self, remote: &str) -> Result<bool> {
        self.0.exists(remote)
    }
    fn exist_many(&self, paths: &[String]) -> Result<Vec<bool>> {
        self.0.exist_many(paths)
    }
    fn list(&self, folder: &str) -> Result<Vec<String>> {
        self.0.list(folder)
    }
    fn reachable(&self, timeout: u64) -> bool {
        self.0.reachable(timeout)
    }
}

fn run_package(host: &dyn Host, package: &[u8], timeout: Duration, poll: Duration, sign_dir: Option<&str>) -> Result<ProbeResult> {
    let sdb = SdbHost(host);
    PROBE.install(&sdb, package, sign_dir)?;
    let result = (|| -> Result<ProbeResult> {
        let token = PROBE.ask(&sdb, &request_text(CHECK_LIBRARIES, now_seconds()), timeout, poll)?;
        let mut result = expected();
        let names = sdb.list(SDK_TMP).unwrap_or_default();
        parse_markers(&names, &token, &mut result);
        Ok(result)
    })();
    let cleanup = PROBE.uninstall(&sdb);
    let result = result.map_err(|error| Error::message(format!("{error}. The TV cannot run TizenForge apps")))?;
    cleanup?;
    Ok(result)
}

fn now_seconds() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs())
}

fn request_text(libraries: &[(&str, &[&str])], now: u64) -> String {
    let mut text = String::new();
    for (library, symbols) in libraries {
        text.push_str(library);
        for symbol in *symbols {
            text.push(' ');
            text.push_str(symbol);
        }
        text.push('\n');
    }
    text.push_str(&format!("firmware\nruntime\nwayland\nspace\nscreen\nclock {now}\n"));
    text
}

fn expected() -> ProbeResult {
    let symbols = CHECK_LIBRARIES.iter().map(|(_, symbols)| symbols.len() as u64).sum();
    ProbeResult { libraries: CHECK_LIBRARIES.len() as u64 + 1, symbols, loaded: CHECK_LIBRARIES.len() as u64, ..Default::default() }
}

fn parse_markers(names: &[String], token: &str, result: &mut ProbeResult) {
    let prefix = format!("{}{token}.", PROBE.prefix);
    for name in names {
        let Some(marker) = name.strip_prefix(&prefix) else {
            continue;
        };
        match marker {
            "firmware.unavailable" => result.firmware = None,
            _ if marker.starts_with("firmware.") => {
                if let Some(info) = decode_firmware(&marker["firmware.".len()..]) {
                    result.firmware = Some(info);
                }
            }
            "runtime.supported" => result.runtime = RuntimeState::Supported,
            "runtime.old" => result.runtime = RuntimeState::Old,
            "runtime.missing" => result.runtime = RuntimeState::Missing,
            "runtime.unavailable" => result.runtime = RuntimeState::Unavailable,
            "wayland.yes" => result.wayland = Some(true),
            "wayland.no" => result.wayland = Some(false),
            _ if marker == "wayland.unavailable" => result.wayland = None,
            "space.unavailable" => result.space = None,
            _ if marker.starts_with("space.") => {
                if let Ok(bytes) = marker["space.".len()..].parse::<u64>() {
                    result.space = Some(bytes);
                }
            }
            "step.rust.file" => result.copied = Some(false),
            "step.rust.copy" => result.copied = Some(true),
            "clock.ok" => result.clock = Some(true),
            "clock.bad" => result.clock = Some(false),
            "screen.on" => result.screen = Some(true),
            "screen.off" => result.screen = Some(false),
            _ => {}
        }
    }
}

fn decode_firmware(encoded: &str) -> Option<FirmwareInfo> {
    let bytes = hex::decode(encoded).ok()?;
    let text = String::from_utf8(bytes).ok()?;
    let mut parts = text.split('\x1f');
    let model = parts.next()?.to_string();
    let tizen = parts.next()?.to_string();
    let firmware = parts.next()?.to_string();
    let build = parts.next()?.to_string();
    (parts.next().is_none()).then_some(FirmwareInfo { model, tizen, firmware, build })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    const RESULT_PREFIX: &str = PROBE.prefix;
    const REQUEST_NAME: &str = "tizenforge-probe.request";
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
    fn a_probe_request_carries_the_libraries_and_tv_facts() {
        let text = request_text(&[("libc.so.6", &["getuid", "open"])], 123);
        assert!(text.starts_with("libc.so.6 getuid open\n"), "{text}");
        assert!(text.ends_with("firmware\nruntime\nwayland\nspace\nscreen\nclock 123\n"), "{text}");
        let expected = expected();
        assert_eq!(expected.libraries, CHECK_LIBRARIES.len() as u64 + 1);
        assert_eq!(expected.loaded, CHECK_LIBRARIES.len() as u64);
        assert!(expected.symbols > 0);
    }

    #[test]
    fn the_probe_app_runs_and_is_removed() {
        let host = MockHost::default();
        *host.result.borrow_mut() = format!("{RESULT_PREFIX}%s.ok");
        let result = run_package(&host, &signed_tpk(), Duration::ZERO, Duration::ZERO, None).unwrap();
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
    fn the_probe_install_uses_the_sign_dir() {
        let host = MockHost::default();
        let folder = tempfile::tempdir().unwrap();
        let sign_dir = folder.path().to_str().unwrap();
        let error = run_package(&host, &signed_tpk(), Duration::ZERO, Duration::ZERO, Some(sign_dir)).unwrap_err().to_string();
        assert!(error.contains(&format!("cannot read password in {}", folder.path().display())), "{error}");
    }

    #[test]
    fn the_probe_markers_fill_the_extra_facts() {
        let token = "0123456789abcdef0123456789abcdef";
        let prefix = format!("{RESULT_PREFIX}{token}.");
        let encoded = hex::encode("T-PTMCDEUC\x1f7.0.0\x1fT-PTMCDEUC-2005.3\x1f2026-11-13");
        let mut result = expected();
        parse_markers(
            &[
                format!("{prefix}firmware.{encoded}"),
                format!("{prefix}runtime.supported"),
                format!("{prefix}wayland.yes"),
                format!("{prefix}space.2000000000"),
                format!("{prefix}clock.ok"),
                format!("{prefix}screen.on"),
            ],
            token,
            &mut result,
        );
        assert_eq!(
            result.firmware,
            Some(FirmwareInfo {
                model: "T-PTMCDEUC".into(),
                tizen: "7.0.0".into(),
                firmware: "T-PTMCDEUC-2005.3".into(),
                build: "2026-11-13".into(),
            })
        );
        assert_eq!(result.runtime, RuntimeState::Supported);
        assert_eq!(result.wayland, Some(true));
        assert_eq!(result.space, Some(2_000_000_000));
        assert_eq!(result.clock, Some(true));
        assert_eq!(result.screen, Some(true));
    }

    #[test]
    fn the_probe_reports_unavailable_tv_facts() {
        let token = "0123456789abcdef0123456789abcdef";
        let prefix = format!("{RESULT_PREFIX}{token}.");
        let mut result = expected();
        parse_markers(
            &[
                format!("{prefix}firmware.unavailable"),
                format!("{prefix}runtime.unavailable"),
                format!("{prefix}wayland.unavailable"),
                format!("{prefix}space.unavailable"),
            ],
            token,
            &mut result,
        );
        assert_eq!(result.firmware, None);
        assert_eq!(result.runtime, RuntimeState::Unavailable);
        assert_eq!(result.wayland, None);
        assert_eq!(result.space, None);
    }

    #[test]
    fn a_failed_probe_removes_the_app() {
        let host = MockHost::default();
        *host.result.borrow_mut() = format!("{RESULT_PREFIX}%s.failed");
        let error = run_package(&host, &signed_tpk(), Duration::ZERO, Duration::ZERO, None).unwrap_err().to_string();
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
        let error = PROBE.wait(&host, token, Duration::ZERO, Duration::ZERO).unwrap_err().to_string();
        assert!(error.contains("libc.so.6 not found"), "{error}");
    }

    #[test]
    fn a_timeout_names_the_start_steps_of_the_request() {
        let token = "0123456789abcdef0123456789abcdef";
        let step = |token: &str, name: &str| format!("{RESULT_PREFIX}{token}.step.{name}");
        let host = MockHost {
            lists: RefCell::new(vec![
                step(token, "mapped.copy.mprotect-1"),
                step(token, "dotnet"),
                step("ffffffffffffffffffffffffffffffff", "rust.file"),
            ]),
            ..MockHost::default()
        };
        let error = PROBE.wait(&host, token, Duration::ZERO, Duration::ZERO).unwrap_err().to_string();
        assert!(error.ends_with("Completed start steps: dotnet, mapped.copy.mprotect-1"), "{error}");
        host.lists.borrow_mut().clear();
        let error = PROBE.wait(&host, token, Duration::ZERO, Duration::ZERO).unwrap_err().to_string();
        assert!(error.ends_with("No start step completed"), "{error}");
    }

    #[test]
    fn a_probe_without_an_answer_times_out() {
        let host = MockHost::default();
        let error = PROBE.wait(&host, "0123456789abcdef0123456789abcdef", Duration::ZERO, Duration::ZERO).unwrap_err().to_string();
        assert!(error.contains("gave no answer"), "{error}");
    }
}
