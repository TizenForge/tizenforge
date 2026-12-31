//! `tizenforge teardown` removes TizenForge from a TV. With a setup record it restores the state before setup.

use super::helper::{Helper, POLL_INTERVAL, TIMEOUT};
use super::manifest::{Package, manifest};
use super::record::{Change, Record};
use super::source::Sources;
use super::{
    OnFailure, Options, PYTHON3_ID, ROOT_ID, Run, SAMSUNG_HOME, SSH_ROOT_ID, check_link, interactive, package_name, release_remotes, ui,
    yes_no,
};
use crate::error::{Error, Result};
use crate::home::home_control;
use crate::install::{CHAIN, WIFI_LIST, firewall_script, release_wifi_script, sql_literal};
use crate::paths::{HARDENING, HOME_HELPER_DIR, PARSER_DB, ROOT_HELPER_DIR, ROOT_STATUS, SDK_TMP};
use crate::session::{Host, Session, quote as q};
use serde_json::Value;

const PREFIX: &str = "io.github.tizenforge.";
/// Without root there is no shell, so this app restores Samsung Home and deletes the files of tizenforge.
const TEARDOWN: Helper = Helper { id: "io.github.tizenforge.teardown", title: "the Teardown app", prefix: "tizenforge-teardown." };
const ROOT_SERVICE: &str = "libtizenforge_root_service.so";
const FIREWALL_ID: &str = "io.github.tizenforge.firewall";
/// A comma list of package IDs that the teardown keeps, for tests on a TV that other work uses.
const KEEP_VARIABLE: &str = "TIZENFORGE_TEARDOWN_KEEP";
/// The last packages to go, in this order: System has Startup, the Home app until the teardown, and it holds the remotes.
const LAST: [&str; 4] = ["atl", "launcher", "system.root", "system"];

/// The root folder of System. It holds the package signing keys of `install-keys.sh` and the work folder of the installer.
const SYSTEM_ROOT: &str = "/opt/usr/tizenforge";

