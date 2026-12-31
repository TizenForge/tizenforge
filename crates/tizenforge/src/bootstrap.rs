//! Owner bootstrap of the TizenForge Root boot script and of SSH (Root) from the SDB link.

use crate::error::{Error, Result};
use crate::install::{self, Autostart, Options};
use crate::paths::{APPS_RW, ROOT_BACKUP, ROOT_BOOT_SCRIPT, SDK_TMP};
use crate::session::{Host, Session, quote as q};
use crate::setup::manifest;
use crate::setup::source::Sources;
use rand_core::{OsRng, RngCore};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tizenforge_root_core::marker;
use tizenforge_root_core::service;

/// The helper app that writes the boot script as owner.
pub const BOOTSTRAP_APP: &str = "io.github.tizenforge.root.bootstrap";
/// The package that provides the background root service.
const ROOT_PACKAGE: &str = "io.github.tizenforge.root";
/// The package that provides Startup, the boot Home app.
const SYSTEM_PACKAGE: &str = "io.github.tizenforge.system";
/// The app that becomes the boot Home app in the first stage.
pub(crate) const STARTUP_APP: &str = "io.github.tizenforge.system.startup";
/// The package that serves SSH (Root).
const SSH_ROOT_PACKAGE: &str = "io.github.tizenforge.sshd.root";
const SSH_ROOT_SERVICE: &str = "io.github.tizenforge.sshd.root.service";
/// The public key file that SSH (Root) imports.
pub(crate) const BOOTSTRAP_KEY_ROOT: &str = "tizenforge-bootstrap.pub";
/// The public key file that SSH (User) imports.
pub(crate) const BOOTSTRAP_KEY_USER: &str = "tizenforge-bootstrap-user.pub";

fn ensure_package(host: &dyn Host, name: &str, sources: Option<&Sources>, sign_dir: Option<&str>) -> Result<()> {
    let package = manifest::find(name)?;
    eprintln!("  Installing {}…", package.title);
    let path = match sources {
        Some(sources) => sources.obtain(&manifest::manifest().owner, package)?,
        None => Sources::default().obtain(&manifest::manifest().owner, package)?,
    };
    install::install_package(host, &path, &Options { sign_dir, autostart: Autostart::Off, confirm: None })?;
    Ok(())
}

/// Returns true when the installed boot script differs from its saved vendor copy.
///
/// SDB sync cannot pull files and the shell whitelist has no file reader. The TizenForge boot script
/// is an AWK wrapper with an encoded supervisor, so its size differs from the vendor script. The SDB
/// sync write makes the boot script without a backup, because the owner context cannot read the vendor
/// file; the heartbeat of the root service proves the change. Without a backup, any
/// existing boot script counts as installed.
fn root_boot_script_installed(host: &Session) -> Result<bool> {
    let Some(boot_script) = host.stat(ROOT_BOOT_SCRIPT)? else {
        return Ok(false);
    };
    if let Some(backup) = host.stat(ROOT_BACKUP).ok().flatten() {
        return Ok(boot_script.size != backup.size);
    }
    Ok(true)
}

/// Returns true when the Root package is installed, the boot script replaced the vendor script, and the
/// status file of the background root service changes within a heartbeat.
pub fn root_service_active(host: &Session) -> Result<bool> {
    if !crate::install::pkgmgr_has(host, ROOT_PACKAGE)? || !root_boot_script_installed(host)? {
        return Ok(false);
    }
    let Some(first) = host.stat(service::STATUS_PATH)? else {
        return Ok(false);
    };
    let deadline = Instant::now() + Duration::from_secs(12);
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(500));
        let Some(now) = host.stat(service::STATUS_PATH)? else {
            return Ok(false);
        };
        if now.mtime != first.mtime || now.size != first.size {
            return Ok(true);
        }
    }
    Ok(false)
}

fn random_token() -> Result<String> {
    let mut bytes = [0u8; 16];
    OsRng.try_fill_bytes(&mut bytes).map_err(|error| Error::message(format!("cannot make a setup token: {error}")))?;
    Ok(hex::encode(bytes))
}

