//! `tizenforge reset` removes every change of TizenForge from a TV, also without a setup record.

use super::record::{Change, Record};
use super::source::Sources;
use super::{
    COLD_BOOT_KEY, OnFailure, Options, PYTHON3_ID, Run, SAMSUNG_HOME, SSH_ROOT_ID, check_link, interactive, release_remotes, yes_no,
};
use crate::error::{Error, Result};
use crate::home::home_control;
use crate::install::{CHAIN, WIFI_LIST, firewall_script, release_wifi_script, sql_literal};
use crate::paths::{HARDENING, HOME_HELPER_DIR, PARSER_DB, ROOT_HELPER_DIR, ROOT_STATUS, SDK_TMP};
use crate::session::{Host, Session, quote as q};
use serde_json::Value;

const PREFIX: &str = "io.github.tizenforge.";
/// A comma list of package IDs that the reset keeps, for tests on a TV that other work uses.
const KEEP_VARIABLE: &str = "TIZENFORGE_RESET_KEEP";
/// The last packages to go, in this order: System has Startup, the Home app until the reset, and it holds the remotes.
const LAST: [&str; 4] = ["atl", "launcher", "system.root", "system"];

/// The root folder of System. It holds the package signing keys of `install-keys.sh` and the work folder of the installer.
const SYSTEM_ROOT: &str = "/opt/usr/tizenforge";

/// The TV folders of tizenforge itself, as shell patterns.
/// The folder of System stays when the reset keeps System.
fn leftovers(keep: &[String]) -> Vec<String> {
    let mut folders = vec![
        HOME_HELPER_DIR.to_string(),
        format!("{SDK_TMP}/tizenforge-home-control"),
        // The Home worker of System without root.
        format!("{SDK_TMP}/tizenforge-system-home"),
        format!("{SDK_TMP}/.tizenforge-pull*"),
        format!("{SDK_TMP}/.tizenforge-push*"),
        format!("{SDK_TMP}/tizenforge-onboarding.pub"),
        format!("{SDK_TMP}/tizenforge-onboarding-user.pub"),
        format!("{HARDENING}/tizenforge"),
        "/tmp/tizenforge-shot-*".to_string(),
    ];
    if !keep.iter().any(|id| id == &format!("{PREFIX}system")) {
        folders.push(SYSTEM_ROOT.to_string());
    }
    if !keep.iter().any(|id| id == &format!("{PREFIX}root")) {
        folders.push(ROOT_HELPER_DIR.to_string());
        folders.push(ROOT_STATUS.to_string());
    }
    folders
}

/// Stops the running root service and its supervisor after the hook is restored.
fn stop_root_service_script() -> String {
    "for round in 1 2 3 4 5; do \
       pids=$(ps -eo pid,args | grep -F libtizenforge_root_service.so | grep -v grep | awk '{print $1}'); \
       [ -z \"$pids\" ] && break; \
       for pid in $pids; do \
         ppid=$(awk '/^PPid:/{print $2}' /proc/$pid/status 2>/dev/null); \
         [ -n \"$ppid\" ] && [ \"$ppid\" != 1 ] && kill -9 \"$ppid\" 2>/dev/null; \
         kill -9 \"$pid\" 2>/dev/null; \
       done; \
       sleep 1; \
     done; true"
        .to_string()
}

fn firewall_present() -> String {
    format!(
        "for t in /usr/sbin/iptables /usr/sbin/ip6tables; do [ -x $t ] && $t -S {CHAIN} > /dev/null 2>&1 && echo \"${{t##*/}}\"; done; true"
    )
}

/// The packages of TizenForge and the Android apps, with their versions.
fn installed(host: &dyn Host, android: &[String]) -> Result<Vec<(String, String)>> {
    let android: Vec<String> = android.iter().map(|id| sql_literal(id)).collect();
    let query = format!(
        "select package, package_version from package_info where package like '{PREFIX}%' or package in ({}) order by package",
        android.join(",")
    );
    let output = host.run(&format!("sqlite3 -readonly {PARSER_DB} {}", q(&query)), 60, true)?;
    Ok(output.lines().filter_map(|line| line.trim().split_once('|')).map(|(id, version)| (id.to_string(), version.to_string())).collect())
}

/// Sorts the packages so that System goes last.
fn removal_order(packages: &[(String, String)]) -> Vec<String> {
    let rank = |id: &str| LAST.iter().position(|name| id == format!("{PREFIX}{name}")).map_or(0, |index| index + 1);
    let mut ids: Vec<String> = packages.iter().map(|(id, _)| id.clone()).collect();
    ids.sort_by_key(|id| rank(id));
    ids
}