/// The TV folders of tizenforge itself, as shell patterns.
/// The folder of System stays when the teardown keeps System.
fn leftovers(keep: &[String]) -> Vec<String> {
    let mut folders = vec![
        HOME_HELPER_DIR.to_string(),
        format!("{SDK_TMP}/tizenforge-home-control"),
        // The Home worker of System without root.
        format!("{SDK_TMP}/tizenforge-system-home"),
        format!("{SDK_TMP}/.tizenforge-pull*"),
        format!("{SDK_TMP}/.tizenforge-push*"),
        format!("{SDK_TMP}/tizenforge-bootstrap.pub"),
        format!("{SDK_TMP}/tizenforge-bootstrap-user.pub"),
        format!("{SDK_TMP}/tizenforge-probe.*"),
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

/// Stops the root service in its own session, because the SSH connection of this command ends with the service.
/// The service can write its status again until it ends.
fn end_root_service_script() -> String {
    format!("setsid sh -c {} > /dev/null 2>&1 < /dev/null & sleep 1", q(&format!("{}; rm -f {ROOT_STATUS}", stop_root_service_script())))
}

/// Stops the running root service and its supervisor after the boot script is restored.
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

fn kept() -> Vec<String> {
    std::env::var(KEEP_VARIABLE).unwrap_or_default().split(',').map(str::trim).filter(|id| !id.is_empty()).map(str::to_string).collect()
}

/// SSH (Root) runs in these processes, so the teardown stops them last.
fn runs_ssh_root(line: &str) -> bool {
    [SSH_ROOT_ID, ROOT_SERVICE].iter().any(|part| line.contains(part)) || line.contains(&format!("{ROOT_ID}/"))
}

fn processes(host: &dyn Host, keep: &[String]) -> Result<Vec<String>> {
    let output = host.run(&format!("ps -eo pid,args | grep -F {} | grep -v -e grep -e ' ps ' ; true", q(PREFIX)), 30, false)?;
    Ok(output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !keep.iter().any(|id| line.contains(id.as_str())) && !runs_ssh_root(line))
        .map(str::to_string)
        .collect())
}

fn existing(host: &dyn Host, patterns: &[String]) -> Result<Vec<String>> {
    if patterns.is_empty() {
        return Ok(Vec::new());
    }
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

/// The first teardown can leave only Root and SSH (Root), without Python 3 for the Home helper. Then no TizenForge app
/// can be the Home app, and the teardown needs no Home check.
fn needs_home_helper(own: &[(String, String)], home_changed: bool) -> bool {
    home_changed || own.iter().any(|(id, _)| [PYTHON3_ID, &format!("{PREFIX}system"), &format!("{PREFIX}launcher")].contains(&id.as_str()))
}

/// Without `autostart`, the TV opens live TV and not the Home app at its start. Samsung Home needs the early start of the
/// TV with the cold boot value 1, and without it the TV shows only the Home animation.
pub(super) fn boots_to(state: &Value, target: &str) -> bool {
    let number = |name: &str| state.get(name).and_then(Value::as_i64);
    state.get("home_appid").and_then(Value::as_str) == Some(target)
        && number("autostart") == Some(1)
        && number("cold_boot") == Some(if target == SAMSUNG_HOME { 1 } else { 2 })
}

fn app_installed(host: &dyn Host, app: &str) -> Result<bool> {
    let query = format!("select count(*) from package_app_info where app_id={}", sql_literal(app));
    let output = host.run(&format!("sqlite3 -readonly {PARSER_DB} {}", q(&query)), 30, true)?;
    Ok(output.trim() != "0")
}

/// The oldest open Home change tells the Home app from before setup.
fn home_change(record: &Record, open: &[usize]) -> Option<(String, String, Option<String>)> {
    open.iter()
        .filter_map(|&index| match record.steps.get(index)?.change.as_ref()? {
            Change::Home { previous, startup, chosen_previous, .. } => Some((previous.clone(), startup.clone(), chosen_previous.clone())),
            _ => None,
        })
        .next_back()
}

fn record_packages(record: &Record, open: &[usize]) -> (Vec<String>, Vec<(String, String)>) {
    let mut installed = Vec::new();
    let mut kept = Vec::new();
    for &index in open {
        if let Some(Change::Package { id, previous, .. }) = &record.steps[index].change {
            match previous {
                None => {
                    if !installed.contains(id) {
                        installed.push(id.clone());
                    }
                }
                Some(version) => kept.push((id.clone(), version.clone())),
            }
        }
    }
    (installed, kept)
}

/// The packages on the TV that a teardown without root keeps. Only the record tells a version.
fn kept_lines(found: &[&str], setup_installed: &[String], kept_before: &[(String, String)]) -> Vec<String> {
    let recorded = kept_before.iter().map(|(id, version)| format!("{} {version}", package_name(id)));
    let other = found
        .iter()
        .filter(|id| !setup_installed.iter().any(|own| own == *id) && !kept_before.iter().any(|(own, _)| own == *id))
        .map(|id| package_name(id));
    recorded.chain(other).collect()
}

fn select_packages(full: bool, own: &[(String, String)], setup_installed: &[String]) -> Vec<(String, String)> {
    if full { own.to_vec() } else { own.iter().filter(|(id, _)| setup_installed.contains(id)).cloned().collect() }
}

/// What a teardown does, for the preview and the question.
#[derive(Debug, Default)]
struct Plan {
    remove: Vec<String>,
    restore: Vec<String>,
    keep: Vec<String>,
    /// The Android apps on the TV.
    android: Vec<String>,
    /// The Android runtime goes, so the Android apps that stay do not start.
    runtime_goes: bool,
    /// The files that go, only for the preview.
    files: Vec<String>,
}

impl Plan {
    fn text(&self, dry_run: bool) -> String {
        let mut text = String::new();
        let mut group = |title: &str, lines: &[String]| {
            if !lines.is_empty() {
                text.push_str(&format!("\n{title}\n"));
                lines.iter().for_each(|line| text.push_str(&format!("  - {line}\n")));
            }
        };
        group("Removes, with their settings and data", &self.remove);
        group("Restores", &self.restore);
        group("Keeps", &self.keep);
        if !self.android.is_empty() {
            let note = if self.runtime_goes { ". They do not start without the Android runtime" } else { "" };
            group(&format!("Android apps, removed only if you agree{note}"), &self.android);
        }
        if dry_run {
            group("Deletes these files on the TV", &self.files);
        }
        text.push_str("\nDeveloper Mode stays on.");
        text
    }
}

/// The answers of the user before the first change.
struct Answer {
    remove_android: bool,
}

/// Shows the plan and asks all questions. `None` means that the teardown must not start.
fn preview(plan: &Plan, address: &str, dry_run: bool, yes: bool, apps: bool) -> Result<Option<Answer>> {
    println!("{} of the TV at {address}", if dry_run { "Preview of the teardown" } else { "Teardown" });
    println!("{}", plan.text(dry_run));
    println!();
    if dry_run {
        println!("Nothing changed. To start, run the same command without --dry-run.");
        return Ok(None);
    }
    let ask_apps = !plan.android.is_empty() && !apps && !yes && interactive();
    let remove_android = !plan.android.is_empty() && (apps || (ask_apps && yes_no("Remove the Android apps too?", false)?));
    if !confirm("Remove TizenForge from this TV?", yes)? {
        println!("Nothing changed.");
        return Ok(None);
    }
    println!();
    Ok(Some(Answer { remove_android }))
}

/// Removes the packages of the connection. After a problem they stay, because a second teardown needs them.
fn remove_last(run: &mut Run, problems: &mut Vec<String>) {
    if !problems.is_empty() {
        if !run.deferred.is_empty() {
            let names: Vec<String> = run.deferred.iter().map(|id| package_name(id)).collect();
            println!("  - Kept for the next teardown: {}", names.join(", "));
        }
        return;
    }
    if let Err(error) = run.uninstall_deferred() {
        problems.push(format!("the removal of a last package failed: {error}"));
    }
}

/// Prints the result and returns the exit code. Without problems, it deletes the setup record.
fn finish(
    address: &str,
    home: Option<&str>,
    android_left: &[String],
    runtime_left: bool,
    still: &[String],
    problems: &[String],
) -> Result<i32> {
    println!();
    if !android_left.is_empty() {
        let note = if runtime_left { "" } else { ", but they do not start without the Android runtime" };
        println!("These Android apps stay installed{note}:");
        android_left.iter().for_each(|id| println!("  - {id}"));
        println!("To remove one, run `tizenforge uninstall <id>`.");
        println!();
    }
    if !still.is_empty() {
        println!("These tools stay installed, because setup did not install them:");
        still.iter().for_each(|id| println!("  - {}", package_name(id)));
        println!("To remove them too, run `tizenforge teardown --all`.");
        println!();
    }
    if problems.is_empty() {
        forget(address)?;
        let opens_samsung = home == Some(SAMSUNG_HOME);
        let home = home.map_or("The Home app did not change".to_string(), |home| format!("The Home button opens {}", package_name(home)));
        println!("{} The teardown is complete. {home}.", ui::success());
        if opens_samsung {
            // The Launcher has ended, and live TV shows behind it.
            super::show_app(&Session::new(address), SAMSUNG_HOME, SAMSUNG_HOME);
        }
        println!("Restart the TV to end the last services. {}", super::RESTART_STEPS);
        println!("To set up the TV again, run `tizenforge setup`.");
        return Ok(0);
    }
    println!("{} The teardown is not complete:", ui::failure());
    problems.iter().for_each(|problem| println!("  - {problem}"));
    println!("Run `tizenforge teardown` again. If a problem stays, send us the file of `tizenforge report`: {}", super::ISSUES);
    Ok(1)
}

/// The TizenForge packages on the TV, read over SDB.
fn installed_over_sdb(address: &str) -> Result<Vec<&'static Package>> {
    let sdb = Session::new(address);
    let mut found = Vec::new();
    for package in &manifest().packages {
        if crate::install::pkgmgr_has(&sdb, &package.id)? {
            found.push(package);
        }
    }
    Ok(found)
}

fn confirm(question: &str, yes: bool) -> Result<bool> {
    if yes {
        return Ok(true);
    }
    if !interactive() {
        return Err(Error::message("the teardown deletes app data; add --yes to confirm it"));
    }
    yes_no(question, false)
}

pub fn teardown(address: String, all: bool, dry_run: bool, yes: bool, apps: bool) -> Result<i32> {
    let record = Record::load(&address)?.unwrap_or_default();
    if record.flow.as_deref() == Some(super::tizen3::FLOW_ID) || super::tizen3::is_tizen3(&address) {
        return super::tizen3::teardown(address, all, dry_run, yes, apps);
    }
    let open = record.changes_to_revert();
    let root_session = Session::with_root(address.clone());
    check_link(&address, &root_session)?;
    if root_session.has_root()? {
        return teardown_with_root(address, record, open, all, dry_run, yes, apps);
    }
    let needs_root = all
        || !record.no_root
        || open.is_empty()
        || open.iter().any(|&index| match &record.steps[index].change {
            Some(Change::Home { .. }) => true,
            Some(Change::Package { id, .. }) => manifest().packages.iter().any(|package| &package.id == id && package.root),
            _ => false,
        });
    if needs_root {
        let found = installed_over_sdb(&address)?;
        if found.is_empty() {
            println!("TizenForge is not installed on the TV at {address}. There is nothing to remove.");
            if !dry_run {
                forget(&address)?;
            }
            return Ok(0);
        }
        return Err(Error::message(no_access(&found)));
    }
    teardown_without_root(address, record, open, dry_run, yes, apps)
}

/// Deletes the setup record of the TV.
fn forget(address: &str) -> Result<()> {
    let path = super::record::path(address);
    if path.exists() {
        std::fs::remove_file(&path)?;
    }
    Ok(())
}

/// The error of a teardown that needs root and cannot log in.
fn no_access(found: &[&Package]) -> String {
    let names: Vec<&str> = found.iter().map(|package| package.title.as_str()).collect();
    format!(
        "the teardown needs SSH (Root), which does not log in. Nothing changed.\nOn the TV: {}\nIf you set up root on this TV, restart the TV and check your SSH key. To repair root:\n  tizenforge install ssh-root\nWithout root, remove one tool at a time:\n  tizenforge uninstall <tool>",
        names.join(", ")
    )
}

fn teardown_with_root(address: String, record: Record, open: Vec<usize>, all: bool, dry_run: bool, yes: bool, apps: bool) -> Result<i32> {
    let session = Session::with_root(address.clone());
    let record_mode = !open.is_empty();
    let full = all || !record_mode;
    let keep = kept();
    let android = crate::apk::wrappers(&session)?;
    let packages: Vec<_> = installed(&session, &android)?.into_iter().filter(|(id, _)| !keep.contains(id)).collect();
    let (wrappers, own): (Vec<_>, Vec<_>) = packages.iter().cloned().partition(|(id, _)| android.contains(id));
    let (setup_installed, _) = record_packages(&record, &open);
    let own_selected = select_packages(full, &own, &setup_installed);
    let mut keep_ids = keep.clone();
    for (id, _) in &own {
        if !own_selected.iter().any(|(selected, _)| selected == id) {
            keep_ids.push(id.clone());
        }
    }
    let firewall_kept = keep_ids.iter().any(|id| id == FIREWALL_ID);
    let root_kept = keep.iter().any(|id| id == ROOT_ID);
    let remove_root = !root_kept && (own_selected.iter().any(|(id, _)| id == ROOT_ID) || setup_installed.iter().any(|id| id == ROOT_ID));
    let restore_boot_script = !root_kept && (full || remove_root);
    let change = home_change(&record, &open);
    let target_home = if let Some((previous, ..)) = &change {
        if all || previous.is_empty() || (previous != SAMSUNG_HOME && !app_installed(&session, previous)?) {
            SAMSUNG_HOME.to_string()
        } else {
            previous.clone()
        }
    } else {
        SAMSUNG_HOME.to_string()
    };
    let check_home = needs_home_helper(&own, change.is_some());
    let current = if check_home { home(&session)? } else { SAMSUNG_HOME.to_string() };
    let firewall = session.run(&firewall_present(), 30, false)?;
    let folders = existing(&session, &leftovers(&keep_ids))?;
    let wifi_held = !firewall_kept && !existing(&session, &[q(WIFI_LIST)])?.is_empty();

    let titled = |(id, version): &(String, String)| format!("{} {version}", package_name(id));
    let version_of = |id: &String| own_selected.iter().find(|(own, _)| own == id).map(titled);
    let mut plan = Plan {
        remove: removal_order(&own_selected).iter().filter_map(version_of).collect(),
        keep: own.iter().filter(|(id, _)| !own_selected.iter().any(|(selected, _)| selected == id)).map(titled).collect(),
        android: wrappers.iter().map(|(id, version)| format!("{id} {version}")).collect(),
        runtime_goes: own_selected.iter().any(|(id, _)| id == &format!("{PREFIX}atl")),
        files: folders.clone(),
        ..Plan::default()
    };
    if folders.iter().any(|folder| folder == SYSTEM_ROOT) {
        plan.remove.push("the package signing keys of install-keys.sh".into());
    }
    if !firewall.trim().is_empty() && !firewall_kept {
        plan.remove.push("the active firewall rules".into());
    }
    if check_home {
        plan.restore.push(if current == target_home {
            format!("{} as your Home app, also at the start of the TV", package_name(&target_home))
        } else {
            format!("{} as your Home app, in place of {}", package_name(&target_home), package_name(&current))
        });
    }
    if restore_boot_script {
        plan.restore.push("the boot script of the TV".into());
    }
    if wifi_held {
        plan.restore.push("the automatic connection of the saved WiFi networks".into());
    }
    let Some(answer) = preview(&plan, &address, dry_run, yes, apps)? else {
        return Ok(i32::from(!dry_run));
    };
    let remove_wrappers = answer.remove_android;

    let options = Options {
        optional: None,
        sources: Sources::default(),
        dry_run: false,
        on_failure: OnFailure::Stop,
        no_root: false,
        ssh_keys: None,
        yes,
        sign_dir: None,
    };
    let mut run = Run {
        host: &session,
        root: true,
        bootstrap: false,
        force_samsung_home: all || change.is_none(),
        address: address.clone(),
        options: &options,
        keys: None,
        record,
        deferred: Vec::new(),
    };
    let mut problems = Vec::new();

    println!("Restoring the TV");
    if let Some((previous, startup, chosen_previous)) = &change
        && let Err(error) = run.restore_home(previous, startup, chosen_previous.as_deref())
    {
        problems.push(format!("the change of the Home app failed: {error}"));
    } else if change.is_none() && check_home {
        match home_control(&session, &["get"]) {
            Ok(state) => {
                let current_home = state.get("home").and_then(Value::as_str).unwrap_or("");
                if (current_home != target_home || !boots_to(&state, &target_home))
                    && let Err(error) = home_control(&session, &["set", SAMSUNG_HOME])
                {
                    problems.push(format!("the change of the Home app failed: {error}"));
                }
            }
            Err(error) => problems.push(format!("the Home app check failed: {error}")),
        }
    }

    if let Err(error) = release_remotes(&session) {
        problems.push(error.to_string());
    }
    if restore_boot_script {
        match session.run(&crate::vendor::restore_script(), 30, true) {
            Ok(output) if output.trim() == "restored" => println!("  {} The boot script of the TV is back", ui::success()),
            Ok(_) => problems.push("the vendor boot script did not report that it was restored".into()),
            Err(error) => problems.push(format!("the vendor boot script restore failed: {error}")),
        }
    }

    println!("Removing the tools");
    let mut order = removal_order(&own_selected);
    if remove_wrappers {
        let mut wrapper_order = removal_order(&wrappers);
        wrapper_order.extend(order);
        order = wrapper_order;
    }
    for id in order {
        if run.is_last_package(&id) {
            run.defer(&id);
            continue;
        }
        if let Err(error) = run.uninstall(&id) {
            problems.push(format!("the removal of {id} failed: {error}"));
        }
    }

    if !firewall_kept {
        // The list stays also when the firewall was removed from the TV menu, which does not release the profiles.
        if let Err(error) = session.run(&release_wifi_script(), 30, false) {
            problems.push(format!("cannot release the WiFi profiles: {error}"));
        }
        match session.run(&firewall_script(), 60, false) {
            Ok(output) => problems.extend(output.lines().map(str::trim).filter(|line| !line.is_empty()).map(str::to_string)),
            Err(error) => problems.push(format!("cannot remove the firewall rules: {error}")),
        }
    }

    match processes(&session, &keep_ids) {
        Ok(left) if !left.is_empty() => {
            let pids: Vec<&str> = left.iter().filter_map(|line| line.split_whitespace().next()).collect();
            let _ = session.run(&format!("kill {} 2> /dev/null; sleep 2; true", pids.join(" ")), 30, false);
        }
        Ok(_) => {}
        Err(error) => problems.push(format!("cannot list the TizenForge processes: {error}")),
    }

    // The Home helper makes its folder again, so the Home check runs before the removal of the folders.
    if check_home {
        match home_control(&session, &["get"]) {
            Ok(state) => {
                let current_home = state.get("home").and_then(Value::as_str).unwrap_or("");
                if current_home != target_home {
                    problems.push(format!("the Home app is {current_home}, not {target_home}"));
                } else if !boots_to(&state, &target_home) {
                    let boot = state.get("home_appid").and_then(Value::as_str).unwrap_or("");
                    problems.push(format!("the TV boot keys select {boot}, not {target_home}"));
                }
            }
            Err(error) => problems.push(format!("the Home app check failed: {error}")),
        }
    }

    if let Err(error) = session.run(&format!("rm -rf {}; true", leftovers(&keep_ids).join(" ")), 60, false) {
        problems.push(format!("cannot remove the TizenForge folders: {error}"));
    }

    let expected_left: Vec<String> = if remove_wrappers { Vec::new() } else { wrappers.iter().map(|(id, _)| id.clone()).collect() };
    let mut planned: Vec<String> = own_selected.iter().map(|(id, _)| id.clone()).collect();
    if remove_wrappers {
        planned.extend(wrappers.iter().map(|(id, _)| id.clone()));
    }
    let remaining_after = installed(&session, &android)?;
    for (id, version) in &remaining_after {
        if keep.contains(id) || run.deferred.contains(id) || expected_left.contains(id) {
            continue;
        }
        if planned.contains(id) {
            problems.push(format!("{id} {version} is still installed"));
        }
    }
    let still: Vec<String> = remaining_after
        .iter()
        .map(|(id, _)| id.clone())
        .filter(|id| !keep.contains(id) && !planned.contains(id) && !expected_left.contains(id) && !run.deferred.contains(id))
        .collect();
    let copies = remote_copies(&session)?;
    if copies > 0 {
        problems.push(format!("{copies} copies of the remote controls remain; restart the TV to remove them"));
    }
    if !firewall_kept && !session.run(&firewall_present(), 30, false)?.trim().is_empty() {
        problems.push(format!("the firewall chain {CHAIN} remains; restart the TV to remove it"));
    }
    for process in processes(&session, &keep_ids)? {
        problems.push(format!("a process remains: {process}"));
    }
    if !firewall_kept && !existing(&session, &[q(WIFI_LIST)])?.is_empty() {
        problems.push(format!("{WIFI_LIST} remains, so some WiFi profiles do not connect at start"));
    }
    for folder in existing(&session, &checked_leftovers(&keep_ids))? {
        problems.push(format!("{folder} remains"));
    }
    if restore_boot_script && problems.is_empty() {
        // The connection can end before the reply.
        let _ = session.run(&end_root_service_script(), 30, false);
    }
    remove_last(&mut run, &mut problems);
    let runtime_left = keep_ids.contains(&format!("{PREFIX}atl"));
    finish(&address, check_home.then_some(target_home.as_str()), &expected_left, runtime_left, &still, &problems)
}

fn teardown_without_root(address: String, mut record: Record, open: Vec<usize>, dry_run: bool, yes: bool, apps: bool) -> Result<i32> {
    let user = &Session::new(address.clone());
    let keep = kept();
    let wrappers: Vec<String> = crate::apk::wrappers(user)?.into_iter().filter(|id| !keep.contains(id)).collect();
    let (setup_installed, kept_before) = record_packages(&record, &open);
    let mut keep_ids = keep.clone();
    keep_ids.extend(kept_before.iter().map(|(id, _)| id.clone()));

    let runtime = format!("{PREFIX}atl");
    let found: Vec<&str> = installed_over_sdb(&address)?.iter().map(|package| package.id.as_str()).collect();
    let plan = Plan {
        remove: setup_installed.iter().filter(|id| !keep.contains(id)).map(|id| package_name(id)).collect(),
        restore: vec!["Samsung Home at the start of the TV".into()],
        keep: kept_lines(&found, &setup_installed, &kept_before),
        android: wrappers.clone(),
        runtime_goes: setup_installed.contains(&runtime) && !keep.contains(&runtime),
        files: Vec::new(),
    };
    let Some(answer) = preview(&plan, &address, dry_run, yes, apps)? else {
        return Ok(i32::from(!dry_run));
    };
    let remove_wrappers = answer.remove_android;

    for entry in &mut record.steps {
        if let Some(Change::Package { id, .. }) = &entry.change
            && keep.contains(id)
        {
            entry.change = None;
        }
    }
    let options = Options {
        optional: None,
        sources: Sources::default(),
        dry_run: false,
        on_failure: OnFailure::Stop,
        no_root: true,
        ssh_keys: None,
        yes,
        sign_dir: None,
    };
    let mut run = Run {
        host: user,
        root: false,
        bootstrap: false,
        force_samsung_home: true,
        address: address.clone(),
        options: &options,
        keys: None,
        record,
        deferred: Vec::new(),
    };
    let mut problems = Vec::new();

    TEARDOWN.install(user, &crate::session::asset("teardown.tpk")?, None)?;
    if let Err(error) = TEARDOWN.ask(user, "restore\n", TIMEOUT, POLL_INTERVAL) {
        TEARDOWN.uninstall(user)?;
        return Err(Error::message(format!("{error}. Teardown removed no package")));
    }
    println!("  {} The TV starts with Samsung Home", ui::success());

    if remove_wrappers {
        let pairs: Vec<(String, String)> = wrappers.iter().map(|id| (id.clone(), String::new())).collect();
        for id in removal_order(&pairs) {
            if let Err(error) = run.uninstall(&id) {
                problems.push(format!("the removal of {id} failed: {error}"));
            }
        }
    }
    if let Err(error) = run.rollback() {
        problems.push(format!("the undo of setup failed: {error}"));
    }

    let expected_left: Vec<String> = if remove_wrappers { Vec::new() } else { wrappers.clone() };
    let mut planned: Vec<String> = setup_installed.clone();
    if remove_wrappers {
        planned.extend(wrappers.clone());
    }
    let mut remaining = Vec::new();
    for package in &manifest().packages {
        if keep.contains(&package.id) {
            continue;
        }
        match run.installed_version(&package.id) {
            Ok(Some(_)) => {
                if planned.contains(&package.id) {
                    problems.push(format!("{} is still installed", package.id));
                } else {
                    remaining.push(package.id.clone());
                }
            }
            Ok(None) => {}
            Err(error) => problems.push(format!("cannot check {}: {error}", package.id)),
        }
    }
    if remove_wrappers {
        match crate::apk::wrappers(user) {
            Ok(left) => {
                for id in left {
                    if !expected_left.contains(&id) {
                        problems.push(format!("{id} is still installed"));
                    }
                }
            }
            Err(error) => problems.push(format!("cannot check the Android apps: {error}")),
        }
    }
    keep_ids.extend(remaining.iter().cloned());

    if let Err(error) = clean(user) {
        problems.push(error.to_string());
    }
    if let Err(error) = TEARDOWN.uninstall(user) {
        problems.push(error.to_string());
    }
    finish(&address, Some(SAMSUNG_HOME), &expected_left, keep_ids.contains(&runtime), &remaining, &problems)
}

/// The leftovers that must be gone before the last step. The root service writes its status file until that step stops it.
fn checked_leftovers(keep: &[String]) -> Vec<String> {
    leftovers(keep).into_iter().filter(|path| path != ROOT_STATUS).collect()
}

/// Checks the start app again and deletes the files of tizenforge in the staging folder.
fn clean(user: &dyn Host) -> Result<()> {
    let token = TEARDOWN.ask(user, "clean\n", TIMEOUT, POLL_INTERVAL)?;
    // The app deletes its answer after this file tells that the PC read it.
    user.push_to_sdk_tmp(b"", &format!("{SDK_TMP}/{}{token}.read", TEARDOWN.prefix), 0o644)?;
    let mut left = Vec::new();
    for _ in 0..20 {
        std::thread::sleep(POLL_INTERVAL);
        left = staged(&user.list(SDK_TMP)?);
        if left.is_empty() {
            return Ok(());
        }
    }
    Err(Error::message(format!("these files remain in {SDK_TMP}: {}", left.join(", "))))
}

fn staged(names: &[String]) -> Vec<String> {
    names.iter().filter(|name| name.starts_with("tizenforge-") || name.starts_with(".tizenforge-")).cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::setup::record::{State, StepRecord};

    fn entry(step: &str, change: Change) -> StepRecord {
        StepRecord { step: step.into(), state: State::Done, time: 1, release: None, change: Some(change), check: None, error: None }
    }

    #[test]
    fn a_record_tells_installed_and_kept_packages() {
        let mut record = Record::default();
        record.push(entry(
            "system",
            Change::Package { id: "io.github.tizenforge.system".into(), version: "0.2.0".into(), previous: Some("0.1.0".into()) },
        ));
        record.push(entry(
            "launcher",
            Change::Package { id: "io.github.tizenforge.launcher".into(), version: "0.1.0".into(), previous: None },
        ));
        let open = record.changes_to_revert();
        let (installed, kept) = record_packages(&record, &open);
        assert_eq!(installed, ["io.github.tizenforge.launcher"]);
        assert_eq!(kept, [("io.github.tizenforge.system".to_string(), "0.1.0".to_string())]);
    }

    #[test]
    fn a_preview_without_root_names_the_packages_that_setup_did_not_install() {
        let found = ["io.github.tizenforge.root", "io.github.tizenforge.system", "io.github.tizenforge.launcher"];
        let installed = ["io.github.tizenforge.launcher".to_string()];
        let kept = [("io.github.tizenforge.system".to_string(), "0.1.0".to_string())];
        assert_eq!(kept_lines(&found, &installed, &kept), ["TizenForge System 0.1.0", "TizenForge Root"]);
    }

    #[test]
    fn a_record_keeps_packages_that_existed_before_setup() {
        let own = vec![
            ("io.github.tizenforge.system".to_string(), "0.2.0".to_string()),
            ("io.github.tizenforge.launcher".to_string(), "0.1.0".to_string()),
        ];
        let setup_installed = vec!["io.github.tizenforge.system".to_string()];
        let selected: Vec<String> = select_packages(false, &own, &setup_installed).into_iter().map(|(id, _)| id).collect();
        assert_eq!(selected, ["io.github.tizenforge.system"]);
        assert_eq!(select_packages(true, &own, &setup_installed).len(), 2);
    }

    #[test]
    fn the_oldest_home_change_is_the_state_before_setup() {
        let mut record = Record::default();
        let home = |previous: &str, cold_boot: Option<i32>, chosen_previous: Option<&str>, chosen: &str| Change::Home {
            previous: previous.into(),
            cold_boot,
            startup: "io.github.tizenforge.system.startup".into(),
            chosen_previous: chosen_previous.map(Into::into),
            chosen: chosen.into(),
        };
        record.push(entry("home", home(SAMSUNG_HOME, Some(1), None, "org.example.one")));
        record.push(entry("home", home("io.github.tizenforge.system.startup", Some(2), Some("org.example.one"), "org.example.two")));
        let open = record.changes_to_revert();
        let change = home_change(&record, &open).unwrap();
        assert_eq!(change.0, SAMSUNG_HOME);
    }

    #[test]
    fn the_plan_groups_the_effects_and_names_the_files_only_in_a_preview() {
        let plan = Plan {
            remove: vec!["TizenForge Launcher 0.2.0".into()],
            restore: vec!["Samsung Home as your Home app".into()],
            android: vec!["org.example.tv 1.0".into()],
            runtime_goes: true,
            files: vec!["/opt/example".into()],
            ..Plan::default()
        };
        let text = plan.text(false);
        assert!(text.starts_with("\nRemoves, with their settings and data\n  - TizenForge Launcher 0.2.0\n\nRestores\n"), "{text}");
        assert!(
            text.contains("only if you agree. They do not start") && !text.contains("Keeps") && !text.contains("/opt/example"),
            "{text}"
        );
        assert!(plan.text(true).contains("\n  - /opt/example\n"));
    }

    #[test]
    fn a_teardown_without_access_names_the_tools_and_the_repair() {
        let launcher = super::super::manifest::find("launcher").unwrap();
        let root = no_access(&[launcher]);
        assert!(
            root.contains("SSH (Root)") && root.contains("TizenForge Launcher") && root.contains("tizenforge uninstall <tool>"),
            "{root}"
        );
    }

    #[test]
    fn only_the_staged_files_of_tizenforge_count() {
        let names = ["tizenforge-teardown.ab.ok", ".tizenforge-push.1", "device_id", "on-demand"].map(String::from);
        assert_eq!(staged(&names), ["tizenforge-teardown.ab.ok", ".tizenforge-push.1"]);
    }

    #[test]
    fn a_full_teardown_of_only_the_root_packages_needs_no_home_helper() {
        let own = |names: &[&str]| names.iter().map(|name| (format!("{PREFIX}{name}"), "0.1.0".to_string())).collect::<Vec<_>>();
        assert!(!needs_home_helper(&own(&["root", "sshd.root"]), false));
        assert!(needs_home_helper(&own(&["root", "sshd.root"]), true), "the record has a Home change to undo");
        for name in ["system", "launcher", "sshd.tools.python3"] {
            assert!(needs_home_helper(&own(&["root", name]), false), "{name}");
        }
    }

    #[test]
    fn the_process_check_keeps_the_connection() {
        assert!(runs_ssh_root("1598 corerun TizenForge.Loader.dll --library libtizenforge_root_service.so"));
        assert!(runs_ssh_root("1220 /run/tizenforge-root-view/tfdotnet TizenForge.Loader.dll --library libtizenforge_root_service.so"));
        assert!(runs_ssh_root("1367 /opt/usr/apps/io.github.tizenforge.sshd.root/bin/TizenForge.Loader.dll"));
        assert!(!runs_ssh_root("3835 /opt/usr/apps/io.github.tizenforge.system.root/bin/TizenForge.Loader.dll"));
    }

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
    fn the_signing_keys_go_with_system() {
        assert!(leftovers(&[]).contains(&SYSTEM_ROOT.to_string()));
        assert!(!leftovers(&[format!("{PREFIX}system")]).contains(&SYSTEM_ROOT.to_string()));
    }

    #[test]
    fn the_root_service_stops_and_its_status_goes_with_root() {
        assert!(leftovers(&[]).contains(&"/opt/usr/home/owner/share/tizenforge-root.status".to_string()));
        assert!(!leftovers(&[format!("{PREFIX}root")]).contains(&"/opt/usr/home/owner/share/tizenforge-root.status".to_string()));
        assert!(!checked_leftovers(&[]).contains(&ROOT_STATUS.to_string()), "the last step removes it");
        let script = stop_root_service_script();
        assert!(script.contains("libtizenforge_root_service.so") && script.contains("kill"), "{script}");
        let end = end_root_service_script();
        assert!(end.starts_with("setsid ") && end.contains("rm -f /opt/usr/home/owner/share/tizenforge-root.status"), "{end}");
        assert!(leftovers(&[]).contains(&format!("{SDK_TMP}/tizenforge-bootstrap.pub")));
        assert!(leftovers(&[]).contains(&format!("{SDK_TMP}/tizenforge-bootstrap-user.pub")));
    }

    #[test]
    fn the_boot_script_restore_script_restores_the_vendor_backup() {
        let script = crate::vendor::restore_script();
        assert!(script.contains("tizenforge-parseinfo.sh.vendor"), "{script}");
        assert!(script.contains("/opt/etc/parseinfo.sh"), "{script}");
        assert!(
            script.contains("cp -f") && script.contains("chmod 0777") && script.contains("mv -f") && script.contains("sync"),
            "{script}"
        );
    }

    #[test]
    fn samsung_home_needs_its_own_start_values() {
        let state =
            |app: &str, autostart: i64, cold: i64| serde_json::json!({"home_appid": app, "autostart": autostart, "cold_boot": cold});
        assert!(boots_to(&state(SAMSUNG_HOME, 1, 1), SAMSUNG_HOME));
        assert!(!boots_to(&state(SAMSUNG_HOME, 0, 1), SAMSUNG_HOME), "the TV opens live TV");
        assert!(!boots_to(&state(SAMSUNG_HOME, 1, 2), SAMSUNG_HOME), "the value of the Launcher stays");
        assert!(!boots_to(&state("org.example.launcher", 1, 2), SAMSUNG_HOME));
        assert!(boots_to(&state("org.example.launcher", 1, 2), "org.example.launcher"));
    }

    #[test]
    fn the_firewall_script_removes_the_jumps_before_the_chain() {
        let script = firewall_script();
        let jump = script.find("-D OUTPUT -j TF_FIREWALL").unwrap();
        assert!(jump < script.find("-X TF_FIREWALL").unwrap());
        assert!(script.contains("ip6tables"));
    }
}
