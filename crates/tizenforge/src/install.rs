use crate::error::{Error, Result, tail_chars};
use crate::paths::{APPS_RW, PARSER_DB};
use crate::session::{Host, READ_HOME_APP, quote as q};
use regex::Regex;
use std::collections::{BTreeSet, HashSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};

pub const INSTALL_DIR: &str = "/home/owner/share/tmp/sdk_tools/tmp";

/// A text value for an SQL statement.
pub fn sql_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

pub fn validate_package_id(value: &str) -> Result<()> {
    crate::validate::validate_id("package ID", value)
}

pub fn validate_app_id(value: &str) -> Result<()> {
    if crate::validate::valid_id(value) { Ok(()) } else { Err(Error::message(format!("not an app ID: {value}"))) }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestApp {
    pub package: String,
    pub app_id: String,
    pub service: bool,
    pub on_boot: bool,
    pub auto_restart: bool,
}

fn package_error(path: &Path, error: impl std::fmt::Display) -> Error {
    Error::message(format!("{}: {error}", path.display()))
}

fn flag(node: roxmltree::Node, name: &str) -> bool {
    node.attribute(name).unwrap_or("").trim().eq_ignore_ascii_case("true")
}

fn open_package(path: &Path) -> Result<zip::ZipArchive<File>> {
    let file = File::open(path)?;
    zip::ZipArchive::new(file).map_err(|error| package_error(path, error))
}

fn entry_names(path: &Path, archive: &zip::ZipArchive<File>) -> Result<Vec<String>> {
    archive.file_names().map(|name| name.map(|name| name.into_owned()).map_err(|error| package_error(path, error))).collect()
}

fn read_entry(path: &Path, archive: &mut zip::ZipArchive<File>, name: &str) -> Result<String> {
    let mut entry = archive.by_name(name).map_err(|error| package_error(path, error))?;
    let mut text = String::new();
    entry.read_to_string(&mut text).map_err(|error| package_error(path, error))?;
    Ok(text)
}

pub fn is_signed(package: &Path) -> Result<bool> {
    let archive = open_package(package)?;
    let mut author = false;
    let mut signature = false;
    for name in entry_names(package, &archive)? {
        match name.as_str() {
            "author-signature.xml" => author = true,
            "signature1.xml" => signature = true,
            _ => {}
        }
    }
    Ok(author && signature)
}

pub fn parse_tizen_manifest(text: &str) -> Result<Vec<ManifestApp>> {
    let document = roxmltree::Document::parse(text).map_err(|error| Error::message(format!("the manifest is not XML: {error}")))?;
    let root = document.root_element();
    let root_package = root.attribute("package").ok_or_else(|| Error::message("the manifest has no package"))?;
    validate_package_id(root_package)?;
    let mut apps = Vec::new();
    for node in root.children().filter(roxmltree::Node::is_element) {
        let kind = node.tag_name().name();
        if kind == "ui-application" || kind == "service-application" {
            let app_id = node.attribute("appid").ok_or_else(|| Error::message("the manifest has no appid"))?;
            validate_app_id(app_id)?;
            apps.push(ManifestApp {
                package: root_package.to_string(),
                app_id: app_id.to_string(),
                service: kind == "service-application",
                on_boot: flag(node, "on-boot"),
                auto_restart: flag(node, "auto-restart"),
            });
        }
    }
    Ok(apps)
}

pub fn manifest_apps(package: &Path) -> Result<Vec<ManifestApp>> {
    let mut archive = open_package(package)?;
    let names: HashSet<String> = entry_names(package, &archive)?.into_iter().collect();
    if names.contains("tizen-manifest.xml") {
        let text = read_entry(package, &mut archive, "tizen-manifest.xml")?;
        let apps = parse_tizen_manifest(&text).map_err(|error| package_error(package, error))?;
        if !apps.is_empty() {
            return Ok(apps);
        }
    } else if names.contains("config.xml") {
        let text = read_entry(package, &mut archive, "config.xml")?;
        let document = roxmltree::Document::parse(&text).map_err(|error| package_error(package, error))?;
        let root = document.root_element();
        let tizen = |name: &'static str| {
            root.children().filter(move |node| {
                node.is_element() && node.tag_name().name() == name && node.tag_name().namespace() == Some("http://tizen.org/ns/widgets")
            })
        };
        if let Some(element) = tizen("application").next() {
            let package_id =
                element.attribute("package").ok_or_else(|| Error::message(format!("{}: the widget has no package", package.display())))?;
            validate_package_id(package_id)?;
            let app_id = element.attribute("id").ok_or_else(|| Error::message(format!("{}: the widget has no id", package.display())))?;
            validate_app_id(app_id)?;
            let mut apps = vec![ManifestApp {
                package: package_id.to_string(),
                app_id: app_id.to_string(),
                service: false,
                on_boot: false,
                auto_restart: false,
            }];
            for node in tizen("service") {
                let app_id = node.attribute("id").ok_or_else(|| Error::message(format!("{}: a service has no id", package.display())))?;
                validate_app_id(app_id)?;
                apps.push(ManifestApp {
                    package: package_id.to_string(),
                    app_id: app_id.to_string(),
                    service: true,
                    on_boot: flag(node, "on-boot"),
                    auto_restart: flag(node, "auto-restart"),
                });
            }
            return Ok(apps);
        }
    }
    Err(Error::message(format!("{} has no application", package.display())))
}

