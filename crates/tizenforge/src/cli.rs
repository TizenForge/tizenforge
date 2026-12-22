use crate::apk;
use crate::app;
use crate::error::{Error, Result};
use crate::hint::again;
use crate::home::{add_choice, choose, home_control};
use crate::install;
use crate::logs;
use crate::power;
use crate::session::{Host, Session, lock};
use crate::setup::check;
use crate::setup::manifest::{self, Package};
use crate::setup::source::Sources;
use crate::validate::validate_id;
use crate::vconf;
use clap::{Parser, Subcommand};
use serde::Serialize;
use serde_json::json;
use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::path::Path;

#[derive(Parser, Debug)]
#[command(name = "tizenforge", version, about = "Check a Samsung TV, install Android apps and develop apps for Tizen")]
pub struct Args {
    #[command(subcommand)]
    pub command: Commands,
}

/// The commands without this flag use only SDB. Only `install` can start a root session, after a yes in the terminal.
#[derive(clap::Args, Debug)]
pub struct Root {
    /// Permit root on the TV. The root access is temporary, and a restart of the TV ends it
    #[arg(long)]
    pub root: bool,
}

#[derive(Subcommand, Debug)]
pub enum Commands {
    /// [root] Set up TizenForge on a TV with Developer Mode, step by step, or remove it with --remove
    Setup {
        /// The IP address of the TV. tizenforge saves it for the other commands
        address: Option<String>,
        /// Show the steps and do nothing
        #[arg(long)]
        dry_run: bool,
        /// Restore Samsung Home and remove what setup installed
        #[arg(long)]
        remove: bool,
        /// With --remove: also remove the TizenForge packages that setup did not install
        #[arg(long, requires = "remove")]
        all: bool,
        /// The optional packages, as a comma list, or none: firewall, sshd, python3, strace, atl
        #[arg(long, value_delimiter = ',', conflicts_with = "remove")]
        with: Option<Vec<String>>,
        /// What to do when a check fails without a terminal: ask, continue, stop or rollback
        #[arg(long, default_value = "ask")]
        on_failure: crate::setup::OnFailure,
        /// Answer yes to the questions: install no optional package unless --with names it
        #[arg(long, short = 'y')]
        yes: bool,
        /// For a script: a public key file to copy to the TV, in place of `Add a computer` in the app SSH
        #[arg(long = "ssh-key", value_name = "FILE")]
        ssh_keys: Vec<String>,
        /// Build the packages from the pinned flakes, not the release files. This needs Nix
        #[arg(long)]
        from_source: bool,
        /// Build one package from this flake, for example --flake launcher=path:../launcher
        #[arg(long = "flake", value_name = "NAME=REF")]
        flakes: Vec<String>,
        /// Take the packages from the <package id>.tpk files in this folder
        #[arg(long, value_name = "FOLDER")]
        packages: Option<String>,
    },
    /// [root] Remove every TizenForge change from the TV and make Samsung Home the Home app, also without a setup record
    Reset {
        /// The IP address of the TV (default: the saved address)
        address: Option<String>,
        /// Show the steps and do nothing
        #[arg(long)]
        dry_run: bool,
        /// Also remove the Android apps that use the ATL runtime, without a separate question
        #[arg(long)]
        apps: bool,
        /// Answer yes to the confirmation
        #[arg(long, short = 'y')]
        yes: bool,
    },
    /// [SDB] Check the TV without installing an app. Add --root to test root access
    Check {
        #[command(flatten)]
        root: Root,
        /// The IP address of the TV (default: the saved address)
        address: Option<String>,
    },
    /// [SDB] Write a file for a bug report, without the addresses and other personal values. --root adds the logs
    Report {
        #[command(flatten)]
        root: Root,
        /// The output file (default tizenforge-report-<time>.md)
        #[arg(long)]
        out: Option<String>,
    },
    /// [SDB] Install an Android APK, a TV package or a named tool such as ssh or firewall
    Install {
        #[command(flatten)]
        root: Root,
        /// A .wgt, .tpk or .apk file, or a package name such as ssh, firewall or atl@0.1.0
        #[arg(value_name = "PACKAGE")]
        wgt: String,
        /// Start the services with the TV without asking. Requires --root
        #[arg(long, requires = "root", conflicts_with = "no_autostart")]
        autostart: bool,
        /// Install the package, but do not start its services with the TV
        #[arg(long)]
        no_autostart: bool,
        /// For ssh in a script: a public key file to copy to the TV, in place of `Add a computer` in the app SSH
        #[arg(long = "ssh-key", value_name = "FILE", requires = "root")]
        ssh_keys: Vec<String>,
        /// The split APKs of an .apk, for an app from a store that sends split APKs
        splits: Vec<String>,
        /// Build the ATL wrapper of an .apk on this computer with Nix, for developers of ATL
        #[arg(long)]
        build: bool,
        /// The folder with author.p12, distributor.p12 and password, to sign each package again
        #[arg(long = "sign-dir", env = "TV_SIGN_DIR")]
        sign_dir: Option<String>,
        /// The flake reference of ATL for an .apk, for example path:../android-translation-layer
        #[arg(long, env = "TV_ATL", default_value = apk::DEFAULT_ATL)]
        atl: String,
    },
    /// [SDB] Uninstall a package without a backup. Some packages need --root
    Uninstall {
        package: String,
        #[command(flatten)]
        root: Root,
    },
    /// [SDB] Build, install and start an app. --root adds its log, its exit code, its screenshots and the keys
    Run {
        #[command(flatten)]
        root: Root,
        /// A flake reference, a .tpk or .apk file, or with --installed a package ID
        target: String,
        /// Use the installed package, without a build and an install
        #[arg(long)]
        installed: bool,
        /// Build the ATL wrapper of an .apk on this computer with Nix, for developers of ATL
        #[arg(long)]
        build: bool,
        /// Build the app of a local folder with cargo in place of Nix, which takes seconds after a change
        #[arg(long, conflicts_with_all = ["installed", "build"])]
        dev: bool,
        /// The time from the start to the first key or to the stop (default 5)
        #[arg(long, default_value_t = 5.0)]
        seconds: f64,
        /// Comma list of remote keys, pauses in seconds, and screenshot
        #[arg(long, default_value = "")]
        keys: String,
        /// Do not stop the app at the end
        #[arg(long)]
        keep: bool,
        /// The folder for the logs and the screenshots (default ~/.cache/tizenforge/run)
        #[arg(long)]
        out: Option<String>,
        /// More arguments of nix build in one string
        #[arg(long = "nix-args", default_value = "")]
        nix_args: String,
        /// The folder with author.p12, distributor.p12 and password, to sign each package again
        #[arg(long = "sign-dir", env = "TV_SIGN_DIR")]
        sign_dir: Option<String>,
        /// The flake reference of ATL for an .apk, for example path:../android-translation-layer
        #[arg(long, env = "TV_ATL", default_value = apk::DEFAULT_ATL)]
        atl: String,
    },
    /// [root] Print the log files of an installed app, the kernel log or the platform log
    Log {
        #[command(flatten)]
        root: Root,
        /// The package ID of an installed app, or with --dlog the arguments of dlogutil after --
        #[arg(value_name = "APP | DLOGUTIL ARGUMENTS")]
        args: Vec<String>,
        /// Print the kernel log (dmesg)
        #[arg(long, conflicts_with = "dlog")]
        kernel: bool,
        /// Run dlogutil on the TV. Without arguments it prints the last lines
        #[arg(long)]
        dlog: bool,
        /// Print new lines until Ctrl-C
        #[arg(long, conflicts_with = "dlog")]
        follow: bool,
        /// The number of last lines of each file
        #[arg(long, default_value_t = 100)]
        lines: usize,
    },
    /// [root] Press remote keys for the app that has the focus
    Key {
        #[command(flatten)]
        root: Root,
        /// Comma list of remote keys, pauses in seconds, and screenshot
        keys: String,
        /// The folder for the screenshots (default ~/.cache/tizenforge/key)
        #[arg(long)]
        out: Option<String>,
    },
    /// [root] Take a screenshot of the TV screen without a change to the running apps
    Screenshot {
        #[command(flatten)]
        root: Root,
        /// The PNG file (default ~/.cache/tizenforge/screenshots/<time>.png)
        file: Option<String>,
        /// The package ID of a running native app. The app writes its own frame, which also works for a GL window
        #[arg(long)]
        app: Option<String>,
    },
    /// [root] Run a shell command on the TV
    Exec {
        #[command(flatten)]
        root: Root,
        /// The shell command
        script: String,
    },
    /// [root] Copy local files to a folder on the TV
    Push {
        #[command(flatten)]
        root: Root,
        #[arg(required = true, num_args = 2.., value_name = "FILES... FOLDER")]
        args: Vec<String>,
    },
    /// [root] Copy a file from the TV
    Pull {
        #[command(flatten)]
        root: Root,
        /// The path of the file on the TV
        remote: String,
        /// The local path for the copy
        local: String,
    },
    /// Run a command with exclusive access to the TV, and release the access when the command ends
    Lock {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, value_name = "COMMAND")]
        cmd: Vec<String>,
    },
    /// Run `ssh root@<TV>` with these arguments. This needs TizenForge SSH
    Ssh {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, value_name = "ARGS")]
        args: Vec<String>,
    },
    /// [SDB] Show or change the Home app. A change of the app that Startup opens needs --root
    Home {
        #[command(flatten)]
        root: Root,
        #[arg(value_parser = ["get", "set"])]
        action: String,
        /// An app ID for set
        target: Option<String>,
        /// When Startup is the Home app, replace Startup and not its choice
        #[arg(long)]
        tv: bool,
    },
    /// [root] Read or write vconf keys on the TV
    Vconf {
        #[command(flatten)]
        root: Root,
        #[arg(value_parser = ["get", "set"])]
        action: String,
        /// Keys for get; a type and key-value pairs for set
        #[arg(required = true, num_args = 1.., value_name = "ARGUMENTS")]
        args: Vec<String>,
    },
    /// Turn the TV on [SDB] or off [root], or reboot it [root]
    Power {
        #[command(flatten)]
        root: Root,
        #[arg(value_parser = ["on", "off", "reboot"])]
        action: String,
        /// The MAC address for on
        #[arg(long)]
        mac: Option<String>,
    },
}

