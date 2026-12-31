//! `tizenforge setup`: takes a TV with Developer Mode to a working TizenForge setup, and back.

pub mod check;
mod helper;
pub mod manifest;
pub mod probe;
pub mod record;
pub mod source;
mod teardown;
pub mod tizen3;
pub mod tv;
pub mod ui;

pub use teardown::teardown;

use crate::error::{Error, Result};
use crate::home::{add_choice, choose, home_control};
use crate::paths::{APPS_RW, PARSER_DB};
use crate::session::{Host, Session, quote as q};
use manifest::{Login, Package, manifest};
use record::{Change, Record, State, StepRecord};
use serde_json::Value;
use source::Sources;
use std::io::Read;
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use ui::{ask, count, interactive, yes_no};

pub const ISSUES: &str = "https://github.com/TizenForge/tizenforge/issues";
const GUIDE: &str = "https://tizenforge.github.io/setup.html";
const LIMITS: &str = "https://github.com/TizenForge/system#root-helpers";
pub const SAMSUNG_HOME: &str = "com.samsung.tv.csfs";
pub(super) const SSH_ROOT_ID: &str = "io.github.tizenforge.sshd.root";
pub(super) const ROOT_ID: &str = "io.github.tizenforge.root";
pub(super) const PYTHON3_ID: &str = "io.github.tizenforge.sshd.tools.python3";
/// The SSH package of version 0.1.0. SSH (Root) replaces it and uses the same port.
pub(crate) const OLD_SSH_ID: &str = "io.github.tizenforge.sshd";
/// Makes the check of one step fail, to test the failure path. Only for tests.
const FAIL_VARIABLE: &str = "TIZENFORGE_SETUP_FAIL";

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum OnFailure {
    Ask,
    Continue,
    Stop,
    Rollback,
}

/// The version of an installed package that setup cannot read without root.
const PRESENT: &str = "installed";

/// The progress of setup in the record of this PC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SetupState {
    None,
    Unfinished,
    Complete,
}

pub fn state(address: &str) -> Result<SetupState> {
    let record = Record::load(address)?.unwrap_or_default();
    Ok(match (has_setup(&record), complete(&record)) {
        (false, _) => SetupState::None,
        (true, false) => SetupState::Unfinished,
        (true, true) => SetupState::Complete,
    })
}

#[derive(Debug, Clone)]
pub struct Options {
    /// The optional packages. `None` keeps the selection of the earlier setup.
    pub optional: Option<Vec<String>>,
    pub sources: Sources,
    pub dry_run: bool,
    pub on_failure: OnFailure,
    /// Never uses root. Without this, setup stops or asks when the TV gives no root.
    pub no_root: bool,
    /// Public key files for TizenForge SSH. `None` asks in a terminal or uses the keys in `~/.ssh`.
    pub ssh_keys: Option<Vec<PathBuf>>,
    pub yes: bool,
    /// The folder with the certificates of the user. `None` uses the public development certificates.
    pub sign_dir: Option<String>,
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
            // The package `root` has a step of its own.
            Step::Root => "root-access".into(),
            Step::Package(package) => package.name.clone(),
            Step::Home => "home".into(),
            Step::Keys(package) => format!("{}-keys", package.name),
        }
    }

    /// The pinned version of a package step.
    fn release(&self) -> Option<String> {
        match self {
            Step::Package(package) => Some(package.version.clone()),
            _ => None,
        }
    }

    fn title(&self) -> String {
        match self {
            Step::Info => "Read the model, the Tizen version and the firmware".into(),
            Step::Root => "Prepare TizenForge Root and SSH (Root)".into(),
            Step::Package(package) => format!("Install {}", package.title),
            Step::Home => "Make the TizenForge Launcher the home screen".into(),
            Step::Keys(package) => format!("Copy the public keys to {}", package.title),
        }
    }
}

/// True when the step passed before. A package with another pinned version needs an update. A record of version 0.1.0 has no
/// version, so its packages also need an update.
fn is_done(record: &Record, step: &Step) -> bool {
    record.last(&step.id()).is_some_and(|entry| entry.state == State::Done) && !needs_update(record, step)
}

fn needs_update(record: &Record, step: &Step) -> bool {
    record.last(&step.id()).is_some_and(|entry| entry.state == State::Done && entry.release != step.release())
}

fn older(version: &str, than: &str) -> bool {
    crate::apk::version_numbers(version) < crate::apk::version_numbers(than)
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
    let has = |name: &str| optional.iter().any(|selected| selected == name);
    let mut tools: Vec<Step> =
        packages().filter(|package| package.tool && (root || has("ssh-user") || has(&package.name))).map(Step::Package).collect();
    if root {
        // The Home helper runs with Python 3 over SSH (Root), so these two come before the Home step.
        steps.push(Step::Package(package("ssh-root")));
        steps.append(&mut tools);
        steps.push(Step::Home);
        if keys && has("ssh-root") {
            steps.push(Step::Keys(package("ssh-root")));
        }
    }
    for package in packages().filter(|package| package.optional && !package.tool && has(&package.name)) {
        if package.name == "ssh-root" {
            continue;
        }
        steps.push(Step::Package(package));
        if package.ssh().is_some() {
            steps.push(Step::Keys(package));
        }
    }
    steps.append(&mut tools);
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

/// The options of a setup install. The user confirmed the list of the packages, and setup installs them with their services.
/// Without root the TV cannot start the services at boot, and Startup starts them.
fn install_options(sign_dir: Option<&str>, root: bool) -> crate::install::Options<'_> {
    crate::install::Options {
        sign_dir,
        autostart: if root { crate::install::Autostart::On } else { crate::install::Autostart::Off },
        confirm: None,
    }
}

/// Adds the public keys to an SSH package. Returns false when the TV has all of them.
pub(crate) fn copy_keys(host: &dyn Host, package: &Package, files: &[PathBuf]) -> Result<bool> {
    let keys = crate::bootstrap::public_key_lines(files)?;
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
    /// True when the teardown removes TizenForge completely, which makes Samsung Home the target of the Home step.
    force_samsung_home: bool,
    address: String,
    options: &'a Options,
    /// The public keys that the user selected before the first step. `None` keeps the automatic choice.
    keys: Option<Vec<PathBuf>>,
    record: Record,
    /// Packages that go after the other removals, because the last check needs them.
    deferred: Vec<String>,
}