/// Packages that need the SSH session or Python 3 for the last checks, so they go later.
fn early_removals(own: &[(String, String)]) -> Vec<String> {
    removal_order(own).into_iter().filter(|id| id != SSH_ROOT_ID && id != PYTHON3_ID).collect()
}

fn kept() -> Vec<String> {
    std::env::var(KEEP_VARIABLE).unwrap_or_default().split(',').map(str::trim).filter(|id| !id.is_empty()).map(str::to_string).collect()
}

fn processes(host: &dyn Host, keep: &[String]) -> Result<Vec<String>> {
    let output = host.run(&format!("ps -eo pid,args | grep -F {} | grep -v -e grep -e ' ps ' ; true", q(PREFIX)), 30, false)?;
    Ok(output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !keep.iter().any(|id| line.contains(id.as_str())) && !line.contains(SSH_ROOT_ID))
        .map(str::to_string)
        .collect())
}

fn existing(host: &dyn Host, patterns: &[String]) -> Result<Vec<String>> {
    let output = host.run(&format!("for f in {}; do [ -e \"$f\" ] && echo \"$f\"; done; true", patterns.join(" ")), 30, false)?;
    Ok(output.lines().map(str::trim).filter(|line| !line.is_empty()).map(str::to_string).collect())
}

fn remote_copies(host: &dyn Host) -> Result<usize> {
    let output = host.run("grep -l -x tizenforge-remote-copy /sys/class/input/event*/device/phys 2>/dev/null | wc -l", 30, false)?;
    Ok(output.trim().parse().unwrap_or(0))
}

fn home(host: &dyn Host) -> Result<String> {
    let state = home_control(host, &["get"])?;
    Ok(state.get("home").and_then(Value::as_str).unwrap_or("").to_string())
}

/// The cold boot value from before setup, when a setup record has it.
fn recorded_cold_boot(address: &str) -> Result<Option<i32>> {
    let Some(record) = Record::load(address)? else {
        return Ok(None);
    };
    Ok(record.steps.iter().find_map(|entry| match &entry.change {
        Some(Change::Home { cold_boot, .. }) => *cold_boot,
        _ => None,
    }))
}

fn confirm(question: &str, yes: bool) -> Result<bool> {
    if yes {
        return Ok(true);
    }
    if !interactive() {
        return Err(Error::message("the reset deletes app data; add --yes to confirm it"));
    }
    yes_no(question, false)
}