pub fn print_json<T: Serialize>(value: &T) -> Result<()> {
    let mut buffer = Vec::new();
    let mut serializer = serde_json::Serializer::with_formatter(&mut buffer, serde_json::ser::PrettyFormatter::with_indent(b" "));
    value.serialize(&mut serializer).map_err(|error| Error::message(error.to_string()))?;
    buffer.push(b'\n');
    std::io::stdout().write_all(&buffer)?;
    Ok(())
}

pub fn require_host() -> Result<String> {
    match std::env::var("TV_HOST") {
        Ok(host) if !host.trim().is_empty() => Ok(host),
        _ => crate::config::saved_host().ok_or_else(|| Error::message("set TV_HOST to the IP address of your TV")),
    }
}

// A log that follows takes the lock for each read, so other commands can use the TV between the reads.
fn needs_lock(command: &Commands) -> bool {
    !matches!(command, Commands::Lock { .. } | Commands::Ssh { .. } | Commands::Log { follow: true, .. })
}

pub fn dispatch(args: Args) -> Result<i32> {
    let _guard = if needs_lock(&args.command) { Some(lock::exclusive()?) } else { None };
    dispatch_unlocked(args)
}

/// Opens the client of a command. `needed` is true for a command that does nothing without root.
fn open(root: Root, needed: bool) -> Result<Session> {
    if needed && !root.root {
        return Err(Error::message(format!("this command needs root on the TV:\n  {}", again(&["--root"]))));
    }
    let host = tv_host()?;
    if !root.root {
        return Ok(Session::new(host));
    }
    if needed { Ok(Session::with_root(host)) } else { root_session(&host) }
}