/// The UI application, or the first application when there is no UI application.
pub fn package_ids(package: &Path) -> Result<(String, String)> {
    let apps = manifest_apps(package)?;
    let app = apps.iter().min_by_key(|app| app.service).expect("manifest_apps returns at least one app");
    Ok((app.package.clone(), app.app_id.clone()))
}

pub fn signed_bytes(package: &Path, sign_dir: Option<&str>) -> Result<Vec<u8>> {
    if sign_dir.is_none() && is_signed(package)? {
        return Ok(fs::read(package)?);
    }
    let temporary = tempfile::tempdir()?;
    let extension = package.extension().and_then(|value| value.to_str()).unwrap_or("");
    let signed = temporary.path().join(if extension.is_empty() { "signed".to_string() } else { format!("signed.{extension}") });
    let mut command = Command::new("tizenforge-sign");
    command.arg(package).arg(&signed).stdout(Stdio::null());
    match sign_dir {
        Some(directory) => {
            command.env("TV_SIGN_DIR", directory);
        }
        None => {
            command.env_remove("TV_SIGN_DIR");
        }
    }
    let status = command.status().map_err(|error| Error::message(format!("tizenforge-sign failed: {error}")))?;
    if !status.success() {
        let code = status.code().map(|code| code.to_string()).unwrap_or_else(|| "signal".to_string());
        return Err(Error::message(format!("tizenforge-sign failed with exit code {code}")));
    }
    Ok(fs::read(&signed)?)
}

fn set_service_flags(host: &dyn Host, apps: &[ManifestApp]) -> Result<()> {
    let updates: Vec<String> = apps
        .iter()
        .map(|app| {
            format!(
                "UPDATE package_app_info SET app_onboot='{}', app_autorestart='{}' WHERE app_id={}",
                app.on_boot,
                app.auto_restart,
                sql_literal(&app.app_id)
            )
        })
        .collect();
    let ids: Vec<String> = apps.iter().map(|app| sql_literal(&app.app_id)).collect();
    let query = format!("select app_id, app_onboot, app_autorestart from package_app_info where app_id in ({})", ids.join(", "));
    let out = host.run(
        &format!(
            "sqlite3 -bail -cmd '.timeout 5000' {PARSER_DB} {} && sqlite3 -readonly {PARSER_DB} {}",
            q(&updates.join("; ")),
            q(&query)
        ),
        60,
        true,
    )?;
    let have: BTreeSet<String> = out.lines().filter(|line| !line.is_empty()).map(str::to_string).collect();
    let want: BTreeSet<String> = apps.iter().map(|app| format!("{}|{}|{}", app.app_id, app.on_boot, app.auto_restart)).collect();
    if have != want {
        return Err(Error::message(format!(
            "the on-boot flags of {} did not change: {}",
            apps[0].package,
            have.into_iter().collect::<Vec<_>>().join(", ")
        )));
    }
    Ok(())
}

fn prepare_data_dir(host: &dyn Host, package: &str) -> Result<()> {
    let path = format!("{}/{package}/data", crate::paths::APPS_RW);
    host.run(
        &format!(
            "mkdir -p {0} && chown owner:system_share {0} && chmod 2755 {0} && chsmack -a {1} {0}",
            q(&path),
            q(&format!("User::Pkg::{package}"))
        ),
        60,
        true,
    )?;
    Ok(())
}

fn last_lines(text: &str) -> String {
    let lines: Vec<&str> = text.trim().lines().collect();
    let start = lines.len().saturating_sub(2);
    lines[start..].join("\n")
}

pub fn install_package(host: &dyn Host, path: &Path, sign_dir: Option<&str>, root: bool) -> Result<String> {
    install_package_with(host, path, sign_dir, root)
}

