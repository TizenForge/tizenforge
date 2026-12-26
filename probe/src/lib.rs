//! A small TizenForge app that setup and the check install through SDB.
//!
//! The app reads a request file from the SDK staging folder, opens the TV libraries and
//! looks up the requested functions. It also reports TV facts that SDB cannot read. It
//! writes one result file for the request token.

use std::ffi::{CStr, CString};
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use tizenforge_app::Application;

tizenforge_app::app_main!(main);

const STAGING_DIR: &str = "/home/owner/share/tmp/sdk_tools";
const REQUEST_NAME: &str = "tizenforge-probe.request";
const RESULT_PREFIX: &str = "tizenforge-probe.";
const LOADERS: &[&str] = &["/lib/ld-linux.so.3", "/lib/ld-linux-armhf.so.3"];
const CLOCK_LIMIT: u64 = 24 * 60 * 60;
const CORERUN: &str = "/usr/share/dotnet.tizen/netcoreapp/corerun";
const DOTNET_FALLBACK: &str = "/usr/share/dotnet.tizen/netcoreapp";
const RUNTIME_BASES: [&str; 3] = [DOTNET_FALLBACK, "/usr/share/dotnet/shared/Microsoft.NETCore.App", "/usr/share/dotnet.tizen"];
const DOTNET: &str = "/usr/bin/dotnet";
const PRD_INFO: &str = "/etc/prd_info.ini";
const OS_RELEASE: &str = "/etc/os-release";
const WAYLAND_SOCKET: &str = "/run/wayland-0";
const OPT_USR: &str = "/opt/usr";

