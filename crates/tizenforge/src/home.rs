use crate::error::{Error, Result};
use crate::install::Confirm;
use crate::paths::{APPS_RW, HOME_HELPER_DIR, ROOT_HELPER_DIR};
use crate::session::{Host, quote as q};
use rand_core::{OsRng, RngCore};
use serde_json::Value;
use tizenforge_root_core::bootstrap::Runtime;

fn split_exit_marker(output: &str) -> (String, Option<i32>) {
    let mut body = String::new();
    let mut code = None;
    for line in output.lines() {
        if let Some(value) = line.strip_prefix("__tizenforge_exit:") {
            code = value.trim().parse::<i32>().ok();
        } else {
            body.push_str(line);
            body.push('\n');
        }
    }
    (body, code)
}

pub(crate) fn detect_runtime(host: &dyn Host) -> Result<Runtime> {
    let corerun = host.read("if [ -x /usr/share/dotnet.tizen/netcoreapp/corerun ]; then echo yes; else echo no; fi")?;
    if corerun.trim() == "yes" {
        return Ok(Runtime::Net6);
    }
    let probe = host.read(crate::runtime::LIST_PROBE)?;
    let (body, code) = split_exit_marker(&probe);
    if code == Some(0) {
        return crate::runtime::parse_listing(&body)
            .ok_or_else(|| Error::message("the TV has no supported .NET runtime for the Home helper"));
    }
    let missing = code == Some(127) || body.contains("not found");
    if !missing && (code != Some(255) || !body.contains(crate::runtime::LIST_FAILURE)) {
        return Err(Error::message("cannot determine the .NET runtime on the TV: dotnet --list-runtimes failed"));
    }
    let probe = host.read(crate::runtime::FALLBACK_PROBE)?;
    if let Some(runtime) = crate::runtime::parse_fallback(&probe) {
        return Ok(runtime);
    }
    if missing {
        return Err(Error::message("the TV has no /usr/bin/dotnet"));
    }
    if !crate::runtime::fallback_readable(&probe) {
        return Err(Error::message("cannot determine the .NET runtime on the TV: the active runtime files are not readable"));
    }
    Err(Error::message("the TV has no supported .NET runtime for the Home helper"))
}

const HOME_CONTROL: &str = include_str!("home_control.py");

