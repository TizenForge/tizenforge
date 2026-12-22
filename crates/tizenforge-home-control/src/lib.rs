use serde::Serialize;
use std::ffi::{CStr, CString, c_int};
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
const LOADERS: &[&str] = &["/lib/ld-linux.so.3", "/lib/ld-linux-armhf.so.3"];

struct LibraryCheck {
    library: &'static str,
    symbols: &'static [&'static str],
}

/// The system libraries of the TV and the functions that TizenForge calls in them.
const CHECK_LIBRARIES: &[LibraryCheck] = &[
    LibraryCheck { library: "libc.so.6", symbols: &["getuid", "sigaction", "epoll_create1", "write", "open"] },
    LibraryCheck { library: "libm.so.6", symbols: &["cos", "sqrt"] },
    LibraryCheck { library: "libdl.so.2", symbols: &["dlopen", "dlsym", "dlclose", "dlerror"] },
    LibraryCheck { library: "libpthread.so.0", symbols: &["pthread_create", "pthread_join", "pthread_mutex_init"] },
    LibraryCheck {
        library: "libglib-2.0.so.0",
        symbols: &[
            "g_variant_new_int32",
            "g_variant_new_uint32",
            "g_variant_new_boolean",
            "g_variant_new_string",
            "g_variant_new_tuple",
            "g_variant_get_type_string",
            "g_variant_get_int32",
            "g_variant_get_uint32",
            "g_variant_get_boolean",
            "g_variant_get_string",
            "g_variant_get_data",
            "g_variant_get_size",
            "g_variant_n_children",
            "g_variant_get_child_value",
            "g_variant_unref",
            "g_error_free",
        ],
    },
    LibraryCheck {
        library: "libgio-2.0.so.0",
        symbols: &[
            "g_bus_get_sync",
            "g_dbus_connection_call_sync",
            "g_dbus_connection_signal_subscribe",
            "g_dbus_connection_signal_unsubscribe",
        ],
    },
    LibraryCheck { library: "libgobject-2.0.so.0", symbols: &["g_object_unref"] },
    LibraryCheck {
        library: "libvconf.so.0",
        symbols: &[
            "vconf_get_str",
            "vconf_set_str",
            "vconf_get_int",
            "vconf_set_int",
            "vconf_get_bool",
            "vconf_set_bool",
            "vconf_get",
            "vconf_keylist_new",
            "vconf_keylist_free",
            "vconf_notify_key_changed",
            "vconf_ignore_key_changed",
            "vconf_sync_key",
        ],
    },
    LibraryCheck {
        library: "libpkgmgr-info.so.0",
        symbols: &[
            "pkgmgrinfo_pkginfo_get_pkginfo",
            "pkgmgrinfo_pkginfo_get_pkgid",
            "pkgmgrinfo_appinfo_get_appid",
            "pkgmgrinfo_appinfo_get_appinfo",
            "pkgmgrinfo_appinfo_foreach_metadata",
            "pkgmgrinfo_appinfo_filter_create",
            "pkgmgrinfo_appinfo_filter_destroy",
            "pkgmgrinfo_appinfo_filter_add_bool",
            "pkgmgrinfo_appinfo_filter_foreach_appinfo",
            "pkgmgrinfo_appinfo_is_autorestart",
        ],
    },
    LibraryCheck { library: "libcapi-appfw-application.so.0", symbols: &["app_main", "ui_app_main", "app_efl_main"] },
    LibraryCheck {
        library: "libcapi-appfw-app-control.so.0",
        symbols: &[
            "app_control_create",
            "app_control_destroy",
            "app_control_set_operation",
            "app_control_set_uri",
            "app_control_set_mime",
            "app_control_set_category",
            "app_control_set_app_id",
            "app_control_set_launch_mode",
            "app_control_add_extra_data",
            "app_control_send_launch_request",
            "app_control_send_launch_request_async",
            "app_control_foreach_app_matched",
            "app_control_to_bundle",
            "app_control_create_event",
            "app_control_reply_to_launch_request",
            "app_control_enable_app_started_result_event",
        ],
    },
    LibraryCheck {
        library: "libcapi-appfw-app-manager.so.0",
        symbols: &[
            "app_manager_foreach_app_info",
            "app_manager_get_app_info",
            "app_info_destroy",
            "app_manager_is_running",
            "app_manager_foreach_app_context",
            "app_manager_foreach_running_app_context",
            "app_manager_get_app_context",
            "app_context_destroy",
            "app_manager_request_terminate_bg_app",
            "app_manager_get_app_id",
            "app_manager_get_shared_data_path",
            "app_manager_set_app_context_event_cb",
            "app_manager_event_create",
            "app_manager_event_set_status",
            "app_manager_event_destroy",
        ],
    },
    LibraryCheck {
        library: "libEGL.so.1",
        symbols: &[
            "eglGetDisplay",
            "eglInitialize",
            "eglBindAPI",
            "eglChooseConfig",
            "eglCreateContext",
            "eglCreateWindowSurface",
            "eglMakeCurrent",
            "eglSwapInterval",
            "eglSwapBuffers",
            "eglDestroySurface",
            "eglDestroyContext",
            "eglTerminate",
            "eglGetError",
            "eglGetProcAddress",
            "eglGetCurrentDisplay",
            "eglGetCurrentContext",
        ],
    },
    LibraryCheck { library: "libGLESv2.so.2", symbols: &["glGetString", "glClear", "glViewport", "glClearColor", "glReadPixels"] },
    LibraryCheck {
        library: "libwayland-client.so.0",
        symbols: &[
            "wl_display_connect",
            "wl_display_disconnect",
            "wl_display_dispatch",
            "wl_display_roundtrip",
            "wl_proxy_add_listener",
            "wl_display_dispatch_queue_pending",
            "wl_proxy_marshal",
            "wl_display_create_queue",
            "wl_proxy_set_queue",
            "wl_event_queue_destroy",
        ],
    },
    LibraryCheck {
        library: "libtbm.so.1",
        symbols: &[
            "tbm_surface_queue_can_dequeue",
            "tbm_surface_queue_dequeue",
            "tbm_surface_queue_enqueue",
            "tbm_surface_queue_acquire",
            "tbm_surface_queue_release",
            "tbm_surface_queue_cancel_dequeue",
            "tbm_surface_queue_destroy",
            "tbm_surface_internal_ref",
            "tbm_surface_internal_unref",
            "tbm_surface_internal_get_bo",
            "tbm_bo_get_flags",
            "tbm_surface_get_width",
            "tbm_surface_get_height",
            "tbm_surface_get_format",
        ],
    },
    LibraryCheck {
        library: "libwayland-tbm-client.so.0",
        symbols: &[
            "wayland_tbm_client_init",
            "wayland_tbm_client_deinit",
            "wayland_tbm_client_create_buffer",
            "wayland_tbm_client_destroy_buffer",
            "wayland_tbm_client_set_event_queue",
            "wayland_tbm_client_create_surface_queue",
        ],
    },
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct CheckState {
    libraries: usize,
    symbols: usize,
}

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

fn check_libraries() -> Result<CheckState> {
    if !LOADERS.iter().any(|path| fs::metadata(path).is_ok()) {
        return Err(message("cannot find /lib/ld-linux.so.3"));
    }
    let mut problems = Vec::new();
    let mut symbols = 0;
    for check in CHECK_LIBRARIES {
        let Ok(name) = CString::new(check.library) else {
            problems.push(format!("invalid library name {}", check.library));
            continue;
        };
        // SAFETY: `name` is a valid C string. The system libraries run no initializer with preconditions.
        let handle = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_GLOBAL) };
        if handle.is_null() {
            // SAFETY: dlerror reports the last loader error and can return null.
            let error = unsafe { libc::dlerror() };
            // SAFETY: the error string is valid until the next loader call.
            let reason = if error.is_null() { String::new() } else { unsafe { CStr::from_ptr(error) }.to_string_lossy().into_owned() };
            problems.push(format!("{}: {reason}", check.library));
            continue;
        }
        for symbol in check.symbols {
            let Ok(name) = CString::new(*symbol) else {
                problems.push(format!("invalid symbol name {symbol}"));
                continue;
            };
            // SAFETY: the handle is open, and `name` is a valid C string.
            if unsafe { libc::dlsym(handle, name.as_ptr()) }.is_null() {
                problems.push(format!("{} has no {symbol}", check.library));
            } else {
                symbols += 1;
            }
        }
    }
    if problems.is_empty() { Ok(CheckState { libraries: CHECK_LIBRARIES.len() + 1, symbols }) } else { Err(message(problems.join("; "))) }
}

fn run(args: &[String]) -> Result<serde_json::Value> {
    // SAFETY: getuid takes no arguments and always succeeds.
    if unsafe { libc::getuid() } != 901 {
        return Err(message("run as the SDK user 901"));
    }
    match args.get(1).map(String::as_str) {
        Some("get") if args.len() == 2 => Ok(serde_json::to_value(read_state()?)?),
        Some("set") if args.len() == 3 => Ok(serde_json::to_value(set_home_app(&args[2])?)?),
        Some("check") if args.len() == 2 => Ok(serde_json::to_value(check_libraries()?)?),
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
    fn the_library_check_list_has_unique_libraries_and_symbols() {
        let mut names = std::collections::BTreeSet::new();
        for check in CHECK_LIBRARIES {
            assert!(names.insert(check.library), "duplicate {}", check.library);
            assert!(!check.symbols.is_empty(), "{} has no symbols", check.library);
        }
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