#[derive(Debug, PartialEq, Eq)]
struct Request {
    token: String,
    checks: Vec<(String, Vec<String>)>,
    firmware: bool,
    runtime: bool,
    wayland: bool,
    space: bool,
    clock: Option<u64>,
    screen: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RuntimeState {
    Supported,
    /// It starts apps, but not the Home helper.
    Old,
    Missing,
    Unavailable,
}

fn main(_app: &Application) -> Result<(), Box<dyn std::error::Error>> {
    let directory = Path::new(STAGING_DIR);
    let path = directory.join(REQUEST_NAME);
    let Ok(text) = fs::read_to_string(&path) else {
        return Ok(());
    };
    let _ = fs::remove_file(&path);
    let Some(request) = parse_request(&text) else {
        return Ok(());
    };
    clean_results(directory, &request.token);
    write_marker(directory, &request.token, &format!("step.rust.{}", if code_is_file() { "file" } else { "copy" }))?;
    if request.firmware {
        write_marker(directory, &request.token, &firmware_marker())?;
    }
    if request.runtime {
        write_marker(directory, &request.token, &runtime_marker())?;
    }
    if request.wayland {
        write_marker(directory, &request.token, &wayland_marker())?;
    }
    if request.space {
        write_marker(directory, &request.token, &space_marker())?;
    }
    if let Some(now) = request.clock {
        write_marker(directory, &request.token, &clock_marker(now))?;
    }
    if request.screen {
        write_marker(directory, &request.token, &screen_marker())?;
    }
    if let Err(reason) = check_libraries(&request.checks) {
        write_marker(directory, &request.token, &format!("why.{}", safe_name(&reason)))?;
        write_marker(directory, &request.token, "failed")?;
        return Ok(());
    }
    write_marker(directory, &request.token, "ok")?;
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

/// Reads the token, the library lines and the optional directives.
fn parse_request(text: &str) -> Option<Request> {
    let mut lines = text.lines();
    let token = lines.next()?.trim();
    if !valid_token(token) {
        return None;
    }
    let mut request = Request {
        token: token.to_string(),
        checks: Vec::new(),
        firmware: false,
        runtime: false,
        wayland: false,
        space: false,
        clock: None,
        screen: false,
    };
    for line in lines {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        match line {
            "firmware" => request.firmware = true,
            "runtime" => request.runtime = true,
            "wayland" => request.wayland = true,
            "space" => request.space = true,
            "screen" => request.screen = true,
            _ if line.starts_with("clock ") => {
                request.clock = Some(line.strip_prefix("clock ").and_then(|value| value.trim().parse::<u64>().ok())?);
            }
            _ => {
                let mut parts = line.split_whitespace();
                let library = parts.next()?;
                if !valid_name(library) {
                    return None;
                }
                let symbols: Vec<String> = parts.map(str::to_string).collect();
                if symbols.is_empty() || symbols.iter().any(|symbol| !valid_name(symbol)) {
                    return None;
                }
                request.checks.push((library.to_string(), symbols));
            }
        }
    }
    (!request.checks.is_empty()).then_some(request)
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

fn hex_encode(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        text.push(DIGITS[(byte >> 4) as usize] as char);
        text.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    text
}

/// True if the code of this library is a mapping of its file, and false if the loader copied it into anonymous memory.
fn code_is_file() -> bool {
    let maps = fs::read_to_string("/proc/self/maps").unwrap_or_default();
    has_file(&maps, code_is_file as *const () as usize)
}

fn has_file(maps: &str, address: usize) -> bool {
    maps.lines().any(|line| {
        let mut fields = line.split_whitespace();
        let range = fields.next().and_then(|range| range.split_once('-'));
        let limits = range.and_then(|(start, end)| Some((usize::from_str_radix(start, 16).ok()?, usize::from_str_radix(end, 16).ok()?)));
        limits.is_some_and(|(start, end)| (start..end).contains(&address)) && fields.nth(4).is_some_and(|path| path.starts_with('/'))
    })
}

/// Keeps the steps that the .NET host wrote for this request.
fn clean_results(directory: &Path, token: &str) {
    let steps = format!("{RESULT_PREFIX}{token}.step.");
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name.to_str().is_some_and(|name| name.starts_with(RESULT_PREFIX) && !name.starts_with(&steps)) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn write_marker(directory: &Path, token: &str, suffix: &str) -> io::Result<()> {
    write_result(&directory.join(format!("{RESULT_PREFIX}{token}.{suffix}")))
}

fn write_result(path: &Path) -> io::Result<()> {
    let pending: PathBuf = path.with_file_name(format!(".{}.pending", path.file_name().and_then(|name| name.to_str()).unwrap_or("result")));
    let _ = fs::remove_file(&pending);
    let mut file = fs::OpenOptions::new().write(true).create_new(true).mode(0o644).open(&pending)?;
    file.write_all(b"ok\n")?;
    file.sync_all()?;
    fs::rename(pending, path)
}

fn field(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let (name, value) = line.split_once('=')?;
        (name.trim() == key).then(|| value.trim().trim_end_matches(';').trim_matches('"').trim().to_string())
    })
}

fn date_from_text(text: &str) -> Option<String> {
    let digits: String = text.chars().filter(char::is_ascii_digit).collect();
    digits.as_bytes().windows(8).find_map(|window| date_from_digits(std::str::from_utf8(window).ok()?))
}

fn date_from_digits(digits: &str) -> Option<String> {
    let year: u32 = digits[0..4].parse().ok()?;
    let month: u32 = digits[4..6].parse().ok()?;
    let day: u32 = digits[6..8].parse().ok()?;
    ((1990..=2100).contains(&year) && (1..=12).contains(&month) && (1..=31).contains(&day))
        .then(|| format!("{year:04}-{month:02}-{day:02}"))
}

fn firmware_marker() -> String {
    let prd = fs::read_to_string(PRD_INFO);
    let os = fs::read_to_string(OS_RELEASE);
    if prd.is_err() && os.is_err() {
        return "firmware.unavailable".into();
    }
    let prd = prd.unwrap_or_default();
    let os = os.unwrap_or_default();
    let model = field(&prd, "Model").or_else(|| field(&os, "Model")).unwrap_or_default();
    let tizen = field(&os, "VERSION_ID").unwrap_or_default();
    let firmware = field(&prd, "Version").unwrap_or_default();
    let build = field(&prd, "Date")
        .and_then(|value| date_from_text(&value))
        .or_else(|| field(&prd, "Build").and_then(|value| date_from_text(&value)))
        .or_else(|| field(&os, "BUILD_ID").and_then(|value| date_from_text(&value)))
        .unwrap_or_default();
    format!("firmware.{}", hex_encode(format!("{model}\x1f{tizen}\x1f{firmware}\x1f{build}").as_bytes()))
}

fn parse_apphost_version(text: &str) -> Option<(u32, u32)> {
    let mut parts = text.split('.');
    let (major, minor, patch, rest) = (parts.next()?, parts.next()?, parts.next()?, parts.next());
    if rest.is_some() {
        return None;
    }
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    if !digits(major) || !digits(minor) || !digits(patch) {
        return None;
    }
    Some((major.parse().ok()?, minor.parse().ok()?))
}

/// The Home helper of the root setup is a program for .NET Core 3.1 or .NET 6. An app needs only .NET Standard 2.0.
fn runs_home_helper(major: u32, minor: u32) -> bool {
    (major, minor) == (3, 1) || major >= 6
}

fn runtime_state() -> RuntimeState {
    if let Ok(metadata) = fs::metadata(CORERUN)
        && metadata.is_file()
        && metadata.permissions().mode() & 0o111 != 0
    {
        return RuntimeState::Supported;
    }
    for base in RUNTIME_BASES {
        if let Some((major, minor)) = runtime_version(base) {
            return if runs_home_helper(major, minor) { RuntimeState::Supported } else { RuntimeState::Old };
        }
    }
    if fs::metadata(DOTNET).is_ok() { RuntimeState::Unavailable } else { RuntimeState::Missing }
}

fn runtime_version(base: &str) -> Option<(u32, u32)> {
    let base = Path::new(base);
    if let Ok(directory) = fs::canonicalize(base)
        && runtime_files(&directory)
        && let Some(name) = directory.file_name().and_then(|name| name.to_str())
    {
        return parse_apphost_version(name);
    }
    let mut best: Option<((u32, u32), PathBuf)> = None;
    for entry in fs::read_dir(base).ok()?.flatten() {
        let path = entry.path();
        if !runtime_files(&path) {
            continue;
        }
        let directory = fs::canonicalize(&path).unwrap_or(path);
        let Some(name) = directory.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let Some(version) = parse_apphost_version(name) else {
            continue;
        };
        match best.as_ref() {
            Some((current, _)) if version <= *current => {}
            _ => best = Some((version, directory)),
        }
    }
    best.map(|(version, _)| version)
}

fn runtime_files(directory: &Path) -> bool {
    directory.is_dir()
        && fs::metadata(directory.join("libcoreclr.so")).is_ok()
        && fs::metadata(directory.join("System.Private.CoreLib.dll")).is_ok()
}

fn runtime_marker() -> String {
    match runtime_state() {
        RuntimeState::Supported => "runtime.supported".into(),
        RuntimeState::Old => "runtime.old".into(),
        RuntimeState::Missing => "runtime.missing".into(),
        RuntimeState::Unavailable => "runtime.unavailable".into(),
    }
}

fn wayland_marker() -> String {
    match fs::metadata(WAYLAND_SOCKET) {
        Ok(_) => "wayland.yes".into(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => "wayland.no".into(),
        Err(_) => "wayland.unavailable".into(),
    }
}

fn space_marker() -> String {
    let Ok(path) = CString::new(OPT_USR) else {
        return "space.unavailable".into();
    };
    // SAFETY: a zeroed statvfs is a valid output buffer for statvfs.
    let mut stats: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `path` is a valid C string and `stats` is writable.
    if unsafe { libc::statvfs(path.as_ptr(), &mut stats) } == 0 {
        let bytes = (stats.f_bavail as u64).saturating_mul(stats.f_frsize as u64);
        format!("space.{bytes}")
    } else {
        "space.unavailable".into()
    }
}

fn clock_marker(pc: u64) -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|time| time.as_secs()).unwrap_or(0);
    if now.abs_diff(pc) <= CLOCK_LIMIT { "clock.ok".into() } else { "clock.bad".into() }
}

fn screen_state() -> Option<bool> {
    // SAFETY: the C strings and handle stay valid for the calls, and the symbol has the Tizen signature.
    unsafe {
        let library = CString::new("libvconf.so.0").ok()?;
        let handle = libc::dlopen(library.as_ptr(), libc::RTLD_NOW | libc::RTLD_GLOBAL);
        if handle.is_null() {
            return None;
        }
        let symbol = match CString::new("vconf_get_int") {
            Ok(symbol) => symbol,
            Err(_) => {
                libc::dlclose(handle);
                return None;
            }
        };
        let pointer = libc::dlsym(handle, symbol.as_ptr());
        if pointer.is_null() {
            libc::dlclose(handle);
            return None;
        }
        let function: unsafe extern "C" fn(*const libc::c_char, *mut libc::c_int) -> libc::c_int = std::mem::transmute(pointer);
        let key = CString::new("memory/pm/state").ok();
        let Some(key) = key else {
            libc::dlclose(handle);
            return None;
        };
        let mut value: libc::c_int = 0;
        let result = function(key.as_ptr(), &mut value);
        libc::dlclose(handle);
        if result == 0 { Some(value == 1) } else { None }
    }
}

fn screen_marker() -> String {
    match screen_state() {
        Some(true) => "screen.on".into(),
        Some(false) => "screen.off".into(),
        None => "screen.unavailable".into(),
    }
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
        let request = parse_request(&text).unwrap();
        assert_eq!(request.token, TOKEN);
        assert_eq!(request.checks.len(), 2);
        assert_eq!(request.checks[0], ("libc.so.6".to_string(), vec!["getuid".to_string(), "open".to_string()]));
        assert!(parse_request("short\nlibc.so.6 getuid\n").is_none());
        assert!(parse_request(&format!("{TOKEN}\nlibc.so.6\n")).is_none());
        assert!(parse_request(&format!("{TOKEN}\n../libc.so.6 getuid\n")).is_none());
        assert!(parse_request(&format!("{TOKEN}\n")).is_none());
    }