/// Asks the helper app to write the boot script through the SDB sync write.
///
/// When `home` is given, the app also makes it the boot Home app before the root login exists.
pub fn write_boot_script(host: &dyn Host, home: Option<&str>) -> Result<()> {
    let token = random_token()?;
    let request = marker::encode_request(&token, home);
    host.push_to_sdk_tmp(request.as_bytes(), &marker::request_path(), 0o644)?;
    let launched = host.sdb_service(&format!("appcmd:runapp:{BOOTSTRAP_APP}"), 60)?;
    if !launched.contains("successfully launched") && !launched.contains("already running") {
        return Err(Error::message(format!("the TV did not start the TizenForge Root helper: {}", launched.trim())));
    }
    let check = |host: &dyn Host| -> Result<Option<bool>> {
        if host.exists(&marker::result_path(&token, true))? {
            return Ok(Some(true));
        }
        if host.exists(&marker::result_path(&token, false))? {
            return Ok(Some(false));
        }
        Ok(None)
    };
    // The helper app uses the TV-local SDB loopback with the developer IP override. New SDB
    // connections from this PC are refused during the override and existing streams survive, so
    // wait before a check and treat a check error as "not ready yet".
    let started = Instant::now();
    let wait = |seconds: u64| {
        let deadline = started + Duration::from_secs(seconds);
        if let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
            std::thread::sleep(remaining);
        }
    };
    wait(5);
    match check(host).unwrap_or(None) {
        Some(true) => return Ok(()),
        Some(false) => {
            return Err(Error::message(
                "the TizenForge Root helper failed to write the boot script or to set Startup as the boot Home app. Open TizenForge Root on the TV and check the result",
            ));
        }
        None => {}
    }
    wait(20);
    match check(host).unwrap_or(None) {
        Some(true) => return Ok(()),
        Some(false) => {
            return Err(Error::message(
                "the TizenForge Root helper failed to write the boot script or to set Startup as the boot Home app. Open TizenForge Root on the TV and check the result",
            ));
        }
        None => {}
    }
    wait(60);
    match check(host).unwrap_or(None) {
        Some(true) => Ok(()),
        Some(false) => Err(Error::message(
            "the TizenForge Root helper failed to write the boot script or to set Startup as the boot Home app. Open TizenForge Root on the TV and check the result",
        )),
        None => Err(Error::message("TizenForge Root gave no answer. Open TizenForge Root on the TV and check the result")),
    }
}

/// What the root setup needs before SSH (Root) can answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RootAccess {
    /// No root service runs. Install the packages and write the boot script.
    Install,
    /// The root service runs, but SSH (Root) does not open port 22. Install the packages again.
    Repair,
    /// SSH (Root) opens port 22.
    Login,
}

fn root_access(service_active: bool, ssh_port_open: bool) -> RootAccess {
    match (service_active, ssh_port_open) {
        (false, _) => RootAccess::Install,
        (true, false) => RootAccess::Repair,
        (true, true) => RootAccess::Login,
    }
}

fn write_tv_boot_script(host: &dyn Host) -> Result<()> {
    let home = if crate::install::pkgmgr_has(host, SYSTEM_PACKAGE)? { Some(STARTUP_APP) } else { None };
    write_boot_script(host, home)
}

pub(crate) fn default_public_keys() -> Vec<PathBuf> {
    let Some(home) = std::env::var_os("HOME").filter(|value| !value.is_empty()) else {
        return Vec::new();
    };
    let ssh = PathBuf::from(home).join(".ssh");
    ["id_ed25519.pub", "id_ecdsa.pub", "id_rsa.pub"].iter().map(|name| ssh.join(name)).filter(|path| path.is_file()).collect()
}

const KEY_INSTRUCTIONS: &str = "Create an SSH key with `ssh-keygen -t ed25519`, or pass an existing public key with `--ssh-key <FILE>`";

fn create_or_explain_key(login: &str, ask: bool) -> Result<Vec<PathBuf>> {
    if !ask || !crate::setup::ui::interactive() {
        return Err(Error::message(format!("no SSH public key found for {login} login. {KEY_INSTRUCTIONS}")));
    }
    eprintln!("No SSH public key was found in ~/.ssh.");
    eprintln!("To create one, run: ssh-keygen -t ed25519");
    if !crate::setup::ui::yes_no("Create an SSH key now?", true)? {
        return Err(Error::message(format!("no SSH public key found for {login} login. {KEY_INSTRUCTIONS}")));
    }
    let Some(home) = std::env::var_os("HOME").filter(|value| !value.is_empty()) else {
        return Err(Error::message(format!("HOME is not set, so tizenforge cannot find ~/.ssh. {KEY_INSTRUCTIONS}")));
    };
    let ssh = PathBuf::from(home).join(".ssh");
    std::fs::create_dir_all(&ssh).map_err(|error| Error::message(format!("cannot create {}: {error}", ssh.display())))?;
    let private = ssh.join("id_ed25519");
    let public = ssh.join("id_ed25519.pub");
    if !public.is_file() {
        if private.exists() {
            return Err(Error::message(format!(
                "{} exists, but {} does not. Remove the private key or create another key. {KEY_INSTRUCTIONS}",
                private.display(),
                public.display()
            )));
        }
        let status = std::process::Command::new("ssh-keygen")
            .args(["-t", "ed25519", "-N", "", "-C", "tizenforge"])
            .arg("-f")
            .arg(&private)
            .status()
            .map_err(|error| Error::message(format!("cannot run ssh-keygen: {error}. {KEY_INSTRUCTIONS}")))?;
        if !status.success() || !public.is_file() {
            return Err(Error::message(format!("ssh-keygen did not create {}. {KEY_INSTRUCTIONS}", public.display())));
        }
        eprintln!("Created {}", public.display());
    }
    Ok(vec![public])
}