/// A session with root, or an error that says what works without root.
fn root_session(host: &str) -> Result<Session> {
    let session = Session::with_root(host);
    if !session.has_root()? {
        return Err(Error::message(
            "tizenforge cannot get root on this TV, so it changed nothing. Packages that need root, for example SSH and Firewall, do not work here. Android apps need no root",
        ));
    }
    Ok(session)
}

/// The address of the TV. On a PC that has none, this asks for it, checks the connection and saves it.
fn tv_host() -> Result<String> {
    let missing = match require_host() {
        Ok(host) => return Ok(host),
        Err(error) => error,
    };
    if !crate::setup::ui::interactive() {
        return Err(missing);
    }
    let host = crate::setup::resolve_host(None)?;
    crate::setup::check_link(&host, &Session::new(host.clone()))?;
    crate::config::save_host(&host)?;
    Ok(host)
}

/// The TizenForge package with this name, for example `ssh`, or `atl@0.1.0` for one release.
fn named_package(name: &str) -> Option<Package> {
    let (name, version) = name.split_once('@').map_or((name, None), |(name, version)| (name, Some(version)));
    let mut package = manifest::find(if name == "ssh" { "sshd" } else { name }).ok()?.clone();
    if let Some(version) = version {
        // The version is a part of the download address and of a folder name.
        if version.is_empty() || !version.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-')) {
            return None;
        }
        package.version = version.into();
    }
    Some(package)
}

