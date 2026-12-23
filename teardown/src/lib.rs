//! A small TizenForge app for `tizenforge teardown` on a TV without root. The teardown installs it through SDB.
//!
//! The app runs as the owner user. It makes Samsung Home the start app again and deletes the files of tizenforge.
//! It reads a request file from the SDK staging folder, and it answers with the names of files, because SDB cannot
//! read file content on newer firmware.

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::time::{Duration, Instant};
use tizenforge_app::Application;
use tizenforge_packages::HomeApp;

tizenforge_app::app_main!(main);

const STAGING_DIR: &str = "/home/owner/share/tmp/sdk_tools";
const REQUEST_NAME: &str = "tizenforge-teardown.request";
const RESULT_PREFIX: &str = "tizenforge-teardown.";
/// The files of tizenforge in the staging folder.
const STAGED: &[&str] = &["tizenforge-", ".tizenforge-"];
/// The PC confirms that it read the answer of `clean`, because the app deletes the answer too.
const CONFIRM_TIME: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    /// Makes Samsung Home the start app.
    Restore,
    /// Checks the start app and deletes the files of tizenforge.
    Clean,
}

fn main(_app: &Application) -> Result<(), Box<dyn std::error::Error>> {
    let directory = Path::new(STAGING_DIR);
    let path = directory.join(REQUEST_NAME);
    let Ok(text) = fs::read_to_string(&path) else {
        return Ok(());
    };
    let _ = fs::remove_file(&path);
    let Some((token, action)) = parse_request(&text) else {
        return Ok(());
    };
    remove(directory, &[RESULT_PREFIX]);
    let result = match action {
        Action::Restore => restore(),
        Action::Clean => check_home(),
    };
    if let Err(reason) = result {
        write_result(&directory.join(format!("{RESULT_PREFIX}{token}.why.{}", safe_name(&reason))))?;
        write_result(&directory.join(format!("{RESULT_PREFIX}{token}.failed")))?;
        return Ok(());
    }
    if action == Action::Clean {
        remove(directory, STAGED);
        remove(Path::new("/tmp"), &["tizenforge-shot-"]);
    }
    write_result(&directory.join(format!("{RESULT_PREFIX}{token}.ok")))?;
    if action == Action::Clean {
        let confirmed = directory.join(format!("{RESULT_PREFIX}{token}.read"));
        let deadline = Instant::now() + CONFIRM_TIME;
        while !confirmed.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(200));
        }
        remove(directory, STAGED);
    }
    Ok(())
}

fn restore() -> Result<(), String> {
    let samsung = HomeApp::SAMSUNG;
    let current = HomeApp::current().map_err(|error| error.to_string())?;
    if current != samsung {
        return Err(format!("the Home button opens {current}, and only root can change it"));
    }
    if !HomeApp::boots_to(samsung).map_err(|error| error.to_string())? {
        HomeApp::set_boot_keys(samsung).map_err(|error| error.to_string())?;
    }
    check_home()
}

fn check_home() -> Result<(), String> {
    match HomeApp::boots_to(HomeApp::SAMSUNG) {
        Ok(true) => Ok(()),
        Ok(false) => Err("the TV does not start with Samsung Home".into()),
        Err(error) => Err(error.to_string()),
    }
}

/// A request is a token of 32 lowercase hex digits and an action.
fn parse_request(text: &str) -> Option<(String, Action)> {
    let mut lines = text.lines();
    let token = lines.next()?.trim();
    if token.len() != 32 || !token.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    let action = match lines.next()?.trim() {
        "restore" => Action::Restore,
        "clean" => Action::Clean,
        _ => return None,
    };
    lines.next().is_none().then(|| (token.to_string(), action))
}

fn safe_name(text: &str) -> String {
    let mut name = String::new();
    for byte in text.bytes().take(120) {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-') {
            name.push(byte as char);
        } else if !name.ends_with('_') {
            name.push('_');
        }
    }
    if name.is_empty() { "error".into() } else { name }
}

/// Removes the files and folders of a folder whose names start with one of the prefixes.
fn remove(directory: &Path, prefixes: &[&str]) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        if !entry.file_name().to_str().is_some_and(|name| prefixes.iter().any(|prefix| name.starts_with(prefix))) {
            continue;
        }
        let path = entry.path();
        // The file type does not follow a link, so a link to a folder is removed as a file.
        let _ = if entry.file_type().is_ok_and(|kind| kind.is_dir()) { fs::remove_dir_all(&path) } else { fs::remove_file(&path) };
    }
}

fn write_result(path: &Path) -> io::Result<()> {
    let pending = path.with_file_name(format!(".{}.pending", path.file_name().and_then(|name| name.to_str()).unwrap_or("result")));
    let _ = fs::remove_file(&pending);
    let mut file = fs::OpenOptions::new().write(true).create_new(true).mode(0o644).open(&pending)?;
    file.write_all(b"ok\n")?;
    file.sync_all()?;
    fs::rename(pending, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn a_request_has_a_token_and_one_action() {
        assert_eq!(parse_request(&format!("{TOKEN}\nrestore\n")), Some((TOKEN.to_string(), Action::Restore)));
        assert_eq!(parse_request(&format!("{TOKEN}\nclean\n")), Some((TOKEN.to_string(), Action::Clean)));
        for wrong in ["short\nclean\n".to_string(), format!("{TOKEN}\n"), format!("{TOKEN}\nother\n"), format!("{TOKEN}\nclean\nmore\n")] {
            assert_eq!(parse_request(&wrong), None, "{wrong}");
        }
    }

    #[test]
    fn a_reason_becomes_one_file_name_part() {
        assert_eq!(safe_name("the Home button opens a.b, and"), "the_Home_button_opens_a.b_and");
        assert_eq!(safe_name(""), "error");
        assert!(safe_name(&"a ".repeat(200)).len() <= 120);
    }

    #[test]
    fn only_the_files_of_tizenforge_go() {
        let folder = std::env::temp_dir().join(format!("tf-teardown-{}", std::process::id()));
        fs::create_dir_all(folder.join("tizenforge-system-home/inner")).unwrap();
        for name in ["tizenforge-bootstrap.pub", ".tizenforge-push.1", "device_id", "other.tizenforge-x"] {
            fs::write(folder.join(name), "").unwrap();
        }
        remove(&folder, STAGED);
        let mut left: Vec<String> =
            fs::read_dir(&folder).unwrap().flatten().map(|entry| entry.file_name().into_string().unwrap()).collect();
        left.sort();
        assert_eq!(left, ["device_id", "other.tizenforge-x"]);
        fs::remove_dir_all(&folder).unwrap();
    }
}
