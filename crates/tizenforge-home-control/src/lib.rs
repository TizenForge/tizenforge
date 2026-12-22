use serde::Serialize;
use std::ffi::{CStr, c_int};
use std::fmt;
use std::fs;
use tizenforge_app::{ABI, Host};
use tizenforge_packages::HomeApp;
use tizenforge_system::Vconf;

const HOME_KEY: &str = "db/appfw/home_appid";
const STARTUP_KEY: &str = "db/appfw/startup_appid";
const AUTO_KEY: &str = "db/menu/smart_hub/ontvsetting/auto_start";
const COLD_BOOT_KEY: &str = "db/appfw/is_root_cold_boot";
const COLD_BOOT_LATE: i32 = 2;

#[derive(Debug)]
enum Failure {
    Tizen(tizenforge_app::Error),
    Message(String),
    Io(std::io::Error),
    Json(serde_json::Error),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Failure::Tizen(error) => error.fmt(f),
            Failure::Message(text) => f.write_str(text),
            Failure::Io(error) => error.fmt(f),
            Failure::Json(error) => error.fmt(f),
        }
    }
}

impl From<tizenforge_app::Error> for Failure {
    fn from(error: tizenforge_app::Error) -> Failure {
        Failure::Tizen(error)
    }
}

impl From<std::io::Error> for Failure {
    fn from(error: std::io::Error) -> Failure {
        Failure::Io(error)
    }
}

impl From<serde_json::Error> for Failure {
    fn from(error: serde_json::Error) -> Failure {
        Failure::Json(error)
    }
}

type Result<T> = std::result::Result<T, Failure>;

