use crate::error::{Error, Result, tail_chars};
use crate::paths;
use crate::session::{Host, READ_HOME_APP, Session, sdb::SDB_PORT};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::net::{Ipv4Addr, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct OffResult {
    pub off: bool,
    pub seconds: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakeMethod {
    WakeOnLan,
    PowerService,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct WakeResult {
    pub woke: bool,
    pub seconds: u64,
    /// Only root can tell standby from on.
    #[serde(skip)]
    pub state_known: bool,
    /// How tizenforge turned the TV on, when it did.
    #[serde(skip)]
    pub method: Option<WakeMethod>,
}

fn run_ip(args: &[&str]) -> Result<String> {
    let output = Command::new("ip").args(args).output().map_err(|error| Error::message(format!("ip failed: {error}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(Error::message(format!("ip {} failed: {}", args.join(" "), stderr.trim())));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn parse_json(text: &str) -> Result<Value> {
    serde_json::from_str(text).map_err(|error| Error::message(format!("ip JSON: {error}")))
}

fn network_broadcast(host: &str, addresses: &str) -> Result<String> {
    let links = parse_json(addresses)?;
    let host_ip: Ipv4Addr = host.parse().map_err(|_| Error::message(format!("no local network contains {host}")))?;
    if let Some(infos) = links.as_array().and_then(|items| items.first()).and_then(|link| link.get("addr_info")).and_then(Value::as_array) {
        for info in infos {
            let Some(local) = info.get("local").and_then(Value::as_str) else {
                continue;
            };
            let Some(prefixlen) = info.get("prefixlen").and_then(Value::as_u64) else {
                continue;
            };
            let Ok(local_ip) = local.parse::<Ipv4Addr>() else {
                continue;
            };
            if prefixlen > 32 {
                continue;
            }
            let bits = prefixlen as u32;
            let mask = if bits == 0 { 0 } else { !0u32 << (32 - bits) };
            let network = u32::from(local_ip) & mask;
            if (u32::from(host_ip) & mask) == network {
                return Ok(Ipv4Addr::from(network | !mask).to_string());
            }
        }
    }
    Err(Error::message(format!("no local network contains {host}")))
}

pub fn broadcast_for(host: &str) -> Result<String> {
    let route = parse_json(&run_ip(&["-j", "route", "get", host])?)?;
    let device = route
        .as_array()
        .and_then(|items| items.first())
        .and_then(|entry| entry.get("dev"))
        .and_then(Value::as_str)
        .ok_or_else(|| Error::message(format!("no local network contains {host}")))?;
    let addresses = run_ip(&["-j", "-4", "addr", "show", "dev", device])?;
    network_broadcast(host, &addresses)
}

fn parse_neighbor_mac(text: &str) -> Option<String> {
    let value: Value = if text.trim().is_empty() { Value::Array(Vec::new()) } else { serde_json::from_str(text).ok()? };
    let entries = value.as_array()?;
    let mut found = BTreeSet::new();
    for entry in entries {
        if let Some(mac) = entry.get("lladdr").and_then(Value::as_str).filter(|mac| !mac.is_empty()) {
            found.insert(mac.to_string());
        }
    }
    if found.len() == 1 { found.into_iter().next() } else { None }
}

fn mac_file(host: &str) -> PathBuf {
    paths::cache_dir().join("mac").join(paths::safe_name(host))
}

fn learn_mac_with(host: &str, cache_file: &Path, mut lookup: impl FnMut(&str) -> Result<String>) -> Result<Option<String>> {
    let text = lookup(host)?;
    let Some(mac) = parse_neighbor_mac(&text) else {
        return Ok(None);
    };
    let parent = cache_file.parent().ok_or_else(|| Error::message("the MAC cache path has no parent"))?;
    fs::create_dir_all(parent)?;
    let mut file = tempfile::Builder::new().prefix(".mac-").tempfile_in(parent)?;
    file.write_all(format!("{mac}\n").as_bytes())?;
    file.as_file_mut().sync_all()?;
    file.persist(cache_file).map_err(|error| Error::Io(error.error))?;
    Ok(Some(mac))
}

fn learn_mac(host: &str) -> Result<Option<String>> {
    let cache = mac_file(host);
    learn_mac_with(host, &cache, |host| run_ip(&["-j", "neigh", "show", host]))
}

fn mac_address_with(host: &str, cache_file: &Path, lookup: impl FnMut(&str) -> Result<String>) -> Result<String> {
    let lookup_error = match learn_mac_with(host, cache_file, lookup) {
        Ok(Some(mac)) => return Ok(mac),
        Ok(None) => None,
        Err(error) => Some(error),
    };
    match fs::read_to_string(cache_file) {
        Ok(text) => Ok(text.trim().to_string()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => match lookup_error {
            Some(error) => Err(error),
            None => Err(Error::message(format!(
                "the MAC address of {host} is not known: give --mac, or run tizenforge power on or off once while the TV is on"
            ))),
        },
        Err(error) => Err(Error::Io(error)),
    }
}

pub fn mac_address(host: &str) -> Result<String> {
    let cache = mac_file(host);
    mac_address_with(host, &cache, |host| run_ip(&["-j", "neigh", "show", host]))
}

fn parse_mac(mac: &str) -> Result<Vec<u8>> {
    let compact = mac.replace(':', "");
    let bytes = hex::decode(&compact).map_err(|_| Error::message(format!("invalid MAC address: {mac}")))?;
    if bytes.len() != 6 {
        return Err(Error::message(format!("invalid MAC address: {mac}")));
    }
    Ok(bytes)
}

const STANDBY_TIMEOUT: u64 = 1200;
/// Turns the screen on and prints the power state after at most 20 seconds.
const TURN_ON: &str = "dbus-send --system --print-reply --dest=org.tizen.system.deviced /Org/Tizen/System/DeviceD/Display \
     org.tizen.system.deviced.display.changestate string:lcdon >/dev/null 2>&1 || exit 1; \
     for i in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do s=$(vconftool get memory/pm/state); case \"$s\" in *'value = 1 '*) break;; esac; sleep 1; done; echo \"$s\"";

fn power_state(text: &str) -> Option<&str> {
    text.lines()
        .find_map(|line| line.trim().strip_prefix("memory/pm/state, value = "))
        .map(|rest| rest.split_whitespace().next().unwrap_or(""))
}

fn is_on(text: &str) -> bool {
    power_state(text) == Some("1")
}

fn in_standby(text: &str) -> bool {
    power_state(text) == Some("4")
}

// In standby the TV can pause during a query and still accept a connection later, so a failed query proves nothing.
fn needs_wake<Q, R, S>(mut query: Q, mut reachable: R, mut sleep: S) -> Result<bool>
where
    Q: FnMut() -> Result<String>,
    R: FnMut() -> bool,
    S: FnMut(Duration),
{
    let mut failures = 0;
    loop {
        match query() {
            Ok(text) => return Ok(in_standby(&text)),
            Err(_) if !reachable() => return Ok(true),
            Err(error) => {
                failures += 1;
                if failures == 3 {
                    return Err(error);
                }
            }
        }
        sleep(Duration::from_secs(2));
    }
}

pub fn wake(session: &Session, mac: Option<&str>, timeout: u64) -> Result<WakeResult> {
    let host = session.host();
    let start = Instant::now();
    if session.reachable(5) {
        let _ = learn_mac(host);
        // SDB has no service that shows the power state.
        if !session.has_root().unwrap_or(false) {
            return Ok(WakeResult { woke: false, seconds: 0, state_known: false, method: None });
        }
        let query = || session.read("vconftool get memory/pm/state");
        if !needs_wake(query, || session.reachable(5), std::thread::sleep)? {
            return Ok(WakeResult { woke: false, seconds: 0, state_known: true, method: None });
        }
        // The S90C ignores Wake-on-LAN and the power-on key while its network answers in standby, but its power service works.
        match session.run(TURN_ON, 40, true) {
            Ok(text) if is_on(&text) => {
                let seconds = start.elapsed().as_secs_f64().round() as u64;
                return Ok(WakeResult { woke: true, seconds, state_known: true, method: Some(WakeMethod::PowerService) });
            }
            Ok(text) if !in_standby(&text) => {
                return Err(Error::message(format!(
                    "the TV answers on port {SDB_PORT}, but its power state is not 1 after the turn-on command: {}",
                    tail_chars(text.trim(), 200)
                )));
            }
            Ok(_) | Err(_) => {}
        }
        eprintln!(
            "the TV is in standby and did not turn on over SSH (Root): tizenforge waits until its network stops, then sends Wake-on-LAN"
        );
        if wait_until_off(STANDBY_TIMEOUT, || start.elapsed().as_secs_f64(), std::thread::sleep, || session.reachable(5)).is_none() {
            return Err(Error::message(format!(
                "the TV is in standby and still answers on port {SDB_PORT} after {STANDBY_TIMEOUT} s. Wake-on-LAN has no effect in this state. Use the remote control."
            )));
        }
    }
    let mac = match mac.filter(|value| !value.is_empty()) {
        Some(value) => value.to_string(),
        None => mac_address(host)?,
    };
    let mac_bytes = parse_mac(&mac)?;
    let mut packet = vec![0xffu8; 6];
    for _ in 0..16 {
        packet.extend_from_slice(&mac_bytes);
    }
    let target = broadcast_for(host)?;
    eprintln!("Sending Wake-on-LAN to {mac}…");
    let sent = Instant::now();
    let socket = UdpSocket::bind(("0.0.0.0", 0))?;
    socket.set_broadcast(true)?;
    while sent.elapsed().as_secs_f64() < timeout as f64 {
        for port in [7u16, 9u16] {
            socket.send_to(&packet, (target.as_str(), port))?;
        }
        if session.reachable(5) {
            let seconds = start.elapsed().as_secs_f64().round() as u64;
            return Ok(WakeResult { woke: true, seconds, state_known: true, method: Some(WakeMethod::WakeOnLan) });
        }
        std::thread::sleep(Duration::from_secs(2));
    }
    Err(Error::message(format!(
        "the TV did not answer on port {SDB_PORT} within {timeout} s after Wake-on-LAN to {target} for {mac}. A TV on Wi-Fi wakes only while the access point keeps it connected in standby."
    )))
}

pub fn health(host: &dyn crate::session::Host) -> Result<String> {
    // A Home app that only opens another app can end after the boot. A start shows that it still works.
    let output = host.run(
        &format!(
            "{READ_HOME_APP}; echo home=$h; app_launcher -r \"$h\" | grep -q 'result: running' || {{ app_launcher -s \"$h\" > /dev/null 2>&1; sleep 3; }}; app_launcher -r \"$h\""
        ),
        60,
        false,
    )?;
    if !output.contains("result: running") {
        return Err(Error::message(format!("the TV is not healthy after the removal: {}", tail_chars(output.trim(), 300))));
    }
    Ok(output)
}

// One missed answer can be a Wi-Fi gap, so the TV is off only after two misses in a row.
fn wait_until_off<T, S, R>(timeout: u64, mut elapsed: T, mut sleep: S, mut reachable: R) -> Option<u64>
where
    T: FnMut() -> f64,
    S: FnMut(Duration),
    R: FnMut() -> bool,
{
    let mut misses = 0;
    loop {
        let now = elapsed();
        if now >= timeout as f64 {
            return None;
        }
        if reachable() {
            misses = 0;
        } else {
            misses += 1;
            if misses == 2 {
                return Some(now.round() as u64);
            }
        }
        sleep(Duration::from_secs(2));
    }
}

const STANDBY_STATE: &str =
    "vconftool get memory/pm/state; dlogutil -d 2>/dev/null | grep -E 'Locked standby state|Can not change to power off' | tail -n 2";

/// Presses the power key and waits until the TV is in standby or no longer answers on the SDB port.
pub fn power_off(session: &Session, timeout: u64) -> Result<OffResult> {
    if !session.reachable(5) {
        return Ok(OffResult { off: false, seconds: 0 });
    }
    let _ = learn_mac(session.host());
    let standby = || session.read("vconftool get memory/pm/state").is_ok_and(|text| in_standby(&text));
    if standby() {
        return Ok(OffResult { off: true, seconds: 0 });
    }
    session.run("input_keyevent XF86PowerOff", 30, true)?;
    let start = Instant::now();
    match wait_until_off(timeout, || start.elapsed().as_secs_f64(), std::thread::sleep, || !standby() && session.reachable(5)) {
        Some(seconds) => Ok(OffResult { off: true, seconds }),
        None => {
            let state = session.run(STANDBY_STATE, 60, false).unwrap_or_else(|error| error.to_string());
            Err(Error::message(format!("the TV is not in standby {timeout} s after the power key: {}", tail_chars(state.trim(), 400))))
        }
    }
}

fn boot_id(session: &Session) -> Result<String> {
    Ok(session.run("cat /proc/sys/kernel/random/boot_id", 20, true)?.trim().to_string())
}

fn wait_for_reboot<B, H, T, S>(timeout: u64, before: &str, mut elapsed: T, mut sleep: S, mut boot_id: B, mut health: H) -> Result<String>
where
    T: FnMut() -> f64,
    S: FnMut(Duration),
    B: FnMut() -> Result<String>,
    H: FnMut() -> Result<String>,
{
    while elapsed() < timeout as f64 {
        sleep(Duration::from_secs(5));
        if let Ok(id) = boot_id()
            && !id.is_empty()
            && id != before
        {
            return health();
        }
    }
    Err(Error::message(format!("the TV did not reboot within {timeout} s")))
}

fn reboot_failure(code: i32, stderr: &[u8]) -> Option<String> {
    if code == 0 || code == 255 {
        return None;
    }
    let text = String::from_utf8_lossy(stderr);
    Some(format!("the reboot command failed with exit code {}: {}", code, tail_chars(text.trim(), 300)))
}

pub fn reboot(session: &Session, timeout: u64) -> Result<String> {
    let before = boot_id(session)?;
    session.run("command -v reboot >/dev/null", 20, true)?;
    match session.run_output("reboot", 10) {
        Ok(output) => {
            if let Some(message) = reboot_failure(output.code, &output.stderr) {
                return Err(Error::message(message));
            }
        }
        // The TV can hold the SSH connection open while it stops its services.
        Err(error) if error.to_string().contains("timed out") => {}
        Err(error) => return Err(error),
    }
    let start = Instant::now();
    wait_for_reboot(timeout, &before, || start.elapsed().as_secs_f64(), std::thread::sleep, || boot_id(session), || health(session))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn a_neighbor_entry_is_used_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("mac").join("192.0.2.1");
        let seen = r#"[{"dst":"192.0.2.1","dev":"eth0","lladdr":"02:00:00:00:00:01","state":["STALE"]}]"#;
        let forgotten = r#"[{"dst":"192.0.2.1","dev":"eth0","state":["FAILED"]}]"#;
        for table in [seen, forgotten, ""] {
            let table = table.to_string();
            let mac = mac_address_with("192.0.2.1", &cache, |_| Ok(table.clone())).unwrap();
            assert_eq!(mac, "02:00:00:00:00:01");
        }
    }

    #[test]
    fn two_interfaces_with_the_same_mac_address() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("mac").join("192.0.2.1");
        let table = r#"[{"dev":"eth0","lladdr":"02:00:00:00:00:01"},{"dev":"wlan0","lladdr":"02:00:00:00:00:01"}]"#;
        let mac = mac_address_with("192.0.2.1", &cache, |_| Ok(table.to_string())).unwrap();
        assert_eq!(mac, "02:00:00:00:00:01");
    }

    #[test]
    fn without_an_entry_and_without_a_saved_address() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("mac").join("192.0.2.1");
        let error = mac_address_with("192.0.2.1", &cache, |_| Ok(String::new())).err().unwrap();
        assert!(error.to_string().contains("--mac"), "{error}");
    }

    #[test]
    fn the_broadcast_address_of_the_matching_network() {
        let table = r#"[{"addr_info":[{"local":"192.0.2.5","prefixlen":24},{"local":"10.0.0.1","prefixlen":8}]}]"#;
        assert_eq!(network_broadcast("192.0.2.10", table).unwrap(), "192.0.2.255");
        assert_eq!(network_broadcast("10.1.2.3", table).unwrap(), "10.255.255.255");
        assert!(network_broadcast("172.16.0.1", table).is_err());
    }

    #[test]
    fn only_power_state_1_is_on() {
        assert!(is_on("memory/pm/state, value = 1 (Int32)\n"));
        assert!(is_on("  memory/pm/state, value = 1\n"));
        assert!(!is_on("memory/pm/state, value = 4 (Int32)\n"));
        assert!(!is_on("memory/pm/state, value = 10 (Int32)\n"));
        assert!(!is_on(""));
    }

    #[test]
    fn only_power_state_4_is_standby() {
        assert!(in_standby("memory/pm/state, value = 4 (Int32)\n"));
        assert!(in_standby("memory/pm/state, value = 4\n"));
        assert!(!in_standby("memory/pm/state, value = 1 (Int32)\n"));
        assert!(!in_standby(""));
    }

    #[test]
    fn a_failed_state_query_does_not_mean_on() {
        let standby = || Ok("memory/pm/state, value = 4 (Int32)\n".to_string());
        let on = || Ok("memory/pm/state, value = 1 (Int32)\n".to_string());
        let failed = || Err(Error::message("timeout"));
        let check = |answers: Vec<Result<String>>, reachable: bool| {
            let mut answers = answers.into_iter();
            needs_wake(|| answers.next().unwrap(), || reachable, |_| {})
        };
        assert!(!check(vec![on()], true).unwrap());
        assert!(check(vec![standby()], true).unwrap());
        assert!(check(vec![failed()], false).unwrap());
        assert!(check(vec![failed(), standby()], true).unwrap());
        assert!(!check(vec![failed(), on()], true).unwrap());
        assert!(check(vec![failed(), failed(), failed()], true).is_err());
    }

    #[test]
    fn off_needs_two_misses_in_a_row() {
        let mut time = 0.0;
        let mut answers = vec![true, false, true, false, false].into_iter();
        let seconds = wait_until_off(
            100,
            || {
                time += 2.0;
                time
            },
            |_| {},
            || answers.next().unwrap(),
        );
        assert_eq!(seconds, Some(10));
    }

    #[test]
    fn off_times_out_while_the_tv_answers() {
        let mut time = 0.0;
        let seconds = wait_until_off(
            10,
            || {
                time += 2.0;
                time
            },
            |_| {},
            || true,
        );
        assert_eq!(seconds, None);
    }

    #[test]
    fn reboot_waits_for_a_new_boot_id() {
        let clock = RefCell::new(vec![0.0, 7.0, 14.0, 21.0, 28.0]);
        let outputs = RefCell::new(vec![
            Ok("old-id".to_string()),
            Err(Error::message("no link")),
            Ok("old-id".to_string()),
            Ok("new-id".to_string()),
        ]);
        let calls = RefCell::new(0);
        let result = wait_for_reboot(
            100,
            "old-id",
            || {
                let mut clock = clock.borrow_mut();
                clock.remove(0)
            },
            |_| {},
            || outputs.borrow_mut().remove(0),
            || {
                *calls.borrow_mut() += 1;
                Ok("ok".to_string())
            },
        )
        .unwrap();
        assert_eq!(result, "ok");
        assert_eq!(*calls.borrow(), 1);
    }

    #[test]
    fn a_failed_reboot_command_is_reported() {
        assert_eq!(reboot_failure(0, b""), None);
        assert_eq!(reboot_failure(255, b""), None);
        let message = reboot_failure(127, b"sh: reboot: not found\n").unwrap();
        assert!(message.contains("exit code 127") && message.contains("not found"), "{message}");
    }

    #[test]
    fn reboot_times_out() {
        let mut time = 0.0;
        let result = wait_for_reboot(
            14,
            "old-id",
            || {
                time += 7.0;
                time
            },
            |_| {},
            || Ok("old-id".to_string()),
            || Ok("ok".to_string()),
        );
        assert!(result.is_err());
    }
}
