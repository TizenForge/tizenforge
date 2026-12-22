//! Present a result to a person without changing the value sent to a script.
use crate::app::RunResult;
use crate::error::Result;
use crate::setup::{SAMSUNG_HOME, manifest, ui};
use serde::Serialize;
use serde_json::Value;
use std::io::{self, IsTerminal, Write};

#[derive(clap::Args, Debug)]
pub struct Output {
    /// Print JSON even in a terminal
    #[arg(long)]
    json: bool,
}

impl Output {
    pub fn human(&self) -> bool {
        !self.json && io::stdout().is_terminal()
    }

    pub fn print<T: Serialize>(&self, value: &T, summary: impl FnOnce() -> String) -> Result<()> {
        if self.human() {
            writeln!(io::stdout(), "{}", summary())?;
            Ok(())
        } else {
            super::print_json(value)
        }
    }
}

// TV names, APK labels and version strings can contain terminal control characters.
pub fn line(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect::<String>().trim().to_owned()
}

pub fn installed(label: &str, version: &str) -> String {
    let name = format!("{} {}", line(label), line(version));
    format!("{} Installed {}", ui::success(), name.trim())
}

pub fn android(package: &str, label: &str, version: &str, runtime: bool) -> String {
    let label = if line(label).is_empty() { package } else { label };
    let mut text = installed(label, version);
    if runtime {
        text.push_str("\n  Installed the shared Android runtime.");
    }
    text.push_str(&format!("\n  To remove this app: tizenforge uninstall {}", line(package)));
    text
}

pub fn name(id: &str) -> String {
    if id == SAMSUNG_HOME {
        return "Samsung Home".into();
    }
    manifest::manifest().packages.iter().find(|p| p.id == id).map_or_else(|| line(id), |p| p.title.clone())
}

pub fn home(state: &Value, set: bool) -> String {
    let home = state["home"].as_str().unwrap_or_default();
    if home.is_empty() {
        return "The TV did not report a Home app.".into();
    }
    let startup = home.ends_with(".startup");
    let chosen = state["chosen"].as_str().filter(|s| !s.is_empty());
    let label = match (startup, chosen) {
        (true, Some(id)) => format!("{} (via Startup)", name(id)),
        (true, None) => "Startup".into(),
        _ => name(home),
    };
    if set {
        return format!("{} Home now opens {label}.", ui::success());
    }
    let mut text = format!("Home opens {label}.");
    if startup && chosen.is_none() {
        text.push_str("\n  Startup did not report which app it opens.");
    }
    if label != home {
        text.push_str(&format!("\n  Home app ID: {}", line(home)));
    }
    if let Some(id) = chosen {
        text.push_str(&format!("\n  Selected app ID: {}", line(id)));
    }
    text
}

pub fn run(result: &RunResult, passed: bool, out: &str) -> String {
    let app = line(&result.app);
    if !passed {
        let reason = match (&result.error, result.exit_code) {
            (Some(error), _) => line(error),
            (None, Some(code)) => format!("exit code {code}"),
            _ => "no successful exit was reported".into(),
        };
        return format!("{} {app} failed: {reason}\n  Check the logs in {}", ui::failure(), line(out));
    }
    let status = if !result.root {
        format!("Started {app}")
    } else if result.running == Some(true) {
        format!("{app} is running")
    } else if let Some(code) = result.exit_code {
        format!("{app} exited with code {code}")
    } else {
        format!("{app} finished")
    };
    let mut text = format!("{} {status}", ui::success());
    if let Some(note) = &result.note {
        text.push_str(&format!("\n  {}", line(note)));
    }
    if result.root {
        text.push_str(&format!("\n  Logs: {}", line(out)));
    }
    for path in &result.screenshots {
        text.push_str(&format!("\n  Screenshot: {}", line(path)));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_install_names_the_app_and_its_removal_without_control_characters() {
        assert!(installed("TizenForge Launcher", "0.1.0").ends_with(" Installed TizenForge Launcher 0.1.0"));
        let text = android("org.example.tv", "Example\u{1b}[31m", "2.0", true);
        assert!(text.contains("Example[31m") && text.contains("shared Android runtime"), "{text}");
        assert!(text.ends_with("tizenforge uninstall org.example.tv"), "{text}");
        assert!(android("org.example.tv", "", "", false).contains(" Installed org.example.tv\n"));
    }

    #[test]
    fn home_names_the_app_that_the_button_opens() {
        assert_eq!(home(&json!({"home": SAMSUNG_HOME}), false), format!("Home opens Samsung Home.\n  Home app ID: {SAMSUNG_HOME}"));
        let startup = "io.github.tizenforge.system.startup";
        let chosen = json!({"home": startup, "chosen": "io.github.tizenforge.launcher"});
        assert!(home(&chosen, false).starts_with("Home opens TizenForge Launcher (via Startup).\n"));
        assert!(home(&chosen, true).ends_with(" Home now opens TizenForge Launcher (via Startup)."));
        assert!(home(&json!({"home": startup, "chosen": null}), false).contains("did not report which app"));
        assert!(home(&json!({}), false).contains("did not report a Home app"));
    }

    #[test]
    fn a_pipe_and_the_flag_select_json() {
        assert!(!Output { json: true }.human());
    }
}
