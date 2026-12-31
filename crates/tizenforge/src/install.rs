use crate::error::{Error, Result, tail_chars};
use crate::hint::again;
use crate::paths::{APPS_RW, PARSER_DB};
use crate::session::{Host, READ_HOME_APP, quote as q};
use std::collections::{BTreeSet, HashSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;
#[cfg(test)]
use std::process::Command;
use std::time::{Duration, Instant};

/// Asks the user a question.
pub type Confirm = fn(&str) -> Result<bool>;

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
    /// Startup starts the service at boot because of this metadata, also when the flag in the package database is off.
    pub startup: bool,
}

/// What an install does with the boot services of a package.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Autostart {
    /// Keep the present state, and ask for a new service.
    #[default]
    Ask,
    /// Keep the present state, and leave a new service off.
    Keep,
    On,
    Off,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Options<'a> {
    /// The folder with the certificates of the user.
    pub sign_dir: Option<&'a str>,
    pub autostart: Autostart,
    /// `None` without a terminal.
    pub confirm: Option<Confirm>,
}

fn package_error(path: &Path, error: impl std::fmt::Display) -> Error {
    Error::message(format!("{}: {error}", path.display()))
}

const ON_BOOT_METADATA: &str = "http://tizenforge.github.io/metadata/on-boot";