/// Downloads and installs one TizenForge package.
fn install_named(session: &Session, package: &Package, options: &install::Options, ssh_keys: &[String]) -> Result<String> {
    if let Some(missing) = ssh_keys.iter().find(|file| !Path::new(file).is_file()) {
        return Err(Error::message(format!("the key file {missing} does not exist")));
    }
    check::before_install(session, package)?;
    let path = Sources::default().obtain(&manifest::manifest().owner, package)?;
    eprintln!("tizenforge: installing {} {}", package.title, package.version);
    let out = install::install_or_ask(session, &path, options, || root_session(session.host()))?;
    if package.name == "launcher"
        && let Err(error) = crate::home::offer(session, &package.id, &package.title, options.confirm)
    {
        eprintln!("tizenforge: the package is installed, but the home screen did not change: {error}");
    }
    if package.name == "sshd" {
        let keys: Vec<std::path::PathBuf> = ssh_keys.iter().map(Into::into).collect();
        if !keys.is_empty() {
            crate::setup::copy_keys(session, &keys)?;
        }
        let running = session.read(&format!("app_launcher -r {} 2>/dev/null; true", package.id))?.contains("result: running");
        if running {
            eprintln!("{}", crate::setup::PAIRING);
        } else {
            eprintln!("TizenForge SSH does not run. To start it, now and with the TV:\n  tizenforge install --root ssh");
        }
    }
    Ok(out)
}

/// The TizenForge package that the argument of `install` names. A file wins over a name, but a folder does not.
fn package_of_argument(folder: &Path, argument: &str) -> Option<Package> {
    if folder.join(argument).is_file() { None } else { named_package(argument) }
}

/// The question of a command, or `None` without a terminal.
fn confirm() -> Option<crate::install::Confirm> {
    crate::setup::ui::interactive().then_some(|question| crate::setup::ui::yes_no(question, false))
}