fn install_package_with(host: &dyn Host, path: &Path, sign_dir: Option<&str>, root: bool) -> Result<String> {
    let kind = path.extension().and_then(|value| value.to_str()).unwrap_or("");
    if kind != "wgt" && kind != "tpk" {
        return Err(Error::message(format!("unknown package type: {}", path.display())));
    }
    let apps = manifest_apps(path)?;
    let app = apps.iter().min_by_key(|app| app.service).expect("manifest_apps returns at least one app");
    let package = app.package.clone();
    let app_id = app.app_id.clone();
    let service: Vec<&ManifestApp> = apps.iter().filter(|app| app.service).collect();
    let flags: Vec<ManifestApp> = service.iter().copied().filter(|app| app.on_boot || app.auto_restart).cloned().collect();
    if !root && !flags.is_empty() {
        return Err(Error::message(format!("{package} needs root for its on-boot flags, and tizenforge has no root on this TV")));
    }
    let remote = format!("{INSTALL_DIR}/{package}.{kind}");
    let data = signed_bytes(path, sign_dir)?;
    host.push_to_sdk_tmp(&data, &remote, 0o644)?;
    let out = host.sdb_service(&format!("shell:0 vd_appinstall {} {}", q(&app_id), q(&remote)), 300)?;
    if root {
        host.run(&format!("rm -f {}", q(&remote)), 60, false)?;
    } else {
        let _ = host.run_sdk(&format!("rm -f {}", q(&remote)), 60);
    }
    if !out.contains("install completed") {
        return Err(Error::message(format!("vd_appinstall failed: {}", tail_chars(out.trim(), 300))));
    }
    if !root {
        return Ok(last_lines(&out));
    }
    if !service.is_empty() {
        prepare_data_dir(host, &package)?;
    }
    if !flags.is_empty() {
        set_service_flags(host, &flags)?;
    }
    Ok(last_lines(&out))
}

// Tizen ends the old instance, starts an on-boot service only at boot, and rejects a launch while the old instance ends.
// The old instance can still count as running, so the service must run in three checks in a row.
fn start_script(app: &ManifestApp) -> String {
    let app_id = &app.app_id;
    // Without auto-restart the service can do its work and end before the first check, so the accepted launch counts.
    if app.auto_restart {
        format!(
            "n=0; for i in $(seq 20); do if app_launcher -r {0} | grep -q 'result: running'; then n=$((n+1)); [ $n = 3 ] && exit 0; else n=0; app_launcher -s {0} > /dev/null 2>&1; fi; sleep 1; done; exit 1",
            q(app_id)
        )
    } else {
        format!(
            "for i in $(seq 20); do app_launcher -s {} 2>&1 | grep -q 'successfully launched' && exit 0; sleep 1; done; exit 1",
            q(app_id)
        )
    }
}

fn start_service(host: &dyn Host, app: &ManifestApp) -> Result<()> {
    let app_id = &app.app_id;
    host.run(&start_script(app), 90, true)
        .map(drop)
        .map_err(|error| Error::message(format!("the package is installed, but its service {app_id} did not start: {error}")))
}

/// The services that the user turned off on the Startup page. TizenForge System disables them again after an install.
fn services_off(host: &dyn Host) -> Result<HashSet<String>> {
    let text = host.run(&format!("cat {APPS_RW}/io.github.tizenforge.system/data/services-off 2>/dev/null; true"), 30, false)?;
    Ok(text.lines().map(str::to_string).collect())
}

pub fn install(host: &dyn Host, path: &Path, sign_dir: Option<&str>) -> Result<String> {
    let root = host.has_root()?;
    let out = install_package(host, path, sign_dir, root)?;
    if root {
        let apps = manifest_apps(path)?;
        // A service that fails must not keep the others from their start.
        let mut services: Vec<&ManifestApp> = apps.iter().filter(|app| app.service && app.on_boot).collect();
        if !services.is_empty() {
            let off = services_off(host)?;
            services.retain(|app| !off.contains(&app.app_id));
        }
        let services: Vec<Result<()>> = services.into_iter().map(|app| start_service(host, app)).collect();
        host.run(&format!("{READ_HOME_APP}; app_launcher -r \"$h\" | grep -q 'result: running' || app_launcher -s \"$h\""), 60, false)?;
        services.into_iter().collect::<Result<()>>()?;
    }
    Ok(out)
}

/// Uninstalls with `vd_appuninstall` and with root falls back to `pkgcmd`. The WAS database of `vd_appuninstall` does
/// not know some packages, for example the apps that TizenForge System installed and TizenForge Firewall.
pub fn uninstall(host: &dyn Host, package: &str) -> Result<String> {
    validate_package_id(package)?;
    if package == FIREWALL && host.has_root()? {
        host.run(&release_wifi_script(), 30, false)?;
    }
    let error = match was_uninstall(host, package) {
        Ok(out) => return Ok(out),
        Err(error) => error,
    };
    if !host.has_root()? || !pkgmgr_has(host, package)? {
        return Err(error);
    }
    let out = host.run(&format!("/usr/bin/pkgcmd -u -n {} < /dev/null 2>&1", q(package)), 330, false)?;
    if pkgmgr_has(host, package)? {
        return Err(Error::message(format!("{error}; pkgcmd failed: {}", tail_chars(out.trim(), 300))));
    }
    Ok(last_lines(&out))
}