    #[test]
    fn a_request_carries_the_tv_facts() {
        let text = format!("{TOKEN}\nfirmware\nruntime\nwayland\nspace\nscreen\nclock 1700000000\nlibc.so.6 getuid\n");
        let request = parse_request(&text).unwrap();
        assert!(request.firmware && request.runtime && request.wayland && request.space && request.screen);
        assert_eq!(request.clock, Some(1_700_000_000));
        assert_eq!(request.checks.len(), 1);
        assert!(parse_request(&format!("{TOKEN}\nclock fast\nlibc.so.6 getuid\n")).is_none());
    }

    #[test]
    fn the_maps_tell_if_the_code_is_a_file() {
        let maps =
            "1000-2000 r-xp 00000000 b3:01 12 /opt/usr/lib.so\n2000-3000 r-xp 00000000 00:00 0 \n3000-4000 rw-p 00000000 00:00 0 [heap]\n";
        assert!(has_file(maps, 0x1fff));
        assert!(!has_file(maps, 0x2000));
        assert!(!has_file(maps, 0x3000));
        assert!(!has_file(maps, 0x4000));
    }

    #[test]
    fn a_reason_becomes_one_file_name_part() {
        assert_eq!(safe_name("libc.so.6: cannot open shared object"), "libc.so.6_cannot_open_shared_object");
        assert_eq!(safe_name("a/b;c"), "a_b_c");
        assert_eq!(safe_name(""), "error");
        assert!(safe_name(&"a ".repeat(200)).len() <= 120);
    }