fn select_public_keys(available: &[PathBuf], login: &str) -> Result<Vec<PathBuf>> {
    eprintln!("SSH keys for {login} login:");
    for (index, file) in available.iter().enumerate() {
        eprintln!("  {}. {}", index + 1, file.display());
    }
    eprintln!("Type the numbers of the keys to use, for example 1 2. Press Enter for all.");
    loop {
        let answer = crate::setup::ui::ask("Keys:")?;
        match crate::setup::ui::parse_key_selection(&answer, available) {
            Ok(selected) => return Ok(selected),
            Err(text) => eprintln!("{text}"),
        }
    }
}

/// Returns the public key files for `login`. It offers a numbered selection and creates a key when none exists.
pub(crate) fn choose_public_keys(keys: Option<&[PathBuf]>, login: &str, ask: bool) -> Result<Vec<PathBuf>> {
    if let Some(files) = keys.filter(|files| !files.is_empty()) {
        return Ok(files.to_vec());
    }
    let available = default_public_keys();
    if available.is_empty() {
        return create_or_explain_key(login, ask);
    }
    if !ask || !crate::setup::ui::interactive() {
        return Ok(available);
    }
    select_public_keys(&available, login)
}

/// Reads the public key lines of the files, without blank lines, comments and duplicates.
pub(crate) fn public_key_lines(files: &[PathBuf]) -> Result<Vec<String>> {
    let mut lines: Vec<String> = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(file)
            .map_err(|error| Error::message(format!("cannot read the SSH public key {}: {error}", file.display())))?;
        for line in text.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with('#')) {
            if !lines.iter().any(|known| known == line) {
                lines.push(line.to_string());
            }
        }
    }
    Ok(lines)
}

/// Pushes the public keys into the SDK staging folder for the SSH service to import.
fn stage_public_keys(host: &dyn Host, files: &[PathBuf], login: &str) -> Result<()> {
    let lines = public_key_lines(files)?;
    if lines.is_empty() {
        return Err(Error::message(format!("no SSH public key found in the selected files. {KEY_INSTRUCTIONS}")));
    }
    let text = format!("{}\n", lines.join("\n"));
    let name = if login == "root" { BOOTSTRAP_KEY_ROOT } else { BOOTSTRAP_KEY_USER };
    let remote = format!("{SDK_TMP}/{name}");
    host.push_to_sdk_tmp(text.as_bytes(), &remote, 0o644)?;
    Ok(())
}

/// Chooses and pushes the public keys into the SDK staging folder for SSH (Root) to import.
fn stage_key(host: &dyn Host, keys: Option<&[PathBuf]>, login: &str, ask: bool) -> Result<()> {
    let files = choose_public_keys(keys, login, ask)?;
    stage_public_keys(host, &files, login)
}

/// Pushes the chosen public keys into the SDK staging folder for SSH (User) to import.
pub(crate) fn stage_user_key(host: &dyn Host, files: &[PathBuf]) -> Result<()> {
    stage_public_keys(host, files, "user")
}

fn ssh_login_message(host: &str) -> String {
    format!(
        "SSH (Root) on {host} did not accept the setup key. Check the private key for the public key in ~/.ssh or in --ssh-key, then run `tizenforge setup` again"
    )
}

/// Waits for the port of SSH (Root). Startup of System starts the service after the restart, and without System this does it.
fn wait_ssh_root(host: &Session) -> bool {
    let open = |seconds| crate::session::wait_port(host.host(), 22, Duration::from_secs(seconds)).is_ok();
    if open(5) {
        return true;
    }
    if let Err(error) = host.sdb_service(&format!("appcmd:runapp:{SSH_ROOT_SERVICE}"), 60) {
        eprintln!("  SSH (Root) did not start: {error}");
    }
    open(30)
}