const FIREWALL: &str = "io.github.tizenforge.firewall";
/// The firewall keeps this list outside its data folder, so it stays after an uninstall.
pub(crate) const WIFI_LIST: &str = "/var/lib/connman/tizenforge-firewall.wifi";

/// The option `wifi waits` of the firewall writes `AutoConnect=false` to the saved WiFi profiles, and its list in the data
/// folder names them. The uninstall deletes that list, so without this step the TV keeps WiFi off at each start.
pub(crate) fn release_wifi_script() -> String {
    let old = format!("{APPS_RW}/{FIREWALL}/data/firewall.wifi");
    format!(
        "for list in {list} {old}; do [ -f \"$list\" ] && while read -r id; do case \"$id\" in wifi_*[!A-Za-z0-9_]*) ;; wifi_?*) \
         s=/var/lib/connman/$id/settings; [ -f \"$s\" ] && sed -i 's/^AutoConnect=false$/AutoConnect=true/' \"$s\";; esac; \
         done < \"$list\"; done; rm -f {list}; true",
        list = q(WIFI_LIST),
        old = q(&old)
    )
}

fn pkgmgr_has(host: &dyn Host, package: &str) -> Result<bool> {
    let sql = format!("select 1 from package_info where package={}", sql_literal(package));
    let out = host.run(&format!("sqlite3 {PARSER_DB} {}", q(&sql)), 30, false)?;
    Ok(out.trim() == "1")
}

