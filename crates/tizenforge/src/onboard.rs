//! Owner bootstrap of the TizenForge Root boot hook and of SSH (Root) from the SDB link.

use crate::error::{Error, Result};
use crate::install::{self, Autostart, Options};
use crate::paths::{APPS_RW, ROOT_BACKUP, ROOT_HOOK, SDK_TMP};
use crate::session::{Host, Session, quote as q};
use crate::setup::manifest;
use crate::setup::source::Sources;
use rand_core::{OsRng, RngCore};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tizenforge_root_core::onboard as marker;
use tizenforge_root_core::service;

/// The hidden app that writes the boot hook as owner.
pub const BOOTSTRAP_APP: &str = "io.github.tizenforge.root.bootstrap";
/// The package that provides the persistent root service.
const ROOT_PACKAGE: &str = "io.github.tizenforge.root";
/// The package that provides Startup, the boot Home app.
const SYSTEM_PACKAGE: &str = "io.github.tizenforge.system";
/// The app that becomes the boot Home app in the first stage.
const STARTUP_APP: &str = "io.github.tizenforge.system.startup";
/// The package that serves SSH (Root).
const SSH_ROOT_PACKAGE: &str = "io.github.tizenforge.sshd.root";
/// The public key file that SSH (Root) imports.
pub(crate) const ONBOARDING_KEY_ROOT: &str = "tizenforge-onboarding.pub";
/// The public key file that SSH (User) imports.
pub(crate) const ONBOARDING_KEY_USER: &str = "tizenforge-onboarding-user.pub";

fn ensure_package(host: &dyn Host, name: &str, sources: Option<&Sources>) -> Result<()> {
    let package = manifest::find(name)?;
    eprintln!("  Installing {}…", package.title);
    let path = match sources {
        Some(sources) => sources.obtain(&manifest::manifest().owner, package)?,
        None => Sources::default().obtain(&manifest::manifest().owner, package)?,
    };
    install::install_package(host, &path, &Options { sign_dir: None, autostart: Autostart::Off, confirm: None })?;
    Ok(())
}

/// Returns true when the installed boot hook differs from its saved vendor copy.
///
/// SDB sync cannot pull files and the shell whitelist has no file reader. The TizenForge hook is
/// an AWK wrapper with an encoded supervisor, so its size differs from the vendor script. The SDB
/// sync race writes the hook without a backup, because the owner context cannot read the vendor
/// file; the heartbeat of the root service proves that hook replacement. Without a backup, any
/// existing hook counts as installed.
fn root_hook_installed(host: &Session) -> Result<bool> {
    let Some(hook) = host.stat(ROOT_HOOK)? else {
        return Ok(false);
    };
    if let Some(backup) = host.stat(ROOT_BACKUP).ok().flatten() {
        return Ok(hook.size != backup.size);
    }
    Ok(true)
}