    #[test]
    fn tv_facts_use_safe_file_names() {
        assert_eq!(hex_encode(b"test"), "74657374");
        assert_eq!(date_from_text("2026-11-13"), Some("2026-11-13".into()));
        assert_eq!(date_from_text("2026-11-13.2"), Some("2026-11-13".into()));
        assert_eq!(date_from_text("2026-11-13 13:02:00"), Some("2026-11-13".into()));
        assert_eq!(date_from_text("TIZEN-TRUNK2023-RELEASE_20261113.2"), Some("2026-11-13".into()));
        assert_eq!(date_from_text("T-PTMCDEUC-REL-202611131302"), Some("2026-11-13".into()));
        assert_eq!(date_from_text("x"), None);
        assert_eq!(parse_apphost_version("6.0.9"), Some((6, 0)));
        assert_eq!(parse_apphost_version("3.1.3"), Some((3, 1)));
        assert_eq!(parse_apphost_version("6.0"), None);
        assert!(runs_home_helper(3, 1) && runs_home_helper(6, 0) && runs_home_helper(8, 0));
        assert!(!runs_home_helper(2, 1) && !runs_home_helper(3, 0) && !runs_home_helper(5, 0));
        assert_eq!(clock_marker(0), "clock.bad");
        assert_eq!(clock_marker(SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()), "clock.ok");
    }
}