fn was_uninstall(host: &dyn Host, package: &str) -> Result<String> {
    let info = host.sdb_service(&format!("appcmd:appinfo:{package}"), 60)?;
    let pattern = Regex::new(r"(?m)^appcmd_returnstr:([^:\s]+)").expect("valid appinfo pattern");
    let Some(first) = pattern.captures(&info).and_then(|captures| captures.get(1)).map(|matched| matched.as_str().to_string()) else {
        return Err(Error::message(format!("{package} is not installed")));
    };
    validate_app_id(&first)?;
    // appinfo names one app of the package, but vd_appuninstall finds the package only from some apps,
    // for example not from the second UI app of TizenForge Firewall. The main app has the package ID.
    let mut apps = vec![first];
    if apps[0] != package {
        apps.push(package.to_string());
    }
    let mut out = String::new();
    for app in &apps {
        out = host.sdb_service(&format!("shell:0 vd_appuninstall {app}"), 300)?;
        if out.contains("uninstall completed") {
            return Ok(last_lines(&out));
        }
    }
    Err(Error::message(format!("vd_appuninstall failed: {}", tail_chars(out.trim(), 300))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Host;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::io::Write;
    use std::path::PathBuf;
    use zip::write::SimpleFileOptions;

    const TPK: &str = r#"<manifest xmlns="http://tizen.org/ns/packages" package="org.example.one">
    <service-application appid="org.example.one.peer"/>
    <ui-application appid="org.example.one.main"/>
</manifest>"#;
    const BOOT_TPK: &str = r#"<manifest xmlns="http://tizen.org/ns/packages" package="org.example.boot">
    <service-application appid="org.example.boot.svc" on-boot="true" auto-restart="true"/>
</manifest>"#;
    const WGT: &str = r#"<widget xmlns="http://www.w3.org/ns/widgets" xmlns:tizen="http://tizen.org/ns/widgets">
    <tizen:application id="AbCdE12345.One" package="AbCdE12345"/>
</widget>"#;
    const BOOT_WGT: &str = r#"<widget xmlns="http://www.w3.org/ns/widgets" xmlns:tizen="http://tizen.org/ns/widgets">
    <tizen:application id="AbCdE12345.One" package="AbCdE12345"/>
    <tizen:service id="AbCdE12345.svc" auto-restart="true" on-boot="true"><tizen:content src="service.js"/></tizen:service>
    <tizen:service id="AbCdE12345.other"/>
</widget>"#;
    const SIGNED: &[(&str, &str)] = &[("author-signature.xml", ""), ("signature1.xml", "")];

    struct MockHost {
        service: RefCell<VecDeque<String>>,
        service_calls: RefCell<Vec<(String, u64)>>,
        scripts: RefCell<Vec<String>>,
        pushes: RefCell<Vec<(Vec<u8>, String, u32)>>,
        readback: String,
        off: String,
        root: bool,
        service_fails: bool,
    }

    impl MockHost {
        fn new(service: &[&str]) -> MockHost {
            MockHost {
                service: RefCell::new(service.iter().map(|text| text.to_string()).collect()),
                service_calls: RefCell::new(Vec::new()),
                scripts: RefCell::new(Vec::new()),
                pushes: RefCell::new(Vec::new()),
                readback: "org.example.boot.svc|true|true\n".to_string(),
                off: String::new(),
                root: true,
                service_fails: false,
            }
        }

        fn scripts(&self) -> Vec<String> {
            self.scripts.borrow().clone()
        }
    }

    impl Host for MockHost {
        fn run(&self, script: &str, _timeout: u64, _check: bool) -> Result<String> {
            self.scripts.borrow_mut().push(script.to_string());
            if self.service_fails && script.starts_with("n=0;") {
                return Err(Error::message("exit 1: "));
            }
            if script.contains("select app_id, app_onboot") {
                return Ok(self.readback.clone());
            }
            if script.contains("services-off") {
                return Ok(self.off.clone());
            }
            Ok(String::new())
        }

        fn pull(&self, _remote: &str, _local: &str) -> Result<String> {
            Ok("digest".to_string())
        }

        fn push(&self, _data: &[u8], _remote: &str, _mode: u32) -> Result<()> {
            Ok(())
        }

        fn push_to_sdk_tmp(&self, data: &[u8], remote: &str, mode: u32) -> Result<()> {
            self.pushes.borrow_mut().push((data.to_vec(), remote.to_string(), mode));
            Ok(())
        }

        fn sdb_service(&self, name: &str, timeout: u64) -> Result<String> {
            self.service_calls.borrow_mut().push((name.to_string(), timeout));
            Ok(self.service.borrow_mut().pop_front().unwrap_or_default())
        }

        fn has_root(&self) -> Result<bool> {
            Ok(self.root)
        }

        fn run_sdk(&self, _command: &str, _timeout: u64) -> Result<()> {
            Ok(())
        }

        fn run_sdk_output(&self, _command: &str, _timeout: u64) -> Result<crate::session::SdkOutput> {
            Ok(crate::session::SdkOutput { output: String::new(), code: 0 })
        }

        fn reachable(&self, _timeout: u64) -> bool {
            true
        }
    }

    fn package(folder: &Path, name: &str, files: &[(&str, &str)]) -> PathBuf {
        let path = folder.join(name);
        let mut archive = zip::ZipWriter::new(File::create(&path).unwrap());
        let options = SimpleFileOptions::default();
        for (entry, text) in files {
            archive.start_file(*entry, options).unwrap();
            archive.write_all(text.as_bytes()).unwrap();
        }
        archive.finish().unwrap();
        path
    }

    #[test]
    fn a_tpk_gives_its_ui_application() {
        let tmp = tempfile::tempdir().unwrap();
        let path = package(tmp.path(), "a.tpk", &[("tizen-manifest.xml", TPK)]);
        assert_eq!(package_ids(&path).unwrap(), ("org.example.one".to_string(), "org.example.one.main".to_string()));
    }

    #[test]
    fn a_wgt_gives_its_tizen_application() {
        let tmp = tempfile::tempdir().unwrap();
        let path = package(tmp.path(), "a.wgt", &[("config.xml", WGT)]);
        assert_eq!(package_ids(&path).unwrap(), ("AbCdE12345".to_string(), "AbCdE12345.One".to_string()));
    }

    #[test]
    fn a_wgt_gives_its_services_with_their_flags() {
        let tmp = tempfile::tempdir().unwrap();
        let path = package(tmp.path(), "a.wgt", &[("config.xml", BOOT_WGT)]);
        let apps = manifest_apps(&path).unwrap();
        let apps: Vec<_> = apps.iter().map(|app| (app.app_id.as_str(), app.service, app.on_boot, app.auto_restart)).collect();
        assert_eq!(
            apps,
            [("AbCdE12345.One", false, false, false), ("AbCdE12345.svc", true, true, true), ("AbCdE12345.other", true, false, false)]
        );
        assert_eq!(package_ids(&path).unwrap().1, "AbCdE12345.One");
    }

    fn wgt_install(root: bool, off: &str) -> (Result<String>, MockHost) {
        let tmp = tempfile::tempdir().unwrap();
        let path = package(tmp.path(), "a.wgt", &[("config.xml", BOOT_WGT), SIGNED[0], SIGNED[1]]);
        let mut host = MockHost::new(&["install completed\n"]);
        host.root = root;
        host.readback = "AbCdE12345.svc|true|true\n".to_string();
        host.off = off.to_string();
        (install(&host, &path, None), host)
    }

    #[test]
    fn a_wgt_service_gets_its_flags_and_starts() {
        let (result, host) = wgt_install(true, "");
        assert!(result.is_ok(), "{result:?}");
        let scripts = host.scripts();
        assert!(scripts.iter().any(|script| script.contains("UPDATE package_app_info")), "{scripts:?}");
        assert!(scripts.iter().any(|script| script.contains("app_launcher -s AbCdE12345.svc")), "{scripts:?}");
        assert!(!scripts.iter().any(|script| script.contains("AbCdE12345.other")), "{scripts:?}");
    }

    #[test]
    fn without_root_a_wgt_with_an_on_boot_service_is_refused() {
        let (result, host) = wgt_install(false, "");
        assert!(result.unwrap_err().to_string().contains("needs root for its on-boot flags"));
        assert!(host.pushes.borrow().is_empty());
    }

    #[test]
    fn an_install_does_not_start_a_service_that_the_user_turned_off() {
        let (result, host) = wgt_install(true, "org.other.svc\nAbCdE12345.svc\n");
        assert!(result.is_ok(), "{result:?}");
        let scripts = host.scripts();
        assert!(!scripts.iter().any(|script| script.contains("app_launcher -s AbCdE12345.svc")), "{scripts:?}");
        assert!(scripts.last().unwrap().contains("home_appid"), "{scripts:?}");
    }

    #[test]
    fn no_manifest_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        let path = package(tmp.path(), "a.tpk", &[("bin/x", "")]);
        let error = package_ids(&path).unwrap_err().to_string();
        assert!(error.contains("has no application"), "{error}");
    }

    #[test]
    fn manifest_apps_reads_the_service_flags() {
        let tmp = tempfile::tempdir().unwrap();
        let path = package(tmp.path(), "a.tpk", &[("tizen-manifest.xml", BOOT_TPK)]);
        assert_eq!(
            manifest_apps(&path).unwrap(),
            vec![ManifestApp {
                package: "org.example.boot".to_string(),
                app_id: "org.example.boot.svc".to_string(),
                service: true,
                on_boot: true,
                auto_restart: true,
            }]
        );
    }

    #[test]
    fn manifest_ids_must_be_safe_for_paths_and_sql() {
        let tmp = tempfile::tempdir().unwrap();
        let bad_package = r#"<manifest xmlns="http://tizen.org/ns/packages" package="../escape">
            <ui-application appid="org.example.one.main"/>
        </manifest>"#;
        let path = package(tmp.path(), "bad-package.tpk", &[("tizen-manifest.xml", bad_package)]);
        assert!(manifest_apps(&path).unwrap_err().to_string().contains("not a package ID"));
        let bad_app = r#"<manifest xmlns="http://tizen.org/ns/packages" package="org.example.one">
            <ui-application appid="org.example.one.main'"/>
        </manifest>"#;
        let path = package(tmp.path(), "bad-app.tpk", &[("tizen-manifest.xml", bad_app)]);
        assert!(manifest_apps(&path).unwrap_err().to_string().contains("not an app ID"));
        let bad_widget = r#"<widget xmlns="http://www.w3.org/ns/widgets" xmlns:tizen="http://tizen.org/ns/widgets">
            <tizen:application id="AbCdE12345.One" package="AbCdE12345/.."/>
        </widget>"#;
        let path = package(tmp.path(), "bad-widget.wgt", &[("config.xml", bad_widget)]);
        assert!(manifest_apps(&path).unwrap_err().to_string().contains("not a package ID"));
    }

    #[test]
    fn manifest_apps_defaults_the_flags_to_false() {
        let tmp = tempfile::tempdir().unwrap();
        let path = package(tmp.path(), "a.tpk", &[("tizen-manifest.xml", TPK)]);
        assert_eq!(
            manifest_apps(&path).unwrap(),
            vec![
                ManifestApp {
                    package: "org.example.one".to_string(),
                    app_id: "org.example.one.peer".to_string(),
                    service: true,
                    on_boot: false,
                    auto_restart: false,
                },
                ManifestApp {
                    package: "org.example.one".to_string(),
                    app_id: "org.example.one.main".to_string(),
                    service: false,
                    on_boot: false,
                    auto_restart: false,
                },
            ]
        );
    }

    #[test]
    fn is_signed_requires_both_signatures() {
        let tmp = tempfile::tempdir().unwrap();
        let mut files = vec![("tizen-manifest.xml", TPK)];
        let unsigned = package(tmp.path(), "unsigned.tpk", &files);
        assert!(!is_signed(&unsigned).unwrap());
        files.extend_from_slice(SIGNED);
        let signed = package(tmp.path(), "signed.tpk", &files);
        assert!(is_signed(&signed).unwrap());
    }

    fn manifest_install(output: &str, root: bool, manifest: &str, readback: Option<&str>) -> (Result<String>, MockHost, PathBuf) {
        let tmp = tempfile::tempdir().unwrap().keep();
        let path = package(&tmp, "a.tpk", &[("tizen-manifest.xml", manifest), SIGNED[0], SIGNED[1]]);
        let mut host = MockHost::new(&[output]);
        if let Some(readback) = readback {
            host.readback = readback.to_string();
        }
        let result = install_package_with(&host, &path, None, root);
        (result, host, path)
    }

    #[test]
    fn with_root_the_install_cleans_up_as_root() {
        let (result, host, path) = manifest_install("app_id[org.example.one.main] install completed\n", true, TPK, None);
        assert!(result.is_ok(), "{result:?}");
        let scripts = host.scripts();
        let remote = format!("{INSTALL_DIR}/org.example.one.tpk");
        assert!(scripts[0].starts_with(&format!("rm -f {remote}")), "{scripts:?}");
        assert!(scripts[1].contains("User::Pkg::org.example.one"), "{scripts:?}");
        assert_eq!(scripts.len(), 2);
        let pushes = host.pushes.borrow();
        assert_eq!(pushes.len(), 1);
        assert_eq!(pushes[0].0, fs::read(&path).unwrap());
        assert_eq!(pushes[0].1, remote);
        assert_eq!(
            host.service_calls.borrow().as_slice(),
            &[("shell:0 vd_appinstall org.example.one.main /home/owner/share/tmp/sdk_tools/tmp/org.example.one.tpk".to_string(), 300)]
        );
    }

    #[test]
    fn without_root_the_install_cleans_up_as_sdk() {
        let (result, host, _) = manifest_install("app_id[org.example.one.main] install completed\n", false, TPK, None);
        assert!(result.is_ok(), "{result:?}");
        assert!(host.scripts().is_empty());
    }

    #[test]
    fn a_service_app_gets_its_data_folder() {
        let (_, host, _) = manifest_install("app_id[org.example.one.main] install completed\n", true, TPK, None);
        let scripts = host.scripts();
        let script = &scripts[1];
        assert!(script.contains("/home/owner/apps_rw/org.example.one/data"), "{script}");
        assert!(script.contains("chown owner:system_share"), "{script}");
        assert!(script.contains("chmod 2755"), "{script}");
        assert!(script.contains("chsmack -a User::Pkg::org.example.one"), "{script}");
    }

    #[test]
    fn with_root_the_service_flags_are_patched() {
        let (result, host, _) = manifest_install("app_id[org.example.boot.svc] install completed\n", true, BOOT_TPK, None);
        assert!(result.is_ok(), "{result:?}");
        let scripts = host.scripts();
        let sql = scripts[2].replace(r"'\''", "'");
        assert!(
            sql.contains("UPDATE package_app_info SET app_onboot='true', app_autorestart='true' WHERE app_id='org.example.boot.svc'"),
            "{sql}"
        );
        assert!(
            sql.contains("select app_id, app_onboot, app_autorestart from package_app_info where app_id in ('org.example.boot.svc')"),
            "{sql}"
        );
    }

    fn full_install(manifest: &str, service_fails: bool) -> (Result<String>, Vec<String>) {
        let tmp = tempfile::tempdir().unwrap();
        let path = package(tmp.path(), "a.tpk", &[("tizen-manifest.xml", manifest), SIGNED[0], SIGNED[1]]);
        let mut host = MockHost::new(&["install completed\n"]);
        host.service_fails = service_fails;
        let result = install(&host, &path, None);
        (result, host.scripts())
    }

    #[test]
    fn an_install_starts_the_on_boot_service_and_then_home() {
        let (result, scripts) = full_install(BOOT_TPK, false);
        assert!(result.is_ok(), "{result:?}");
        let [.., service, home] = scripts.as_slice() else { panic!("{scripts:?}") };
        assert!(service.contains("app_launcher -s org.example.boot.svc"), "{service}");
        assert!(home.contains("home_appid"), "{home}");
    }

    #[test]
    fn a_service_without_auto_restart_can_end_at_once() {
        let tmp = tempfile::tempdir().unwrap();
        let path = package(tmp.path(), "a.tpk", &[("tizen-manifest.xml", BOOT_TPK), SIGNED[0], SIGNED[1]]);
        let mut app = manifest_apps(&path).unwrap().remove(0);
        assert!(start_script(&app).contains("result: running"));
        app.auto_restart = false;
        let script = start_script(&app);
        assert!(script.contains("successfully launched") && !script.contains("result: running"), "{script}");
    }

    #[test]
    fn an_install_does_not_start_other_services() {
        let (result, scripts) = full_install(TPK, false);
        assert!(result.is_ok(), "{result:?}");
        assert!(!scripts.iter().any(|script| script.contains("app_launcher -s org.example")), "{scripts:?}");
    }

    #[test]
    fn a_service_that_does_not_start_is_an_error_after_home_starts() {
        let (result, scripts) = full_install(BOOT_TPK, true);
        let error = result.unwrap_err().to_string();
        assert!(error.contains("org.example.boot.svc did not start"), "{error}");
        assert!(scripts.last().unwrap().contains("home_appid"), "{scripts:?}");
    }

    #[test]
    fn a_flag_mismatch_fails_the_install() {
        let (result, _, _) = manifest_install(
            "app_id[org.example.boot.svc] install completed\n",
            true,
            BOOT_TPK,
            Some("org.example.boot.svc|false|false\n"),
        );
        let error = result.unwrap_err().to_string();
        assert!(error.contains("did not change"), "{error}");
    }

    #[test]
    fn without_root_the_service_flags_are_refused_before_install() {
        let (result, host, _) = manifest_install("app_id[org.example.boot.svc] install completed\n", false, BOOT_TPK, None);
        let error = result.unwrap_err().to_string();
        assert!(error.contains("needs root for its on-boot flags"), "{error}");
        assert!(host.pushes.borrow().is_empty());
    }

    #[test]
    fn a_failed_install_is_an_error() {
        let (result, _, _) =
            manifest_install("app_id[org.example.one.main] install failed[118, -12], reason: Check certificate error :\n", true, TPK, None);
        let error = result.unwrap_err().to_string();
        assert!(error.contains("install failed[118, -12]"), "{error}");
    }

    fn run_uninstall(package: &str, outputs: &[&str]) -> (Result<String>, MockHost) {
        let host = MockHost::new(outputs);
        let result = super::uninstall(&host, package);
        (result, host)
    }

    #[test]
    fn the_wifi_release_accepts_only_profile_names() {
        let script = super::release_wifi_script();
        assert!(script.contains("/home/owner/apps_rw/io.github.tizenforge.firewall/data/firewall.wifi"));
        assert!(script.contains("/var/lib/connman/tizenforge-firewall.wifi"));
        assert!(script.contains("wifi_*[!A-Za-z0-9_]*) ;;"));
        let check = |id: &str| {
            let case = format!("case '{id}' in wifi_*[!A-Za-z0-9_]*) echo no;; wifi_?*) echo yes;; *) echo no;; esac");
            String::from_utf8(Command::new("sh").arg("-c").arg(case).output().unwrap().stdout).unwrap().trim().to_string()
        };
        assert_eq!(check("wifi_c8_44_managed_sae"), "yes");
        assert_eq!(check("wifi_../x"), "no");
        assert_eq!(check("wifi_"), "no");
        assert_eq!(check("--help"), "no");
    }

    #[test]
    fn uninstall_uses_the_app_id_of_the_package() {
        let (result, host) = run_uninstall(
            "AbCdE12345",
            &[
                "\nappcmd_returnstr:AbCdE12345.One:webapp\n\0\nappcmd_exitcode:0\n",
                "app_id[AbCdE12345.One] uninstall completed\nspend time for wascmd is [834]ms\n",
            ],
        );
        let result = result.unwrap();
        assert_eq!(
            host.service_calls.borrow().as_slice(),
            &[("appcmd:appinfo:AbCdE12345".to_string(), 60), ("shell:0 vd_appuninstall AbCdE12345.One".to_string(), 300),]
        );
        assert!(result.contains("uninstall completed"), "{result}");
    }

    #[test]
    fn a_package_that_is_not_installed_is_an_error() {
        let (result, _) = run_uninstall("org.example.one", &["\nappcmd_returnstr\n\0\nappcmd_exitcode:255\n"]);
        let error = result.unwrap_err().to_string();
        assert!(error.contains("org.example.one is not installed"), "{error}");
    }

    #[test]
    fn a_failed_uninstall_is_an_error() {
        let (result, _) = run_uninstall(
            "org.example.one",
            &["appcmd_returnstr:org.example.one:dotnet\n", "was get app info failed\nspend time for wascmd is [1]ms\n"],
        );
        let error = result.unwrap_err().to_string();
        assert!(error.contains("was get app info failed"), "{error}");
    }

    #[test]
    fn an_id_with_a_shell_character_is_refused() {
        let (result, host) = run_uninstall("a;reboot", &[]);
        let error = result.unwrap_err().to_string();
        assert!(error.contains("not a package ID"), "{error}");
        assert!(host.service_calls.borrow().is_empty());
    }
}
