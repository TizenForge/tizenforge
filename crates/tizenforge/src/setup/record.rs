//! The setup record: the steps that setup did on one TV, and what each step changed.

use crate::error::{Error, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

pub const FORMAT: u32 = 1;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Record {
    pub format: u32,
    /// The tizenforge version of the last run.
    pub tizenforge: String,
    /// The first 16 hex digits of the SHA-256 of the DUID, so that a record never applies to another TV.
    #[serde(default)]
    pub tv: Option<String>,
    /// The setup plan flow that this record belongs to. `None` is the flow of Tizen 4 and later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow: Option<String>,
    #[serde(default)]
    pub info: Option<super::tv::TvInfo>,
    /// The optional packages that the user selected.
    #[serde(default)]
    pub optional: Vec<String>,
    /// The last setup did not use root.
    #[serde(default)]
    pub no_root: bool,
    #[serde(default)]
    pub steps: Vec<StepRecord>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum State {
    Done,
    Failed,
    /// The check failed, and the user continued.
    Accepted,
    Reverted,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StepRecord {
    pub step: String,
    pub state: State,
    /// Unix seconds.
    pub time: u64,
    /// The pinned version of a package that this step installed or found.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change: Option<Change>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// A change on the TV and the values that a revert needs.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Change {
    /// Setup installed the package. `previous` is the version before setup, if the package was installed.
    Package { id: String, version: String, previous: Option<String> },
    /// Setup made Startup the Home app and set its choice.
    Home { previous: String, cold_boot: Option<i32>, startup: String, chosen_previous: Option<String>, chosen: String },
    /// Setup wrote the SSH public keys of the PC.
    Keys { file: String },
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|duration| duration.as_secs()).unwrap_or(0)
}

pub fn state_root() -> PathBuf {
    if let Some(state) = std::env::var_os("XDG_STATE_HOME").filter(|value| !value.is_empty()) {
        return PathBuf::from(state).join("tizenforge");
    }
    match std::env::var_os("HOME").filter(|value| !value.is_empty()) {
        Some(home) => PathBuf::from(home).join(".local/state/tizenforge"),
        None => std::env::temp_dir().join("tizenforge"),
    }
}

pub fn path(host: &str) -> PathBuf {
    state_root().join("setup").join(format!("{}.json", crate::paths::safe_name(host)))
}

impl Record {
    pub fn load(host: &str) -> Result<Option<Record>> {
        let path = path(host);
        match fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text)
                .map(|mut record: Record| {
                    record.rename_old_steps();
                    Some(record)
                })
                .map_err(|error| Error::message(format!("{} is not a setup record: {error}", path.display()))),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(Error::Io(error)),
        }
    }

    /// Version 0.1.0 had one SSH package `sshd`, the step `root` was the root access, and the package Root did not exist.
    fn rename_old_steps(&mut self) {
        if !self.tizenforge.starts_with("0.1.") {
            return;
        }
        for entry in &mut self.steps {
            match entry.step.as_str() {
                "root" => entry.step = "root-access".into(),
                "ssh-keys" => entry.step = "sshd-keys".into(),
                _ => {}
            }
        }
        for name in &mut self.optional {
            if name == "sshd" {
                *name = "ssh-root".into();
            }
        }
        self.optional.retain(|name| super::manifest::find(name).is_ok());
    }

    pub fn save(&mut self, host: &str) -> Result<()> {
        self.format = FORMAT;
        self.tizenforge = env!("CARGO_PKG_VERSION").to_string();
        let path = path(host);
        let parent = path.parent().expect("the record path has a parent");
        fs::create_dir_all(parent)?;
        let mut text = serde_json::to_string_pretty(self).map_err(|error| Error::message(error.to_string()))?;
        text.push('\n');
        let mut file = tempfile::Builder::new().prefix(".record-").tempfile_in(parent)?;
        file.write_all(text.as_bytes())?;
        file.as_file_mut().sync_all()?;
        file.persist(&path).map_err(|error| Error::Io(error.error))?;
        Ok(())
    }

    /// The last entry of a step.
    pub fn last(&self, step: &str) -> Option<&StepRecord> {
        self.steps.iter().rev().find(|entry| entry.step == step)
    }

    pub fn push(&mut self, entry: StepRecord) {
        self.steps.push(entry);
    }

    /// The indexes of the changes that are not reverted, the newest first.
    pub fn open_changes(&self) -> Vec<usize> {
        let mut open = Vec::new();
        for (index, entry) in self.steps.iter().enumerate().rev() {
            if entry.change.is_none() || entry.state == State::Reverted {
                continue;
            }
            // A later revert of the same step closes this change.
            let reverted = self.steps[index + 1..].iter().any(|later| later.step == entry.step && later.state == State::Reverted);
            if !reverted {
                open.push(index);
            }
        }
        open
    }

    /// The open changes that a revert needs, the newest first. After an update by setup, only the oldest change of
    /// a package tells if the package was there before setup.
    pub fn changes_to_revert(&self) -> Vec<usize> {
        let open = self.open_changes();
        let package = |index: usize| match &self.steps[index].change {
            Some(Change::Package { id, .. }) => Some(id),
            _ => None,
        };
        let keep = |position: usize| {
            let id = package(open[position]);
            id.is_none() || !open[position + 1..].iter().any(|older| package(*older) == id)
        };
        (0..open.len()).filter(|position| keep(*position)).map(|position| open[position]).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(step: &str, state: State, change: Option<Change>) -> StepRecord {
        StepRecord { step: step.into(), state, time: 1, release: None, change, check: None, error: None }
    }

    fn package(id: &str) -> Option<Change> {
        Some(Change::Package { id: id.into(), version: "0.1.0".into(), previous: None })
    }

    #[test]
    fn open_changes_are_the_newest_first_and_skip_reverted_steps() {
        let mut record = Record::default();
        record.push(entry("sdb", State::Done, None));
        record.push(entry("system", State::Done, package("a.system")));
        record.push(entry("launcher", State::Done, package("a.launcher")));
        record.push(entry("startup", State::Failed, package("a.startup")));
        record.push(entry("launcher", State::Reverted, None));
        assert_eq!(record.open_changes(), vec![3, 1]);
    }

    #[test]
    fn an_update_by_setup_does_not_keep_the_package() {
        let update = |id: &str| Some(Change::Package { id: id.into(), version: "0.2.0".into(), previous: Some("0.1.0".into()) });
        let mut record = Record::default();
        record.push(entry("system", State::Done, package("a.system")));
        record.push(entry("launcher", State::Done, update("a.launcher")));
        record.push(entry("system", State::Done, update("a.system")));
        assert_eq!(record.changes_to_revert(), vec![1, 0]);
        record.push(entry("system", State::Reverted, None));
        assert_eq!(record.changes_to_revert(), vec![1]);
    }

    #[test]
    fn a_record_survives_a_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        // SAFETY: the tests of this module do not read the environment in other threads.
        unsafe { std::env::set_var("XDG_STATE_HOME", dir.path()) };
        let mut record = Record { optional: vec!["ssh-root".into()], ..Record::default() };
        record.push(entry(
            "home",
            State::Done,
            Some(Change::Home {
                previous: "com.samsung.tv.csfs".into(),
                cold_boot: Some(1),
                startup: "a.startup".into(),
                chosen_previous: None,
                chosen: "a.launcher".into(),
            }),
        ));
        record.save("192.0.2.50").unwrap();
        let loaded = Record::load("192.0.2.50").unwrap().unwrap();
        assert_eq!(loaded.steps, record.steps);
        assert_eq!(loaded.optional, ["ssh-root"]);
        assert_eq!(loaded.format, FORMAT);
        assert!(Record::load("192.0.2.51").unwrap().is_none());
    }

    #[test]
    fn a_record_of_version_0_1_0_gets_the_new_names() {
        let old = |version: &str| Record {
            tizenforge: version.into(),
            optional: ["firewall", "sshd", "retro"].map(Into::into).to_vec(),
            steps: ["root", "system", "sshd", "ssh-keys"].map(|step| entry(step, State::Done, None)).to_vec(),
            ..Record::default()
        };
        let mut record = old("0.1.0");
        record.rename_old_steps();
        assert_eq!(record.optional, ["firewall", "ssh-root"]);
        let steps: Vec<&str> = record.steps.iter().map(|entry| entry.step.as_str()).collect();
        assert_eq!(steps, ["root-access", "system", "sshd", "sshd-keys"]);
        let mut record = old("0.2.0");
        record.rename_old_steps();
        assert_eq!(record, old("0.2.0"));
    }
}