pub(crate) const CHECK_LIBRARIES: &[(&str, &[&str])] = &[
    ("libc.so.6", &["getuid", "sigaction", "epoll_create1", "write", "open"]),
    ("libm.so.6", &["cos", "sqrt"]),
    ("libdl.so.2", &["dlopen", "dlsym", "dlclose", "dlerror"]),
    ("libpthread.so.0", &["pthread_create", "pthread_join", "pthread_mutex_init"]),
    (
        "libglib-2.0.so.0",
        &[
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
    ),
    (
        "libgio-2.0.so.0",
        &["g_bus_get_sync", "g_dbus_connection_call_sync", "g_dbus_connection_signal_subscribe", "g_dbus_connection_signal_unsubscribe"],
    ),
    ("libgobject-2.0.so.0", &["g_object_unref"]),
    (
        "libvconf.so.0",
        &[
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
    ),
    (
        "libpkgmgr-info.so.0",
        &[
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
    ),
    ("libcapi-appfw-application.so.0", &["app_main", "ui_app_main", "app_efl_main"]),
    (
        "libcapi-appfw-app-control.so.0",
        &[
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
    ),
    (
        "libcapi-appfw-app-manager.so.0",
        &[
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
    ),
    (
        "libEGL.so.1",
        &[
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
    ),
    ("libGLESv2.so.2", &["glGetString", "glClear", "glViewport", "glClearColor", "glReadPixels"]),
    (
        "libwayland-client.so.0",
        &[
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
    ),
    (
        "libtbm.so.1",
        &[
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
    ),
    (
        "libwayland-tbm-client.so.0",
        &[
            "wayland_tbm_client_init",
            "wayland_tbm_client_deinit",
            "wayland_tbm_client_create_buffer",
            "wayland_tbm_client_destroy_buffer",
            "wayland_tbm_client_set_event_queue",
            "wayland_tbm_client_create_surface_queue",
        ],
    ),
];

/// Checks the libraries and symbols that TizenForge apps need, without Python.
fn check_libraries(host: &dyn Host) -> Result<Value> {
    let mut script = String::from(
        r#"missing=
libraries=1
symbols=0
loaded=0
cache=$(/usr/sbin/ldconfig -p 2>/dev/null)
add() { if [ -n "$missing" ]; then missing="$missing; $1"; else missing=$1; fi; }
loader=
for candidate in /lib/ld-linux.so.3 /lib/ld-linux-armhf.so.3; do
    if [ -x "$candidate" ]; then loader=$candidate; break; fi
done
if [ -z "$loader" ]; then add 'cannot find /lib/ld-linux.so.3'; fi
check() {
    lib=$1
    shift
    file=$(printf '%s\n' "$cache" | awk -v name="$lib" '$1 == name { print $NF; exit }')
    if [ -z "$file" ]; then
        for dir in /lib /usr/lib /lib/arm-linux-gnueabi /usr/lib/arm-linux-gnueabi /lib/arm-linux-gnueabihf /usr/lib/arm-linux-gnueabihf /opt/usr/lib; do
            if [ -e "$dir/$lib" ]; then file=$dir/$lib; break; fi
        done
    fi
    if [ -z "$file" ]; then add "$lib: not found"; return; fi
    libraries=$((libraries + 1))
    if [ -n "$loader" ]; then
        if output=$("$loader" --list "$file" 2>&1); then
            loaded=$((loaded + 1))
        else
            add "$lib does not load: $(printf '%s' "$output" | tr '\n' ' ')"
        fi
    fi
    for symbol in "$@"; do
        if grep -a -q -F -e "$symbol" "$file"; then symbols=$((symbols + 1)); else add "$lib has no $symbol"; fi
    done
}
"#,
    );
    for (library, symbols) in CHECK_LIBRARIES {
        script.push_str(&format!("check {} {}\n", q(library), symbols.iter().map(|symbol| q(symbol)).collect::<Vec<_>>().join(" ")));
    }
    script.push_str(
        "if [ -n \"$missing\" ]; then printf 'err %s\\n' \"$missing\"; else printf 'ok %d %d %d\\n' \"$libraries\" \"$symbols\" \"$loaded\"; fi\n",
    );
    let output = host.run(&script, 60, false)?;
    let line = output.lines().rev().find(|line| line.starts_with("ok ") || line.starts_with("err ")).unwrap_or("");
    if let Some(error) = line.strip_prefix("err ") {
        return Err(Error::message(error.trim().to_string()));
    }
    if let Some(result) = line.strip_prefix("ok ") {
        let mut fields = result.split_whitespace();
        let number = |fields: &mut std::str::SplitWhitespace<'_>| fields.next().and_then(|value| value.parse::<u64>().ok());
        if let (Some(libraries), Some(symbols), Some(loaded)) = (number(&mut fields), number(&mut fields), number(&mut fields)) {
            return Ok(serde_json::json!({"libraries": libraries, "symbols": symbols, "loaded": loaded}));
        }
    }
    Err(Error::message("the TV gave no result for the library check"))
}

pub fn home_control(host: &dyn Host, args: &[&str]) -> Result<Value> {
    if args == ["check"] {
        return check_libraries(host);
    }
    // The helper of SSH (Root) lives in a root-owned folder. The owner writes the boot keys over SSH (User)
    // from the SDK staging folder.
    let dir = if host.has_root()? { ROOT_HELPER_DIR.to_string() } else { HOME_HELPER_DIR.to_string() };
    let script = format!("{dir}/home_control.py");
    host.run(&format!("mkdir -p {dir}"), 30, true)?;
    host.push(HOME_CONTROL.as_bytes(), &script, 0o644)?;
    let mut random = [0u8; 4];
    OsRng.fill_bytes(&mut random);
    let out = format!("{dir}/result-{}.json", hex::encode(random));
    let arguments: Vec<String> = args.iter().map(|arg| q(arg)).collect();
    // The helper, the read of its result and the cleanup share one login to the TV.
    let raw = host.run(
        &format!(
            "command -v python3 >/dev/null 2>&1 || {{ echo 'Python 3 is not in the SSH session. Install it with `tizenforge install python3`' >&2; exit 1; }}\n\
             python3 {script} {out} {arguments}\n\
             rc=$?\n\
             if [ $rc -ne 0 ]; then rm -f {out}; exit $rc; fi\n\
             cat {out}\n\
             rc=$?\n\
             rm -f {out}\n\
             exit $rc",
            script = q(&script),
            out = q(&out),
            arguments = arguments.join(" "),
        ),
        60,
        true,
    )?;
    let result: Value =
        serde_json::from_str(&raw).map_err(|error| Error::message(format!("the Home helper returned invalid JSON: {error}")))?;
    if !result.get("ok").and_then(Value::as_bool).unwrap_or(false) {
        let text = result.get("error").and_then(Value::as_str).unwrap_or("");
        let first = text.lines().next().unwrap_or("");
        return Err(Error::message(first.to_string()));
    }
    result.get("state").cloned().ok_or_else(|| Error::message("the Home helper returned no state"))
}

const CHOICE: &str = "startup-home";

fn system_of(startup: &str) -> &str {
    startup.trim_end_matches(".startup")
}

/// Startup, an app of the System package, can be the Home app of the TV. It then opens the app in the choice file of the package.
fn startup_of(state: &Value) -> Option<String> {
    state.get("home").and_then(Value::as_str).filter(|home| home.ends_with(".startup")).map(Into::into)
}

/// Adds `chosen`, the app that Startup opens, when Startup is the Home app of the TV.
pub fn add_choice(host: &dyn Host, mut state: Value) -> Result<Value> {
    let Some(startup) = startup_of(&state) else {
        return Ok(state);
    };
    let file = format!("{APPS_RW}/{}/data/{CHOICE}", system_of(&startup));
    let chosen = host.read(&format!("cat {} 2>/dev/null; true", q(&file))).map(|text| text.trim().to_string());
    state["chosen"] = match chosen {
        Ok(chosen) if !chosen.is_empty() => Value::String(chosen),
        _ => Value::Null,
    };
    Ok(state)
}

/// Writes the choice for Startup. The owner service asks the user on the TV, so this needs root.
pub fn choose(host: &dyn Host, state: &Value, target: &str) -> Result<Option<Value>> {
    let Some(startup) = startup_of(state) else {
        return Ok(None);
    };
    if !host.has_root()? {
        return Err(Error::message(format!(
            "Startup is the Home app of the TV. A change of the app that it opens needs root. {}",
            crate::hint::GET_ROOT
        )));
    }
    let package = system_of(&startup);
    let dir = format!("{APPS_RW}/{package}/data");
    let script = format!(
        "cd {} && printf %s {} > {n} && chmod 644 {n} && chown owner:system_share {n} && chsmack -a User::Pkg::{package} {n} && mv -f {n} {CHOICE}",
        q(&dir),
        q(target),
        n = format_args!(".{CHOICE}.tizenforge"),
    );
    host.run(&script, 30, true)?;
    add_choice(host, state.clone()).map(Some)
}

/// After an install, offers the app as the Home app. A change of the Home app needs root.
/// `ask` is `None` without a terminal.
pub fn offer(host: &dyn Host, app: &str, title: &str, ask: Option<Confirm>) -> Result<()> {
    let command = format!("tizenforge home set {app}");
    if !host.has_root()? {
        eprintln!("To use {title} as your home screen:\n  {command}");
        return Ok(());
    }
    let state = add_choice(host, home_control(host, &["get"])?)?;
    if [&state["home"], &state["chosen"]].iter().any(|value| value.as_str() == Some(app)) {
        return Ok(());
    }
    let Some(ask) = ask else {
        eprintln!("To use {title} as your home screen:\n  {command}");
        return Ok(());
    };
    if !ask(&format!("Use {title} as your home screen? With no, it stays installed and Home does not change."))? {
        eprintln!("Home did not change. To use {title} later:\n  {command}");
        return Ok(());
    }
    if choose(host, &state, app)?.is_none() {
        home_control(host, &["set", app])?;
    }
    eprintln!("Home now opens {title}. To go back:\n  tizenforge home set samsung");
    Ok(())
}

/// Whether `package` has the app that a Home setting selects: `home` for the Home button, `home_appid` for the boot.
fn selects(state: &Value, key: &str, package: &str) -> bool {
    state[key].as_str().and_then(|app| app.strip_prefix(package)).is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}

/// Before the uninstall of a package that has the Home app, gives the Home button and the boot back to Samsung Home.
pub fn leave(host: &dyn Host, package: &str) -> Result<()> {
    let state = home_control(host, &["get"])?;
    let button = selects(&state, "home", package);
    if !button && !selects(&state, "home_appid", package) {
        return Ok(());
    }
    // System holds the remote controls while Startup is the Home app, and only setup and teardown give them back.
    if startup_of(&state).is_some() {
        return Err(Error::message(
            "Startup, an app of TizenForge System, is your Home app. Remove the setup instead:\n  tizenforge teardown",
        ));
    }
    if host.has_root()? {
        home_control(host, &["set", crate::setup::SAMSUNG_HOME])?;
        eprintln!("Home opens Samsung Home again.");
        return Ok(());
    }
    // The owner cannot write the Home button setting. Tizen resets it when the app is removed.
    home_control(host, &["set-boot", crate::setup::SAMSUNG_HOME])?;
    eprintln!("The TV boots to Samsung Home again.");
    if button {
        eprintln!("The TV selects Samsung Home for the Home button when the app is removed.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Result;

    const RUNTIME_PROBE: &str = "Microsoft.NETCore.App 6.0.9 [/usr/share/dotnet]\n__tizenforge_exit:0\n";

    struct MockHost {
        pushes: std::cell::RefCell<Vec<(Vec<u8>, String, u32)>>,
        commands: std::cell::RefCell<Vec<String>>,
        output: String,
        runtime: String,
        fallback: String,
        corerun: bool,
        root: bool,
    }

    impl Default for MockHost {
        fn default() -> MockHost {
            MockHost {
                pushes: Default::default(),
                commands: Default::default(),
                output: String::new(),
                runtime: RUNTIME_PROBE.to_string(),
                fallback: String::new(),
                corerun: true,
                root: false,
            }
        }
    }

    impl Host for MockHost {
        fn run(&self, script: &str, _timeout: u64, _check: bool) -> Result<String> {
            self.commands.borrow_mut().push(script.to_string());
            if script.starts_with("cat ") || (script.contains("home_control.py") && script.contains("cat ")) {
                return Ok(self.output.clone());
            }
            Ok(String::new())
        }

        fn pull(&self, _remote: &str, _local: &str) -> Result<String> {
            Ok(String::new())
        }

        fn push(&self, data: &[u8], remote: &str, mode: u32) -> Result<()> {
            self.pushes.borrow_mut().push((data.to_vec(), remote.to_string(), mode));
            Ok(())
        }

        fn push_to_sdk_tmp(&self, _data: &[u8], _remote: &str, _mode: u32) -> Result<()> {
            Ok(())
        }

        fn sdb_service(&self, _name: &str, _timeout: u64) -> Result<String> {
            Ok(String::new())
        }

        fn has_root(&self) -> Result<bool> {
            Ok(self.root)
        }

        fn read(&self, script: &str) -> Result<String> {
            self.commands.borrow_mut().push(script.to_string());
            if script.contains("/usr/share/dotnet.tizen/netcoreapp/corerun") {
                return Ok(if self.corerun { "yes\n".to_string() } else { "no\n".to_string() });
            }
            if script.contains("--list-runtimes") {
                return Ok(self.runtime.clone());
            }
            if script.contains("printf 'path=%s") {
                return Ok(self.fallback.clone());
            }
            Ok(String::new())
        }

        fn reachable(&self, _timeout: u64) -> bool {
            true
        }
    }

    #[test]
    fn pushes_the_helper_and_returns_the_state() {
        let host = MockHost { output: r#"{"ok":true,"state":{"app":"P","home":true}}"#.to_string(), root: true, ..Default::default() };
        let state = home_control(&host, &["set", "P"]).unwrap();
        assert_eq!(state["app"], "P");
        let pushes = host.pushes.borrow();
        assert_eq!(pushes.len(), 1);
        let (data, remote, mode) = &pushes[0];
        assert!(data.starts_with(b"#!/usr/bin/env python3"));
        assert!(data.windows(13).any(|window| window == b"import ctypes"), "the script must use ctypes");
        assert!(remote.ends_with("/tizenforge-root/home_control.py"), "{remote}");
        assert_eq!(*mode, 0o644);
        let commands = host.commands.borrow();
        // Two commands: make the folder, and then run the helper, read its result and clean up. One push writes it.
        assert_eq!(commands.len(), 2, "{commands:?}");
        let helper = commands.iter().find(|command| command.contains("home_control.py")).unwrap();
        let python = helper.lines().find(|line| line.starts_with("python3 ")).unwrap();
        assert!(python.ends_with(" set P"), "{python}");
        // The run of the helper, the read of its result and the cleanup are one command (one login to the TV).
        assert_eq!(commands.iter().filter(|command| command.contains("result-")).count(), 1);
        assert!(helper.contains("/tizenforge-root/result-"), "{helper}");
        assert!(helper.contains("cat "), "{helper}");
        assert!(helper.contains("rm -f "), "{helper}");
    }

    #[test]
    fn a_user_host_writes_the_helper_to_the_sdk_folder() {
        let host = MockHost {
            output: r#"{"ok":true,"state":{"home_appid":"com.samsung.tv.csfs","autostart":0}}"#.to_string(),
            ..Default::default()
        };
        let state = home_control(&host, &["set-boot", "com.samsung.tv.csfs"]).unwrap();
        assert_eq!(state["home_appid"], "com.samsung.tv.csfs");
        let pushes = host.pushes.borrow();
        assert_eq!(pushes.len(), 1);
        assert!(pushes[0].1.ends_with("/sdk_tools/tizenforge-home/home_control.py"), "{}", pushes[0].1);
        let commands = host.commands.borrow();
        let helper = commands.iter().find(|command| command.contains("home_control.py")).unwrap();
        let python = helper.lines().find(|line| line.starts_with("python3 ")).unwrap();
        assert!(python.ends_with(" set-boot com.samsung.tv.csfs"), "{python}");
        assert_eq!(commands.iter().filter(|command| command.contains("result-")).count(), 1);
        assert!(helper.contains("/sdk_tools/tizenforge-home/result-"), "{helper}");
    }

    #[test]
    fn only_startup_has_a_choice() {
        let host = MockHost::default();
        let state = serde_json::json!({"home": "org.example.home"});
        assert_eq!(add_choice(&host, state.clone()).unwrap(), state);
        assert!(choose(&host, &state, "org.example.other").unwrap().is_none());
        let state = serde_json::json!({"home": "org.example.system.startup"});
        assert_eq!(add_choice(&host, state.clone()).unwrap()["chosen"], Value::Null);
        assert!(choose(&host, &state, "org.example.other").unwrap_err().to_string().contains("needs root"));
    }

    #[test]
    fn an_install_offers_the_home_screen_and_changes_it_only_after_a_yes() {
        let offered = |home: &str, ask: Option<Confirm>| {
            let output = format!(r#"{{"ok":true,"state":{{"home":"{home}"}}}}"#);
            let host = MockHost { output, root: true, ..Default::default() };
            offer(&host, "org.example.new", "New", ask).unwrap();
            let commands = host.commands.borrow();
            commands
                .iter()
                .any(|command| command.lines().any(|line| line.starts_with("python3 ") && line.ends_with(" set org.example.new")))
        };
        assert!(offered("com.samsung.home", Some(|_| Ok(true))));
        assert!(!offered("com.samsung.home", Some(|_| Ok(false))) && !offered("com.samsung.home", None));
        let never: Confirm = |_| panic!("no question is necessary");
        assert!(!offered("org.example.new", Some(never)));
        let host = MockHost { root: false, ..Default::default() };
        offer(&host, "org.example.new", "New", Some(never)).unwrap();
        assert!(host.commands.borrow().iter().all(|command| !command.lines().any(|line| line.ends_with(" set org.example.new"))));
    }

    #[test]
    fn an_uninstall_of_the_home_app_restores_samsung_home_first() {
        let changes = |root: bool, home: &str, boot: &str, package: &str| {
            let output = format!(r#"{{"ok":true,"state":{{"home":"{home}","home_appid":"{boot}"}}}}"#);
            let host = MockHost { output, root, ..Default::default() };
            leave(&host, package).map(|()| {
                let commands = host.commands.borrow();
                let ran = |action: &str| {
                    commands.iter().any(|script| {
                        script.lines().any(|line| line.starts_with("python3 ") && line.ends_with(&format!(" {action} com.samsung.tv.csfs")))
                    })
                };
                (ran("set"), ran("set-boot"))
            })
        };
        let (samsung, launcher) = ("com.samsung.tv.csfs", "org.example.launcher");
        assert_eq!(changes(true, launcher, launcher, launcher).unwrap(), (true, false));
        assert_eq!(changes(true, samsung, launcher, launcher).unwrap(), (true, false));
        assert_eq!(changes(false, launcher, launcher, launcher).unwrap(), (false, true));
        assert_eq!(changes(false, samsung, launcher, launcher).unwrap(), (false, true));
        for root in [true, false] {
            assert_eq!(changes(root, "org.example.launcher2", samsung, launcher).unwrap(), (false, false));
            assert_eq!(changes(root, samsung, samsung, "org.example.system").unwrap(), (false, false));
        }
        let startup = "org.example.system.startup";
        assert!(changes(true, startup, startup, "org.example.system").unwrap_err().to_string().contains("tizenforge teardown"));
    }

    #[test]
    fn helper_error_returns_the_first_line() {
        let host = MockHost { output: r#"{"ok":false,"error":"no such app\nmore"}"#.to_string(), ..Default::default() };
        let error = home_control(&host, &["get"]).unwrap_err().to_string();
        assert_eq!(error, "no such app");
    }

    #[test]
    fn a_missing_dotnet_is_named() {
        let host = MockHost {
            corerun: false,
            runtime: "sh: /usr/bin/dotnet: not found\n__tizenforge_exit:127\n".to_string(),
            ..Default::default()
        };
        let error = detect_runtime(&host).unwrap_err().to_string();
        assert_eq!(error, "the TV has no /usr/bin/dotnet");
    }

    #[test]
    fn a_missing_dotnet_still_finds_the_runtime_folder() {
        let host = MockHost {
            corerun: false,
            runtime: "sh: /usr/bin/dotnet: not found\n__tizenforge_exit:127\n".to_string(),
            fallback: "path=/usr/share/dotnet.tizen/6.0.9\nreadable=1\n".to_string(),
            ..Default::default()
        };
        assert_eq!(detect_runtime(&host).unwrap(), Runtime::Net6);
    }
}