fn dispatch_unlocked(args: Args) -> Result<i32> {
    let session = |root: Root| open(root, false);
    let rooted = |root: Root| open(root, true);
    match args.command {
        Commands::Setup { address, dry_run, remove, all, with, on_failure, yes, ssh_keys, from_source, flakes, packages } => {
            let address = crate::setup::resolve_host(address)?;
            if remove {
                return crate::setup::remove(address, all, dry_run, yes);
            }
            let mut sources = crate::setup::source::Sources { from_source, folder: packages.map(Into::into), ..Default::default() };
            for flake in &flakes {
                let (name, reference) = crate::setup::source::parse_flake(flake)?;
                sources.flakes.insert(name, reference);
            }
            let optional = with.map(|names| names.into_iter().filter(|name| !name.is_empty() && name != "none").collect());
            let options = crate::setup::Options {
                optional,
                sources,
                dry_run,
                on_failure,
                ssh_keys: (!ssh_keys.is_empty()).then(|| ssh_keys.into_iter().map(Into::into).collect()),
                yes,
            };
            crate::setup::setup(address, &options)
        }
        Commands::Reset { address, dry_run, apps, yes } => {
            let address = crate::setup::resolve_host(address)?;
            crate::setup::reset(address, dry_run, yes, apps)
        }
        Commands::Check { root, address } => {
            let address = crate::setup::resolve_host(address)?;
            let session = if root.root { Session::with_root(address.clone()) } else { Session::new(address.clone()) };
            crate::setup::check_link(&address, &session)?;
            crate::config::save_host(&address)?;
            let findings = check::run_with_root(&session, root.root);
            println!("Checked the TV at {address}:");
            println!();
            check::print(&findings);
            println!();
            println!("{}", check::summary(&findings));
            if check::android_works(&findings) {
                println!("Install an Android app with `tizenforge install app.apk`.");
            }
            Ok(i32::from(check::require(&findings).is_err()))
        }
        Commands::Report { out, root } => {
            let path = crate::report::report(require_host().ok(), out.map(Into::into), root.root)?;
            crate::report::print_done(&path);
            Ok(0)
        }
        Commands::Ssh { args } => crate::setup::ssh(&require_host()?, &args),
        Commands::Lock { cmd } => {
            let mut command: Vec<String> = cmd;
            if command.first().map(String::as_str) == Some("--") {
                command.remove(0);
            }
            let command: Vec<OsString> = command.into_iter().map(OsString::from).collect();
            lock::run_locked(&command)
        }
        Commands::Exec { script, root } => {
            let session = rooted(root)?;
            let output = session.run_output(&script, 300)?;
            std::io::stdout().write_all(&output.stdout)?;
            std::io::stderr().write_all(&output.stderr)?;
            Ok(output.code)
        }
        Commands::Push { args, root } => {
            let session = rooted(root)?;
            let folder = args[args.len() - 1].clone();
            let mut names = Vec::new();
            for local in &args[..args.len() - 1] {
                let data = fs::read(local)?;
                let name = Path::new(local)
                    .file_name()
                    .and_then(|name| name.to_str())
                    .ok_or_else(|| Error::message(format!("invalid file name: {local}")))?;
                let remote = format!("{}/{}", folder.trim_end_matches('/'), name);
                session.push(&data, &remote, 0o644)?;
                names.push(name.to_string());
            }
            print_json(&names)?;
            Ok(0)
        }
        Commands::Pull { remote, local, root } => {
            let session = rooted(root)?;
            let digest = session.pull(&remote, &local)?;
            print_json(&digest)?;
            Ok(0)
        }
        Commands::Power { action, mac, root } => {
            let session = if action == "on" { Session::new(require_host()?) } else { rooted(root)? };
            let value = match action.as_str() {
                "on" => {
                    serde_json::to_value(power::wake(&session, mac.as_deref(), 120)?).map_err(|error| Error::message(error.to_string()))?
                }
                "off" => serde_json::to_value(power::power_off(&session, 600)?).map_err(|error| Error::message(error.to_string()))?,
                "reboot" => json!(power::reboot(&session, 600)?),
                other => return Err(Error::message(format!("unknown power action: {other}"))),
            };
            print_json(&value)?;
            Ok(0)
        }
        Commands::Home { action, target, tv, root } => {
            let session = session(root)?;
            let arguments: Vec<String> = match (action.as_str(), target) {
                ("get", None) => vec!["get".to_string()],
                ("get", Some(_)) => return Err(Error::message("home get takes no target")),
                ("set", Some(target)) => {
                    validate_id("app ID", &target)?;
                    vec!["set".to_string(), target]
                }
                ("set", None) => return Err(Error::message("home set needs an app ID")),
                _ => unreachable!(),
            };
            let result = match arguments.as_slice() {
                [_, target] if !tv => {
                    let now = home_control(&session, &["get"])?;
                    match choose(&session, &now, target)? {
                        Some(state) => state,
                        None => home_control(&session, &["set", target])?,
                    }
                }
                _ => {
                    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
                    add_choice(&session, home_control(&session, &arguments)?)?
                }
            };
            print_json(&result)?;
            Ok(0)
        }
        Commands::Vconf { action, args, root } => {
            let session = rooted(root)?;
            let result = match action.as_str() {
                "get" => vconf::get(&session, &args)?,
                "set" => {
                    let (kind, pairs) = args.split_first().ok_or_else(|| Error::message("vconf set needs a type and key-value pairs"))?;
                    vconf::set(&session, kind, pairs)?
                }
                _ => unreachable!(),
            };
            print_json(&result)?;
            Ok(0)
        }
        Commands::Install { wgt, splits, build, sign_dir, atl, root, autostart, no_autostart, ssh_keys } => {
            let session = session(root)?;
            let path = Path::new(&wgt);
            if !splits.is_empty() && (build || !apk::is_apk(path)?) {
                return Err(Error::message("split APKs need an .apk without --build"));
            }
            if apk::is_apk(path)? && !build {
                let apks: Vec<_> = std::iter::once(&wgt).chain(&splits).map(Into::into).collect();
                print_json(&apk::install_apk(&session, &apks, sign_dir.as_deref(), confirm())?)?;
            } else if apk::is_apk(path)? {
                print_json(&apk::install(&session, path, &atl, sign_dir.as_deref())?)?;
            } else {
                let named = package_of_argument(Path::new(""), &wgt);
                if !ssh_keys.is_empty() && named.as_ref().is_none_or(|package| package.name != "sshd") {
                    return Err(Error::message("--ssh-key needs `tizenforge install ssh`"));
                }
                let autostart = match (autostart, no_autostart) {
                    (true, _) => install::Autostart::On,
                    (_, true) => install::Autostart::Off,
                    _ => install::Autostart::Ask,
                };
                let options = install::Options { sign_dir: sign_dir.as_deref(), autostart, confirm: confirm() };
                match named {
                    Some(package) => print_json(&install_named(&session, &package, &options, &ssh_keys)?)?,
                    None => print_json(&install::install_or_ask(&session, path, &options, || root_session(session.host()))?)?,
                }
            }
            Ok(0)
        }
        Commands::Log { args, kernel, dlog, follow, lines, root } => {
            let session = rooted(root)?;
            if dlog {
                logs::dlog(&session, &args, lines)?;
            } else if kernel {
                if !args.is_empty() {
                    return Err(Error::message("log --kernel takes no app"));
                }
                logs::kernel_log(&session, lines, follow)?;
            } else {
                let [package] = args.as_slice() else {
                    return Err(Error::message("log needs one package ID, or --kernel or --dlog"));
                };
                logs::app_log(&session, package, lines, follow)?;
            }
            Ok(0)
        }
        Commands::Key { keys, out, root } => {
            let session = rooted(root)?;
            let out = out.map(std::path::PathBuf::from).unwrap_or_else(|| crate::paths::cache_dir().join("key"));
            print_json(&app::press_keys(&session, &keys, &out)?)?;
            Ok(0)
        }
        Commands::Screenshot { file, app, root } => {
            let session = rooted(root)?;
            let file = file.map(std::path::PathBuf::from).unwrap_or_else(|| {
                let time = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|time| time.as_secs()).unwrap_or(0);
                crate::paths::cache_dir().join("screenshots").join(format!("{time}.png"))
            });
            let path = app::take_screenshot(&session, app.as_deref(), &file)?;
            print_json(&json!({ "screenshot": path }))?;
            Ok(0)
        }
        Commands::Uninstall { package, root } => {
            let session = session(root)?;
            let result = install::uninstall(&session, &package)?;
            print_json(&result)?;
            Ok(0)
        }
        Commands::Run { target, installed, build, dev, seconds, keys, keep, out, nix_args, sign_dir, atl, root } => {
            let session = session(root)?;
            let out = out.unwrap_or_else(|| crate::paths::cache_dir().join("run").to_string_lossy().into_owned());
            let result =
                app::run_app(&session, &target, sign_dir.as_deref(), (installed, build, dev), seconds, &keys, keep, &out, &nix_args, &atl)?;
            print_json(&result)?;
            let passed = app::run_passed(&result, keep);
            Ok(if passed && result.error.is_none() { 0 } else { 1 })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_that_use_the_tv_take_the_command_lock() {
        let command = |args: &[&str]| Args::try_parse_from(args).unwrap().command;
        assert!(needs_lock(&command(&["tizenforge", "install", "a.tpk"])));
        assert!(needs_lock(&command(&["tizenforge", "power", "on"])));
        assert!(!needs_lock(&command(&["tizenforge", "lock", "--", "true"])));
        assert!(needs_lock(&command(&["tizenforge", "home", "set", "org.example.home"])));
        assert!(matches!(
            command(&["tizenforge", "home", "set", "org.example.home"]),
            Commands::Home { action, target: Some(target), .. } if action == "set" && target == "org.example.home"
        ));
        assert!(matches!(
            command(&["tizenforge", "home", "get"]),
            Commands::Home { action, target: None, .. } if action == "get"
        ));
        assert!(needs_lock(&command(&["tizenforge", "log", "org.example.one"])));
        assert!(!needs_lock(&command(&["tizenforge", "log", "org.example.one", "--follow"])));
        assert!(matches!(
            command(&["tizenforge", "vconf", "get", "db/a", "db/b"]),
            Commands::Vconf { action, args, .. }
                if action == "get" && args.len() == 2 && args[0] == "db/a" && args[1] == "db/b"
        ));
    }

    #[test]
    fn a_command_that_needs_root_stops_without_the_flag() {
        let error = open(Root { root: false }, true).unwrap_err().to_string();
        assert!(error.contains("needs root") && error.contains("--root"), "{error}");
        let session = Session::new("192.0.2.1");
        assert!(!session.has_root().unwrap());
        assert!(session.run("true", 5, false).unwrap_err().to_string().contains("--root"));
        assert!(session.pull_file("/x", 5, true, 5).unwrap_err().to_string().contains("--root"));
    }

    #[test]
    fn autostart_needs_root_and_ssh_has_a_short_name() {
        let parse = |args: &[&str]| Args::try_parse_from([&["tizenforge", "install"], args].concat()).is_ok();
        assert!(parse(&["ssh", "--root", "--autostart"]) && parse(&["ssh", "--no-autostart"]));
        assert!(!parse(&["ssh", "--autostart"]) && !parse(&["ssh", "--root", "--autostart", "--no-autostart"]));
        assert_eq!(named_package("ssh").unwrap().id, "io.github.tizenforge.sshd");
        assert_eq!(named_package("firewall").unwrap().id, "io.github.tizenforge.firewall");
        assert!(named_package("missing.tpk").is_none());
        let old = named_package("atl@0.1.0").unwrap();
        assert!(old.release_url("TizenForge", &old.asset()).ends_with("/v0.1.0/io.github.tizenforge.atl.tpk"));
        assert!(named_package("atl@").is_none() && named_package("atl@../x").is_none());
    }

    #[test]
    fn a_folder_with_the_name_of_a_package_is_not_a_file() {
        let folder = tempfile::tempdir().unwrap();
        fs::create_dir(folder.path().join("launcher")).unwrap();
        fs::write(folder.path().join("firewall"), "").unwrap();
        assert_eq!(package_of_argument(folder.path(), "launcher").unwrap().name, "launcher");
        assert!(package_of_argument(folder.path(), "firewall").is_none());
    }

    #[test]
    fn ssh_passes_all_arguments() {
        let args = |line: &[&str]| match Args::try_parse_from(line).unwrap().command {
            Commands::Ssh { args } => args,
            _ => panic!("not ssh"),
        };
        assert_eq!(args(&["tizenforge", "ssh", "df", "-h"]), ["df", "-h"]);
        assert_eq!(args(&["tizenforge", "ssh", "--", "python3", "-"]), ["python3", "-"]);
        assert_eq!(args(&["tizenforge", "ssh", "-v", "true"]), ["-v", "true"]);
    }

    #[test]
    fn log_command_lines_parse() {
        let command = |args: &[&str]| Args::try_parse_from(args).map(|args| args.command);
        assert!(matches!(
            command(&["tizenforge", "log", "org.example.one", "--follow", "--lines", "20"]).unwrap(),
            Commands::Log { args, kernel: false, dlog: false, follow: true, lines: 20, .. } if args == ["org.example.one"]
        ));
        assert!(matches!(
            command(&["tizenforge", "log", "--kernel"]).unwrap(),
            Commands::Log { args, kernel: true, follow: false, lines: 100, .. } if args.is_empty()
        ));
        assert!(matches!(
            command(&["tizenforge", "log", "--dlog", "--", "-v", "time"]).unwrap(),
            Commands::Log { args, dlog: true, .. } if args == ["-v", "time"]
        ));
        assert!(command(&["tizenforge", "log", "--dlog", "--follow"]).is_err());
        assert!(command(&["tizenforge", "log", "--dlog", "--kernel"]).is_err());
    }

    #[test]
    fn the_atl_reference_has_a_default_and_a_flag() {
        let command = |args: &[&str]| Args::try_parse_from(args).unwrap().command;
        let default = command(&["tizenforge", "install", "app.apk"]);
        assert!(matches!(default, Commands::Install { atl, .. } if atl == apk::DEFAULT_ATL || std::env::var("TV_ATL").is_ok()));
        assert!(matches!(
            command(&["tizenforge", "run", "app.apk", "--atl", "path:../android-translation-layer"]),
            Commands::Run { atl, .. } if atl == "path:../android-translation-layer"
        ));
        assert!(matches!(command(&["tizenforge", "install", "app.apk"]), Commands::Install { build: false, .. }));
        assert!(matches!(
            command(&["tizenforge", "install", "base.apk", "a.apk", "b.apk"]),
            Commands::Install { splits, .. } if splits == ["a.apk", "b.apk"]
        ));
        assert!(matches!(command(&["tizenforge", "run", "app.apk", "--build"]), Commands::Run { build: true, .. }));
    }
}