pub fn reset(address: String, dry_run: bool, yes: bool, apps: bool) -> Result<i32> {
    let session = Session::with_root(address.clone());
    check_link(&address, &session)?;
    println!("The reset needs root access. It ends with the reset.");
    if !session.has_root()? {
        return Err(Error::message("tizenforge cannot use SSH (Root) on this TV, so it cannot reset it"));
    }
    let keep = kept();
    let android = crate::apk::wrappers(&session)?;
    let packages: Vec<_> = installed(&session, &android)?.into_iter().filter(|(id, _)| !keep.contains(id)).collect();
    let (wrappers, own): (Vec<_>, Vec<_>) = packages.iter().cloned().partition(|(id, _)| android.contains(id));
    let current = home(&session)?;
    let firewall = session.run(&firewall_present(), 30, false)?;
    let folders = existing(&session, &leftovers(&keep))?;
    let firewall_kept = keep.iter().any(|id| id == &format!("{PREFIX}firewall"));
    let wifi_held = !firewall_kept && !existing(&session, &[q(WIFI_LIST)])?.is_empty();

    if dry_run {
        println!("Preview for the TV at {address}. This changes nothing.");
        println!();
    }
    println!("The reset does these steps on the TV at {address}:");
    if current != SAMSUNG_HOME {
        println!("  - make Samsung Home ({SAMSUNG_HOME}) the Home app, in place of {current}");
    }
    for id in removal_order(&own) {
        println!("  - uninstall {id}");
    }
    if !firewall.trim().is_empty() {
        println!("  - delete the firewall chain {CHAIN} ({})", firewall.split_whitespace().collect::<Vec<_>>().join(", "));
    }
    if wifi_held {
        println!("  - let the WiFi profiles in {WIFI_LIST} connect again and delete the list");
    }
    for folder in &folders {
        if folder == SYSTEM_ROOT {
            println!("  - delete {folder}, with the package signing keys of install-keys.sh");
        } else {
            println!("  - delete {folder}");
        }
    }
    println!("  - restore the vendor boot hook of TizenForge Root");
    if !wrappers.is_empty() {
        println!("These Android apps use the ATL runtime. The reset removes them after a separate question:");
        for (id, version) in &wrappers {
            println!("  - {id} {version}");
        }
    }
    println!(
        "The reset deletes the data of these apps, for example the Launcher settings, the SSH keys and the package signing keys. Developer Mode stays on."
    );
    if dry_run {
        return Ok(0);
    }
    if !confirm("Continue?", yes)? {
        return Ok(1);
    }
    let remove_wrappers = !wrappers.is_empty() && (apps || (!yes && interactive() && yes_no("Remove the Android apps too?", false)?));

    let options = Options {
        optional: None,
        sources: Sources::default(),
        dry_run: false,
        on_failure: OnFailure::Stop,
        no_root: false,
        ssh_keys: None,
        yes,
    };
    let run = Run {
        host: &session,
        root: true,
        bootstrap: false,
        force_samsung_home: false,
        address: address.clone(),
        options: &options,
        record: Record::default(),
        deferred: Vec::new(),
    };
    let mut problems = Vec::new();

    println!();
    println!("Restoring Samsung Home");
    if current != SAMSUNG_HOME
        && let Err(error) = home_control(&session, &["set", SAMSUNG_HOME])
    {
        problems.push(format!("the change of the Home app failed: {error}"));
    }
    if let Some(value) = recorded_cold_boot(&address)? {
        crate::vconf::set(&session, "int", &[COLD_BOOT_KEY.to_string(), value.to_string()])?;
    }
    if let Err(error) = release_remotes(&session) {
        problems.push(error.to_string());
    }

    println!("Restoring the vendor boot hook");
    match session.run(&crate::vendor::restore_script(), 30, true) {
        Ok(output) if output.trim() == "restored" => println!("  The vendor boot hook is back"),
        Ok(_) => problems.push("the vendor boot hook did not report that it was restored".into()),
        Err(error) => problems.push(format!("the vendor boot hook restore failed: {error}")),
    }

    println!("Stopping the root service");
    let _ = session.run(&stop_root_service_script(), 30, false);

    println!("Removing the packages");
    let mut order = Vec::new();
    if remove_wrappers {
        order.extend(removal_order(&wrappers));
    }
    order.extend(early_removals(&own));
    for id in order {
        if let Err(error) = run.uninstall(&id) {
            problems.push(format!("the removal of {id} failed: {error}"));
        }
    }

    // A kept firewall adds its chain again.
    if !firewall_kept {
        println!("Removing the firewall rules");
        // The list stays also when the firewall was removed from the TV menu, which does not release the profiles.
        session.run(&release_wifi_script(), 30, false)?;
        let output = session.run(&firewall_script(), 60, false)?;
        problems.extend(output.lines().map(str::trim).filter(|line| !line.is_empty()).map(str::to_string));
    }

    let left = processes(&session, &keep)?;
    if !left.is_empty() {
        let pids: Vec<&str> = left.iter().filter_map(|line| line.split_whitespace().next()).collect();
        println!("Stopping {}", format_args!("{} remaining {}", pids.len(), if pids.len() == 1 { "process" } else { "processes" }));
        session.run(&format!("kill {} 2> /dev/null; sleep 2; true", pids.join(" ")), 30, false)?;
    }

    // The Home helper makes its folder again, so the Home check runs before the removal of the folders.
    let home_now = home(&session)?;
    if home_now != SAMSUNG_HOME {
        problems.push(format!("the Home app is {home_now}, not {SAMSUNG_HOME}"));
    }
    if own.iter().any(|(id, _)| id == PYTHON3_ID)
        && let Err(error) = run.uninstall(PYTHON3_ID)
    {
        problems.push(format!("the removal of {PYTHON3_ID} failed: {error}"));
    }

    println!("Removing the TizenForge folders");
    session.run(&format!("rm -rf {}; true", leftovers(&keep).join(" ")), 60, false)?;

    // The checks need SSH (Root), so they run before SSH (Root) stops.
    let remaining = installed(&session, &android)?;
    let expected_left = if remove_wrappers { Vec::new() } else { wrappers.clone() };
    for (id, version) in &remaining {
        if !keep.contains(id) && id != SSH_ROOT_ID && !expected_left.iter().any(|(wrapper, _)| wrapper == id) {
            problems.push(format!("{id} {version} is still installed"));
        }
    }
    let copies = remote_copies(&session)?;
    if copies > 0 {
        problems.push(format!("{copies} copies of the remote controls remain; restart the TV to remove them"));
    }
    if !firewall_kept && !session.run(&firewall_present(), 30, false)?.trim().is_empty() {
        problems.push(format!("the firewall chain {CHAIN} remains; restart the TV to remove it"));
    }
    for process in processes(&session, &keep)? {
        problems.push(format!("a process remains: {process}"));
    }
    if !firewall_kept && !existing(&session, &[q(WIFI_LIST)])?.is_empty() {
        problems.push(format!("{WIFI_LIST} remains, so some WiFi profiles do not connect at start"));
    }
    for folder in existing(&session, &leftovers(&keep))? {
        problems.push(format!("{folder} remains"));
    }

    if !keep.iter().any(|id| id == SSH_ROOT_ID) && installed(&session, &android)?.iter().any(|(id, _)| id == SSH_ROOT_ID) {
        println!("Removing {}", crate::cli::output::name(SSH_ROOT_ID));
        if let Err(error) = crate::install::uninstall(&session, SSH_ROOT_ID) {
            problems.push(format!("the removal of {SSH_ROOT_ID} failed: {error}"));
        }
    }
    println!("SSH (Root) stops at the end of the reset");
    let record = super::record::path(&address);
    if record.exists() {
        std::fs::remove_file(&record)?;
    }

    println!();
    if !expected_left.is_empty() {
        if keep.iter().any(|id| id == &format!("{PREFIX}atl")) {
            println!("These Android apps stay installed:");
        } else {
            println!("These Android apps stay installed, but they do not start without the ATL runtime:");
        }
        for (id, _) in &expected_left {
            println!("  - {id}");
        }
        println!("Remove them with `tizenforge reset --apps` or `tizenforge uninstall <id>`.");
    }
    if problems.is_empty() {
        println!("{} The Home button opens Samsung Home, and no TizenForge package, rule or service remains.", super::ui::success());
        return Ok(0);
    }
    println!("{} tizenforge could not undo these changes:", super::ui::failure());
    for problem in &problems {
        println!("  - {problem}");
    }
    println!("Write a bug report with `tizenforge report` and send it to {}.", super::ISSUES);
    Ok(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_goes_last() {
        let packages: Vec<(String, String)> = ["system", "system.root", "sshd.root", "atl", "launcher", "firewall"]
            .iter()
            .map(|name| (format!("{PREFIX}{name}"), "0.1.0".to_string()))
            .collect();
        let names: Vec<String> = removal_order(&packages).iter().map(|id| id.trim_start_matches(PREFIX).to_string()).collect();
        assert_eq!(names, ["sshd.root", "firewall", "atl", "launcher", "system.root", "system"]);
    }

    #[test]
    fn python3_stays_for_the_last_home_check() {
        let packages = vec![
            (format!("{PREFIX}sshd.tools.python3"), "0.2.0".to_string()),
            (format!("{PREFIX}root"), "0.1.0".to_string()),
            (SSH_ROOT_ID.to_string(), "0.2.0".to_string()),
        ];
        assert_eq!(early_removals(&packages), vec![format!("{PREFIX}root")]);
    }

    #[test]
    fn the_signing_keys_go_with_system() {
        assert!(leftovers(&[]).contains(&SYSTEM_ROOT.to_string()));
        assert!(!leftovers(&[format!("{PREFIX}system")]).contains(&SYSTEM_ROOT.to_string()));
    }

    #[test]
    fn the_root_service_stops_and_its_status_goes_with_root() {
        assert!(leftovers(&[]).contains(&"/opt/usr/home/owner/share/tizenforge-root.status".to_string()));
        assert!(!leftovers(&[format!("{PREFIX}root")]).contains(&"/opt/usr/home/owner/share/tizenforge-root.status".to_string()));
        let script = stop_root_service_script();
        assert!(script.contains("libtizenforge_root_service.so") && script.contains("kill"), "{script}");
        assert!(leftovers(&[]).contains(&format!("{SDK_TMP}/tizenforge-onboarding.pub")));
        assert!(leftovers(&[]).contains(&format!("{SDK_TMP}/tizenforge-onboarding-user.pub")));
    }

    #[test]
    fn the_hook_restore_script_restores_the_vendor_backup() {
        let script = crate::vendor::restore_script();
        assert!(script.contains("tizenforge-parseinfo.sh.vendor"), "{script}");
        assert!(script.contains("/opt/etc/parseinfo.sh"), "{script}");
        assert!(
            script.contains("cp -f") && script.contains("chmod 0777") && script.contains("mv -f") && script.contains("sync"),
            "{script}"
        );
    }

    #[test]
    fn the_firewall_script_removes_the_jumps_before_the_chain() {
        let script = firewall_script();
        let jump = script.find("-D OUTPUT -j TF_FIREWALL").unwrap();
        assert!(jump < script.find("-X TF_FIREWALL").unwrap());
        assert!(script.contains("ip6tables"));
    }
}