/// Stages the setup key, writes the boot script, and finishes the root-only work.
///
/// The first call stages the public key, writes the boot script, and makes Startup the boot Home app
/// over SDB. It needs TizenForge Root and SSH (Root) on the TV, which `setup` installs over SDB
/// before this call. After the TV restarts, the next call starts SSH (Root) if necessary, logs in
/// and sets the key file and the autostart flags. The `install` command installs the two packages
/// here, because it has no earlier install step.
pub fn acquire_root(
    host: &Session,
    sources: Option<&Sources>,
    ssh_keys: Option<&[PathBuf]>,
    ask_keys: bool,
    sign_dir: Option<&str>,
) -> Result<()> {
    if !host.has_root()? {
        let service_active = root_service_active(host)?;
        let port_open = if service_active {
            stage_key(host, ssh_keys, "root", false)?;
            wait_ssh_root(host)
        } else {
            false
        };
        match root_access(service_active, port_open) {
            RootAccess::Install => {
                if !crate::install::pkgmgr_has(host, ROOT_PACKAGE)? {
                    ensure_package(host, "root", sources, sign_dir)?;
                }
                if !crate::install::pkgmgr_has(host, SSH_ROOT_PACKAGE)? {
                    ensure_package(host, "ssh-root", sources, sign_dir)?;
                    // A new installation makes a new host key.
                    crate::setup::forget_host_key(host.host(), 22);
                }
                stage_key(host, ssh_keys, "root", ask_keys)?;
                write_tv_boot_script(host)?;
                return Err(Error::RestartNeeded(
                    "TizenForge Root is installed. The TV must restart once to finish root setup".to_string(),
                ));
            }
            RootAccess::Repair => {
                // The root service heartbeat does not prove that SSH (Root) starts. Install the current
                // packages and make Startup the boot Home app, so the next boot starts SSH (Root).
                eprintln!("  SSH (Root) did not open port 22. Installing the current TizenForge Root and SSH (Root).");
                ensure_package(host, "root", sources, sign_dir)?;
                ensure_package(host, "ssh-root", sources, sign_dir)?;
                write_tv_boot_script(host)?;
                return Err(Error::RestartNeeded(
                    "TizenForge Root and SSH (Root) are updated. The TV must restart once to start SSH (Root)".to_string(),
                ));
            }
            RootAccess::Login => {}
        }
        if !host.has_root()? {
            return Err(Error::message(ssh_login_message(host.host())));
        }
    }
    // Root works now. Set the imported key file and the autostart flags, so SSH (Root) starts at every
    // boot by itself and no longer needs Startup.
    if crate::install::pkgmgr_has(host, SSH_ROOT_PACKAGE)? {
        let file = format!("{APPS_RW}/{SSH_ROOT_PACKAGE}/data/authorized_keys");
        host.run(
            &format!(
                "if [ -f {0} ]; then chown owner:users {0} && chmod 600 {0} && chsmack -a User::Pkg::{1} {0}; fi",
                q(&file),
                SSH_ROOT_PACKAGE
            ),
            30,
            true,
        )?;
        crate::install::enable_boot_services(host, SSH_ROOT_PACKAGE)?;
    }
    Ok(())
}

/// Acquires root for `install` and returns a session that uses it over SSH. When the TV must restart, this waits for it.
pub fn acquire_root_session(host: &str, ssh_keys: Option<&[PathBuf]>, ask_keys: bool, sign_dir: Option<&str>) -> Result<Session> {
    let session = Session::with_root(host);
    crate::setup::require_root_port(host, false)?;
    // The steps before and after the restart must use the same keys.
    let keys = if session.has_root()? { None } else { Some(choose_public_keys(ssh_keys, "root", ask_keys)?) };
    match acquire_root(&session, None, keys.as_deref(), false, sign_dir) {
        Err(Error::RestartNeeded(text)) => {
            eprintln!("  {text}.");
            crate::setup::wait_root_restart(&session)?;
            acquire_root(&session, None, keys.as_deref(), false, sign_dir).map_err(|error| match error {
                Error::RestartNeeded(_) => Error::message("root does not work after the restart. Send us the file of `tizenforge report`"),
                error => error,
            })?;
        }
        result => result?,
    }
    Ok(session)
}

/// Returns a root session, or an error that tells the user how to finish root setup.
pub fn root_session(host: &str) -> Result<Session> {
    let session = Session::with_root(host);
    if session.has_root()? {
        return Ok(session);
    }
    Err(Error::message(format!("tizenforge has no root access to {host}. Run `tizenforge setup` to finish root setup")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_active_root_service_without_ssh_root_repairs_the_packages() {
        assert_eq!(root_access(false, false), RootAccess::Install);
        assert_eq!(root_access(true, false), RootAccess::Repair);
        assert_eq!(root_access(true, true), RootAccess::Login);
    }
}
