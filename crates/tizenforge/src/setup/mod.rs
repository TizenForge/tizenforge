//! `tizenforge setup`: takes a TV with Developer Mode to a working TizenForge setup, and back.

pub mod check;
pub mod manifest;
pub mod record;
mod reset;
pub mod source;
pub mod tv;
pub mod ui;

pub use reset::reset;

use crate::error::{Error, Result};
use crate::home::{add_choice, choose, home_control};
use crate::paths::{APPS_RW, PARSER_DB};
use crate::session::{Host, Session, UserSession, quote as q};
use manifest::{Login, Package, manifest};
use record::{Change, Record, State, StepRecord};
use serde_json::Value;
use source::Sources;
use std::net::{TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use ui::{ask, count, interactive, yes_no};

pub const ISSUES: &str = "https://github.com/TizenForge/tizenforge/issues";
const GUIDE: &str = "https://tizenforge.github.io/setup.html";
const LIMITS: &str = "https://github.com/TizenForge/system#root-helpers";
pub const SAMSUNG_HOME: &str = "com.samsung.tv.csfs";
const COLD_BOOT_KEY: &str = "db/appfw/is_root_cold_boot";
pub(super) const SSH_ROOT_ID: &str = "io.github.tizenforge.sshd.root";
const SSH_USER_ID: &str = "io.github.tizenforge.sshd.user";
pub(super) const PYTHON3_ID: &str = "io.github.tizenforge.sshd.tools.python3";
/// Makes the check of one step fail, to test the failure path. Only for tests.
const FAIL_VARIABLE: &str = "TIZENFORGE_SETUP_FAIL";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnFailure {
    Ask,
    Continue,
    Stop,
    Rollback,
}

impl std::str::FromStr for OnFailure {
    type Err = String;
    fn from_str(value: &str) -> std::result::Result<OnFailure, String> {
        match value {
            "ask" => Ok(OnFailure::Ask),
            "continue" => Ok(OnFailure::Continue),
            "stop" => Ok(OnFailure::Stop),
            "rollback" => Ok(OnFailure::Rollback),
            _ => Err(format!("{value} is not ask, continue, stop or rollback")),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Options {
    /// The optional packages. `None` asks the user, or selects none without a terminal.
    pub optional: Option<Vec<String>>,
    pub sources: Sources,
    pub dry_run: bool,
    pub on_failure: OnFailure,
    /// Never uses root. Without this, setup stops or asks when the TV gives no root.
    pub no_root: bool,
    /// Public key files for TizenForge SSH. `None` asks in a terminal or uses the keys in `~/.ssh`.
    pub ssh_keys: Option<Vec<PathBuf>>,
    pub yes: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Info,
    Root,
    Package(&'static Package),
    Home,
    /// Copies the public keys to this SSH package.
    Keys(&'static Package),
}

impl Step {
    fn id(&self) -> String {
        match self {
            Step::Info => "info".into(),
            Step::Root => "root".into(),
            Step::Package(package) => package.name.clone(),
            Step::Home => "home".into(),
            Step::Keys(package) => format!("{}-keys", package.name),
        }
    }

    fn title(&self) -> String {
        match self {
            Step::Info => "Read the model, the Tizen version and the firmware".into(),
            Step::Root => "Prepare TizenForge Root and SSH (Root)".into(),
            Step::Package(package) => format!("Install {} {}", package.title, package.version),
            Step::Home => "Make the TizenForge Launcher the home screen".into(),
            Step::Keys(package) => format!("Copy the public keys to {}", package.title),
        }
    }
}

fn package(name: &str) -> &'static Package {
    manifest::find(name).expect("the manifest has the core packages")
}

/// The steps that change the TV. The steps `info` and `root` run before the questions. Without root, the packages that
/// need it are not in the plan.
fn plan(optional: &[String], keys: bool, root: bool) -> Vec<Step> {
    let mut steps = Vec::new();
    let packages = || manifest().packages.iter().filter(|package| root || !package.root);
    for package in packages().filter(|package| !package.optional) {
        steps.push(Step::Package(package));
    }
    // The Home helper runs with Python 3, so every setup installs it, with root and without root.
    steps.push(Step::Package(package("python3")));
    if root {
        steps.push(Step::Home);
    }
    // Root commands use SSH (Root), so a setup with root always installs it.
    if root && !optional.iter().any(|name| name == "ssh-root") {
        steps.push(Step::Package(package("ssh-root")));
    }
    for package in packages().filter(|package| package.optional && optional.contains(&package.name)) {
        // Python 3 is installed above for every setup, so the optional list never adds it again.
        if package.name == "python3" {
            continue;
        }
        steps.push(Step::Package(package));
        if package.ssh().is_some() && (keys || package.name == "ssh-user") {
            steps.push(Step::Keys(package));
        }
    }
    steps
}

/// The address of the TV: the argument, then `TV_HOST`, then the saved address, then a question.
pub fn resolve_host(argument: Option<String>) -> Result<String> {
    if let Some(host) = argument.filter(|host| !host.trim().is_empty()) {
        return Ok(host.trim().to_string());
    }
    if let Ok(host) = crate::cli::require_host() {
        return Ok(host);
    }
    if interactive() {
        let host = {
            eprintln!("Find the TV address in Settings > General > Network > Network Status > IP Settings.");
            ask("IP address of the TV:")
        }?;
        if !host.is_empty() {
            return Ok(host);
        }
    }
    Err(Error::message("give the IP address of the TV: tizenforge setup <address>"))
}

/// The user confirmed the list of the packages, and setup installs them with their services.
const SETUP_INSTALL: crate::install::Options =
    crate::install::Options { sign_dir: None, autostart: crate::install::Autostart::On, confirm: None };
/// Without root the TV cannot start the services at boot, and Startup starts them.
const SETUP_INSTALL_USER: crate::install::Options = crate::install::Options { autostart: crate::install::Autostart::Off, ..SETUP_INSTALL };

/// Adds the public keys to an SSH package. Returns false when the TV has all of them.
pub(crate) fn copy_keys(host: &dyn Host, package: &Package, files: &[PathBuf]) -> Result<bool> {
    let keys = crate::onboard::public_key_lines(files)?;
    if keys.is_empty() {
        return Ok(false);
    }
    let file = authorized_keys(package);
    let current = host.run(&format!("cat {} 2>/dev/null; true", q(&file)), 30, false)?;
    let missing: Vec<&String> = keys.iter().filter(|key| !current.lines().any(|line| line.trim() == key.as_str())).collect();
    if missing.is_empty() {
        return Ok(false);
    }
    let mut text = current.clone();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    for key in &missing {
        text.push_str(key);
        text.push('\n');
    }
    host.push(text.as_bytes(), &file, 0o600)?;
    host.run(&format!("chown owner:users {0} && chmod 600 {0} && chsmack -a User::Pkg::{1} {0}", q(&file), package.id), 30, true)?;
    Ok(true)
}

/// The user opens a shell with the keys that setup copied to TizenForge SSH.
pub(crate) fn pairing(package: &Package) -> String {
    let app = package.title.trim_start_matches("TizenForge ");
    let (command, more) = package.ssh().map_or(("", ""), |login| {
        if login.port == 22 { ("tizenforge ssh --root", "") } else { ("tizenforge ssh --user", " The app also starts the service.") }
    });
    format!(
        "To open a shell on the TV, run `{command}`.{more} Setup copies your public keys to {app}; add another key in the app when you need it."
    )
}

struct Run<'a> {
    host: &'a dyn Host,
    /// False in a setup without root. Then `host` refuses each command that needs root.
    root: bool,
    /// True on the first run of a setup with root. It installs over SDB and sets the boot Home app,
    /// but it does not test the services, which only start after the restart.
    bootstrap: bool,
    /// True for `setup --remove`, which makes Samsung Home the target of the Home step.
    force_samsung_home: bool,
    address: String,
    options: &'a Options,
    record: Record,
    /// Packages that go after the other removals, because the last check needs them.
    deferred: Vec<String>,
}

impl Run<'_> {
    fn save(&mut self) -> Result<()> {
        self.record.save(&self.address)
    }

    /// Runs a script that only reads, as root or as the SDK user.
    fn read(&self, script: &str, timeout: u64) -> Result<String> {
        read(self.host, self.root, script, timeout)
    }

    fn query(&self, query: &str) -> Result<String> {
        self.read(&format!("sqlite3 -readonly {PARSER_DB} {}", q(query)), 60)
    }

    fn wait_running(&self, app: &str, seconds: u64) -> Result<bool> {
        let script = format!(
            "for i in $(seq {seconds}); do app_launcher -r {0} | grep -q 'result: running' && {{ echo yes; exit 0; }}; sleep 1; done; echo no",
            q(app)
        );
        Ok(self.read(&script, seconds + 30)?.trim() == "yes")
    }

    fn installed_version(&self, id: &str) -> Result<Option<String>> {
        if !self.root {
            let info = self.host.sdb_service(&format!("appcmd:appinfo:{id}"), 60)?;
            let installed = info.lines().any(|line| line.trim() == "appcmd_exitcode:0");
            return Ok(installed.then(|| "installed".to_string()));
        }
        let output = self.query(&format!("select package_version from package_info where package='{id}'"))?;
        Ok(output.lines().map(str::trim).find(|line| !line.is_empty()).map(str::to_string))
    }

    fn act(&mut self, step: Step) -> Result<Option<Change>> {
        match step {
            Step::Info => {
                let info = tv::read_info(self.host)?;
                if let Some(duid) = tv::read_duid(self.host) {
                    let hash = tv::duid_hash(&duid);
                    if let Some(known) = &self.record.tv
                        && *known != hash
                    {
                        return Err(Error::message(format!(
                            "the setup record {} belongs to another TV; move it away to start a new setup",
                            record::path(&self.address).display()
                        )));
                    }
                    self.record.tv = Some(hash);
                }
                self.record.info = Some(info);
                Ok(None)
            }
            Step::Root => {
                let host = Session::with_root(self.address.clone());
                if !self.bootstrap && !host.has_root()? && interactive() && !self.options.yes {
                    println!();
                    println!("Root is not set up yet. Setup will install TizenForge Root and SSH (Root). The TV must restart once.");
                    if !yes_no("Continue?", true)? {
                        return Err(Error::message("root setup was cancelled"));
                    }
                }
                crate::onboard::acquire_root(&host, Some(&self.options.sources), self.options.ssh_keys.as_deref(), !self.options.yes)?;
                Ok(None)
            }
            Step::Package(package) => self.install(package),
            Step::Home => self.set_home(),
            Step::Keys(package) => self.apply_keys(package),
        }
    }

    fn install(&mut self, package: &Package) -> Result<Option<Change>> {
        let installed = self.installed_version(&package.id)?;
        if !self.root && installed.is_some() {
            return Ok(None);
        }
        let release = self.options.sources.folder.is_none()
            && !self.options.sources.from_source
            && !self.options.sources.flakes.contains_key(&package.name);
        if release && installed.as_deref() == Some(package.version.as_str()) {
            if self.root {
                crate::install::enable_boot_services(self.host, &package.id)?;
            }
            return Ok(None);
        }
        let owner = &manifest().owner;
        let path = self.options.sources.obtain(owner, package)?;
        let version = source::tpk_version(&path)?;
        let (id, _) = crate::install::package_ids(&path)?;
        if id != package.id {
            return Err(Error::message(format!("{} has the package {id}, not {}", path.display(), package.id)));
        }
        if installed.as_deref() == Some(version.as_str()) {
            if self.root {
                crate::install::enable_boot_services(self.host, &package.id)?;
            }
            return Ok(None);
        }
        println!("  Installing on the TV…");
        let change = Change::Package { id: package.id.clone(), version, previous: installed.clone() };
        if let Err(error) = crate::install::install(self.host, &path, if self.root { &SETUP_INSTALL } else { &SETUP_INSTALL_USER }) {
            // The package can be on the TV even when a later part of the install failed.
            if self.installed_version(&package.id).ok().flatten() != installed {
                self.record.push(StepRecord {
                    step: package.name.clone(),
                    state: State::Failed,
                    time: record::now(),
                    change: Some(change),
                    check: None,
                    error: None,
                });
            }
            return Err(error);
        }
        Ok(Some(change))
    }

    fn set_home(&mut self) -> Result<Option<Change>> {
        let startup = &startup_app();
        let launcher = &package("launcher").id;
        let before = home_control(self.host, &["get"])?;
        let previous = before.get("home").and_then(Value::as_str).unwrap_or("").to_string();
        let cold_boot = before.get("cold_boot").and_then(Value::as_i64).map(|value| value as i32);
        let mut changed = false;
        let state = if previous != *startup {
            changed = true;
            home_control(self.host, &["set", startup])?
        } else {
            before
        };
        if !self.root {
            // Only root can write the choice of Startup, and the user can change it in the TizenForge app.
            return Ok(changed.then(|| Change::Home {
                previous,
                cold_boot,
                startup: startup.clone(),
                chosen_previous: None,
                chosen: launcher.clone(),
            }));
        }
        let state = add_choice(self.host, state)?;
        let chosen_previous = state.get("chosen").and_then(Value::as_str).map(str::to_string);
        if chosen_previous.as_deref().is_some_and(|chosen| chosen != launcher) {
            changed = true;
            choose(self.host, &state, launcher)?;
        }
        Ok(changed.then(|| Change::Home { previous, cold_boot, startup: startup.clone(), chosen_previous, chosen: launcher.clone() }))
    }

    fn apply_keys(&mut self, package: &Package) -> Result<Option<Change>> {
        let login = if package.name == "ssh-user" { "user" } else { "root" };
        let files = crate::onboard::choose_public_keys(self.options.ssh_keys.as_deref(), login, !self.options.yes)?;
        if package.name == "ssh-user" && !self.root {
            crate::onboard::stage_user_key(self.host, &files)?;
            let service = format!("{}.service", package.id);
            self.host.sdb_service(&format!("appcmd:runapp:{service}"), 60)?;
            return Ok(Some(Change::Keys { file: authorized_keys(package) }));
        }
        Ok(copy_keys(self.host, package, &files)?.then(|| Change::Keys { file: authorized_keys(package) }))
    }

    fn check(&self, step: Step) -> Result<String> {
        if std::env::var(FAIL_VARIABLE).is_ok_and(|value| value == step.id()) {
            return Err(Error::message(format!("{FAIL_VARIABLE} makes this check fail")));
        }
        match step {
            Step::Info => {
                let info = self.record.info.clone().unwrap_or_default();
                info_check(&info)
            }
            Step::Root => {
                if !self.host.has_root()? {
                    return Err(Error::message(
                        "tizenforge cannot use root over SSH on this TV. Check the SSH key in ~/.ssh or --ssh-key, then run `tizenforge setup` again",
                    ));
                }
                let uid = self.host.run("id -u", 30, true)?;
                if uid.trim() != "0" {
                    return Err(Error::message(format!("SSH (Root) runs as user {}", uid.trim())));
                }
                Ok("Root access works over SSH (Root)".into())
            }
            Step::Package(package) => self.check_package(package),
            Step::Home => self.check_home(),
            Step::Keys(package) => self.check_keys(package),
        }
    }

    fn check_package(&self, package: &Package) -> Result<String> {
        let version = self.installed_version(&package.id)?.ok_or_else(|| Error::message(format!("{} is not installed", package.id)))?;
        if !self.root {
            return Ok("Installed. Version and service checks need SSH (Root)".into());
        }
        let query = format!(
            "select app_id from package_app_info where package='{}' and app_component='svcapp' and app_onboot='true' and app_autorestart='true'",
            package.id
        );
        let services = self.query(&query)?;
        let services: Vec<&str> = services.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
        let mut stopped = Vec::new();
        for service in &services {
            if !self.wait_running(service, 20)? {
                stopped.push(*service);
            }
        }
        if !stopped.is_empty() {
            return Err(Error::message(format!("{} {version} is installed, but {} does not run", package.id, stopped.join(", "))));
        }
        let mut text = format!("Version {version}");
        match services.len() {
            0 => {}
            1 => text.push_str(", its service runs"),
            number => text.push_str(&format!(", its {number} services run")),
        }
        // Without root, the app of the package starts its service at the first use.
        if let Some(Login { port, .. }) = package.ssh().filter(|_| self.root) {
            port_open(&self.address, port)?;
            text.push_str(&format!(". Port {port} of {} answers", self.address));
        }
        Ok(text)
    }

    fn check_home(&self) -> Result<String> {
        let startup = &startup_app();
        let launcher = &package("launcher").id;
        let state = add_choice(self.host, home_control(self.host, &["get"])?)?;
        let home = state.get("home").and_then(Value::as_str).unwrap_or("");
        if home != startup {
            return Err(Error::message(format!("the Home app is {home}, not {startup}")));
        }
        // On the first run the services do not run yet. Launching Startup now would start them without
        // root, so setup only confirms that Startup is the boot Home app.
        if self.bootstrap {
            return Ok("Startup is the boot Home app. The TV opens the Launcher after the restart".into());
        }
        if !self.root {
            return self.check_startup(startup, state.get("chosen").and_then(Value::as_str));
        }
        if let Some(chosen) = state.get("chosen").and_then(Value::as_str)
            && chosen != launcher
        {
            return Err(Error::message(format!("Startup opens {chosen}, not {launcher}")));
        }
        println!("  Pressing the Home key to test the Launcher. The picture on the TV changes.");
        // Close the Launcher, so that only the Home key can open it again.
        self.host.run(&format!("app_launcher -t {} > /dev/null 2>&1; sleep 2", q(launcher)), 30, false)?;
        let out = std::env::temp_dir();
        // Directly after the change of the Home app, the TV can ignore the first Home key.
        let mut opened = false;
        for _ in 0..2 {
            crate::app::press_keys(self.host, "home", &out)?;
            if self.wait_running(launcher, 20)? {
                opened = true;
                break;
            }
        }
        if !opened {
            return Err(Error::message(format!("the Home key did not open {launcher}")));
        }
        // The Home key service of System (Root) opens the Launcher without Startup.
        let keys = format!("{}.keys", package("system-root").id);
        if self.wait_running(&keys, 1)? {
            return Ok("The Home key opens the Launcher".into());
        }
        if !self.wait_running(startup, 5)? {
            return Err(Error::message(format!("{launcher} runs, but {startup} does not")));
        }
        Ok("The Home key opens Startup, and Startup opens the Launcher".into())
    }

    /// Without root no command can press the Home key, so this opens Startup as the key does.
    fn check_startup(&self, startup: &str, chosen: Option<&str>) -> Result<String> {
        let home = chosen.unwrap_or(&package("launcher").id);
        println!("  Opening Startup to test it. The picture on the TV changes.");
        let out = self.host.sdb_service(&format!("appcmd:runapp:{startup}"), 60)?;
        if !out.contains("successfully launched") {
            return Err(Error::message(format!("the TV did not start {startup}: {}", out.trim())));
        }
        for app in [home, &package("system").id] {
            if !self.wait_running(app, 30)? {
                return Err(Error::message(format!("Startup did not start {app}")));
            }
        }
        Ok(format!("Startup opens {} and starts the services", package_name(home)))
    }

    fn check_keys(&self, package: &Package) -> Result<String> {
        let login = package.ssh().expect("an SSH package");
        let file = authorized_keys(package);
        let number = if self.root {
            let lines = self.host.run(&format!("grep -c . {} 2>/dev/null; true", q(&file)), 30, false)?;
            lines.trim().parse().unwrap_or(0)
        } else {
            0
        };
        if self.root && number == 0 {
            return Ok("The TV has no SSH key, so you cannot log in yet".into());
        }
        let keys = count(number, "key");
        port_open(&self.address, login.port)?;
        let result = std::process::Command::new("ssh")
            .args([
                "-p",
                &login.port.to_string(),
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=10",
                "-o",
                "StrictHostKeyChecking=no",
                "-o",
                "UserKnownHostsFile=/dev/null",
                "-o",
                "LogLevel=ERROR",
            ])
            .arg(format!("{}@{}", login.user, self.address))
            .arg("id -un")
            .output();
        match result {
            Ok(output) if output.status.success() && String::from_utf8_lossy(&output.stdout).trim() == login.user => {
                if stale_host_key(&self.address, login) {
                    println!(
                        "  ! The host key of {} changed. Remove the old key with `ssh-keygen -R '{}'`, then log in.",
                        package.title,
                        known_host(&self.address, login)
                    );
                }
                Ok(if self.root {
                    format!("The TV has {keys}, and ssh {}@{} logs in", login.user, self.address)
                } else {
                    format!("Port {} answers, and ssh {}@{} logs in", login.port, login.user, self.address)
                })
            }
            Ok(output) => Err(Error::message(if self.root {
                format!(
                    "{file} has {keys}, but ssh {}@{} fails: {}",
                    login.user,
                    self.address,
                    String::from_utf8_lossy(&output.stderr).trim()
                )
            } else {
                format!("ssh {}@{} fails: {}", login.user, self.address, String::from_utf8_lossy(&output.stderr).trim())
            })),
            Err(_) => Ok(if self.root {
                format!("The TV has {keys}. This PC has no ssh command for a login test")
            } else {
                format!("Port {} answers. This PC has no ssh command for a login test", login.port)
            }),
        }
    }

    fn revert(&mut self, index: usize) -> Result<()> {
        let entry = self.record.steps[index].clone();
        let change = entry.change.clone().expect("an open change");
        let mut deferred = false;
        let result = match &change {
            Change::Package { id, previous: Some(previous), .. } => {
                println!("  - Kept {}, because version {previous} was there before setup", package_name(id));
                Ok(())
            }
            Change::Package { id, previous: None, .. } if self.is_last_package(id) => {
                self.defer(id);
                deferred = true;
                Ok(())
            }
            Change::Package { id, previous: None, .. } => self.uninstall(id),
            Change::Home { previous, cold_boot, startup, chosen_previous, .. } => {
                self.restore_home(previous, *cold_boot, startup, chosen_previous.as_deref())
            }
            Change::Keys { .. } => Ok(()),
        };
        if deferred && let Change::Package { id, .. } = &change {
            if id == self.connection_id() {
                let connection = if self.root { "root SSH" } else { "SSH (User)" };
                println!("  - {} is removed last, because its removal ends the {connection} connection", package_name(id));
            } else {
                println!("  - {} is removed last, because the Home helper needs it", package_name(id));
            }
        }
        match result {
            Ok(()) => {
                self.record.push(StepRecord {
                    step: entry.step.clone(),
                    state: State::Reverted,
                    time: record::now(),
                    change: None,
                    check: Some("reverted".into()),
                    error: None,
                });
                self.save()
            }
            Err(error) => {
                self.save()?;
                Err(Error::message(format!("the revert of {} failed: {error}", entry.step)))
            }
        }
    }

    /// Restores the vendor boot hook before the root package is removed.
    fn restore_root_hook(&self) -> Result<()> {
        if !self.root {
            return Ok(());
        }
        match self.host.run(&crate::vendor::restore_script(), 30, true) {
            Ok(output) if output.trim() == "restored" => println!("  {} The vendor boot hook is back", ui::success()),
            Ok(_) => println!("  {} The vendor boot hook was not restored", ui::failure()),
            Err(error) => println!("  {} The vendor boot hook restore failed: {error}", ui::failure()),
        }
        Ok(())
    }

    /// The package that carries the SSH connection of the removal.
    fn connection_id(&self) -> &'static str {
        if self.root { SSH_ROOT_ID } else { SSH_USER_ID }
    }

    /// True when the removal needs the package until the last check.
    fn is_last_package(&self, id: &str) -> bool {
        id == self.connection_id() || id == PYTHON3_ID
    }

    fn defer(&mut self, id: &str) {
        if !self.deferred.iter().any(|queued| queued == id) {
            self.deferred.push(id.to_string());
        }
    }

    fn uninstall_deferred(&mut self) -> Result<()> {
        let connection = self.connection_id();
        let mut deferred = std::mem::take(&mut self.deferred);
        let has_connection = deferred.iter().any(|id| id == connection);
        deferred.retain(|id| id != connection);
        if has_connection {
            deferred.push(connection.to_string());
        }
        for id in deferred {
            self.uninstall(&id)?;
        }
        Ok(())
    }

    fn uninstall(&self, id: &str) -> Result<()> {
        if self.installed_version(id)?.is_none() {
            println!("  - {} is not installed", package_name(id));
            return Ok(());
        }
        if let Err(error) = crate::install::uninstall(self.host, id) {
            println!("  ! {error}");
        }
        if self.installed_version(id)?.is_some() {
            return Err(Error::message(format!("{id} is still installed")));
        }
        println!("  {} Removed {}", ui::success(), package_name(id));
        Ok(())
    }

    fn restore_home(&self, previous: &str, cold_boot: Option<i32>, startup: &str, chosen_previous: Option<&str>) -> Result<()> {
        let state = home_control(self.host, &["get"])?;
        let home = state.get("home").and_then(Value::as_str).unwrap_or("").to_string();
        if let Some(chosen) = chosen_previous
            && self.root
            && home == startup
        {
            choose(self.host, &state, chosen)?;
        }
        let target = if self.force_samsung_home || previous.is_empty() || (previous != SAMSUNG_HOME && !self.app_installed(previous)?) {
            SAMSUNG_HOME
        } else {
            previous
        };
        if home != target {
            home_control(self.host, &["set", target])?;
        }
        // The Home helper sets the usual value, and only root can write another one.
        if target == SAMSUNG_HOME
            && self.root
            && let Some(value) = cold_boot
        {
            crate::vconf::set(self.host, "int", &[COLD_BOOT_KEY.to_string(), value.to_string()])?;
        }
        let now = home_control(self.host, &["get"])?;
        let now = now.get("home").and_then(Value::as_str).unwrap_or("");
        if now != target {
            return Err(Error::message(format!("the Home app is {now}, not {target}")));
        }
        println!("  {} The Home button opens {}", ui::success(), package_name(target));
        Ok(())
    }

    fn app_installed(&self, app: &str) -> Result<bool> {
        Ok(self.query(&format!("select count(*) from package_app_info where app_id='{}'", app.replace('\'', "''")))?.trim() != "0")
    }

    fn rollback(&mut self) -> Result<()> {
        println!("Undoing the changes of setup");
        self.restore_root_hook()?;
        for index in self.record.changes_to_revert() {
            self.revert(index)?;
        }
        Ok(())
    }
}

fn package_name(id: &str) -> String {
    crate::cli::output::name(id)
}

/// The app of the System package that the TV opens as its Home app.
fn startup_app() -> String {
    format!("{}.startup", package("system").id)
}

/// While Startup is the Home app, System (Root) holds the remote controls and gives the compositor copies of them.
/// Without Startup, it must give the remotes back within 2 s.
fn release_remotes(host: &dyn Host) -> Result<()> {
    let count = "grep -l -x tizenforge-remote-copy /sys/class/input/event*/device/phys 2>/dev/null | wc -l";
    let remaining = host.run(&format!("sleep 3; {count}"), 60, false)?;
    if remaining.trim() == "0" || remaining.trim().is_empty() {
        return Ok(());
    }
    let keys = format!("{}.keys", package("system-root").id);
    println!("  ! {} copies of the remote controls remain, so tizenforge stops {keys}", remaining.trim());
    host.run(&format!("app_launcher -k {} > /dev/null 2>&1; sleep 2; {count}", q(&keys)), 60, false).and_then(|left| match left.trim() {
        "0" | "" => Ok(()),
        left => Err(Error::message(format!("{left} copies of the remote controls remain after the stop of {keys}"))),
    })
}

/// Replaces tizenforge with `ssh <user>@<host> <args>`. Without a selection, SSH (Root) goes first.
pub fn ssh(host: &str, selection: Option<Login>, args: &[String]) -> Result<i32> {
    use std::os::unix::process::CommandExt;
    let answers = |login: &Login| {
        let address = (host, login.port).to_socket_addrs().ok().and_then(|mut addresses| addresses.next());
        address.is_some_and(|address| TcpStream::connect_timeout(&address, Duration::from_secs(5)).is_ok())
    };
    let candidates = selection.map_or_else(|| vec![manifest::ROOT, manifest::USER], |login| vec![login]);
    let Some(login) = candidates.iter().find(|login| answers(login)) else {
        return Err(Error::message(match selection {
            Some(Login { port: 22, .. }) => {
                format!("port 22 of {host} does not answer; install SSH (Root) with `tizenforge install --root ssh-root`")
            }
            Some(Login { port, .. }) => format!(
                "port {port} of {host} does not answer; open the app SSH (User) on the TV, or install it with `tizenforge install ssh-user`"
            ),
            None => format!(
                "ports 22 and 2222 of {host} do not answer; open the app SSH on the TV, or install it with `tizenforge install ssh`"
            ),
        }));
    };
    if args.is_empty() {
        eprintln!("Connecting as {} on port {}", login.user, login.port);
    }
    let error =
        std::process::Command::new("ssh").args(["-p", &login.port.to_string()]).arg(format!("{}@{host}", login.user)).args(args).exec();
    Err(Error::message(format!("cannot run ssh: {error}")))
}

/// The name of the TV in the file `known_hosts`.
fn known_host(address: &str, login: Login) -> String {
    if login.port == 22 { address.into() } else { format!("[{address}]:{}", login.port) }
}

fn stale_host_key(address: &str, login: Login) -> bool {
    let known = std::process::Command::new("ssh-keygen").args(["-F", &known_host(address, login)]).output();
    if !known.is_ok_and(|output| output.status.success()) {
        return false;
    }
    let options = ["BatchMode=yes", "ConnectTimeout=10", "StrictHostKeyChecking=yes", "LogLevel=ERROR"];
    let mut command = std::process::Command::new("ssh");
    for option in options {
        command.args(["-o", option]);
    }
    command
        .args(["-p", &login.port.to_string()])
        .arg(format!("{}@{address}", login.user))
        .arg("true")
        .output()
        .is_ok_and(|output| String::from_utf8_lossy(&output.stderr).contains("Host key verification failed"))
}

fn authorized_keys(package: &Package) -> String {
    format!("{APPS_RW}/{}/data/authorized_keys", package.id)
}

/// Accepts the partial identity that SDB gives before SSH (Root) works.
fn info_check(info: &tv::TvInfo) -> Result<String> {
    if !info.tizen.is_empty() && !info.firmware.is_empty() {
        Ok(format!("The TV has Tizen {} and the firmware {}", info.tizen, info.firmware))
    } else if !info.board.is_empty() {
        Ok(format!(
            "SDB can read only the architecture {} yet. Setup reads the model, the Tizen version and the firmware after SSH (Root) works",
            info.board
        ))
    } else {
        Err(Error::message("the TV gives no model, Tizen version or firmware version"))
    }
}

/// A failed read is an error, so it never looks like a package that is not installed.
fn read(host: &dyn Host, root: bool, script: &str, timeout: u64) -> Result<String> {
    if !root {
        return Err(Error::message("this setup step needs SSH (Root)"));
    }
    host.run(script, timeout, true)
}

fn port_open(host: &str, port: u16) -> Result<()> {
    let address = (host, port)
        .to_socket_addrs()
        .ok()
        .and_then(|mut addresses| addresses.next())
        .ok_or_else(|| Error::message(format!("{host} is not an address")))?;
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        match TcpStream::connect_timeout(&address, Duration::from_secs(5)) {
            Ok(_) => return Ok(()),
            Err(error) if Instant::now() >= deadline => {
                return Err(Error::message(format!("port {port} of {host} does not answer: {error}")));
            }
            Err(_) => std::thread::sleep(Duration::from_secs(1)),
        }
    }
}

pub(crate) fn check_link(address: &str, session: &Session) -> Result<()> {
    match tv::probe(address, || session.reachable(10)) {
        tv::Link::Ready => Ok(()),
        link => Err(Error::message(tv::advice(link, address, tv::pc_address(address).as_deref()))),
    }
}

/// Waits until the TV accepts the PC. The user can correct the address, so this returns the address that works.
fn connect(mut address: String, options: &Options) -> Result<String> {
    println!("Connecting to the TV at {address}");
    let mut before = None;
    loop {
        let session = Session::with_root(address.clone());
        let link = tv::probe(&address, || session.reachable(10));
        if link == tv::Link::Ready {
            println!("  {} Connected", ui::success());
            return Ok(address);
        }
        let pc = tv::pc_address(&address);
        if !interactive() || options.on_failure != OnFailure::Ask {
            return Err(Error::message(tv::advice(link, &address, pc.as_deref())));
        }
        println!();
        if before == Some((link, address.clone())) {
            println!("{} Do the steps above again.", tv::diagnosis(link, &address, pc.as_deref()));
        } else {
            println!("{}", tv::advice(link, &address, pc.as_deref()));
        }
        before = Some((link, address.clone()));
        let answer = ask("Press Enter to try again, or type another IP address. Press Ctrl-C to stop.")?;
        if !answer.is_empty() {
            address = answer;
        }
        println!("Connecting to the TV at {address}");
    }
}

/// True when the TV has an earlier setup, also an interrupted one. A setup that was removed does not count.
fn has_setup(record: &Record) -> bool {
    let started = record.steps.iter().any(|entry| !matches!(entry.step.as_str(), "sdb" | "info" | "root"));
    let removed = record.open_changes().is_empty() && record.steps.iter().any(|entry| entry.state == State::Reverted);
    started && !removed
}

fn recorded_optional(record: &Record) -> Vec<String> {
    if has_setup(record) { record.optional.clone() } else { Vec::new() }
}

fn complete(record: &Record) -> bool {
    plan(&recorded_optional(record), false, !record.no_root)
        .iter()
        .all(|step| record.last(&step.id()).is_some_and(|entry| matches!(entry.state, State::Done | State::Accepted)))
}

fn select_optional(options: &Options, record: &Record, root: bool) -> Result<Vec<String>> {
    let mut selected = recorded_optional(record);
    if let Some(names) = &options.optional {
        for name in names {
            let package = manifest::find(name)?;
            if !package.optional {
                return Err(Error::message(format!("{name} is not optional; setup always installs it")));
            }
            if package.root && !root {
                return Err(Error::message(format!("{} needs root, so a setup without root cannot install it", package.title)));
            }
            if package.lacks(names) && package.lacks(&selected) && !(root && package.requires.iter().any(|req| req == "ssh-root")) {
                return Err(Error::message(format!("{name} needs {}; add one to --with", package.requires.join(" or "))));
            }
        }
        for name in names {
            if !selected.contains(name) {
                selected.push(name.clone());
            }
        }
        return Ok(selected);
    }
    // An interrupted setup continues with its selection.
    let resumes = has_setup(record) && !complete(record);
    if !interactive() || options.yes || resumes {
        return Ok(selected);
    }
    let offered: Vec<&Package> = manifest()
        .packages
        .iter()
        .filter(|package| {
            package.optional
                && !package.addon
                && (root || !package.root)
                && !selected.contains(&package.name)
                && !(root && package.name == "ssh-root")
        })
        .collect();
    if !offered.is_empty() {
        let added = ui::select(&offered, &selected)?;
        selected.extend(added);
    }
    Ok(selected)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Choice {
    Retry,
    Continue,
    Stop,
    Rollback,
}

/// Asks what to do after a failed step. After the step `root`, only the user can choose a setup without root.
fn choose_after_failure(options: &Options, step: Step, has_changes: bool) -> Result<Choice> {
    let root = step == Step::Root;
    match options.on_failure {
        OnFailure::Ask if interactive() => {}
        OnFailure::Continue if !root => return Ok(Choice::Continue),
        OnFailure::Rollback => return Ok(Choice::Rollback),
        OnFailure::Ask | OnFailure::Continue | OnFailure::Stop => return Ok(Choice::Stop),
    }
    println!("You can:");
    println!("  t  try this step again");
    println!("  c  continue {}", if root { "without root, and leave the TV without the root tools" } else { "with the next step" });
    println!("  s  stop here, and continue later with `tizenforge setup`");
    if has_changes {
        println!("  r  roll back all changes of setup");
    }
    loop {
        match ask("Your choice, or Enter to stop:")?.to_ascii_lowercase().as_str() {
            "t" => return Ok(Choice::Retry),
            "c" => return Ok(Choice::Continue),
            "s" | "" => return Ok(Choice::Stop),
            "r" if has_changes => return Ok(Choice::Rollback),
            _ => println!("Type one of the letters in the list."),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Done,
    Accepted,
    /// Root setup wrote the boot hook. The TV must restart, then the user runs the command again.
    RestartNeeded,
    /// The user or an option ended the setup.
    Ended,
}

impl Run<'_> {
    /// Does a step and its check, and records both. The outer error is a failure to write the record.
    fn attempt(&mut self, step: Step) -> Result<Result<String>> {
        let base = self.record.steps.len();
        let entry = |change| StepRecord { step: step.id(), state: State::Failed, time: record::now(), change, check: None, error: None };
        let outcome = match self.act(step) {
            Ok(change) => {
                self.record.push(entry(change));
                self.save()?;
                self.check(step)
            }
            Err(error) => {
                if self.record.steps.len() == base {
                    self.record.push(entry(None));
                }
                Err(error)
            }
        };
        let last = self.record.steps.last_mut().expect("the step has an entry");
        match &outcome {
            Ok(check) => {
                last.state = State::Done;
                last.check = Some(check.clone());
            }
            Err(error) => last.error = Some(error.to_string()),
        }
        self.save()?;
        Ok(outcome)
    }

    /// What the step changed, from its record. The same version does not prove that the package is the same build.
    fn outcome(&self, step: Step) -> String {
        match (step, self.record.steps.last().and_then(|entry| entry.change.as_ref())) {
            (Step::Package(_), Some(Change::Package { previous: Some(previous), .. })) => format!("Updated from {previous}. "),
            (Step::Package(_), Some(_)) => "Installed. ".into(),
            (Step::Package(_), None) => "Skipped, already on the TV. ".into(),
            (Step::Home, Some(_)) => "Changed. ".into(),
            (Step::Home | Step::Keys(_), None) => "No change was necessary. ".into(),
            _ => String::new(),
        }
    }

    fn execute(&mut self, step: Step) -> Result<Outcome> {
        loop {
            let started = Instant::now();
            let outcome = {
                let _heartbeat = ui::Heartbeat::start();
                self.attempt(step)?
            };
            let error = match outcome {
                Ok(check) => {
                    // The Info step reports only the architecture before SSH (Root) works. That is not a passed check.
                    if step == Step::Info && self.record.info.as_ref().is_some_and(|info| info.firmware.is_empty()) {
                        println!("  {check}.");
                    } else {
                        let time = started.elapsed();
                        let time = if time.as_secs() < 2 { String::new() } else { format!(" ({})", ui::duration(time)) };
                        println!("  {} {}{check}.{}", ui::success(), self.outcome(step), ui::dim(&time));
                    }
                    return Ok(Outcome::Done);
                }
                Err(Error::RestartNeeded(_)) => {
                    println!("  {} The TV must restart once to finish root setup.", ui::success());
                    println!();
                    println!("  1. Restart the TV: hold the power button of the remote until the logo shows. Standby is not a restart.");
                    println!("  2. Run tizenforge setup again with the same options.");
                    return Ok(Outcome::RestartNeeded);
                }
                Err(error) => error,
            };
            println!("  {} {} failed: {}.", ui::failure(), step.title(), error.to_string().trim_end_matches('.'));
            println!();
            if step == Step::Root {
                println!("The guide tells which firmware works: {GUIDE}");
                println!("To set up the TV without root, use `tizenforge setup --no-root`.");
            }
            let has_changes = !self.record.open_changes().is_empty();
            match choose_after_failure(self.options, step, has_changes)? {
                Choice::Retry => println!("Trying again: {}", step.title()),
                Choice::Continue => {
                    self.record.steps.last_mut().expect("the step has an entry").state = State::Accepted;
                    self.save()?;
                    return Ok(Outcome::Accepted);
                }
                Choice::Rollback => {
                    self.rollback()?;
                    self.uninstall_deferred()?;
                    println!("Setup undid all its changes.");
                    print_report_hint();
                    return Ok(Outcome::Ended);
                }
                Choice::Stop => {
                    println!("Setup stopped. To continue at this step, run `tizenforge setup`.");
                    if has_changes {
                        println!("To undo the changes, run `tizenforge setup --remove`.");
                    }
                    print_report_hint();
                    return Ok(Outcome::Ended);
                }
            }
        }
    }
}

fn print_report_hint() {
    println!("To report a problem, run `tizenforge report` and attach the file to a new issue at {ISSUES}");
}

fn next_steps(optional: &[String], root: bool) -> Vec<String> {
    let has = |name: &str| optional.iter().any(|selected| selected == name) || (root && name == "ssh-root");
    let mut lines = vec![if root {
        "Press the Home key of the remote to open the Launcher.".to_string()
    } else {
        "The Home app stays as it is. A setup with root makes the Launcher the Home app.".to_string()
    }];
    lines.push(if has("atl") {
        "Install an Android app:  tizenforge install app.apk".into()
    } else {
        "Install an Android app:  tizenforge install app.apk (this also installs the Android runtime)".into()
    });
    lines.extend(manifest().packages.iter().filter(|package| package.ssh().is_some() && has(&package.name)).map(pairing));
    lines.push(if root {
        "Add a tool:              tizenforge setup --with firewall".into()
    } else {
        "Add a tool:              tizenforge setup --no-root --with ssh-user".into()
    });
    lines.push("Undo the setup:          tizenforge setup --remove".into());
    lines
}

/// The first run of a setup with root. It installs every package over SDB as owner, asks the hidden
/// owner app to write the boot hook and make Startup the boot Home app, and asks for one restart.
/// The optional root tools and the Home-key choice wait for the next run, which has root.
fn bootstrap_steps() -> Vec<Step> {
    let mut steps = vec![Step::Info];
    steps.extend(plan(&[], false, true).into_iter().filter(|step| !matches!(step, Step::Home)));
    steps.push(Step::Root);
    steps
}

fn bootstrap(user: &Session, address: String, options: &Options, record: Record) -> Result<i32> {
    let steps = bootstrap_steps();
    println!();
    println!("Root is not set up yet. Setup installs TizenForge Root, System and the Launcher over SDB,");
    println!("makes Startup the boot Home app, and writes the boot hook. The TV then restarts once.");
    println!("After the restart Startup starts the root services by themselves.");
    println!();
    println!("Setup will do these steps:");
    print_plan(&steps, &record, Some(&options.sources));
    if interactive() && !options.yes && !yes_no("Start now?", true)? {
        println!("Setup installed nothing. To start again, run `tizenforge setup`.");
        return Ok(1);
    }
    let mut run =
        Run { host: user, root: false, bootstrap: true, force_samsung_home: false, address, options, record, deferred: Vec::new() };
    run.record.no_root = false;
    run.save()?;
    for (number, step) in steps.iter().copied().enumerate() {
        println!();
        println!("{} {}", ui::dim(&format!("[{}/{}]", number + 1, steps.len())), step.title());
        match run.execute(step)? {
            // Only the boot hook step can be accepted here. Without it the restart changes nothing.
            Outcome::Accepted if step == Step::Root => {
                println!();
                println!(
                    "The packages are installed, but root setup did not finish. Run `tizenforge setup` again to retry root, or `tizenforge setup --no-root` to use the TV without root."
                );
                return Ok(1);
            }
            Outcome::Done | Outcome::Accepted => {}
            Outcome::RestartNeeded => return Ok(0),
            Outcome::Ended => return Ok(1),
        }
    }
    // Root was ready without a restart, which only a repeated run reaches. The next run finishes.
    println!();
    println!("{} Root works. Run `tizenforge setup` again to install the tools and set the home screen.", ui::success());
    Ok(0)
}

/// Runs the setup. Returns the exit code.
pub fn setup(address: String, options: &Options) -> Result<i32> {
    if options.dry_run {
        let record = Record::load(&address)?.unwrap_or_default();
        let steps = plan(&select_optional(options, &record, !options.no_root)?, options.ssh_keys.is_some(), !options.no_root);
        println!("Preview for the TV at {address}. This changes nothing.");
        println!();
        if options.no_root {
            println!("Setup first checks the TV. It does not use root. Then it does these steps:");
        } else {
            println!("Setup first checks the TV and prepares TizenForge Root and SSH (Root). Then it does these steps:");
        }
        print_plan(&steps, &record, Some(&options.sources));
        println!();
        println!("To start, run the same command without --dry-run.");
        println!("Setup saves its progress in {}", record::path(&address).display());
        return Ok(0);
    }
    if let Some(missing) = options.ssh_keys.iter().flatten().find(|file| !file.is_file()) {
        return Err(Error::message(format!("the key file {} does not exist", missing.display())));
    }
    let address = connect(address, options)?;
    crate::config::save_host(&address)?;
    println!();
    println!("Checking the TV. This installs nothing");
    let mut findings = check::run(&Session::new(address.clone()));
    // Setup tests root itself after these checks.
    findings.retain(|finding| finding.status != check::Status::NotChecked);
    check::print(&findings);
    check::require(&findings)?;
    println!();
    if options.no_root {
        println!("Reading the TV. Setup does not use root");
    } else {
        println!("Getting root access");
    }
    let user = Session::new(address.clone());
    let session = Session::with_root(address.clone());
    let record = Record::load(&address)?.unwrap_or_default();
    let root = !options.no_root;
    // The first run of a setup with root has no root access yet. It installs every package over SDB as
    // owner, makes Startup the boot Home app and writes the boot hook without root, and asks for one
    // restart. After the restart Startup starts SSH (Root), System (Root) and the other boot services,
    // and the next run of setup finishes the root-only work.
    if root && !session.has_root()? {
        if !crate::onboard::root_service_active(&user)? {
            return bootstrap(&user, address, options, record);
        }
        // The boot hook is installed and the root service runs. Wait for SSH (Root), which Startup starts.
        crate::onboard::acquire_root(&session, Some(&options.sources), options.ssh_keys.as_deref(), false)?;
        if !session.has_root()? {
            return Err(Error::message(
                "tizenforge cannot use SSH (Root) on this TV after the restart. Open TizenForge SSH (Root) on the TV, or run `tizenforge setup` again",
            ));
        }
    }
    let mut run = Run {
        host: if root { &session } else { &user },
        root,
        bootstrap: false,
        force_samsung_home: false,
        address,
        options,
        record,
        deferred: Vec::new(),
    };
    let first: &[Step] = if root { &[Step::Info, Step::Root] } else { &[Step::Info] };
    for step in first.iter().copied() {
        match run.execute(step)? {
            Outcome::Ended => return Ok(1),
            Outcome::RestartNeeded => return Ok(0),
            Outcome::Accepted if step == Step::Root => {
                run.host = &user;
                run.root = false;
            }
            Outcome::Done | Outcome::Accepted => {}
        }
        if step == Step::Info
            && run.record.info.as_ref().is_some_and(|info| !info.firmware.is_empty() && info.firmware != tv::TESTED_FIRMWARE)
        {
            println!("  ! The project tested only the firmware {}, so a step can fail on this TV", tv::TESTED_FIRMWARE);
        }
    }

    if !run.root {
        println!("  Without root, System has these limits: {LIMITS}");
    }
    let optional = select_optional(options, &run.record, run.root)?;
    let steps = plan(&optional, options.ssh_keys.is_some(), run.root);
    println!();
    println!("Setup will do these steps:");
    print_plan(&steps, &run.record, None);
    let changes = steps.iter().any(|step| run.record.last(&step.id()).is_none_or(|entry| entry.state != State::Done));
    if changes && interactive() && !options.yes && !yes_no("Start now?", true)? {
        println!("Setup installed nothing. To start again, run `tizenforge setup`.");
        return Ok(1);
    }
    run.record.optional = optional;
    run.record.no_root = !run.root;
    run.save()?;

    let started = Instant::now();
    let mut accepted = Vec::new();
    for (number, step) in steps.iter().copied().enumerate() {
        println!();
        println!("{} {}", ui::dim(&format!("[{}/{}]", number + 1, steps.len())), step.title());
        // A step that is done and still passes its check needs no new action. A key file from the user is a new action.
        let new_keys = matches!(step, Step::Keys(_)) && options.ssh_keys.is_some();
        if !new_keys
            && run.record.last(&step.id()).is_some_and(|entry| entry.state == State::Done)
            && let Ok(check) = run.check(step)
        {
            println!("  {} Done before, and it still works. {check}.", ui::success());
            continue;
        }
        match run.execute(step)? {
            Outcome::Done => {}
            Outcome::Accepted => accepted.push(step.title()),
            Outcome::RestartNeeded => return Ok(0),
            Outcome::Ended => return Ok(1),
        }
    }
    println!();
    if !accepted.is_empty() {
        println!("{} Setup ended, but these steps failed:", ui::failure());
        for title in &accepted {
            println!("  - {title}");
        }
        println!("To try them again, run `tizenforge setup`.");
        print_report_hint();
        return Ok(1);
    }
    println!("{} TizenForge is ready. The setup took {}.", ui::success(), ui::duration(started.elapsed()));
    println!();
    println!("Next");
    for line in next_steps(&run.record.optional, run.root) {
        println!("  {line}");
    }
    Ok(0)
}

fn print_plan(steps: &[Step], record: &Record, sources: Option<&Sources>) {
    for (number, step) in steps.iter().enumerate() {
        let state = match record.last(&step.id()).map(|entry| entry.state) {
            Some(State::Done) => " (done before; setup checks it again)",
            Some(State::Failed) => " (failed before)",
            Some(State::Accepted) => " (failed before, and you continued)",
            Some(State::Reverted) => " (reverted before)",
            None => "",
        };
        println!("  {}. {}{state}", number + 1, step.title());
        if let (Step::Package(package), Some(sources)) = (step, sources) {
            println!("     from {}", sources.describe(&manifest().owner, package));
        }
    }
}

/// True when the boot keys select Samsung Home.
fn boots_to_samsung(state: &Value) -> bool {
    state.get("home_appid").and_then(Value::as_str) == Some(SAMSUNG_HOME) && state.get("autostart").and_then(Value::as_i64) == Some(0)
}

/// `tizenforge setup --remove`: reverts the changes of setup and sets Samsung Home. A setup without root also goes without root.
pub fn remove(address: String, all: bool, dry_run: bool, yes: bool, no_root: bool) -> Result<i32> {
    let record = Record::load(&address)?.unwrap_or_default();
    let recorded_no_root = record.no_root;
    let root = !no_root && !recorded_no_root;
    let session = if root { Session::with_root(address.clone()) } else { Session::new(address.clone()) };
    let open = record.changes_to_revert();
    let extra: Vec<&Package> = if all { manifest().packages.iter().rev().collect() } else { Vec::new() };
    if dry_run {
        println!("Preview for the TV at {address}. This changes nothing.");
        println!();
    }
    println!("The removal does these steps on the TV at {address}:");
    for index in &open {
        let entry = &record.steps[*index];
        let what = match entry.change.as_ref().expect("open change") {
            Change::Package { id, previous: None, .. } => format!("uninstall {id}"),
            Change::Package { id, previous: Some(previous), .. } => format!("keep {id}, because version {previous} was there before setup"),
            Change::Home { .. } | Change::Keys { .. } => continue,
        };
        println!("  - {what}");
    }
    for package in &extra {
        println!("  - uninstall {} if it is installed (--all)", package.id);
    }
    println!("  - make Samsung Home ({SAMSUNG_HOME}) the Home app");
    if all {
        println!("The removal deletes the data of these apps, for example the settings of the Launcher and the SSH keys.");
    }
    if dry_run {
        return Ok(0);
    }
    if all && !yes {
        if !interactive() {
            return Err(Error::message("--all deletes app data; add --yes to confirm it"));
        }
        if !yes_no("Continue?", false)? {
            return Ok(1);
        }
    }
    let options =
        Options { optional: None, sources: Sources::default(), dry_run: false, on_failure: OnFailure::Stop, no_root, ssh_keys: None, yes };
    let user = UserSession::new(address.clone());
    let host: &dyn Host = if root { &session } else { &user };
    let mut run = Run {
        host,
        root,
        bootstrap: false,
        force_samsung_home: true,
        address: address.clone(),
        options: &options,
        record,
        deferred: Vec::new(),
    };
    check_link(&address, &session)?;
    if root && !session.has_root()? {
        return Err(Error::message(
            "tizenforge cannot use SSH (Root) on this TV. To remove the packages that need no root:\n  tizenforge setup --remove --no-root",
        ));
    }
    if !root {
        let available = user.has_user().map_err(|error| Error::message(format!("cannot check SSH (User) on {address}: {error}")))?;
        if !available {
            let next = if recorded_no_root {
                "Check the SSH key for SSH (User), or install it with `tizenforge install ssh-user`, then run the removal again"
            } else {
                "Check the SSH key for SSH (User), or install it with `tizenforge install ssh-user` and run the removal again; or run `tizenforge setup --remove` with root"
            };
            return Err(Error::message(format!(
                "the removal without root resets the Home app over SSH (User), but SSH (User) on {address} does not log in. {next}"
            )));
        }
    }
    // Startup, an app of System, blocks the uninstall of System while it is the Home app. Give
    // the TV back to Samsung Home first. With root, the helper changes the operation default and
    // the boot keys. Without root, the owner can change only the boot keys over SSH (User), and
    // the operation default of a no-root setup is already Samsung Home.
    let state = home_control(host, &["get"])?;
    let home = state.get("home").and_then(Value::as_str).unwrap_or("");
    if root {
        if home != SAMSUNG_HOME || !boots_to_samsung(&state) {
            home_control(host, &["set", SAMSUNG_HOME])?;
            println!("  {} The Home button opens Samsung Home", ui::success());
        }
    } else if home != SAMSUNG_HOME {
        let message = if recorded_no_root {
            format!("the Home key opens {home}, and only root can change it. Use `tizenforge setup` with root to restore Samsung Home")
        } else {
            format!("the Home key opens {home}, and only root can change it. Run `tizenforge setup --remove` without --no-root")
        };
        return Err(Error::message(message));
    } else if !boots_to_samsung(&state) {
        home_control(host, &["set-boot", SAMSUNG_HOME])?;
        println!("  {} The TV boots to Samsung Home", ui::success());
    }
    if root {
        release_remotes(&session)?;
    }
    run.rollback()?;
    for package in extra {
        if run.is_last_package(&package.id) {
            run.defer(&package.id);
        } else {
            run.uninstall(&package.id)?;
        }
    }
    let state = home_control(host, &["get"])?;
    let home = state.get("home").and_then(Value::as_str).unwrap_or("");
    if home != SAMSUNG_HOME {
        return Err(Error::message(format!("the Home app is {home}, not {SAMSUNG_HOME}")));
    }
    if !boots_to_samsung(&state) {
        let boot = state.get("home_appid").and_then(Value::as_str).unwrap_or("");
        return Err(Error::message(format!("the TV boot keys select {boot}, not {SAMSUNG_HOME}")));
    }
    let mut remaining = Vec::new();
    for package in &manifest().packages {
        if run.deferred.contains(&package.id) {
            continue;
        }
        if run.installed_version(&package.id)?.is_some() {
            remaining.push(package.id.as_str());
        }
    }
    run.uninstall_deferred()?;
    let done = if root { "The Home button opens Samsung Home." } else { "The TV boots to Samsung Home." };
    println!("{} The removal is complete. {done}", ui::success());
    if !remaining.is_empty() {
        println!(
            "These TizenForge packages are still installed: {}. Remove them with `tizenforge setup --remove --all`.",
            remaining.join(", ")
        );
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_plan_installs_the_core_in_order_and_then_the_selection() {
        let ids: Vec<String> = plan(&[], false, true).iter().map(Step::id).collect();
        assert_eq!(ids, ["root", "system", "system-root", "launcher", "python3", "home", "ssh-root"]);
        let ids: Vec<String> = plan(&["ssh-root".into(), "firewall".into()], true, true).iter().map(Step::id).collect();
        assert_eq!(ids, ["root", "system", "system-root", "launcher", "python3", "home", "firewall", "ssh-root", "ssh-root-keys"]);
        let ids: Vec<String> = plan(&["python3".into(), "ssh-root".into()], false, true).iter().map(Step::id).collect();
        assert_eq!(ids, ["root", "system", "system-root", "launcher", "python3", "home", "ssh-root"]);
    }

    #[test]
    fn a_setup_without_root_has_no_package_that_needs_root() {
        let all: Vec<String> = manifest().packages.iter().map(|package| package.name.clone()).collect();
        let ids: Vec<String> = plan(&all, false, false).iter().map(Step::id).collect();
        assert_eq!(ids[..2], ["system", "launcher"]);
        assert!(!ids.iter().any(|id| id == "home"), "home control needs SSH (Root)");
        assert!(ids.iter().any(|id| id == "ssh-user"));
        assert!(!ids.iter().any(|id| manifest::find(id).is_ok_and(|package| package.root)), "{ids:?}");
        let options = |name: &str| Options {
            optional: Some(vec![name.into()]),
            sources: Sources::default(),
            dry_run: true,
            on_failure: OnFailure::Stop,
            no_root: true,
            ssh_keys: None,
            yes: true,
        };
        assert!(select_optional(&options("firewall"), &Record::default(), false).is_err());
        assert_eq!(select_optional(&options("ssh-user"), &Record::default(), false).unwrap(), ["ssh-user"]);
    }

    #[test]
    fn the_plan_copies_keys_to_ssh_user() {
        let ids: Vec<String> = plan(&["ssh-user".into()], false, false).iter().map(Step::id).collect();
        assert_eq!(ids, ["system", "launcher", "python3", "ssh-user", "ssh-user-keys"]);
        let ids: Vec<String> = plan(&["ssh-user".into()], true, true).iter().map(Step::id).collect();
        assert_eq!(ids, ["root", "system", "system-root", "launcher", "python3", "home", "ssh-root", "ssh-user", "ssh-user-keys"]);
    }

    #[test]
    fn a_setup_without_root_is_complete_without_the_root_helpers() {
        let mut record = Record { no_root: true, ..Record::default() };
        for step in plan(&[], false, false) {
            record.push(done(&step.id()));
        }
        assert!(complete(&record));
        record.no_root = false;
        assert!(!complete(&record), "a later setup with root adds them");
    }

    #[test]
    fn only_the_user_can_continue_without_root() {
        let options = Options {
            optional: None,
            sources: Sources::default(),
            dry_run: false,
            on_failure: OnFailure::Continue,
            no_root: false,
            ssh_keys: None,
            yes: true,
        };
        assert_eq!(choose_after_failure(&options, Step::Root, false).unwrap(), Choice::Stop);
        assert_eq!(choose_after_failure(&options, Step::Home, false).unwrap(), Choice::Continue);
    }

    #[test]
    fn the_failure_choices_parse() {
        assert_eq!("rollback".parse::<OnFailure>().unwrap(), OnFailure::Rollback);
        assert!("later".parse::<OnFailure>().is_err());
    }

    #[test]
    fn only_optional_packages_can_be_selected() {
        let options = Options {
            optional: Some(vec!["system".into()]),
            sources: Sources::default(),
            dry_run: true,
            on_failure: OnFailure::Stop,
            no_root: false,
            ssh_keys: None,
            yes: true,
        };
        assert!(select_optional(&options, &Record::default(), true).is_err());
        let options = Options { optional: Some(vec!["ssh-root".into()]), ..options };
        assert_eq!(select_optional(&options, &Record::default(), true).unwrap(), ["ssh-root"]);
        let options = Options { optional: Some(vec!["strace".into()]), ..options };
        assert_eq!(select_optional(&options, &Record::default(), true).unwrap(), ["strace"]);
        let options = Options { optional: Some(vec!["ssh-root".into(), "strace".into()]), ..options };
        assert_eq!(select_optional(&options, &Record::default(), true).unwrap(), ["ssh-root", "strace"]);
    }

    fn done(step: &str) -> StepRecord {
        StepRecord { step: step.into(), state: State::Done, time: 1, change: None, check: None, error: None }
    }

    #[test]
    fn a_new_selection_keeps_the_recorded_packages() {
        let mut record = Record { optional: vec!["ssh-root".into()], ..Record::default() };
        assert!(recorded_optional(&record).is_empty());
        for step in plan(&record.optional, false, true) {
            assert!(!complete(&record));
            record.push(done(&step.id()));
        }
        assert!(complete(&record));
        let options = Options {
            optional: Some(vec!["strace".into()]),
            sources: Sources::default(),
            dry_run: true,
            on_failure: OnFailure::Stop,
            no_root: false,
            ssh_keys: None,
            yes: true,
        };
        assert_eq!(select_optional(&options, &record, true).unwrap(), ["ssh-root", "strace"]);
    }

    #[test]
    fn a_removed_setup_starts_again() {
        let mut record = Record { optional: vec!["ssh-root".into()], ..Record::default() };
        let change = Change::Package { id: "a.system".into(), version: "0.1.0".into(), previous: None };
        record.push(StepRecord { change: Some(change), ..done("system") });
        assert_eq!(recorded_optional(&record), ["ssh-root"]);
        record.push(StepRecord { state: State::Reverted, ..done("system") });
        assert!(recorded_optional(&record).is_empty());
    }

    #[test]
    fn partial_tv_info_from_sdb_passes_the_info_check() {
        let partial = tv::TvInfo { board: "armv7l".into(), ..Default::default() };
        assert!(info_check(&partial).unwrap().contains("armv7l"));
        assert!(info_check(&tv::TvInfo::default()).is_err());
        let full = tv::TvInfo { tizen: "7.0.0".into(), firmware: "T-PTMCDEUC-2000.2".into(), ..partial };
        assert!(info_check(&full).unwrap().contains("Tizen 7.0.0"));
    }

    #[test]
    fn known_hosts_names_the_port_when_it_is_not_22() {
        assert_eq!(known_host("192.0.2.1", manifest::ROOT), "192.0.2.1");
        assert_eq!(known_host("192.0.2.1", manifest::USER), "[192.0.2.1]:2222");
    }

    #[test]
    fn pairing_names_the_ssh_command() {
        let message = pairing(package("ssh-root"));
        assert!(message.contains("tizenforge ssh --root") && message.contains("Setup copies"), "{message}");
        assert!(!message.contains("Pair a device") && !message.contains("starts the service"), "{message}");
        let user = pairing(package("ssh-user"));
        assert!(user.contains("tizenforge ssh --user") && user.contains("starts the service") && user.contains("Setup copies"), "{user}");
        assert!(!user.contains("Pair a device"), "{user}");
    }

    #[test]
    fn the_first_root_run_has_no_home_step_before_root() {
        let ids: Vec<String> = bootstrap_steps().iter().map(Step::id).collect();
        assert_eq!(ids, ["info", "root", "system", "system-root", "launcher", "python3", "ssh-root", "root"]);
        assert!(!ids.iter().any(|id| id == "home"), "{ids:?}");
    }

    #[test]
    fn the_next_steps_fit_the_selection() {
        let without = next_steps(&[], true).join("\n");
        assert!(without.contains("also installs the Android runtime") && without.contains("tizenforge ssh"));
        let with = next_steps(&["atl".into(), "ssh-root".into()], true).join("\n");
        assert!(with.contains("install app.apk") && with.contains("tizenforge ssh") && !with.contains("also installs"));
    }

    #[test]
    fn samsung_boot_keys_need_no_autostart() {
        let state = serde_json::json!({"home_appid": SAMSUNG_HOME, "autostart": 0});
        assert!(boots_to_samsung(&state));
        let state = serde_json::json!({"home_appid": SAMSUNG_HOME, "autostart": 1});
        assert!(!boots_to_samsung(&state));
        let state = serde_json::json!({"home_appid": "org.example.launcher", "autostart": 0});
        assert!(!boots_to_samsung(&state));
    }
}
