use crate::error::{Error, Result};
use crate::hint::again;
use crate::paths::SDK_TMP;
use crate::session::{Host, payload, quote as q};
use rand_core::{OsRng, RngCore};
use serde_json::Value;
use tizenforge_root_core::bootstrap::{Runtime, archive_host_deps, archive_host_runtime_config, parse_apphost_version, select_runtime};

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
    let probe = host.run_sdk_output(crate::runtime::LIST_PROBE, 30)?;
    let (body, code) = split_exit_marker(&probe.output);
    if code == Some(0) {
        return crate::runtime::parse_listing(&body)
            .ok_or_else(|| Error::message("the TV has no supported .NET runtime for the Home helper"));
    }
    if code != Some(255) || !body.contains(crate::runtime::LIST_FAILURE) {
        return Err(Error::message("cannot determine the .NET runtime on the TV: dotnet --list-runtimes failed"));
    }
    let probe = host.run_sdk_output(crate::runtime::FALLBACK_PROBE, 30)?;
    if !crate::runtime::fallback_readable(&probe.output) {
        return Err(Error::message("cannot determine the .NET runtime on the TV: the active runtime files are not readable"));
    }
    let name = crate::runtime::fallback_path(&probe.output).rsplit('/').next().unwrap_or("");
    let (major, minor) = parse_apphost_version(name).ok_or_else(|| Error::message("cannot determine the .NET runtime on the TV"))?;
    select_runtime(&[(major, minor)]).ok_or_else(|| Error::message("the TV has no supported .NET runtime for the Home helper"))
}

pub fn home_control(host: &dyn Host, args: &[&str]) -> Result<Value> {
    let runtime = detect_runtime(host)?;
    let remote = format!("{SDK_TMP}/tizenforge-home-control");
    let files: [(&str, Vec<u8>, u32); 5] = [
        ("TizenForge.Loader.dll", payload("TizenForge.Loader.dll")?, 0o644),
        ("TizenForge.Loader.deps.json", archive_host_deps(runtime), 0o644),
        ("TizenForge.Loader.runtimeconfig.json", archive_host_runtime_config(runtime).to_vec(), 0o644),
        ("libtfloader.so", payload("libtfloader.so")?, 0o644),
        ("res/app/libtizenforge_home_control.so", payload("res/app/libtizenforge_home_control.so")?, 0o644),
    ];
    for (name, data, mode) in files {
        host.push_to_sdk_tmp(&data, &format!("{remote}/{name}"), mode)?;
    }
    let mut random = [0u8; 4];
    OsRng.fill_bytes(&mut random);
    let out = format!("{remote}/result-{}.json", hex::encode(random));
    let arguments: Vec<String> = args.iter().map(|arg| q(arg)).collect();
    host.run_sdk(
        &format!(
            "/usr/bin/dotnet {}/TizenForge.Loader.dll --library libtizenforge_home_control.so -- {} {}",
            q(&remote),
            q(&out),
            arguments.join(" ")
        ),
        60,
    )?;
    let read = host.run_sdk_output(&format!("cat {} && rm -f {}", q(&out), q(&out)), 60)?;
    if read.code != 0 {
        return Err(Error::message(format!("the Home helper result read failed with exit code {}", read.code)));
    }
    let raw = read.output;
    let result: Value =
        serde_json::from_str(&raw).map_err(|error| Error::message(format!("the Home helper returned invalid JSON: {error}")))?;
    if !result.get("ok").and_then(Value::as_bool).unwrap_or(false) {
        let text = result.get("error").and_then(Value::as_str).unwrap_or("");
        let first = text.lines().next().unwrap_or("");
        return Err(Error::message(first.to_string()));
    }
    result.get("state").cloned().ok_or_else(|| Error::message("the Home helper returned no state"))
}

