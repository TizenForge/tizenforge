//! Runs a small helper app on the TV through SDB: the probe app of setup and the Teardown app.
//!
//! A helper app runs in the owner context. The app and the PC exchange files in the SDK staging folder. The answer is
//! in the file names, because SDB cannot read file content on newer firmware.

use crate::error::{Error, Result};
use crate::paths::SDK_TMP;
use crate::session::Host;
use rand_core::{OsRng, RngCore};
use std::time::{Duration, Instant};

/// The wait for the answer of an app.
pub const TIMEOUT: Duration = Duration::from_secs(45);
/// The wait between two checks of the result files.
pub const POLL_INTERVAL: Duration = Duration::from_millis(500);

pub struct Helper {
    /// The package ID and the app ID.
    pub id: &'static str,
    /// The name in messages.
    pub title: &'static str,
    /// The prefix of the request file and of the result files.
    pub prefix: &'static str,
}

impl Helper {
    pub fn request_path(&self) -> String {
        format!("{SDK_TMP}/{}request", self.prefix)
    }

    /// Installs the app. An app from an interrupted run goes first.
    pub fn install(&self, host: &dyn Host, package: &[u8], sign_dir: Option<&str>) -> Result<()> {
        let temporary = tempfile::Builder::new().suffix(".tpk").tempfile()?;
        std::fs::write(temporary.path(), package)?;
        let options = crate::install::Options { sign_dir, autostart: crate::install::Autostart::Off, confirm: None };
        if crate::install::pkgmgr_has(host, self.id)? {
            let _ = crate::install::uninstall(host, self.id);
        }
        if let Err(error) = crate::install::install_package(host, temporary.path(), &options) {
            let _ = self.uninstall(host);
            return Err(error);
        }
        Ok(())
    }

    pub fn uninstall(&self, host: &dyn Host) -> Result<()> {
        if !crate::install::pkgmgr_has(host, self.id)? {
            return Ok(());
        }
        if let Err(error) = crate::install::uninstall(host, self.id) {
            return Err(Error::message(format!("the removal of {} failed: {error}", self.id)));
        }
        if crate::install::pkgmgr_has(host, self.id)? {
            return Err(Error::message(format!("{} is still installed", self.id)));
        }
        Ok(())
    }

    /// Starts the app with a request and waits for its answer. Returns the token of the request.
    pub fn ask(&self, host: &dyn Host, body: &str, timeout: Duration, poll: Duration) -> Result<String> {
        let token = random_token()?;
        host.push_to_sdk_tmp(format!("{token}\n{body}").as_bytes(), &self.request_path(), 0o644)?;
        let output = host.sdb_service(&format!("appcmd:runapp:{}", self.id), 60)?;
        if !output.contains("successfully launched") && !output.contains("already running") {
            return Err(Error::message(format!("{} did not start: {}", self.title, output.trim())));
        }
        self.wait(host, &token, timeout, poll)?;
        Ok(token)
    }

    pub fn wait(&self, host: &dyn Host, token: &str, timeout: Duration, poll: Duration) -> Result<()> {
        let answers = ["ok", "failed"].map(|answer| format!("{SDK_TMP}/{}{token}.{answer}", self.prefix));
        let deadline = Instant::now() + timeout;
        loop {
            let found = host.exist_many(&answers)?;
            if found[0] {
                return Ok(());
            }
            if found[1] {
                let detail = self.reason(host, token).map(|reason| format!(": {reason}")).unwrap_or_default();
                return Err(Error::message(format!("{} failed on the TV{detail}", self.title)));
            }
            if Instant::now() >= deadline {
                let steps = self.steps(host, token);
                return Err(Error::message(format!("{} gave no answer within {} s. {steps}", self.title, timeout.as_secs())));
            }
            std::thread::sleep(poll);
        }
    }

    /// Tells how far the start of the app came, from the files that the .NET host and the app write.
    fn steps(&self, host: &dyn Host, token: &str) -> String {
        let prefix = format!("{}{token}.step.", self.prefix);
        let Ok(names) = host.list(SDK_TMP) else {
            return "The start steps are not readable".into();
        };
        let mut steps: Vec<&str> = names.iter().filter_map(|name| name.strip_prefix(&prefix)).collect();
        // The order of the start. An unknown step goes last.
        let order = ["dotnet", "mapped", "rust", "log", "error", "ended"];
        steps.sort_by_key(|step| {
            let kind = step.split('.').next().unwrap_or(step);
            (order.iter().position(|known| *known == kind).unwrap_or(order.len()), *step)
        });
        if steps.is_empty() { "No start step completed".into() } else { format!("Completed start steps: {}", steps.join(", ")) }
    }

    fn reason(&self, host: &dyn Host, token: &str) -> Option<String> {
        let prefix = format!("{}{token}.why.", self.prefix);
        let names = host.list(SDK_TMP).ok()?;
        let name = names.iter().find_map(|name| name.strip_prefix(&prefix))?;
        Some(name.replace('_', " ").trim().to_string())
    }
}

fn random_token() -> Result<String> {
    let mut bytes = [0u8; 16];
    OsRng.try_fill_bytes(&mut bytes).map_err(|error| Error::message(format!("cannot make a token: {error}")))?;
    Ok(hex::encode(bytes))
}
