//! A small TizenForge app that the setup check installs through SDB.
//!
//! The app reads a request file from the SDK staging folder, opens the TV libraries and
//! looks up the requested functions. It writes one result file for the request token.

use std::ffi::{CStr, CString};
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use tizenforge_app::Application;

tizenforge_app::app_main!(main);

const STAGING_DIR: &str = "/home/owner/share/tmp/sdk_tools";
const REQUEST_NAME: &str = "tizenforge-probe.request";
const RESULT_PREFIX: &str = "tizenforge-probe.";
const LOADERS: &[&str] = &["/lib/ld-linux.so.3", "/lib/ld-linux-armhf.so.3"];

fn main(_app: &Application) -> Result<(), Box<dyn std::error::Error>> {
    let directory = Path::new(STAGING_DIR);
    let path = directory.join(REQUEST_NAME);
    let Ok(text) = fs::read_to_string(&path) else {
        return Ok(());
    };
    let _ = fs::remove_file(&path);
    let Some((token, checks)) = parse_request(&text) else {
        return Ok(());
    };
    clean_results(directory);
    if let Err(reason) = check_libraries(&checks) {
        write_result(&directory.join(format!("{RESULT_PREFIX}{token}.why.{}", safe_name(&reason))))?;
        write_result(&directory.join(format!("{RESULT_PREFIX}{token}.failed")))?;
        return Ok(());
    }
    write_result(&directory.join(format!("{RESULT_PREFIX}{token}.ok")))?;
    Ok(())
}

/// A token is 32 lowercase hex digits.
fn valid_token(token: &str) -> bool {
    token.len() == 32 && token.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'+' | b'-'))
}

/// Reads the token and the pairs of a library and its function names.
fn parse_request(text: &str) -> Option<(String, Vec<(String, Vec<String>)>)> {
    let mut lines = text.lines();
    let token = lines.next()?.trim();
    if !valid_token(token) {
        return None;
    }
    let mut checks = Vec::new();
    for line in lines {
        let mut parts = line.split_whitespace();
        let library = parts.next()?;
        if !valid_name(library) {
            return None;
        }
        let symbols: Vec<String> = parts.map(str::to_string).collect();
        if symbols.is_empty() || symbols.iter().any(|symbol| !valid_name(symbol)) {
            return None;
        }
        checks.push((library.to_string(), symbols));
    }
    (!checks.is_empty()).then(|| (token.to_string(), checks))
}

fn safe_name(text: &str) -> String {
    let mut name = String::new();
    for byte in text.bytes() {
        if name.len() >= 120 {
            break;
        }
        if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-') {
            name.push(byte as char);
        } else if !name.ends_with('_') {
            name.push('_');
        }
    }
    if name.is_empty() { "error".into() } else { name }
}

fn clean_results(directory: &Path) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name.to_str().is_some_and(|name| name.starts_with(RESULT_PREFIX)) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn write_result(path: &Path) -> io::Result<()> {
    let pending: PathBuf = path.with_file_name(format!(
        ".{}.pending",
        path.file_name().and_then(|name| name.to_str()).unwrap_or("result")
    ));
    let _ = fs::remove_file(&pending);
    let mut file = fs::OpenOptions::new().write(true).create_new(true).mode(0o644).open(&pending)?;
    file.write_all(b"ok\n")?;
    file.sync_all()?;
    fs::rename(pending, path)
}

fn check_libraries(checks: &[(String, Vec<String>)]) -> Result<(), String> {
    if !LOADERS.iter().any(|path| fs::metadata(path).is_ok()) {
        return Err("cannot find /lib/ld-linux.so.3".into());
    }
    for (library, symbols) in checks {
        let name = CString::new(library.as_str()).map_err(|_| format!("invalid library name {library}"))?;
        // SAFETY: `name` is a C string. The TV libraries have no initializer with a precondition.
        let handle = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_GLOBAL) };
        if handle.is_null() {
            // SAFETY: dlerror returns the last loader error or null.
            let error = unsafe { libc::dlerror() };
            // SAFETY: the error text stays valid until the next loader call.
            let reason = if error.is_null() { String::new() } else { unsafe { CStr::from_ptr(error) }.to_string_lossy().into_owned() };
            return Err(format!("{library}: {reason}"));
        }
        for symbol in symbols {
            let name = CString::new(symbol.as_str()).map_err(|_| format!("invalid symbol name {symbol}"))?;
            // SAFETY: the handle is open and `name` is a C string.
            if unsafe { libc::dlsym(handle, name.as_ptr()) }.is_null() {
                return Err(format!("{library} has no {symbol}"));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn a_request_has_a_token_and_library_lines() {
        let text = format!("{TOKEN}\nlibc.so.6 getuid open\nlibm.so.6 cos\n");
        let (token, checks) = parse_request(&text).unwrap();
        assert_eq!(token, TOKEN);
        assert_eq!(checks.len(), 2);
        assert_eq!(checks[0], ("libc.so.6".to_string(), vec!["getuid".to_string(), "open".to_string()]));
        assert!(parse_request("short\nlibc.so.6 getuid\n").is_none());
        assert!(parse_request(&format!("{TOKEN}\nlibc.so.6\n")).is_none());
        assert!(parse_request(&format!("{TOKEN}\n../libc.so.6 getuid\n")).is_none());
        assert!(parse_request(&format!("{TOKEN}\n")).is_none());
    }

    #[test]
    fn a_reason_becomes_one_file_name_part() {
        assert_eq!(safe_name("libc.so.6: cannot open shared object"), "libc.so.6_cannot_open_shared_object");
        assert_eq!(safe_name("a/b;c"), "a_b_c");
        assert_eq!(safe_name(""), "error");
        assert!(safe_name(&"a ".repeat(200)).len() <= 120);
    }
}