const APPS: &str = "/home/owner/apps_rw";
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
    let file = format!("{APPS}/{}/data/{CHOICE}", system_of(&startup));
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
            "Startup is the Home app of the TV. A change of the app that it opens needs root:\n  {}\nWith --tv, the app replaces Startup, and this needs no root.",
            again(&["--root"])
        )));
    }
    let package = system_of(&startup);
    let dir = format!("{APPS}/{package}/data");
    let script = format!(
        "cd {} && printf %s {} > {n} && chmod 644 {n} && chown owner:system_share {n} && chsmack -a User::Pkg::{package} {n} && mv -f {n} {CHOICE}",
        q(&dir),
        q(target),
        n = format_args!(".{CHOICE}.tizenforge"),
    );
    host.run(&script, 30, true)?;
    add_choice(host, state.clone()).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Result;
    use crate::session::SdkOutput;

    const RUNTIME_PROBE: &str = "Microsoft.NETCore.App 6.0.9 [/usr/share/dotnet]\n__tizenforge_exit:0\n";

    struct MockHost {
        pushes: std::cell::RefCell<Vec<(Vec<u8>, String, u32)>>,
        commands: std::cell::RefCell<Vec<String>>,
        output: String,
    }

    impl Host for MockHost {
        fn run(&self, _script: &str, _timeout: u64, _check: bool) -> Result<String> {
            Err(Error::message("the Home commands must not use the root session"))
        }

        fn pull(&self, _remote: &str, _local: &str) -> Result<String> {
            Ok(String::new())
        }

        fn push(&self, _data: &[u8], _remote: &str, _mode: u32) -> Result<()> {
            Ok(())
        }

        fn push_to_sdk_tmp(&self, data: &[u8], remote: &str, mode: u32) -> Result<()> {
            self.pushes.borrow_mut().push((data.to_vec(), remote.to_string(), mode));
            Ok(())
        }

        fn sdb_service(&self, _name: &str, _timeout: u64) -> Result<String> {
            Ok(String::new())
        }

        fn has_root(&self) -> Result<bool> {
            Ok(false)
        }

        fn run_sdk(&self, command: &str, _timeout: u64) -> Result<()> {
            self.commands.borrow_mut().push(command.to_string());
            Ok(())
        }

        fn run_sdk_output(&self, command: &str, _timeout: u64) -> Result<SdkOutput> {
            self.commands.borrow_mut().push(command.to_string());
            if command.contains("--list-runtimes") {
                Ok(SdkOutput { output: RUNTIME_PROBE.to_string(), code: 0 })
            } else {
                Ok(SdkOutput { output: self.output.clone(), code: 0 })
            }
        }

        fn reachable(&self, _timeout: u64) -> bool {
            true
        }
    }

    #[test]
    fn pushes_the_helper_and_returns_the_state() {
        let host = MockHost {
            pushes: Default::default(),
            commands: Default::default(),
            output: r#"{"ok":true,"state":{"app":"P","home":true}}"#.to_string(),
        };
        let state = home_control(&host, &["set", "P"]).unwrap();
        assert_eq!(state["app"], "P");
        let pushes = host.pushes.borrow();
        assert_eq!(pushes.len(), 5);
        assert!(pushes.iter().any(|(data, remote, mode)| data.as_slice() == b"res/app/libtizenforge_home_control.so"
            && remote.ends_with("/tizenforge-home-control/res/app/libtizenforge_home_control.so")
            && *mode == 0o644));
        assert!(pushes.iter().any(|(_, remote, _)| remote.ends_with("/tizenforge-home-control/TizenForge.Loader.dll")));
        assert!(pushes.iter().any(|(_, remote, _)| remote.ends_with("/tizenforge-home-control/TizenForge.Loader.runtimeconfig.json")));
        let commands = host.commands.borrow();
        assert!(
            commands[1].starts_with(
                "/usr/bin/dotnet /home/owner/share/tmp/sdk_tools/tizenforge-home-control/TizenForge.Loader.dll --library libtizenforge_home_control.so -- "
            ),
            "{}",
            commands[1]
        );
        assert!(commands[1].ends_with(" set P"), "{}", commands[1]);
        assert!(commands[2].starts_with("cat /home/owner/share/tmp/sdk_tools/tizenforge-home-control/result-"), "{}", commands[2]);
        assert!(commands[2].contains("&& rm -f "), "{}", commands[2]);
    }

    #[test]
    fn only_startup_has_a_choice() {
        let host = MockHost { pushes: Default::default(), commands: Default::default(), output: String::new() };
        let state = serde_json::json!({"home": "org.example.home"});
        assert_eq!(add_choice(&host, state.clone()).unwrap(), state);
        assert!(choose(&host, &state, "org.example.other").unwrap().is_none());
        let state = serde_json::json!({"home": "org.example.system.startup"});
        assert_eq!(add_choice(&host, state.clone()).unwrap()["chosen"], Value::Null);
        assert!(choose(&host, &state, "org.example.other").unwrap_err().to_string().contains("needs root"));
    }

    #[test]
    fn helper_error_returns_the_first_line() {
        let host = MockHost {
            pushes: Default::default(),
            commands: Default::default(),
            output: r#"{"ok":false,"error":"no such app\nmore"}"#.to_string(),
        };
        let error = home_control(&host, &["get"]).unwrap_err().to_string();
        assert_eq!(error, "no such app");
    }
}