fn has_boot_metadata(node: roxmltree::Node) -> bool {
    node.children()
        .any(|child| child.tag_name().name() == "metadata" && child.attribute("key") == Some(ON_BOOT_METADATA) && flag(child, "value"))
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
                startup: has_boot_metadata(node),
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
                startup: false,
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
                    startup: false,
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
    crate::signing::sign(package, sign_dir)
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

/// Turns on the boot flags of the installed package from its manifest.
pub(crate) fn enable_boot_services(host: &dyn Host, package: &str) -> Result<()> {
    validate_package_id(package)?;
    let path = format!("/opt/usr/apps/{package}/tizen-manifest.xml");
    let text = host.read(&format!("cat {}", q(&path)))?;
    let apps = parse_tizen_manifest(&text)?;
    let services: Vec<ManifestApp> = apps.into_iter().filter(|app| app.service && (app.on_boot || app.auto_restart)).collect();
    if services.is_empty() {
        return Ok(());
    }
    set_service_flags(host, &services)
}

fn is_tizen3(host: &dyn Host) -> bool {
    host.read("cat /etc/os-release 2>/dev/null").is_ok_and(|text| crate::setup::tizen3::is_tizen3_text(&text))
}

const PKGCMD_RC: &str = "tizenforge-pkgcmd-rc=";

fn prepare_data_dir(host: &dyn Host, package: &str, tizen3: bool) -> Result<()> {
    let home = if tizen3 { "/opt/usr/home/owner/apps_rw" } else { crate::paths::APPS_RW };
    let path = format!("{home}/{package}/data");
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

/// The state of the TV that decides about autostart and the Home app.
#[derive(Debug, Default, PartialEq, Eq)]
struct BootState {
    /// The services of the package on the TV, and if they start at boot.
    services: Vec<(String, bool)>,
    /// The services that the user turned off on the Startup page.
    off: HashSet<String>,
    home: String,
}

const SYSTEM_DATA: &str = "/home/owner/apps_rw/io.github.tizenforge.system/data";

fn boot_state(host: &dyn Host, package: &str) -> Result<BootState> {
    let query = format!(
        "select 'service=' || app_id || '|' || (app_onboot='true' or app_autorestart='true') from package_app_info where package={} and app_component='svcapp'",
        sql_literal(package)
    );
    let text = host.read(&format!(
        "sqlite3 -readonly {PARSER_DB} {} && {READ_HOME_APP} && echo \"home=$h\" && {{ sed 's/^/off=/' {SYSTEM_DATA}/services-off 2>/dev/null; echo end=; }}",
        q(&query)
    ))?;
    parse_boot_state(&text)
}

fn parse_boot_state(text: &str) -> Result<BootState> {
    let mut state = BootState::default();
    let mut complete = false;
    for (key, value) in text.lines().filter_map(|line| line.split_once('=')) {
        match key {
            "service" => state.services.extend(value.split_once('|').map(|(id, on)| (id.to_string(), on == "1"))),
            "off" => state.off.extend(Some(value.to_string())),
            "home" => state.home = value.into(),
            "end" => complete = true,
            _ => {}
        }
    }
    if complete { Ok(state) } else { Err(Error::message("tizenforge cannot read the services of the TV")) }
}

/// Decides if the boot services of a package start with the TV. The TV turns them off at each install, and only root can
/// turn them on.
fn choose_autostart(package: &str, services: &[ManifestApp], state: &BootState, root: bool, options: &Options) -> Result<bool> {
    let present: Vec<bool> =
        services.iter().filter_map(|app| state.services.iter().find(|(id, _)| *id == app.app_id)).map(|(_, on)| *on).collect();
    let present = (!present.is_empty()).then(|| present.contains(&true));
    match (options.autostart, present) {
        (Autostart::Off, _) => return Ok(false),
        (Autostart::On, _) if root => return Ok(true),
        (Autostart::Ask | Autostart::Keep, Some(false)) | (Autostart::Keep, None) => return Ok(false),
        (_, Some(true)) if root => return Ok(true),
        _ => {}
    }
    let names: Vec<&str> = services.iter().map(|app| app.app_id.as_str()).collect();
    let names = names.join(", ");
    if !root {
        let first = if present == Some(true) {
            format!("{package} starts with the TV now ({names}), and an install without root turns this off.")
        } else {
            format!("{package} has a service that can start with the TV ({names}). Only root can turn this on.")
        };
        return Err(Error::AutostartNeedsRoot {
            question: format!("{first}\nRoot access uses SSH (Root). Answer no to cancel the install.\nUse root and turn on autostart?"),
            text: format!(
                "{first}\nTo use root:\n  {}\nTo install without autostart:\n  {}",
                again(&["--root"]),
                again(&["--no-autostart"])
            ),
        });
    }
    match options.confirm {
        Some(ask) => ask(&format!("{package} has a service that can start with the TV ({names}). Turn on autostart?")),
        None => Err(Error::message(format!(
            "{package} has a service that can start with the TV ({names}). Choose one:\n  {}\n  {}",
            again(&["--autostart"]),
            again(&["--no-autostart"])
        ))),
    }
}

/// Tells the user which services stay off, and which of them Startup starts in any case.
fn report_off(services: &[ManifestApp], state: &BootState) {
    for app in services {
        if app.startup && state.home.ends_with(".startup") && !state.off.contains(&app.app_id) {
            eprintln!(
                "tizenforge: {} has no autostart in the TV, but Startup, your Home app, starts it. You can turn it off on the Startup page of the TizenForge app",
                app.app_id
            );
        } else if app.startup {
            eprintln!("tizenforge: {} starts with the TV only when Startup is your Home app", app.app_id);
        } else {
            eprintln!("tizenforge: {} does not start with the TV", app.app_id);
        }
    }
}

fn install_error(output: &str) -> Error {
    let text = format!("vd_appinstall failed: {}", tail_chars(output.trim(), 300));
    if output.contains("certificate") {
        return Error::message(format!(
            "{text}\nThe TV refused the certificate of the package. Make your own certificate for this TV with the Certificate Manager of Tizen Studio. \
             Put author.p12, distributor.p12 and a file `password` with their password in one folder. Then run:\n  {}",
            again(&["--sign-dir", "FOLDER"])
        ));
    }
    Error::message(text)
}

/// Installs a package without the start of its services. Returns the last lines of the TV and the services to start.
pub fn install_package(host: &dyn Host, path: &Path, options: &Options) -> Result<(String, Vec<ManifestApp>)> {
    let kind = path.extension().and_then(|value| value.to_str()).unwrap_or("");
    if kind != "wgt" && kind != "tpk" {
        return Err(Error::message(format!("unknown package type: {}", path.display())));
    }
    let root = host.has_root()?;
    let tizen3 = root && is_tizen3(host);
    let apps = manifest_apps(path)?;
    let app = apps.iter().min_by_key(|app| app.service).expect("manifest_apps returns at least one app");
    let package = app.package.clone();
    let app_id = app.app_id.clone();
    let mut services: Vec<ManifestApp> = apps.iter().filter(|app| app.service && (app.on_boot || app.auto_restart)).cloned().collect();
    let mut state = BootState::default();
    let mut autostart = false;
    if !services.is_empty() {
        if root {
            state = boot_state(host, &package)?;
        }
        autostart = choose_autostart(&package, &services, &state, root, options)?;
    }
    let data = signed_bytes(path, options.sign_dir)?;
    let out = if tizen3 {
        // Tizen 3 rejects owner installs, so the root pkgcmd installs the package over SSH (Root).
        let remote = format!("/tmp/tizenforge-{package}.{kind}");
        host.push(&data, &remote, 0o644)?;
        let out = pkgcmd(host, &format!("-i -t {kind} -p {}", q(&remote)));
        let _ = host.run(&format!("rm -f {}", q(&remote)), 30, false);
        let out = out?;
        if !pkgmgr_has(host, &package)? {
            return Err(Error::message(format!("pkgcmd failed: {}", tail_chars(out.trim(), 500))));
        }
        out
    } else {
        let remote = format!("{INSTALL_DIR}/{package}.{kind}");
        host.push_to_sdk_tmp(&data, &remote, 0o644)?;
        let out = host.sdb_service(&format!("shell:0 vd_appinstall {} {}", q(&app_id), q(&remote)), 300);
        // SDB cannot delete a file, but an empty file in its place frees the space. The install result does not depend on it.
        let _ = host.push_to_sdk_tmp(b"", &remote, 0o644);
        let out = out?;
        if !out.contains("install completed") {
            return Err(install_error(&out));
        }
        out
    };
    // Installing SSH (Root) ends its own service, which is the transport for root commands.
    if root && package == "io.github.tizenforge.sshd.root" {
        if let Some(service) = apps.iter().find(|app| app.service) {
            host.sdb_service(&format!("appcmd:runapp:{}", service.app_id), 60)?;
        }
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            if host.has_root().unwrap_or(false) {
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        if !host.has_root().unwrap_or(false) {
            return Err(Error::message(
                "SSH (Root) did not start after its package reinstall. Open TizenForge SSH (Root) on the TV and check its authorized key, then try again",
            ));
        }
    }
    if root && !tizen3 {
        let remote = format!("{INSTALL_DIR}/{package}.{kind}");
        let _ = host.run(&format!("rm -f {}", q(&remote)), 60, false);
    }
    if root && apps.iter().any(|app| app.service) {
        prepare_data_dir(host, &package, tizen3)?;
    }
    if autostart {
        set_service_flags(host, &services)?;
        services.retain(|app| app.on_boot && !state.off.contains(&app.app_id));
    } else {
        // The root setup turns on the autostart of SSH (Root) after the restart.
        if package != "io.github.tizenforge.sshd.root" {
            report_off(&services, &state);
        }
        services.clear();
    }
    Ok((last_lines(&out), services))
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

/// Starts the Home app again when the install ended it. Startup is the Home app of the TV, but it only opens the app in its choice file.
pub fn restore_home(host: &dyn Host) -> Result<()> {
    if !host.has_root()? {
        return Ok(());
    }
    let script = format!(
        "{READ_HOME_APP}; a=$h; case \"$h\" in *.startup) c=$(cat {SYSTEM_DATA}/startup-home 2>/dev/null); a=${{c:-$h}};; esac; app_launcher -r \"$a\" 2>/dev/null | grep -q 'result: running' || echo \"home=$h\""
    );
    let text = host.read(&script)?;
    if let Some(home) = text.lines().find_map(|line| line.strip_prefix("home=")).filter(|home| crate::validate::valid_id(home)) {
        host.sdb_service(&format!("appcmd:runapp:{home}"), 60)?;
    }
    Ok(())
}

/// Installs a package. When autostart needs root, this asks in a terminal and acquires root only after a yes.
pub fn install_or_ask<H: Host>(host: &dyn Host, path: &Path, options: &Options, root: impl FnOnce() -> Result<H>) -> Result<String> {
    match (install(host, path, options), options.confirm) {
        (Err(Error::AutostartNeedsRoot { question, .. }), Some(ask)) => {
            if !ask(&question)? {
                return Err(Error::message(format!(
                    "tizenforge installed nothing. To install without autostart:\n  {}",
                    again(&["--no-autostart"])
                )));
            }
            install(&root()?, path, &Options { autostart: Autostart::On, ..*options })
        }
        (result, _) => result,
    }
}

pub fn install(host: &dyn Host, path: &Path, options: &Options) -> Result<String> {
    let (out, services) = install_package(host, path, options)?;
    // A service that fails must not keep the others from their start.
    let services: Vec<Result<()>> = services.iter().map(|app| start_service(host, app)).collect();
    restore_home(host)?;
    services.into_iter().collect::<Result<()>>()?;
    Ok(out)
}

/// Uninstalls with `vd_appuninstall` and with root falls back to `pkgcmd`. The WAS database of `vd_appuninstall` does
/// not know some packages, for example the apps that TizenForge System installed and TizenForge Firewall.
pub fn uninstall(host: &dyn Host, package: &str) -> Result<String> {
    validate_package_id(package)?;
    let root = host.has_root()?;
    if package == FIREWALL {
        if !root {
            return Err(Error::message(format!(
                "The uninstall of TizenForge Firewall needs root, because Firewall can keep WiFi off at the start of the TV and only root can turn it on again. {}",
                crate::hint::GET_ROOT
            )));
        }
        host.run(&release_wifi_script(), 30, false)?;
    }
    let out = remove_package(host, package, root)?;
    if package == FIREWALL {
        let left = host.run(&firewall_script(), 60, false)?;
        if !left.trim().is_empty() {
            return Err(Error::message(format!("Firewall is removed, but its rules stay until a restart of the TV: {}", left.trim())));
        }
    }
    Ok(out)
}

/// Runs `pkgcmd` with root. A failed update keeps the old version, so the package database does not show the failure.
fn pkgcmd(host: &dyn Host, arguments: &str) -> Result<String> {
    let out = host.run(&format!("/usr/bin/pkgcmd {arguments} < /dev/null 2>&1; echo {PKGCMD_RC}$?"), 330, false)?;
    let (text, code) = out.rsplit_once(PKGCMD_RC).unwrap_or((&out, ""));
    if code.trim() != "0" || text.contains("val[fail]") {
        return Err(Error::message(format!("pkgcmd failed: {}", tail_chars(text.trim(), 500))));
    }
    Ok(text.to_string())
}

fn remove_package(host: &dyn Host, package: &str, root: bool) -> Result<String> {
    if root && is_tizen3(host) {
        if !pkgmgr_has(host, package)? {
            return Err(Error::message(format!("{package} is not installed")));
        }
        let out = pkgcmd(host, &format!("-u -n {}", q(package)))?;
        if pkgmgr_has(host, package)? {
            return Err(Error::message(format!("pkgcmd failed: {}", tail_chars(out.trim(), 500))));
        }
        return Ok(last_lines(&out));
    }
    let error = match was_uninstall(host, package) {
        Ok(out) => return Ok(out),
        Err(error) => error,
    };
    if !pkgmgr_has(host, package)? {
        let similar = similar_packages(host, package)?;
        if similar.is_empty() {
            return Err(error);
        }
        return Err(Error::message(format!("{error}. Similar packages on the TV:\n  {}", similar.join("\n  "))));
    }
    if !root {
        return Err(Error::message(format!("{error}\nTizenForge can remove this package with root. {}", crate::hint::GET_ROOT)));
    }
    let out = host.run(&format!("/usr/bin/pkgcmd -u -n {} < /dev/null 2>&1", q(package)), 330, false)?;
    if pkgmgr_has(host, package)? {
        return Err(Error::message(format!("{error}; pkgcmd failed: {}", tail_chars(out.trim(), 300))));
    }
    Ok(last_lines(&out))
}

const FIREWALL: &str = "io.github.tizenforge.firewall";
pub(crate) const CHAIN: &str = "TF_FIREWALL";

/// The rules stay in the kernel after the removal of the firewall and can block the output of commands over SDB.
pub(crate) fn firewall_script() -> String {
    format!(
        "for t in /usr/sbin/iptables /usr/sbin/ip6tables; do [ -x $t ] || continue; $t -S {CHAIN} > /dev/null 2>&1 || continue; \
         while $t -D OUTPUT -j {CHAIN} 2> /dev/null; do :; done; $t -F {CHAIN} && $t -X {CHAIN} || echo \"$t: the chain {CHAIN} stays\"; done"
    )
}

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

/// The installed packages with an ID that contains the text, for a user who types `smarttube`.
fn similar_packages(host: &dyn Host, text: &str) -> Result<Vec<String>> {
    if host.has_root()? {
        let sql =
            format!("select package from package_info where package like {} order by package limit 5", sql_literal(&format!("%{text}%")));
        let out = host.read(&format!("sqlite3 -readonly {PARSER_DB} {}", q(&sql)))?;
        return Ok(out.lines().map(str::trim).filter(|line| crate::validate::valid_id(line)).map(str::to_string).collect());
    }
    let out = host.sdb_service("shell:0 applist", 30)?;
    let mut ids: Vec<String> = crate::apk::parse_applist(&out).into_iter().filter(|id| id.contains(text)).collect();
    ids.sort();
    ids.dedup();
    ids.truncate(5);
    Ok(ids)
}

fn appinfo_installed(info: &str) -> bool {
    info.lines().any(|line| line.trim() == "appcmd_exitcode:0")
}

pub(crate) fn pkgmgr_has(host: &dyn Host, package: &str) -> Result<bool> {
    if !host.has_root()? {
        let info = host.sdb_service(&format!("appcmd:appinfo:{package}"), 60)?;
        return Ok(appinfo_installed(&info));
    }
    let sql = format!("select 1 from package_info where package={}", sql_literal(package));
    let out = host.read(&format!("sqlite3 -readonly {PARSER_DB} {}", q(&sql)))?;
    Ok(out.trim() == "1")
}

/// Returns whether each package in `packages` is installed, in the same order. Without root, one SDB
/// connection asks for all of them; the answers keep the order of `packages`.
pub(crate) fn pkgmgr_has_many(host: &dyn Host, packages: &[&str]) -> Result<Vec<bool>> {
    if packages.is_empty() {
        return Ok(Vec::new());
    }
    if host.has_root()? {
        let ids: Vec<String> = packages.iter().map(|package| sql_literal(package)).collect();
        let sql = format!("select package from package_info where package in ({})", ids.join(", "));
        let out = host.read(&format!("sqlite3 -readonly {PARSER_DB} {}", q(&sql)))?;
        let have: BTreeSet<&str> = out.lines().map(str::trim).collect();
        return Ok(packages.iter().map(|package| have.contains(package)).collect());
    }
    let names: Vec<String> = packages.iter().map(|package| format!("appcmd:appinfo:{package}")).collect();
    let answers = host.sdb_services(&names, 60)?;
    Ok(answers.iter().map(|info| appinfo_installed(info)).collect())
}

/// The apps of a package from `appcmd_returnstr:<app ID>:<type>:<app ID>:<type>`.
fn appinfo_apps(info: &str) -> Vec<String> {
    let line = info.lines().find_map(|line| line.trim().strip_prefix("appcmd_returnstr:")).unwrap_or("");
    line.split(':').step_by(2).map(str::trim).filter(|app| validate_app_id(app).is_ok()).map(str::to_string).collect()
}

fn was_uninstall(host: &dyn Host, package: &str) -> Result<String> {
    let info = host.sdb_service(&format!("appcmd:appinfo:{package}"), 60)?;
    let mut apps = appinfo_apps(&info);
    if apps.is_empty() {
        return Err(Error::message(format!("{package} is not installed")));
    }
    // vd_appuninstall finds the package only from some apps, for example not from the services and the hidden apps of
    // TizenForge System. The main app has the package ID.
    if !apps.iter().any(|app| app == package) {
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
        state: String,
        root: bool,
        tizen3: bool,
        service_fails: bool,
        pkgcmd: &'static str,
    }

    impl MockHost {
        fn new(service: &[&str]) -> MockHost {
            MockHost {
                service: RefCell::new(service.iter().map(|text| text.to_string()).collect()),
                service_calls: RefCell::new(Vec::new()),
                scripts: RefCell::new(Vec::new()),
                pushes: RefCell::new(Vec::new()),
                readback: "org.example.boot.svc|true|true\n".to_string(),
                state: "home=org.example.home\nend=\n".to_string(),
                root: true,
                tizen3: false,
                service_fails: false,
                pkgcmd: "key[end] val[ok]\ntizenforge-pkgcmd-rc=0\n",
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
            Ok(if script.starts_with("/usr/bin/pkgcmd") { self.pkgcmd.to_string() } else { String::new() })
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

        fn read(&self, script: &str) -> Result<String> {
            let output = if script.contains("os-release") {
                if self.tizen3 { "VERSION_ID=\"3.0.0\"\n".to_string() } else { String::new() }
            } else if script.contains("services-off") {
                self.state.clone()
            } else if script.contains("startup-home") {
                "home=org.example.home\n".to_string()
            } else if script.contains("select 1 from package_info") {
                if self.tizen3 { "1".to_string() } else { self.run(script, 0, false)? }
            } else if script.contains("/opt/usr/apps/org.example.boot/tizen-manifest.xml") {
                BOOT_TPK.to_string()
            } else {
                String::new()
            };
            Ok(output)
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

    const ON: Options = Options { sign_dir: None, autostart: Autostart::On, confirm: None };

    fn wgt_install(root: bool, state: &str, options: &Options) -> (Result<String>, MockHost) {
        let tmp = tempfile::tempdir().unwrap();
        let path = package(tmp.path(), "a.wgt", &[("config.xml", BOOT_WGT), SIGNED[0], SIGNED[1]]);
        let mut host = MockHost::new(&["install completed\n"]);
        host.root = root;
        host.readback = "AbCdE12345.svc|true|true\n".to_string();
        host.state = format!("{state}home=org.example.home\nend=\n");
        (install(&host, &path, options), host)
    }

    fn has(host: &MockHost, text: &str) -> bool {
        host.scripts().iter().any(|script| script.contains(text))
    }

    #[test]
    fn a_wgt_service_gets_its_flags_and_starts() {
        let (result, host) = wgt_install(true, "", &ON);
        assert!(result.is_ok(), "{result:?}");
        assert!(has(&host, "UPDATE package_app_info") && has(&host, "app_launcher -s AbCdE12345.svc"));
        assert!(!has(&host, "AbCdE12345.other"));
        assert_eq!(host.service_calls.borrow().last().unwrap().0, "appcmd:runapp:org.example.home");
    }

    #[test]
    fn without_root_a_boot_service_needs_a_choice() {
        let (result, host) = wgt_install(false, "", &Options::default());
        let error = result.unwrap_err().to_string();
        assert!(error.contains("--root") && error.contains("--no-autostart"), "{error}");
        assert!(host.pushes.borrow().is_empty());
        let (result, host) = wgt_install(false, "service=AbCdE12345.svc|1\n", &Options::default());
        assert!(result.unwrap_err().to_string().contains("--root"));
        assert!(host.pushes.borrow().is_empty());
    }

    #[test]
    fn a_terminal_asks_once_before_it_uses_root() {
        let tmp = tempfile::tempdir().unwrap();
        let path = package(tmp.path(), "a.wgt", &[("config.xml", BOOT_WGT), SIGNED[0], SIGNED[1]]);
        let host = |root| {
            let mut host = MockHost::new(&["install completed\n"]);
            host.root = root;
            host.readback = "AbCdE12345.svc|true|true\n".to_string();
            host
        };
        let ask = |confirm: Option<Confirm>| {
            let (sdb, opened) = (host(false), std::cell::Cell::new(false));
            let options = Options { confirm, ..Options::default() };
            let result = install_or_ask(&sdb, &path, &options, || {
                opened.set(true);
                Ok(host(true))
            });
            assert!(sdb.pushes.borrow().is_empty() && sdb.scripts().is_empty());
            (result.map_err(|error| error.to_string()), opened.get())
        };
        let (result, opened) = ask(Some(|question| Ok(question.contains("Use root and turn on autostart?"))));
        assert!(result.is_ok() && opened, "{result:?}");
        let (result, opened) = ask(Some(|_| Ok(false)));
        assert!(result.unwrap_err().contains("installed nothing") && !opened);
        let (result, opened) = ask(None);
        assert!(result.unwrap_err().contains("--root") && !opened);
    }

    #[test]
    fn without_autostart_no_root_operation_runs() {
        let off = Options { autostart: Autostart::Off, ..Options::default() };
        let (result, host) = wgt_install(false, "", &off);
        assert!(result.is_ok(), "{result:?}");
        assert!(host.scripts().is_empty(), "{:?}", host.scripts());
    }

    #[test]
    fn with_root_the_user_decides_about_a_new_service() {
        let (result, host) = wgt_install(true, "", &Options::default());
        let error = result.unwrap_err().to_string();
        assert!(error.contains("--autostart") && host.pushes.borrow().is_empty(), "{error}");
        let (result, host) = wgt_install(true, "", &Options { confirm: Some(|_| Ok(true)), ..Options::default() });
        assert!(result.is_ok() && has(&host, "UPDATE package_app_info"));
        let (result, host) = wgt_install(true, "", &Options { confirm: Some(|_| Ok(false)), ..Options::default() });
        assert!(result.is_ok() && !has(&host, "UPDATE package_app_info") && !has(&host, "app_launcher -s"));
    }

    #[test]
    fn an_update_keeps_the_present_state() {
        for autostart in [Autostart::Ask, Autostart::Keep] {
            let options = Options { autostart, ..Options::default() };
            let (result, host) = wgt_install(true, "service=AbCdE12345.svc|1\n", &options);
            assert!(result.is_ok() && has(&host, "UPDATE package_app_info"));
            let (result, host) = wgt_install(true, "service=AbCdE12345.svc|0\n", &options);
            assert!(result.is_ok() && !has(&host, "UPDATE package_app_info"));
        }
    }

    #[test]
    fn an_install_does_not_start_a_service_that_the_user_turned_off() {
        let (result, host) = wgt_install(true, "off=org.other.svc\noff=AbCdE12345.svc\n", &ON);
        assert!(result.is_ok(), "{result:?}");
        assert!(!has(&host, "app_launcher -s AbCdE12345.svc"));
    }

    #[test]
    fn an_incomplete_state_is_an_error() {
        assert!(parse_boot_state("Error: database is locked\n").is_err());
        assert!(parse_boot_state("home=x\n").is_err());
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
                startup: false,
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
                    startup: false,
                },
                ManifestApp {
                    package: "org.example.one".to_string(),
                    app_id: "org.example.one.main".to_string(),
                    service: false,
                    on_boot: false,
                    auto_restart: false,
                    startup: false,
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
        host.root = root;
        let result = install_package(&host, &path, &ON).map(|(out, _)| out);
        (result, host, path)
    }

    #[test]
    fn with_root_a_service_app_installs_over_sdb() {
        let (result, host, path) = manifest_install("app_id[org.example.one.main] install completed\n", true, TPK, None);
        assert!(result.is_ok(), "{result:?}");
        let scripts = host.scripts();
        let remote = format!("{INSTALL_DIR}/org.example.one.tpk");
        assert!(scripts.iter().any(|script| script.contains("User::Pkg::org.example.one")), "{scripts:?}");
        assert!(scripts.iter().any(|script| script.contains(&format!("rm -f {remote}"))), "{scripts:?}");
        let pushes = host.pushes.borrow();
        assert_eq!(pushes.len(), 2);
        assert_eq!(pushes[0].0, fs::read(&path).unwrap());
        assert_eq!(pushes[0].1, remote);
        assert_eq!((pushes[1].0.as_slice(), &pushes[1].1), (&b""[..], &remote));
        assert_eq!(
            host.service_calls.borrow().as_slice(),
            &[("shell:0 vd_appinstall org.example.one.main /home/owner/share/tmp/sdk_tools/tmp/org.example.one.tpk".to_string(), 300)]
        );
    }

    #[test]
    fn a_tizen_3_package_installs_with_root_pkgcmd() {
        let tmp = tempfile::tempdir().unwrap();
        let path = package(tmp.path(), "a.tpk", &[("tizen-manifest.xml", TPK), SIGNED[0], SIGNED[1]]);
        let mut host = MockHost::new(&[]);
        host.tizen3 = true;
        let result = install_package(&host, &path, &ON).map(|(out, _)| out);
        assert!(result.is_ok(), "{result:?}");
        let scripts = host.scripts();
        assert!(
            scripts.iter().any(|script| { script.contains("/usr/bin/pkgcmd -i -t tpk -p /tmp/tizenforge-org.example.one.tpk") }),
            "{scripts:?}"
        );
        assert!(scripts.iter().any(|script| script.contains("rm -f /tmp/tizenforge-org.example.one.tpk")), "{scripts:?}");
        assert!(scripts.iter().any(|script| script.contains("/opt/usr/home/owner/apps_rw/org.example.one/data")), "{scripts:?}");
        assert!(host.service_calls.borrow().is_empty());
    }

    #[test]
    fn a_failed_tizen_3_update_is_an_error_when_the_old_version_stays() {
        let tmp = tempfile::tempdir().unwrap();
        let path = package(tmp.path(), "a.tpk", &[("tizen-manifest.xml", TPK), SIGNED[0], SIGNED[1]]);
        for output in ["error\ntizenforge-pkgcmd-rc=1\n", "key[end] val[fail]\ntizenforge-pkgcmd-rc=0\n", "the connection ended"] {
            let mut host = MockHost::new(&[]);
            host.tizen3 = true;
            host.pkgcmd = output;
            let error = install_package(&host, &path, &ON).map(|(out, _)| out).unwrap_err();
            assert!(error.to_string().starts_with("pkgcmd failed"), "{error}");
            assert!(host.scripts().iter().any(|script| script.contains("rm -f /tmp/tizenforge-org.example.one.tpk")));
        }
    }

    #[test]
    fn without_root_no_root_script_runs() {
        let (result, host, _) = manifest_install("app_id[org.example.one.main] install completed\n", false, TPK, None);
        assert!(result.is_ok(), "{result:?}");
        assert!(host.scripts().is_empty());
    }

    #[test]
    fn the_uploaded_package_leaves_no_data_on_the_tv() {
        for output in ["app_id[org.example.one.main] install completed\n", "install failed[118]\n"] {
            let (_, host, _) = manifest_install(output, false, TPK, None);
            let pushes = host.pushes.borrow();
            assert_eq!(pushes.len(), 2, "{output}");
            assert!(pushes[1].0.is_empty());
            assert_eq!(pushes[1].1, pushes[0].1);
        }
    }

    #[test]
    fn a_service_app_gets_its_data_folder() {
        let (_, host, _) = manifest_install("app_id[org.example.one.main] install completed\n", true, TPK, None);
        let scripts = host.scripts();
        let script = scripts.iter().find(|script| script.contains("/home/owner/apps_rw/org.example.one/data")).unwrap();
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
        let sql = scripts.iter().find(|script| script.contains("UPDATE package_app_info")).unwrap().replace(r"'\''", "'");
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
        let result = install(&host, &path, &ON);
        let mut scripts = host.scripts();
        scripts.extend(host.service_calls.borrow().last().map(|(name, _)| name.clone()));
        (result, scripts)
    }

    #[test]
    fn an_install_starts_the_on_boot_service_and_then_home() {
        let (result, scripts) = full_install(BOOT_TPK, false);
        assert!(result.is_ok(), "{result:?}");
        let [.., service, home] = scripts.as_slice() else { panic!("{scripts:?}") };
        assert!(service.contains("app_launcher -s org.example.boot.svc"), "{service}");
        assert_eq!(home, "appcmd:runapp:org.example.home");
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
    fn an_installed_package_gets_its_boot_flags_from_the_installed_manifest() {
        let host = MockHost::new(&[]);
        enable_boot_services(&host, "org.example.boot").unwrap();
        let scripts = host.scripts();
        let sql = scripts.iter().find(|script| script.contains("UPDATE package_app_info")).unwrap().replace(r"'\''", "'");
        assert!(
            sql.contains("UPDATE package_app_info SET app_onboot='true', app_autorestart='true' WHERE app_id='org.example.boot.svc'"),
            "{sql}"
        );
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
        assert_eq!(scripts.last().unwrap(), "appcmd:runapp:org.example.home");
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
        assert!(error.contains("Only root can turn this on"), "{error}");
        assert!(host.pushes.borrow().is_empty());
    }

    #[test]
    fn a_failed_install_is_an_error() {
        let (result, _, _) =
            manifest_install("app_id[org.example.one.main] install failed[118, -12], reason: Check certificate error :\n", true, TPK, None);
        let error = result.unwrap_err().to_string();
        assert!(error.contains("install failed[118, -12]") && error.contains("--sign-dir FOLDER"), "{error}");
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

    #[test]
    fn the_uninstall_tries_each_app_of_the_package() {
        let info = "\nappcmd_returnstr:org.example.hidden:dotnet:org.example.ui:dotnet:org.example.svc:dotnet:\n\nappcmd_exitcode:0\n";
        assert_eq!(appinfo_apps(info), ["org.example.hidden", "org.example.ui", "org.example.svc"]);
        assert!(appinfo_apps("appcmd_returnstr\nappcmd_exitcode:255").is_empty());
        let host = MockHost::new(&[info, "was get app info failed", "app_id[org.example.ui] uninstall completed"]);
        assert!(was_uninstall(&host, "org.example").unwrap().contains("uninstall completed"));
        let calls: Vec<String> = host.service_calls.borrow().iter().map(|(name, _)| name.clone()).collect();
        assert_eq!(calls[1..], ["shell:0 vd_appuninstall org.example.hidden", "shell:0 vd_appuninstall org.example.ui"]);
    }

    struct PackageHost {
        root: bool,
        services: RefCell<Vec<String>>,
        batches: RefCell<Vec<Vec<String>>>,
        scripts: RefCell<Vec<String>>,
        answers: RefCell<VecDeque<String>>,
        sqlite: String,
    }

    impl PackageHost {
        fn new(root: bool, answers: &[&str], sqlite: &str) -> PackageHost {
            PackageHost {
                root,
                services: RefCell::new(Vec::new()),
                batches: RefCell::new(Vec::new()),
                scripts: RefCell::new(Vec::new()),
                answers: RefCell::new(answers.iter().map(|answer| answer.to_string()).collect()),
                sqlite: sqlite.to_string(),
            }
        }
    }

    impl Host for PackageHost {
        fn run(&self, script: &str, _timeout: u64, _check: bool) -> Result<String> {
            self.scripts.borrow_mut().push(script.to_string());
            Ok(String::new())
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

        fn sdb_service(&self, name: &str, _timeout: u64) -> Result<String> {
            self.services.borrow_mut().push(name.to_string());
            Ok(self.answers.borrow_mut().pop_front().unwrap_or_default())
        }

        fn sdb_services(&self, names: &[String], _timeout: u64) -> Result<Vec<String>> {
            self.batches.borrow_mut().push(names.to_vec());
            Ok(self.answers.borrow().iter().cloned().collect())
        }

        fn has_root(&self) -> Result<bool> {
            Ok(self.root)
        }

        fn read(&self, script: &str) -> Result<String> {
            self.scripts.borrow_mut().push(script.to_string());
            Ok(self.sqlite.clone())
        }

        fn reachable(&self, _timeout: u64) -> bool {
            true
        }
    }

    #[test]
    fn many_packages_are_read_in_one_sdb_batch() {
        let host = PackageHost::new(false, &["appcmd_exitcode:0\n", "appcmd_exitcode:255\n", "appcmd_exitcode:0\n"], "");
        let packages = ["org.example.one", "org.example.two", "org.example.three"];
        assert_eq!(pkgmgr_has_many(&host, &packages).unwrap(), [true, false, true]);
        assert!(host.services.borrow().is_empty(), "no single service call");
        assert_eq!(
            host.batches.borrow().as_slice(),
            [vec![
                "appcmd:appinfo:org.example.one".to_string(),
                "appcmd:appinfo:org.example.two".to_string(),
                "appcmd:appinfo:org.example.three".to_string(),
            ]]
        );
    }

    #[test]
    fn a_host_without_batch_services_keeps_one_call_per_package() {
        let mut host = MockHost::new(&["appcmd_exitcode:0\n", "appcmd_exitcode:255\n"]);
        host.root = false;
        assert_eq!(pkgmgr_has_many(&host, &["org.example.one", "org.example.two"]).unwrap(), [true, false]);
        assert_eq!(
            host.service_calls.borrow().as_slice(),
            &[("appcmd:appinfo:org.example.one".to_string(), 60), ("appcmd:appinfo:org.example.two".to_string(), 60)]
        );
    }

    #[test]
    fn with_root_one_query_reads_all_packages() {
        let host = PackageHost::new(true, &[], "org.example.two\n");
        assert_eq!(pkgmgr_has_many(&host, &["org.example.one", "org.example.two", "org.example.three"]).unwrap(), [false, true, false]);
        assert!(host.batches.borrow().is_empty(), "no SDB service with root");
        let scripts = host.scripts.borrow();
        assert_eq!(scripts.len(), 1);
        assert!(scripts[0].contains("select package from package_info where package in"), "{}", scripts[0]);
        for id in ["org.example.one", "org.example.two", "org.example.three"] {
            assert!(scripts[0].contains(id), "{}", scripts[0]);
        }
    }

    #[test]
    fn no_packages_read_nothing() {
        let host = PackageHost::new(false, &[], "");
        assert!(pkgmgr_has_many(&host, &[]).unwrap().is_empty());
        assert!(host.services.borrow().is_empty() && host.batches.borrow().is_empty() && host.scripts.borrow().is_empty());
    }
}