/// Returns true when the Root package is installed, the hook replaced the vendor script, and the
/// status file of the persistent root service changes within a heartbeat.
pub fn root_service_active(host: &Session) -> Result<bool> {
    if !crate::install::pkgmgr_has(host, ROOT_PACKAGE)? || !root_hook_installed(host)? {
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
    OsRng.try_fill_bytes(&mut bytes).map_err(|error| Error::message(format!("cannot make a bootstrap token: {error}")))?;
    Ok(hex::encode(bytes))
}

/// Asks the hidden owner app to write the boot hook through the SDB sync race.
///
/// When `home` is given, the app also makes it the boot Home app before the root login exists.
pub fn bootstrap_hook(host: &dyn Host, home: Option<&str>) -> Result<()> {
    let token = random_token()?;
    let request = marker::encode_request(&token, home);
    host.push_to_sdk_tmp(request.as_bytes(), &marker::request_path(), 0o644)?;
    let launched = host.sdb_service(&format!("appcmd:runapp:{BOOTSTRAP_APP}"), 60)?;
    if !launched.contains("successfully launched") && !launched.contains("already running") {
        return Err(Error::message(format!("the TV did not start {BOOTSTRAP_APP}: {}", launched.trim())));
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
    // The bootstrap app needs the TV-local SDB connection. An SDB call from this PC during the
    // race can end its streams, so wait before the first check and make only one late check.
    let started = Instant::now();
    std::thread::sleep(Duration::from_secs(5));
    match check(host)? {
        Some(true) => return Ok(()),
        Some(false) => {
            return Err(Error::message(
                "the root bootstrap app failed to write the boot hook or to set Startup as the boot Home app. Open TizenForge Root on the TV and check the result",
            ));
        }
        None => {}
    }
    let deadline = started + Duration::from_secs(20);
    if let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        std::thread::sleep(remaining);
    }
    match check(host)? {
        Some(true) => Ok(()),
        Some(false) => Err(Error::message(
            "the root bootstrap app failed to write the boot hook or to set Startup as the boot Home app. Open TizenForge Root on the TV and check the result",
        )),
        None => Err(Error::message("TizenForge Root gave no answer. Open TizenForge Root on the TV and check the result")),
    }
}

fn port_open(host: &str, port: u16) -> bool {
    let Some(address) = (host, port).to_socket_addrs().ok().and_then(|mut addresses| addresses.next()) else {
        return false;
    };
    TcpStream::connect_timeout(&address, Duration::from_secs(2)).is_ok()
}

fn wait_port(host: &str, port: u16, seconds: u64) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(seconds);
    while Instant::now() < deadline {
        if port_open(host, port) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Err(Error::message(format!("SSH (Root) on {host} did not open port {port}. Open TizenForge SSH (Root) on the TV and try again")))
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
    let name = if login == "root" { ONBOARDING_KEY_ROOT } else { ONBOARDING_KEY_USER };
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
        "SSH (Root) on {host} did not accept the onboarding key. Check the private key for the public key in ~/.ssh or in --ssh-key, then run `tizenforge setup` again"
    )
}

/// Stages the onboarding key, writes the boot hook, and finishes the root-only work.
///
/// The first call stages the public key, writes the boot hook, and makes Startup the boot Home app
/// over SDB. It needs TizenForge Root and SSH (Root) on the TV, which `setup` installs over SDB
/// before this call. After the TV restarts, Startup autostarts SSH (Root), so the next call logs in
/// and sets the key file and the autostart flags. The `install` command installs the two packages
/// here, because it has no earlier install step.
pub fn acquire_root(host: &Session, sources: Option<&Sources>, ssh_keys: Option<&[PathBuf]>, ask_keys: bool) -> Result<()> {
    if !host.has_root()? {
        if !root_service_active(host)? {
            if !crate::install::pkgmgr_has(host, ROOT_PACKAGE)? {
                ensure_package(host, "root", sources)?;
            }
            if !crate::install::pkgmgr_has(host, SSH_ROOT_PACKAGE)? {
                ensure_package(host, "ssh-root", sources)?;
            }
            stage_key(host, ssh_keys, "root", ask_keys)?;
            let home = if crate::install::pkgmgr_has(host, SYSTEM_PACKAGE)? { Some(STARTUP_APP) } else { None };
            bootstrap_hook(host, home)?;
            return Err(Error::RestartNeeded("TizenForge Root is installed. The TV must restart once to finish root setup".to_string()));
        }
        // After the restart Startup autostarts SSH (Root). Wait for the port and confirm the login.
        stage_key(host, ssh_keys, "root", false)?;
        wait_port(host.host(), 22, 30)?;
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

/// Acquires root and returns a session that uses it over SSH.
pub fn acquire_root_session(host: &str, sources: Option<&Sources>, ssh_keys: Option<&[PathBuf]>, ask_keys: bool) -> Result<Session> {
    let session = Session::with_root(host);
    acquire_root(&session, sources, ssh_keys, ask_keys)?;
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
