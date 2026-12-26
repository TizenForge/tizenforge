//! A development app that restarts the TV for the tests of setup and teardown. It is not part of a release.
//!
//! The package has two services. The first one starts with root and waits. It keeps root after a teardown, because a
//! running process does not lose its user. SDB can start the second one without root, and it writes the request.

use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Duration;
use tizenforge_app::Application;

tizenforge_app::app_main!(main);

/// The app that SDB starts to ask for the restart.
const ASK_SUFFIX: &str = ".now";
const POLL: Duration = Duration::from_secs(1);

fn main(app: &Application) -> Result<(), Box<dyn std::error::Error>> {
    let request = app.directory_info().data.join("request");
    if app.application_id().ends_with(ASK_SUFFIX) {
        fs::write(&request, "")?;
        return Ok(());
    }
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } != 0 {
        return Err("the restart service has no root, so it cannot restart the TV".into());
    }
    // A request from before the start must not restart the TV again.
    take(&request);
    log::info!("restart: ready");
    while !app.stopped() {
        app.wait(POLL)?;
        if take(&request) {
            log::info!("restart: the TV restarts now");
            let status = Command::new("reboot").status()?;
            log::info!("restart: reboot ended with {status}");
        }
    }
    log::info!("restart: the TV stopped the service");
    Ok(())
}

/// Removes the request. True when there was one, and only when it is gone, so that one request gives one restart.
fn take(request: &Path) -> bool {
    fs::remove_file(request).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_counts_once() {
        let path = std::env::temp_dir().join(format!("tf-restart-{}", std::process::id()));
        assert!(!take(&path));
        fs::write(&path, "").unwrap();
        assert!(take(&path));
        assert!(!take(&path));
    }
}
