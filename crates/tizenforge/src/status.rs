//! `tizenforge status`: what the TV has now. It installs nothing and changes no setting.

use crate::cli::output;
use crate::error::Result;
use crate::home::{add_choice, home_control};
use crate::paths::PARSER_DB;
use crate::session::{Host, Session, UserSession, quote as q};
use crate::setup::manifest::manifest;
use crate::setup::{self, SetupState, tv, ui};
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;

#[derive(Debug, Serialize)]
pub struct Installed {
    pub name: String,
    pub id: String,
    /// Only root can read the version.
    pub version: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Status {
    pub address: String,
    pub tizen: Option<String>,
    pub firmware: Option<String>,
    pub build: Option<String>,
    pub root: bool,
    pub ssh_user: bool,
    /// Why an installed SSH server refuses the login, for example a changed host key.
    pub ssh_error: Option<String>,
    pub setup: SetupState,
    /// The state of the Home helper, which needs an SSH login and Python 3.
    pub home: Option<Value>,
    pub installed: Vec<Installed>,
    pub android_apps: Vec<String>,
}

fn versions(host: &dyn Host) -> Result<HashMap<String, String>> {
    let query = "select package, package_version from package_info where package like 'io.github.tizenforge.%'";
    let text = host.read(&format!("sqlite3 -readonly {PARSER_DB} {}", q(query)))?;
    Ok(text.lines().filter_map(|line| line.trim().split_once('|')).map(|(id, version)| (id.into(), version.into())).collect())
}

pub fn read(session: &Session) -> Result<Status> {
    let address = session.host().to_string();
    setup::check_link(&address, session)?;
    // A failed login is a normal state here, for example after a change of the host key.
    let mut ssh_error = None;
    let mut login = |result: Result<bool>| {
        result.unwrap_or_else(|error| {
            ssh_error.get_or_insert(error.to_string());
            false
        })
    };
    let root = login(session.has_root());
    let sdb = Session::new(address.clone());
    let user = UserSession::new(address.clone());
    let ssh_user = login(user.has_user());
    let host: &dyn Host = if root { session } else { &sdb };
    let info = if root { tv::read_info(session).unwrap_or_default() } else { Default::default() };
    let mut installed = Vec::new();
    let known = if root { Some(versions(session)?) } else { None };
    // Without root, one SDB connection reads the state of all packages; one per package would open a new connection for each.
    let present = match &known {
        Some(known) => manifest().packages.iter().map(|package| known.contains_key(&package.id)).collect(),
        None => {
            let ids: Vec<&str> = manifest().packages.iter().map(|package| package.id.as_str()).collect();
            crate::install::pkgmgr_has_many(&sdb, &ids)?
        }
    };
    for (package, present) in manifest().packages.iter().zip(present) {
        if present {
            let version = known.as_ref().and_then(|known| known.get(&package.id).cloned());
            installed.push(Installed { name: package.name.clone(), id: package.id.clone(), version });
        }
    }
    let shell: Option<&dyn Host> = if root { Some(session) } else { ssh_user.then_some(&user as &dyn Host) };
    let home = shell.and_then(|shell| home_control(shell, &["get"]).and_then(|state| add_choice(shell, state)).ok());
    let filled = |text: String| (!text.is_empty()).then_some(text);
    Ok(Status {
        setup: setup::state(&address)?,
        tizen: filled(info.tizen),
        firmware: filled(info.firmware),
        build: filled(info.build),
        root,
        ssh_user,
        ssh_error,
        home,
        installed,
        android_apps: crate::apk::wrappers(host)?,
        address,
    })
}

impl Status {
    pub fn summary(&self) -> String {
        let mut tv = self.address.clone();
        for (name, value) in [("Tizen", &self.tizen), ("firmware", &self.firmware), ("build", &self.build)] {
            if let Some(value) = value {
                tv.push_str(&format!(", {name} {}", output::line(value)));
            }
        }
        let root = match (self.root, self.ssh_user) {
            (true, _) => "works over SSH (Root)",
            (false, _) if self.installed.iter().any(|package| package.name == "ssh-root") => {
                "none. SSH (Root) is installed, but does not log in. Repair it with `tizenforge setup`"
            }
            (false, true) => "none. SSH (User) works",
            (false, false) => "none",
        };
        let label = |read: fn(&Value) -> Option<String>| match &self.home {
            Some(state) => read(state).unwrap_or_else(|| "unknown".into()),
            None => "unknown. It needs SSH and Python 3".into(),
        };
        let (button, start) = (label(output::home_label), label(output::boot_label));
        let setup = match self.setup {
            SetupState::None => "not done from this PC",
            SetupState::Unfinished => "not finished. Continue with `tizenforge setup`",
            SetupState::Complete => "complete",
        };
        let mut lines: Vec<String> =
            [("TV", tv.as_str()), ("Root", root), ("Home button", &button), ("TV start", &start), ("Setup", setup)]
                .map(|(name, text)| format!("{name:<13}{text}"))
                .into();
        if let Some(error) = &self.ssh_error {
            lines.push(format!("{:<13}{}", "SSH", output::line(error)));
        }
        lines.push(String::new());
        if self.installed.is_empty() {
            lines.push("No TizenForge tool is installed. Set up the TV with `tizenforge setup`.".into());
        } else {
            lines.push("Installed tools".into());
            for package in &self.installed {
                let version = package.version.as_deref().map(output::line).unwrap_or_default();
                lines.push(format!("  {:<13} {} {version}", package.name, output::name(&package.id)).trim_end().to_string());
            }
        }
        if !self.android_apps.is_empty() {
            lines.push(String::new());
            lines.push("Android apps".into());
            lines.extend(self.android_apps.iter().map(|id| format!("  {}", output::line(id))));
            if !self.installed.iter().any(|package| package.name == "atl") {
                lines.push(format!("  {} They do not start without the Android runtime: tizenforge install atl", ui::warning()));
            }
        }
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn status() -> Status {
        Status {
            address: "192.0.2.5".into(),
            tizen: None,
            firmware: None,
            build: None,
            root: false,
            ssh_user: false,
            ssh_error: None,
            setup: SetupState::None,
            home: None,
            installed: Vec::new(),
            android_apps: Vec::new(),
        }
    }

    #[test]
    fn an_empty_tv_names_the_next_command() {
        let text = status().summary();
        assert!(text.starts_with("TV           192.0.2.5\nRoot         none\n") && text.ends_with("`tizenforge setup`."), "{text}");
    }

    #[test]
    fn the_status_shows_why_ssh_does_not_log_in() {
        let status = Status { ssh_error: Some("the SSH host key of 192.0.2.5 changed".into()), ..status() };
        assert!(status.summary().contains("\nSSH          the SSH host key of 192.0.2.5 changed\n"), "{}", status.summary());
    }

    #[test]
    fn the_status_shows_the_home_app_the_tools_and_a_missing_runtime() {
        let launcher = Installed { name: "launcher".into(), id: "io.github.tizenforge.launcher".into(), version: Some("0.2.0".into()) };
        let status = Status {
            tizen: Some("7.0.0".into()),
            build: Some("2026-11-13".into()),
            root: true,
            home: Some(json!({"home": "io.github.tizenforge.system.startup", "chosen": "io.github.tizenforge.launcher"})),
            installed: vec![launcher],
            android_apps: vec!["org.example.tv".into()],
            ..status()
        };
        let text = status.summary();
        for part in [
            "192.0.2.5, Tizen 7.0.0, build 2026-11-13",
            "Home button  TizenForge Launcher (via Startup)",
            "  launcher      TizenForge Launcher 0.2.0",
            "tizenforge install atl",
        ] {
            assert!(text.contains(part), "{part}: {text}");
        }
    }
}