fn message(text: impl Into<String>) -> Failure {
    Failure::Message(text.into())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct HomeState {
    home: String,
    autostart: i32,
    startup_appid: Option<String>,
    cold_boot: Option<i32>,
}

#[derive(Debug, PartialEq, Eq)]
struct Previous {
    home: String,
    home_appid: String,
    autostart: i32,
    cold_boot: Option<i32>,
}

fn required_string(key: &str) -> Result<String> {
    Vconf::get::<String>(key)?.ok_or_else(|| message(format!("cannot read {key}")))
}

fn required_int(key: &str) -> Result<i32> {
    Vconf::get::<i32>(key)?.ok_or_else(|| message(format!("cannot read {key}")))
}

fn expected_autostart(target: &str) -> i32 {
    i32::from(target != HomeApp::SAMSUNG)
}

fn read_state() -> Result<HomeState> {
    Ok(HomeState {
        home: HomeApp::current()?,
        autostart: required_int(AUTO_KEY)?,
        startup_appid: Vconf::get::<String>(STARTUP_KEY)?,
        cold_boot: Vconf::get::<i32>(COLD_BOOT_KEY)?,
    })
}

fn capture() -> Result<Previous> {
    Ok(Previous {
        home: HomeApp::current()?,
        home_appid: required_string(HOME_KEY)?,
        autostart: required_int(AUTO_KEY)?,
        cold_boot: Vconf::get::<i32>(COLD_BOOT_KEY)?,
    })
}

fn restore(previous: &Previous) -> Result<()> {
    HomeApp::set_operation(&previous.home)?;
    Vconf::set(HOME_KEY, previous.home_appid.as_str())?;
    Vconf::set(AUTO_KEY, previous.autostart)?;
    if let Some(value) = previous.cold_boot {
        Vconf::set(COLD_BOOT_KEY, value)?;
    }
    Ok(())
}

fn check_set(target: &str) -> Result<()> {
    let home_appid = required_string(HOME_KEY)?;
    if home_appid != target {
        return Err(message(format!("the home key is {home_appid} after the change to {target}")));
    }
    let autostart = required_int(AUTO_KEY)?;
    if autostart != expected_autostart(target) {
        return Err(message(format!("autostart is {autostart} after the change to {target}")));
    }
    if target != HomeApp::SAMSUNG {
        let cold_boot = required_int(COLD_BOOT_KEY)?;
        if cold_boot != COLD_BOOT_LATE {
            return Err(message(format!("the cold boot key is {cold_boot} after the change to {target}")));
        }
    }
    Ok(())
}

fn set_home_app(target: &str) -> Result<HomeState> {
    let before = capture()?;
    let result = (|| -> Result<HomeState> {
        HomeApp::set(target)?;
        check_set(target)?;
        read_state()
    })();
    match result {
        Ok(state) => Ok(state),
        Err(error) => {
            if capture().is_ok_and(|now| now == before) {
                return Err(error);
            }
            match restore(&before) {
                Ok(()) => Err(error),
                Err(rollback) => Err(message(format!("{error}; the rollback failed: {rollback}"))),
            }
        }
    }
}

fn run(args: &[String]) -> Result<HomeState> {
    // SAFETY: getuid takes no arguments and always succeeds.
    if unsafe { libc::getuid() } != 901 {
        return Err(message("run as the SDK user 901"));
    }
    match args.get(1).map(String::as_str) {
        Some("get") if args.len() == 2 => read_state(),
        Some("set") if args.len() == 3 => set_home_app(&args[2]),
        _ => Err(message("unknown command")),
    }
}

unsafe fn host_arguments(host: &Host) -> Vec<String> {
    let mut arguments = Vec::new();
    if !host.argv.is_null() && host.argc > 0 {
        let entries = unsafe { std::slice::from_raw_parts(host.argv, host.argc as usize) };
        for &entry in entries {
            if !entry.is_null() {
                arguments.push(unsafe { CStr::from_ptr(entry) }.to_string_lossy().into_owned());
            }
        }
    }
    if !arguments.is_empty() {
        arguments.remove(0);
    }
    arguments
}

fn run_main(args: &[String]) -> c_int {
    if args.len() < 2 {
        eprintln!("use: OUT get | OUT set APP");
        return 2;
    }
    let result = run(args);
    let response = match &result {
        Ok(state) => serde_json::to_string(&serde_json::json!({ "ok": true, "state": state })),
        Err(error) => serde_json::to_string(&serde_json::json!({ "ok": false, "error": error.to_string() })),
    };
    let text = match response {
        Ok(text) => text,
        Err(error) => {
            eprintln!("{error}");
            return 1;
        }
    };
    if let Err(error) = fs::write(&args[0], text) {
        eprintln!("{error}");
        return 1;
    }
    if result.is_ok() { 0 } else { 1 }
}

/// # Safety
/// `host` must point to a valid [`Host`] whose pointers are valid until the call returns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tizenforge_app_main(host: *const Host) -> c_int {
    if host.is_null() {
        eprintln!("tizenforge-home-control received no host");
        return 1;
    }
    let host = unsafe { &*host };
    if host.abi != ABI {
        eprintln!("the loader has interface {}, the crate has {ABI}", host.abi);
        return 1;
    }
    let args = unsafe { host_arguments(host) };
    run_main(&args)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    #[test]
    fn the_state_has_the_expected_field_names() {
        let state = HomeState {
            home: "org.example.home".to_string(),
            autostart: 1,
            startup_appid: Some("org.example.home".to_string()),
            cold_boot: Some(2),
        };
        let value = serde_json::to_value(&state).unwrap();
        assert_eq!(value["home"], "org.example.home");
        assert_eq!(value["autostart"], 1);
        assert_eq!(value["startup_appid"], "org.example.home");
        assert_eq!(value["cold_boot"], 2);
    }

    #[test]
    fn samsung_home_disables_autostart() {
        assert_eq!(expected_autostart(HomeApp::SAMSUNG), 0);
        assert_eq!(expected_autostart("org.example.home"), 1);
    }

    #[test]
    fn the_host_arguments_skip_the_program_name() {
        let arg0 = CString::new("dotnet").unwrap();
        let arg1 = CString::new("/tmp/out.json").unwrap();
        let arg2 = CString::new("get").unwrap();
        let argv = [arg0.as_ptr(), arg1.as_ptr(), arg2.as_ptr()];
        let host = Host {
            abi: ABI,
            argc: 3,
            argv: argv.as_ptr(),
            data_dir: std::ptr::null(),
            app_dir: std::ptr::null(),
            package: std::ptr::null(),
        };
        let args = unsafe { host_arguments(&host) };
        assert_eq!(args, ["/tmp/out.json".to_string(), "get".to_string()]);
    }
}