impl Run<'_> {
    fn public_keys(&self) -> Option<&[PathBuf]> {
        self.options.ssh_keys.as_deref().or(self.keys.as_deref())
    }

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
            return Ok(installed.then(|| PRESENT.to_string()));
        }
        let output = self.query(&format!("select package_version from package_info where package='{id}'"))?;
        Ok(output.lines().map(str::trim).find(|line| !line.is_empty()).map(str::to_string))
    }

    /// Corrects the record when a package on the TV is older than the record tells. The versions 0.2.0 and 0.2.1 recorded
    /// the packages of version 0.1.0 as current without an update.
    fn correct_versions(&mut self) -> Result<()> {
        // The tool packages have the versions of their upstream projects.
        for package in manifest().packages.iter().filter(|package| !package.tool) {
            let step = Step::Package(package);
            if !is_done(&self.record, &step) {
                continue;
            }
            let Some(version) = self.installed_version(&package.id)? else { continue };
            if older(&version, &package.version)
                && let Some(entry) = self.record.steps.iter_mut().rev().find(|entry| entry.step == package.name)
            {
                entry.release = Some(version);
            }
        }
        Ok(())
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
                crate::bootstrap::acquire_root(
                    &host,
                    Some(&self.options.sources),
                    self.public_keys(),
                    self.bootstrap && !self.options.yes,
                    self.options.sign_dir.as_deref(),
                )?;
                Ok(None)
            }
            Step::Package(package) => self.install(package),
            Step::Home => self.set_home(),
            Step::Keys(package) => self.apply_keys(package),
        }
    }

    fn install(&mut self, package: &Package) -> Result<Option<Change>> {
        let installed = self.installed_version(&package.id)?;
        // Without root, setup cannot read the version on the TV. Only the record can tell that the package is current.
        if !self.root && installed.is_some() && is_done(&self.record, &Step::Package(manifest::find(&package.name)?)) {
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
        let options = install_options(self.options.sign_dir.as_deref(), self.root);
        if let Err(error) = crate::install::install(self.host, &path, &options) {
            // The package can be on the TV even when a later part of the install failed.
            if self.installed_version(&package.id).ok().flatten() != installed {
                self.record.push(StepRecord {
                    step: package.name.clone(),
                    state: State::Failed,
                    time: record::now(),
                    release: None,
                    change: Some(change),
                    check: None,
                    error: None,
                });
            }
            return Err(error);
        }
        // A new installation makes a new host key.
        if installed.is_none()
            && let Some(login) = package.ssh()
            && forget_host_key(&self.address, login.port)
        {
            println!("  Removed the old host key of {} from known_hosts", package.title);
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
        let files = crate::bootstrap::choose_public_keys(self.public_keys(), login, !self.options.yes)?;
        if package.name == "ssh-user" && !self.root {
            crate::bootstrap::stage_user_key(self.host, &files)?;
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
            return Ok("Version and service checks need SSH (Root)".into());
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
            crate::session::wait_port(&self.address, port, Duration::from_secs(20))?;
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
            return Ok("Startup is the boot Home app. The TV opens Samsung Home after the restart, until setup changes the Home key".into());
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
        crate::session::wait_port(&self.address, login.port, Duration::from_secs(20))?;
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
                        known_host(&self.address, login.port)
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
            Change::Home { previous, startup, chosen_previous, .. } => self.restore_home(previous, startup, chosen_previous.as_deref()),
            Change::Keys { .. } => Ok(()),
        };
        if deferred && let Change::Package { id, .. } = &change {
            if id == SSH_ROOT_ID {
                println!("  - {} is removed last, because its removal ends the root SSH connection", package_name(id));
            } else {
                println!("  - {} is removed last, because the removal needs it", package_name(id));
            }
            // The record keeps the change open until the removal.
            return Ok(());
        }
        match result {
            Ok(()) => {
                self.record.push(StepRecord {
                    step: entry.step.clone(),
                    state: State::Reverted,
                    time: record::now(),
                    release: None,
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

    /// Restores the vendor boot script before the root package is removed.
    fn restore_root_boot_script(&self) -> Result<()> {
        if !self.root {
            return Ok(());
        }
        match self.host.run(&crate::vendor::restore_script(), 30, true) {
            Ok(output) if output.trim() == "restored" => println!("  {} The vendor boot script is back", ui::success()),
            Ok(_) => println!("  {} The vendor boot script was not restored", ui::failure()),
            Err(error) => println!("  {} The vendor boot script restore failed: {error}", ui::failure()),
        }
        Ok(())
    }

    /// The package that carries the SSH connection of the removal.
    /// True when the removal needs the package until the last check.
    fn is_last_package(&self, id: &str) -> bool {
        last_package(self.root, id)
    }

    fn defer(&mut self, id: &str) {
        if !self.deferred.iter().any(|queued| queued == id) {
            self.deferred.push(id.to_string());
        }
    }

    fn uninstall_deferred(&mut self) -> Result<()> {
        let mut deferred = std::mem::take(&mut self.deferred);
        let has_connection = deferred.iter().any(|id| id == SSH_ROOT_ID);
        deferred.retain(|id| id != SSH_ROOT_ID);
        if has_connection {
            deferred.push(SSH_ROOT_ID.to_string());
        }
        for id in deferred {
            // SSH (Root) ends with the root service, so neither the removal nor its check can use it.
            self.uninstall_over_sdb(&id)?;
            self.close_change(&id)?;
        }
        Ok(())
    }

    /// Marks the changes of a removed package as reverted.
    fn close_change(&mut self, id: &str) -> Result<()> {
        let is_open = |index: &usize| matches!(&self.record.steps[*index].change, Some(Change::Package { id: own, .. }) if own == id);
        let Some(index) = self.record.open_changes().into_iter().find(is_open) else { return Ok(()) };
        let step = self.record.steps[index].step.clone();
        self.record.push(StepRecord {
            step,
            state: State::Reverted,
            time: record::now(),
            release: None,
            change: None,
            check: Some("reverted".into()),
            error: None,
        });
        self.save()
    }

    fn uninstall_over_sdb(&self, id: &str) -> Result<()> {
        let sdb = Session::new(self.address.clone());
        if !crate::install::pkgmgr_has(&sdb, id)? {
            println!("  - {} is not installed", package_name(id));
            return Ok(());
        }
        if let Err(error) = crate::install::uninstall(&sdb, id) {
            println!("  ! {error}");
        }
        if crate::install::pkgmgr_has(&sdb, id)? {
            return Err(Error::message(format!("{id} is still installed")));
        }
        println!("  {} Removed {}", ui::success(), package_name(id));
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

    fn restore_home(&self, previous: &str, startup: &str, chosen_previous: Option<&str>) -> Result<()> {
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
        if home != target || !teardown::boots_to(&state, target) {
            home_control(self.host, &["set", target])?;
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
        self.restore_root_boot_script()?;
        for index in self.record.changes_to_revert() {
            self.revert(index)?;
        }
        Ok(())
    }
}

fn last_package(root: bool, id: &str) -> bool {
    // Without root, the removal uses only SDB.
    root && [SSH_ROOT_ID, PYTHON3_ID, ROOT_ID].contains(&id)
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
                format!("port 22 of {host} does not answer; set up root with `tizenforge setup`")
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
pub(crate) fn known_host(address: &str, port: u16) -> String {
    if port == 22 { address.into() } else { format!("[{address}]:{port}") }
}

/// Removes the old key of the TV. Returns false when `known_hosts` has no key or `ssh-keygen` fails.
pub(crate) fn forget_host_key(address: &str, port: u16) -> bool {
    let keygen = |flag: &str| {
        let output = std::process::Command::new("ssh-keygen").args([flag, &known_host(address, port)]).output();
        output.is_ok_and(|output| output.status.success())
    };
    keygen("-F") && keygen("-R")
}

fn stale_host_key(address: &str, login: Login) -> bool {
    let known = std::process::Command::new("ssh-keygen").args(["-F", &known_host(address, login.port)]).output();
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
        let mut text = format!("The TV has Tizen {} and the firmware {}", info.tizen, info.firmware);
        if !info.build.is_empty() {
            text.push_str(&format!(" (build {})", info.build));
        }
        Ok(text)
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
    let started = record.steps.iter().any(|entry| match entry.step.as_str() {
        "sdb" | "info" | "root-access" => false,
        // Older records used the ID "root" for the root-access step. A package step has a change.
        "root" => entry.change.is_some(),
        _ => true,
    });
    let removed = record.open_changes().is_empty() && record.steps.iter().any(|entry| entry.state == State::Reverted);
    started && !removed
}

fn recorded_optional(record: &Record) -> Vec<String> {
    if has_setup(record) { record.optional.clone() } else { Vec::new() }
}

fn complete(record: &Record) -> bool {
    if record.flow.as_deref() == Some(tizen3::FLOW_ID) {
        return tizen3::record_complete(record);
    }
    plan(&recorded_optional(record), false, !record.no_root)
        .iter()
        .all(|step| record.last(&step.id()).is_some_and(|entry| matches!(entry.state, State::Done | State::Accepted)))
}

fn select_optional(options: &Options, record: &Record, root: bool) -> Result<Vec<String>> {
    let mut selected = recorded_optional(record);
    if let Some(names) = &options.optional {
        for name in names {
            let package = manifest::find(name).map_err(|error| Error::usage(error.to_string()))?;
            if !package.optional {
                return Err(Error::usage(format!("{name} is not optional; setup always installs it")));
            }
            if package.root && !root {
                return Err(Error::usage(format!("{} needs root, so a setup without root cannot install it", package.title)));
            }
            if package.lacks(names) && package.lacks(&selected) && !(root && package.requires.iter().any(|req| req == "ssh-root")) {
                return Err(Error::usage(format!("{name} needs {}; add one to --with", package.requires.join(" or "))));
            }
        }
        for name in names {
            if !selected.contains(name) {
                selected.push(name.clone());
            }
        }
    }
    Ok(selected)
}

/// Removes the tools that need root from the selection, after the user continued without root. Returns their titles.
fn drop_root_tools(optional: &mut Option<Vec<String>>) -> Vec<&'static str> {
    let mut dropped = Vec::new();
    if let Some(names) = optional {
        names.retain(|name| match manifest::find(name) {
            Ok(package) if package.root => {
                dropped.push(package.title.as_str());
                false
            }
            _ => true,
        });
    }
    dropped
}

/// The logins that get public keys in these steps. A step that is done needs no new keys.
fn key_logins(steps: &[Step], record: &Record) -> Option<&'static str> {
    let user = steps.iter().any(|step| matches!(step, Step::Keys(_)) && !is_done(record, step));
    match (steps.contains(&Step::Root), user) {
        (true, true) => Some("root and user"),
        (true, false) => Some("root"),
        (false, true) => Some("user"),
        (false, false) => None,
    }
}

/// Asks for the public keys together with the other questions, so that no step asks for them after the restart.
fn select_keys(options: &Options, steps: &[Step], record: &Record) -> Result<Option<Vec<PathBuf>>> {
    if options.ssh_keys.is_some() || options.yes || !interactive() {
        return Ok(None);
    }
    key_logins(steps, record).map(|login| crate::bootstrap::choose_public_keys(None, login, true)).transpose()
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
    /// Root setup wrote the boot script. The TV must restart, then the user runs the command again.
    RestartNeeded,
    /// The user or an option ended the setup.
    Ended,
}

impl Run<'_> {
    /// Does a step and its check, and records both. The outer error is a failure to write the record.
    fn attempt(&mut self, step: Step) -> Result<Result<String>> {
        let base = self.record.steps.len();
        let entry = |change| StepRecord {
            step: step.id(),
            state: State::Failed,
            time: record::now(),
            release: None,
            change,
            check: None,
            error: None,
        };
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
                last.release = step.release();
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
            (Step::Package(_), Some(Change::Package { previous: Some(previous), .. })) if previous == PRESENT => {
                "Installed the current version. ".into()
            }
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
                    println!("  {} The boot script is ready. The TV must restart once to finish root setup.", ui::success());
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
                        println!("To undo the changes, run `tizenforge teardown`.");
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
    if has("ssh-root") {
        lines.push("Open a root shell:       tizenforge ssh --root".into());
    }
    if has("ssh-user") {
        lines.push("Open a shell:            tizenforge ssh --user".into());
    }
    lines.push("See what is installed:   tizenforge status".into());
    lines.push("Remove TizenForge:       tizenforge teardown".into());
    let mut extras = Vec::new();
    if root && !has("firewall") {
        extras.push("  Limit network access:  tizenforge install firewall".into());
    }
    if !has("ssh-user") {
        extras.push("  SSH without root:      tizenforge install ssh-user".into());
    }
    if !extras.is_empty() {
        lines.push("Optional extras:".into());
        lines.append(&mut extras);
    }
    lines
}

/// The first run of a setup with root. It installs every package over SDB as owner, asks the helper
/// owner app to write the boot script and make Startup the boot Home app, and asks for one restart.
/// The optional root tools and the Home-key choice wait for the next run, which has root.
///
/// `old` are the optional root packages on the TV that need an update. The packages of version 0.1.0 get root over the
/// SDB of the TV. After the restart they would keep the only SDB connection, and setup could not connect.
fn bootstrap_steps(old: Vec<Step>) -> Vec<Step> {
    let mut steps = vec![Step::Info];
    steps.extend(plan(&[], false, true).into_iter().filter(|step| !matches!(step, Step::Home)));
    steps.extend(old);
    steps.push(Step::Root);
    steps
}

/// The result of a first setup with root in a few lines. `--dry-run` shows each step.
fn overview(optional: &[String], old: &[Step]) -> Vec<String> {
    let line = |title: &str, about: &str| format!("- {title:<18}{about}");
    let mut lines = vec![
        line("Root and System", "the base for the TizenForge apps"),
        line("Launcher", "the new Home screen"),
        line("SSH (Root)", "a root shell from this PC, with python3 and strace"),
    ];
    let updates = old.iter().filter_map(|step| match step {
        Step::Package(package) => Some(*package),
        _ => None,
    });
    let extras = manifest().packages.iter().filter(|package| package.optional && !package.tool && package.name != "ssh-root");
    for package in extras.filter(|package| optional.contains(&package.name) || updates.clone().any(|old| old.name == package.name)) {
        lines.push(line(package.title.trim_start_matches("TizenForge "), &package.about));
    }
    lines
}

fn bootstrap(user: &Session, address: String, options: &Options, record: Record, keys: &mut Option<Vec<PathBuf>>) -> Result<Ended> {
    let mut old = Vec::new();
    for package in manifest().packages.iter().filter(|package| package.root && package.optional && package.ssh().is_none()) {
        let step = Step::Package(package);
        if !is_done(&record, &step) && crate::install::pkgmgr_has(user, &package.id)? {
            old.push(step);
        }
    }
    // All questions come before the restart, so that setup can continue alone after it.
    let optional = select_optional(options, &record, true)?;
    let overview = overview(&optional, &old);
    let steps = bootstrap_steps(old);
    println!();
    println!("Setup will install TizenForge with root:");
    for line in overview {
        println!("  {line}");
    }
    println!();
    println!("The TV must restart once. Setup tells you when, and then it continues.");
    let later: Vec<Step> = plan(&optional, options.ssh_keys.is_some(), true).into_iter().filter(|step| !steps.contains(step)).collect();
    println!();
    let all: Vec<Step> = steps.iter().chain(&later).copied().collect();
    *keys = select_keys(options, &all, &record)?;
    if interactive() && !options.yes && !yes_no("Start now?", true)? {
        println!("Setup installed nothing. To start again, run `tizenforge setup`.");
        return Ok(Ended::Code(1));
    }
    println!();
    run_probe(user, options.sign_dir.as_deref())?;
    let restart = address.clone();
    let mut run = Run {
        host: user,
        root: false,
        bootstrap: true,
        force_samsung_home: false,
        address,
        options,
        keys: keys.clone(),
        record,
        deferred: Vec::new(),
    };
    run.record.no_root = false;
    run.record.optional = optional;
    run.save()?;
    for (number, step) in steps.iter().copied().enumerate() {
        println!();
        println!("{} {}", ui::dim(&format!("[{}/{}]", number + 1, steps.len())), step.title());
        match run.execute(step)? {
            // Only the boot script step can be accepted here. Without it the restart changes nothing.
            Outcome::Accepted if step == Step::Root => {
                println!();
                println!(
                    "The packages are installed, but root setup did not finish. Run `tizenforge setup` again to retry root, or `tizenforge setup --no-root` to use the TV without root."
                );
                return Ok(Ended::Code(1));
            }
            Outcome::Done | Outcome::Accepted => {}
            Outcome::RestartNeeded => return Ok(Ended::Restart(restart)),
            Outcome::Ended => return Ok(Ended::Code(1)),
        }
    }
    // Root was ready without a restart, which only a repeated run reaches.
    Ok(Ended::RootReady(restart))
}

/// How one part of setup ended.
enum Ended {
    Code(i32),
    /// The TV at this address must restart before the next part.
    Restart(String),
    /// Root works, and the next part can start now.
    RootReady(String),
}

/// The exit code when the user must restart the TV and run setup again.
const EXIT_RESTART: i32 = 3;
const ROOT_UI: &str = "io.github.tizenforge.root.ui";
const RESTART_STEPS: &str = "Hold the power button of the remote until the logo shows. Standby is not a restart.";
/// The time for the service of the old SSH package to end after the removal.
const OLD_SSH_END: Duration = Duration::from_secs(20);
/// The time for the user to restart the TV.
const RESTART_WAIT: Duration = Duration::from_secs(30 * 60);
/// The time from the first answer of the TV until Startup starts SSH (Root).
const BOOT_WAIT: Duration = Duration::from_secs(4 * 60);
/// The time between two progress lines while setup waits for the restart.
const WAIT_NOTE: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Port {
    /// An SSH server answers.
    Open,
    /// The TV or the tunnel is on, and no SSH server answers.
    Closed,
    Silent,
}

/// Tests port 22 and not SDB, because the TV accepts one SDB connection and its own apps need it at the boot.
fn ssh_port(address: &str) -> Port {
    (address, manifest::ROOT.port).to_socket_addrs().ok().and_then(|mut addresses| addresses.next()).map_or(Port::Silent, ssh_server)
}

fn ssh_server(target: SocketAddr) -> Port {
    match TcpStream::connect_timeout(&target, Duration::from_secs(2)) {
        // An SSH tunnel accepts each connection, also when the TV is off. Only the banner proves a server.
        Ok(mut stream) => {
            let mut banner = [0; 4];
            let read = stream.set_read_timeout(Some(Duration::from_secs(5))).and_then(|()| stream.read_exact(&mut banner));
            if read.is_ok() && &banner == b"SSH-" { Port::Open } else { Port::Closed }
        }
        Err(error) if error.kind() == std::io::ErrorKind::ConnectionRefused => Port::Closed,
        Err(_) => Port::Silent,
    }
}

/// Stops before the installation when the address is a tunnel on this PC that cannot reach SSH (Root).
/// `new_root` is true when no SSH (Root) can run on the TV yet.
pub(crate) fn require_root_port(address: &str, new_root: bool) -> Result<()> {
    let port = manifest::ROOT.port;
    let Some(target) = (address, port).to_socket_addrs().ok().and_then(|mut addresses| addresses.next()) else {
        return Ok(());
    };
    if !target.ip().is_loopback() {
        return Ok(());
    }
    if TcpStream::connect_timeout(&target, Duration::from_secs(2)).is_err() {
        return Err(Error::message(format!(
            "{address} is this PC, so the TV is behind a tunnel, and the tunnel does not forward port {port}. Setup with root needs SSH (Root) on port {port} of the TV. Forward ports 26101 and {port}, or use an address that reaches the TV directly. For a setup without root, use `tizenforge setup --no-root`"
        )));
    }
    if new_root && ssh_server(target) == Port::Open {
        return Err(Error::message(format!(
            "port {port} of {address} belongs to another SSH server, and not to the TV. Setup with root needs SSH (Root) on port {port} of the TV. Forward this port to the TV, or use an address that reaches the TV directly"
        )));
    }
    Ok(())
}

/// Waits until the TV restarts and SSH (Root) answers.
///
/// A TV behind a tunnel never goes silent, so a server that starts to answer during the wait also proves the restart.
/// `ready` can end the wait while the port of SSH (Root) is closed. `command` is the command that the user runs again.
fn wait_restart(
    command: &str,
    mut elapsed: impl FnMut() -> Duration,
    mut sleep: impl FnMut(Duration),
    mut port: impl FnMut() -> Port,
    mut ready: impl FnMut() -> bool,
) -> Result<()> {
    // One missed answer can be a Wi-Fi gap.
    let mut silent = 0;
    let mut closed = false;
    let mut note = WAIT_NOTE;
    while silent < 3 {
        if elapsed() > RESTART_WAIT {
            return Err(Error::message(format!("the TV did not restart. Restart it, then run `{command}` again")));
        }
        match port() {
            Port::Silent => silent += 1,
            Port::Open if closed => return Ok(()),
            Port::Open => silent = 0,
            Port::Closed => {
                closed = true;
                silent = 0;
            }
        }
        if elapsed() >= note {
            eprintln!("  Still waiting for the restart after {}…", ui::duration(elapsed()));
            note = elapsed() + WAIT_NOTE;
        }
        sleep(Duration::from_secs(1));
    }
    eprintln!("  The TV is off. Waiting for its start…");
    let mut back = None;
    loop {
        match port() {
            Port::Open => return Ok(()),
            Port::Closed => {
                if back.is_none() {
                    eprintln!("  The TV is on again. Waiting for root…");
                    back = Some(elapsed());
                }
                if ready() {
                    return Ok(());
                }
            }
            Port::Silent => {}
        }
        let now = elapsed();
        if back.is_some_and(|back| now > back + BOOT_WAIT) {
            return Err(Error::message(format!(
                "root did not start after the restart. If the TV was only in standby, restart it. {RESTART_STEPS} Then run `{command}` again"
            )));
        }
        if now > RESTART_WAIT {
            return Err(Error::message(format!("the TV did not start again. Turn it on, then run `{command}` again")));
        }
        if now >= note {
            eprintln!("  Still waiting for the TV after {}…", ui::duration(now));
            note = now + WAIT_NOTE;
        }
        sleep(Duration::from_secs(2));
    }
}

/// Shows the restart on the TV and waits until root works after it. Only the terminal gets text, because `install` can print JSON.
pub(crate) fn wait_root_restart(host: &Session) -> Result<()> {
    if open_app(host, ROOT_UI).is_ok() {
        eprintln!("  The TV shows TizenForge Root");
    }
    eprintln!("Restart the TV now. {RESTART_STEPS}");
    eprintln!("The installation continues after the restart.");
    let started = Instant::now();
    // Without System, nothing starts SSH (Root) at this boot, so the root service is the sign.
    let ready = || crate::bootstrap::root_service_active(host).unwrap_or(false);
    wait_restart("the command", || started.elapsed(), std::thread::sleep, || ssh_port(host.host()), ready)?;
    eprintln!("  The TV restarted");
    Ok(())
}

/// Validates the options that `setup` can check before it talks to the TV.
fn validate_options(options: &Options) -> Result<()> {
    if let Some(names) = &options.optional {
        for name in names {
            if !tizen3::is_feature_name(name) {
                manifest::find(name).map_err(|error| Error::usage(error.to_string()))?;
            }
        }
    }
    if let Some(missing) = options.ssh_keys.iter().flatten().find(|file| !file.is_file()) {
        return Err(Error::usage(format!("the key file {} does not exist", missing.display())));
    }
    Ok(())
}

/// Runs the setup. In a terminal it waits for the restart of the TV and continues. Returns the exit code.
pub fn setup(address: String, options: &Options) -> Result<i32> {
    validate_options(options)?;
    let explicit_tizen3 = options.optional.as_ref().is_some_and(|names| names.iter().any(|name| name == "tizen3-ssh-root"));
    if explicit_tizen3 || tizen3::is_tizen3(&address) {
        return tizen3::setup(address, options);
    }
    let mut address = address;
    let mut continued = false;
    let mut keys = None;
    loop {
        address = match setup_part(address, options, continued, &mut keys)? {
            Ended::Code(code) => return Ok(code),
            Ended::RootReady(_) | Ended::Restart(_) if continued => {
                return Err(Error::message("root does not work after the restart. Send us the file of `tizenforge report`"));
            }
            Ended::RootReady(address) => address,
            Ended::Restart(address) => {
                println!();
                // TizenForge Root shows the restart on the TV too.
                show_app(&Session::new(address.clone()), ROOT_ID, ROOT_UI);
                println!();
                println!("Restart the TV now. {RESTART_STEPS}");
                if !interactive() {
                    println!("Then run the same command again to finish the setup.");
                    return Ok(EXIT_RESTART);
                }
                println!("Setup continues after the restart. If you stop it here, run `tizenforge setup` later.");
                let started = Instant::now();
                wait_restart("tizenforge setup", || started.elapsed(), std::thread::sleep, || ssh_port(&address), || false)?;
                println!("  {} The TV restarted", ui::success());
                println!();
                address
            }
        };
        continued = true;
    }
}

/// Removes the SSH package of version 0.1.0. Its root login looks like the login of SSH (Root), and both use port 22.
/// Returns false when the user cancels.
fn remove_old_ssh(host: &Session, options: &Options) -> Result<bool> {
    if !crate::install::pkgmgr_has(host, OLD_SSH_ID)? {
        return Ok(true);
    }
    println!();
    println!("The TV has the SSH package of TizenForge 0.1.0. SSH (Root) replaces it, so setup must remove it first.");
    println!("Setup copies your SSH keys to SSH (Root). Other computers must pair again.");
    if interactive() && !options.yes && !yes_no("Remove the old SSH package and continue?", true)? {
        return Ok(false);
    }
    crate::install::uninstall(host, OLD_SSH_ID)?;
    // The port can also belong to SSH (Root), for example after an update with an earlier version.
    let new_ssh = crate::install::pkgmgr_has(host, SSH_ROOT_ID)?;
    let deadline = Instant::now() + OLD_SSH_END;
    while !new_ssh && ssh_port(host.host()) == Port::Open {
        if Instant::now() > deadline {
            return Err(Error::message(format!(
                "the old SSH package is removed, but its service still runs. Restart the TV. {RESTART_STEPS} Then run `tizenforge setup` again"
            )));
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    println!("  {} Removed the old SSH package", ui::success());
    Ok(true)
}

/// `continued` is true when the user already confirmed the plan in this run.
fn setup_part(address: String, options: &Options, continued: bool, keys: &mut Option<Vec<PathBuf>>) -> Result<Ended> {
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
        return Ok(Ended::Code(0));
    }
    let address = connect(address, options)?;
    crate::config::save_host(&address)?;
    println!();
    println!("Checking the TV over SDB. This installs nothing");
    let mut findings = check::run_quick(&Session::new(address.clone()));
    // Setup tests root itself after these checks. The probe app runs before the package steps.
    findings.retain(|finding| finding.status != check::Status::NotChecked);
    check::print(&findings);
    check::require(&findings)?;
    println!();
    if options.no_root {
        println!("Reading the TV. Setup does not use root");
    } else {
        println!("Checking root access");
    }
    let user = Session::new(address.clone());
    let session = Session::with_root(address.clone());
    let record = Record::load(&address)?.unwrap_or_default();
    let root = !options.no_root;
    if root {
        require_root_port(&address, false)?;
    }
    // The first run of a setup with root has no root access yet. It installs every package over SDB as
    // owner, makes Startup the boot Home app and writes the boot script without root, and asks for one
    // restart. After the restart Startup starts SSH (Root), System (Root) and the other boot services,
    // and the next run of setup finishes the root-only work.
    if root && !remove_old_ssh(&user, options)? {
        println!("Setup installed nothing. To start again, run `tizenforge setup`.");
        return Ok(Ended::Code(1));
    }
    let has_root = root && session.has_root()?;
    if root && !has_root && !crate::bootstrap::root_service_active(&user)? {
        if continued {
            return Err(Error::message(format!(
                "the root service did not start after the restart. If the TV was only in standby, restart it. {RESTART_STEPS} Then run `tizenforge setup` again"
            )));
        }
        require_root_port(&address, true)?;
        println!("  {} Root is not set up yet", ui::warning());
        return bootstrap(&user, address, options, record, keys);
    }
    let mut run = Run {
        host: if root { &session } else { &user },
        root,
        bootstrap: false,
        force_samsung_home: false,
        address,
        options,
        keys: keys.clone(),
        record,
        deferred: Vec::new(),
    };
    // SSH (Root) can still start after a restart. The step `root` waits for it, and then `info` can read all values.
    let first: &[Step] = match (root, has_root) {
        (false, _) => &[Step::Info],
        (true, true) => &[Step::Info, Step::Root],
        (true, false) => &[Step::Root, Step::Info],
    };
    for step in first.iter().copied() {
        match run.execute(step)? {
            Outcome::Ended => return Ok(Ended::Code(1)),
            Outcome::RestartNeeded => return Ok(Ended::Restart(run.address)),
            Outcome::Accepted if step == Step::Root => {
                run.host = &user;
                run.root = false;
            }
            Outcome::Done | Outcome::Accepted => {}
        }
        if step == Step::Info && run.record.info.as_ref().is_some_and(|info| tv::firmware_is_newer(&info.build)) {
            println!("  ! The TV has a firmware build newer than {}, so a step can fail on this TV", tv::tested_build_month());
        }
    }

    // The checks over SDB before root tested only the link and the installer. Test the full TV now that
    // SSH (Root) works, before the package steps change the TV.
    if run.root {
        println!();
        println!("Checking the TV over SSH (Root)");
        let mut findings = check::run_with_root(&session, true, options.sign_dir.as_deref());
        findings.retain(|finding| finding.status != check::Status::NotChecked);
        check::print(&findings);
        check::require(&findings)?;
    }

    if run.root {
        run.correct_versions()?;
    }
    if !run.root {
        println!("  Without root, System has these limits: {LIMITS}");
    }
    let mut options = options.clone();
    if root && !run.root {
        for title in drop_root_tools(&mut options.optional) {
            println!("  ! Setup leaves out {title}, because it needs root");
        }
    }
    let options = &options;
    let optional = select_optional(options, &run.record, run.root)?;
    let steps = plan(&optional, options.ssh_keys.is_some(), run.root);
    println!();
    println!("{}", if continued { "Setup continues with these steps:" } else { "Setup will do these steps:" });
    print_plan(&steps, &run.record, None);
    if !continued {
        run.keys = select_keys(options, &steps, &run.record)?;
    }
    let changes = steps.iter().any(|step| !is_done(&run.record, step));
    if changes && !continued && interactive() && !options.yes && !yes_no("Start now?", true)? {
        println!("Setup installed nothing. To start again, run `tizenforge setup`.");
        return Ok(Ended::Code(1));
    }
    let package_work = steps.iter().any(|step| matches!(step, Step::Package(_)) && !is_done(&run.record, step));
    if package_work && !continued {
        println!();
        run_probe(&user, options.sign_dir.as_deref())?;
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
            && is_done(&run.record, &step)
            && let Ok(check) = run.check(step)
        {
            // The part before the restart cannot set the boot flags.
            if let Step::Package(package) = step
                && run.root
            {
                crate::install::enable_boot_services(run.host, &package.id)?;
            }
            println!("  {} Done before, and it still works. {check}.", ui::success());
            continue;
        }
        match run.execute(step)? {
            Outcome::Done => {}
            Outcome::Accepted => accepted.push(step.title()),
            Outcome::RestartNeeded => return Ok(Ended::Restart(run.address)),
            Outcome::Ended => return Ok(Ended::Code(1)),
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
        return Ok(Ended::Code(1));
    }
    if !run.root {
        // With root, the check of the Home step opens the Launcher.
        show_app(run.host, &package("launcher").id, &package("launcher").id);
    }
    println!("{} TizenForge is ready. The setup took {}.", ui::success(), ui::duration(started.elapsed()));
    println!();
    println!("Next");
    for line in next_steps(&run.record.optional, run.root) {
        println!("  {line}");
    }
    Ok(Ended::Code(0))
}

/// Opens the app of a package on the TV for the user. Setup does not depend on it.
fn show_app(host: &dyn Host, package: &str, app: &str) {
    let name = package_name(package);
    match open_app(host, app) {
        Ok(()) => println!("  {} The TV shows {name}", ui::success()),
        Err(error) => println!("  ! Open {name} on the TV: {error}"),
    }
}

fn open_app(host: &dyn Host, app: &str) -> Result<()> {
    let output = host.sdb_service(&format!("appcmd:runapp:{app}"), 60)?;
    if output.contains("successfully launched") || output.contains("already running") {
        Ok(())
    } else {
        Err(Error::message(output.trim().to_string()))
    }
}

fn run_probe(host: &dyn Host, sign_dir: Option<&str>) -> Result<()> {
    println!("Checking that TizenForge apps can run on the TV");
    let result = probe::run(host, sign_dir)?;
    println!(
        "  {} The probe app runs on the TV. {} libraries and {} functions are available.",
        ui::success(),
        result.libraries,
        result.symbols
    );
    Ok(())
}

/// Prints the steps. A preview has `sources` and names every step. Otherwise the packages that are done and the new
/// development tools get one line each.
fn print_plan(steps: &[Step], record: &Record, sources: Option<&Sources>) {
    for line in plan_lines(steps, record, sources) {
        println!("  {line}");
    }
}

fn plan_lines(steps: &[Step], record: &Record, sources: Option<&Sources>) -> Vec<String> {
    let mut lines = Vec::new();
    let mut present = Vec::new();
    let mut tools = Vec::new();
    // The Info step changes nothing.
    for step in steps.iter().filter(|step| **step != Step::Info) {
        let state = record.last(&step.id()).map(|entry| entry.state);
        if let (Step::Package(package), None) = (step, sources) {
            if is_done(record, step) {
                present.push(package.title.as_str());
                continue;
            }
            if package.tool && state.is_none() {
                if tools.is_empty() {
                    lines.push(String::new());
                    tools.push(lines.len() - 1);
                }
                let line = &mut lines[tools[0]];
                line.push_str(if line.is_empty() { "- Install the development tools for SSH: " } else { ", " });
                line.push_str(&package.name);
                continue;
            }
        }
        let state = match state {
            Some(State::Done) => " (done before; setup checks it again)",
            Some(State::Failed) => " (failed before)",
            Some(State::Accepted) => " (failed before, and you continued)",
            Some(State::Reverted) => " (reverted before)",
            None => "",
        };
        lines.push(match step {
            Step::Package(package) if needs_update(record, step) => format!("- Update {} to {}", package.title, package.version),
            Step::Package(package) if sources.is_some() => format!("- {} {}{state}", step.title(), package.version),
            _ => format!("- {}{state}", step.title()),
        });
        if let (Step::Package(package), Some(sources)) = (step, sources) {
            lines.push(format!("    from {}", sources.describe(&manifest().owner, package)));
        }
    }
    if !present.is_empty() {
        lines.push(format!("Already on the TV, and setup checks it again: {}", present.join(", ")));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_packages_of_the_root_connection_go_last() {
        assert!(last_package(true, SSH_ROOT_ID));
        assert!(!last_package(false, "io.github.tizenforge.sshd.user"), "without root, the removal uses only SDB");
        assert!(last_package(true, PYTHON3_ID));
        assert!(last_package(true, ROOT_ID), "SSH (Root) needs the root service");
        assert!(!last_package(true, "io.github.tizenforge.sshd.user"));
        assert!(!last_package(false, SSH_ROOT_ID));
    }

    #[test]
    fn the_setup_install_options_carry_the_sign_dir_and_autostart() {
        let root = install_options(Some("/certs"), true);
        assert_eq!(root.sign_dir, Some("/certs"));
        assert_eq!(root.autostart, crate::install::Autostart::On);
        let user = install_options(Some("/certs"), false);
        assert_eq!(user.sign_dir, Some("/certs"));
        assert_eq!(user.autostart, crate::install::Autostart::Off);
        assert_eq!(install_options(None, true).sign_dir, None);
    }

    #[test]
    fn the_plan_installs_the_core_in_order_and_then_the_selection() {
        let ids: Vec<String> = plan(&[], false, true).iter().map(Step::id).collect();
        let core = ["root", "system", "system-root", "launcher", "ssh-root", "python3", "strace", "home"];
        assert_eq!(ids, core);
        let ids: Vec<String> = plan(&["ssh-root".into(), "firewall".into()], true, true).iter().map(Step::id).collect();
        assert_eq!(ids, [&core[..], &["ssh-root-keys", "firewall"]].concat());
        let ids: Vec<String> = plan(&["python3".into(), "ssh-root".into()], false, true).iter().map(Step::id).collect();
        assert_eq!(ids, core);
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
            sign_dir: None,
        };
        assert!(select_optional(&options("firewall"), &Record::default(), false).is_err());
        assert_eq!(select_optional(&options("ssh-user"), &Record::default(), false).unwrap(), ["ssh-user"]);
    }

    #[test]
    fn the_plan_groups_the_tools_and_the_present_packages() {
        let mut record = Record::default();
        for name in ["system", "launcher"] {
            record.push(StepRecord { release: Some(package(name).version.clone()), ..done(name) });
        }
        let steps = plan(&["ssh-user".into()], false, false);
        assert_eq!(
            plan_lines(&steps, &record, None),
            [
                "- Install TizenForge SSH (User)",
                "- Copy the public keys to TizenForge SSH (User)",
                "- Install the development tools for SSH: python3, strace",
                "Already on the TV, and setup checks it again: TizenForge System, TizenForge Launcher",
            ]
        );
        let preview = plan_lines(&steps, &record, Some(&Sources::default()));
        assert_eq!(preview.iter().filter(|line| line.starts_with("- ")).count(), steps.len());
    }

    #[test]
    fn the_plan_copies_keys_to_ssh_user() {
        let ids: Vec<String> = plan(&["ssh-user".into()], false, false).iter().map(Step::id).collect();
        assert_eq!(ids, ["system", "launcher", "ssh-user", "ssh-user-keys", "python3", "strace"]);
        let ids: Vec<String> = plan(&[], false, false).iter().map(Step::id).collect();
        assert_eq!(ids, ["system", "launcher"], "the tools run only in an SSH session");
        let ids: Vec<String> = plan(&["ssh-user".into()], true, true).iter().map(Step::id).collect();
        assert_eq!(ids[7..], ["home", "ssh-user", "ssh-user-keys"]);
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
            sign_dir: None,
        };
        assert_eq!(choose_after_failure(&options, Step::Root, false).unwrap(), Choice::Stop);
        assert_eq!(choose_after_failure(&options, Step::Home, false).unwrap(), Choice::Continue);
    }

    #[test]
    fn the_failure_choices_parse() {
        let parse = |text: &str| <OnFailure as clap::ValueEnum>::from_str(text, false);
        assert_eq!(parse("rollback").unwrap(), OnFailure::Rollback);
        assert!(parse("later").is_err());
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
            sign_dir: None,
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
        StepRecord { step: step.into(), state: State::Done, time: 1, release: None, change: None, check: None, error: None }
    }

    #[test]
    fn a_new_pinned_version_updates_a_package_that_is_done() {
        let step = Step::Package(package("launcher"));
        let mut record = Record::default();
        record.push(StepRecord { release: step.release(), ..done("launcher") });
        assert!(is_done(&record, &step) && !needs_update(&record, &step));
        record.push(StepRecord { release: Some("0.0.1".into()), ..done("launcher") });
        assert!(!is_done(&record, &step) && needs_update(&record, &step));
        assert_eq!(plan_lines(&[step], &record, None), ["- Update TizenForge Launcher to 0.2.0"]);
        record.push(done("launcher"));
        assert!(needs_update(&record, &step), "a record of version 0.1.0 has no version");
        assert!(older("0.1.0", "0.2.0") && !older("0.2.0", "0.2.0") && !older("0.10.0", "0.2.0"));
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
            sign_dir: None,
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
    fn a_bad_setup_option_is_a_usage_error() {
        let options = |optional: Option<Vec<String>>, ssh_keys: Option<Vec<PathBuf>>| Options {
            optional,
            sources: Sources::default(),
            dry_run: true,
            on_failure: OnFailure::Stop,
            no_root: false,
            ssh_keys,
            yes: true,
            sign_dir: None,
        };
        assert!(matches!(validate_options(&options(Some(vec!["missing".into()]), None)), Err(Error::Usage(_))));
        assert!(matches!(validate_options(&options(None, Some(vec!["/no/such/key".into()]))), Err(Error::Usage(_))));
        assert!(validate_options(&options(Some(vec!["ssh-root".into()]), None)).is_ok());
    }

    #[test]
    fn the_root_package_counts_as_a_setup_but_the_root_access_step_does_not() {
        let mut record = Record { optional: vec!["ssh-root".into()], ..Record::default() };
        record.push(done("root-access"));
        assert!(recorded_optional(&record).is_empty());
        let change = Change::Package { id: "io.github.tizenforge.root".into(), version: "0.1.0".into(), previous: None };
        record.push(StepRecord { change: Some(change), ..done("root") });
        assert_eq!(recorded_optional(&record), ["ssh-root"]);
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
        assert_eq!(known_host("192.0.2.1", manifest::ROOT.port), "192.0.2.1");
        assert_eq!(known_host("192.0.2.1", manifest::USER.port), "[192.0.2.1]:2222");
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
    fn a_setup_that_continues_without_root_drops_only_the_root_tools() {
        let mut selection = Some(vec!["firewall".into(), "ssh-user".into(), "atl".into()]);
        assert_eq!(drop_root_tools(&mut selection), ["TizenForge Firewall"]);
        assert_eq!(selection.unwrap(), ["ssh-user", "atl"]);
        assert!(drop_root_tools(&mut None).is_empty());
    }

    #[test]
    fn setup_asks_for_the_keys_of_all_logins_before_the_first_step() {
        let mut record = Record::default();
        let mut steps = bootstrap_steps(Vec::new());
        assert_eq!(key_logins(&steps, &record), Some("root"));
        steps.extend(plan(&["ssh-user".into()], false, true));
        assert_eq!(key_logins(&steps, &record), Some("root and user"));
        let steps = plan(&["ssh-user".into()], false, false);
        assert_eq!(key_logins(&steps, &record), Some("user"));
        record.push(done("ssh-user-keys"));
        assert_eq!(key_logins(&steps, &record), None);
    }

    #[test]
    fn the_first_root_run_has_no_home_step_before_root() {
        let ids: Vec<String> = bootstrap_steps(Vec::new()).iter().map(Step::id).collect();
        assert_eq!(ids, ["info", "root", "system", "system-root", "launcher", "ssh-root", "python3", "strace", "root-access"]);
        assert!(!ids.iter().any(|id| id == "home"), "{ids:?}");
        let ids: Vec<String> = bootstrap_steps(vec![Step::Package(package("firewall"))]).iter().map(Step::id).collect();
        assert_eq!(ids[ids.len() - 2..], ["firewall", "root-access"], "an old root package blocks SDB after the restart");
    }

    /// Runs the wait with one port state for each poll. The last state repeats.
    fn restart(ports: &[Port]) -> Result<()> {
        restart_with(ports, false)
    }

    fn restart_with(ports: &[Port], ready: bool) -> Result<()> {
        let clock = std::cell::Cell::new(Duration::ZERO);
        let mut polls = ports.iter().copied();
        let mut last = Port::Silent;
        wait_restart(
            "tizenforge setup",
            || clock.get(),
            |time| clock.set(clock.get() + time),
            || {
                last = polls.next().unwrap_or(last);
                last
            },
            || ready,
        )
    }

    #[test]
    fn install_continues_when_root_is_ready_without_ssh() {
        use Port::{Closed, Silent};
        assert!(restart_with(&[Closed, Silent, Silent, Silent, Closed], true).is_ok());
        assert!(
            restart_with(&[Closed], true).unwrap_err().to_string().contains("did not restart"),
            "root before the restart does not count"
        );
    }

    #[test]
    fn setup_continues_only_after_a_restart() {
        use Port::{Closed, Open, Silent};
        assert!(restart(&[Closed, Silent, Closed, Silent, Silent, Silent, Silent, Closed, Open]).is_ok());
        assert!(restart(&[Open, Silent, Silent, Silent, Open]).is_ok(), "an SSH server from before the restart does not count");
        assert!(restart(&[Closed, Closed, Open]).is_ok(), "a TV behind a tunnel never goes silent");
        assert!(restart(&[Open]).unwrap_err().to_string().contains("did not restart"));
        assert!(restart(&[Closed]).unwrap_err().to_string().contains("did not restart"));
        assert!(restart(&[Silent]).unwrap_err().to_string().contains("did not start again"));
        assert!(restart(&[Silent, Silent, Silent, Closed]).unwrap_err().to_string().contains("only in standby"));
    }

    #[test]
    fn only_an_ssh_banner_opens_the_port() {
        let serve = |banner: &'static [u8]| {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let target = listener.local_addr().unwrap();
            let server = std::thread::spawn(move || std::io::Write::write_all(&mut listener.accept().unwrap().0, banner).unwrap());
            let port = ssh_server(target);
            server.join().unwrap();
            port
        };
        assert_eq!(serve(b"SSH-2.0-test\r\n"), Port::Open);
        assert_eq!(serve(b""), Port::Closed, "a tunnel to a TV that is off accepts and closes");
    }

    #[test]
    fn the_overview_names_the_selected_packages() {
        assert_eq!(overview(&[], &[]).len(), 3);
        let lines = overview(&["firewall".into(), "python3".into()], &[Step::Package(package("firewall"))]);
        assert_eq!(lines.len(), 4);
        assert!(lines[3].starts_with("- Firewall "), "{lines:?}");
    }

    #[test]
    fn the_next_steps_name_the_missing_extras() {
        let all = next_steps(&[], true).join("\n");
        assert!(all.contains("install firewall") && all.contains("install ssh-user"));
        assert!(!next_steps(&[], false).join("\n").contains("firewall"), "Firewall needs root");
        assert!(!next_steps(&["firewall".into(), "ssh-user".into()], true).join("\n").contains("Optional extras"));
    }

    #[test]
    fn the_next_steps_fit_the_selection() {
        let without = next_steps(&[], true).join("\n");
        assert!(without.contains("also installs the Android runtime") && without.contains("tizenforge ssh"));
        let with = next_steps(&["atl".into(), "ssh-root".into()], true).join("\n");
        assert!(with.contains("install app.apk") && with.contains("tizenforge ssh") && !with.contains("also installs"));
    }
}
