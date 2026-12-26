//! The generic reference executor for signed setup plans.
//!
//! The executor does not know TizenForge package IDs, package order or device
//! commands. It asks the backend traits to probe, install, verify and prompt.

use crate::envelope::VerifiedPlan;
use crate::error::ExecutorError;
use crate::model::{Action, Autostart, Flow, PackageFact, Plan, PreflightCheck, Step, StorePolicy, UserActionKind, compare_versions};
use crate::resolve::{Resolution, compatibility_matches, condition_holds, resolve, select_flow};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::time::Duration;

/// The version of the serialized execution state.
pub const STATE_FORMAT_VERSION: u32 = 1;

/// The facts that the device probe reads once before execution.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DeviceInfo {
    pub model: String,
    /// The dot-separated Tizen version, for example `7.0`.
    pub tizen_version: String,
    pub firmware: String,
    /// The CPU architecture, for example `armv7`.
    pub architecture: String,
    pub developer_mode: bool,
    pub sdb_connected: bool,
    pub certificates_ok: bool,
    pub free_bytes: u64,
    pub home_app: Option<String>,
    /// The installed package IDs and their versions.
    pub installed_packages: BTreeMap<String, String>,
    /// The capabilities that already exist on the TV, for example `root` or `tfr1`.
    pub capabilities: BTreeSet<String>,
    pub probe_ok: bool,
}

/// True when the device already runs this version or a newer one.
pub fn installed_satisfies(installed: &str, pinned: &str) -> bool {
    if installed == pinned {
        return true;
    }
    compare_versions(installed, pinned).is_ok_and(|ordering| ordering != Ordering::Less)
}

/// Who runs the plan. TV-Store refuses host-only flows and host-only actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ExecutionContext {
    Cli,
    TvStore,
}

impl fmt::Display for ExecutionContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExecutionContext::Cli => f.write_str("cli"),
            ExecutionContext::TvStore => f.write_str("tv-store"),
        }
    }
}

/// Reads the state of the TV.
pub trait DeviceProbe {
    fn probe(&mut self) -> Result<DeviceInfo, ExecutorError>;
}

/// A fetched package file on the host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Artifact {
    /// The path or location of the fetched file for the installer.
    pub location: String,
    /// The SHA-256 of the fetched bytes as 64 hex digits.
    pub sha256: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstallOptions {
    pub autostart: Autostart,
}

/// Fetches and installs TPK files. The executor checks the SHA-256 before install.
pub trait Installer {
    /// Returns the installed version of the package, or `None` when it is not installed.
    fn installed_version(&mut self, package: &PackageFact) -> Result<Option<String>, ExecutorError>;
    /// Fetches the package bytes and returns their location and SHA-256.
    fn fetch(&mut self, package: &PackageFact) -> Result<Artifact, ExecutorError>;
    /// Installs the fetched package on the TV.
    fn install(&mut self, package: &PackageFact, artifact: &Artifact, options: InstallOptions) -> Result<(), ExecutorError>;
}

/// A host-only operation that the CLI adapter runs.
#[derive(Debug, Clone, PartialEq)]
pub struct HostOnlyRequest<'a> {
    pub step_id: &'a str,
    pub operation: &'a str,
    pub description: &'a str,
    pub parameters: &'a serde_json::Map<String, serde_json::Value>,
}

/// Runs device actions that the plan names. The executor supplies no package IDs.
pub trait DeviceActions {
    fn launch_app(&mut self, app_id: &str, hidden: bool) -> Result<(), ExecutorError>;
    fn verify_package(&mut self, package: &PackageFact) -> Result<(), ExecutorError>;
    fn verify_root_service(&mut self, timeout: Duration) -> Result<(), ExecutorError>;
    fn verify_service(
        &mut self,
        package: &PackageFact,
        service: Option<&str>,
        port: Option<u16>,
        login: Option<&str>,
        timeout: Duration,
    ) -> Result<(), ExecutorError>;
    fn set_home(&mut self, app_id: &str) -> Result<(), ExecutorError>;
    fn verify_home(&mut self, app_id: &str) -> Result<(), ExecutorError>;
    fn start_service(&mut self, package: &PackageFact, service: Option<&str>) -> Result<(), ExecutorError>;
    fn host_only(&mut self, request: HostOnlyRequest<'_>) -> Result<(), ExecutorError>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UserActionOutcome {
    Completed,
    Incomplete,
}

/// Asks the user for a restart confirmation and for user actions on the TV.
pub trait Prompt {
    /// Returns true when the user confirms the restart. The executor never restarts the TV.
    fn confirm_restart(&mut self, step: &Step, reason: &str) -> Result<bool, ExecutorError>;
    fn user_action(&mut self, step: &Step, kind: UserActionKind, prompt: &str) -> Result<UserActionOutcome, ExecutorError>;
}

/// Waits without a real sleep in tests.
pub trait Clock {
    fn sleep(&mut self, duration: Duration);
}

#[derive(Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn sleep(&mut self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

/// The backend of one execution.
pub struct Backend<'a> {
    pub probe: &'a mut dyn DeviceProbe,
    pub installer: &'a mut dyn Installer,
    pub actions: &'a mut dyn DeviceActions,
    pub prompt: &'a mut dyn Prompt,
    pub clock: &'a mut dyn Clock,
}

#[derive(Debug, Clone)]
pub struct ExecuteOptions {
    pub context: ExecutionContext,
    /// The selected feature IDs. `None` selects the default features of the flow.
    pub features: Option<Vec<String>>,
    /// The state from an earlier run, to resume after a restart or a stop.
    pub resume: Option<ExecutionState>,
}

impl ExecuteOptions {
    pub fn new(context: ExecutionContext) -> Self {
        Self { context, features: None, resume: None }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AwaitingRestart {
    pub step_id: String,
    pub reason: String,
}

/// The serializable progress of a run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionState {
    pub format_version: u32,
    pub plan_version: String,
    pub flow_id: String,
    pub selected_features: Vec<String>,
    pub needed_packages: Vec<String>,
    pub next_step: usize,
    pub completed_steps: Vec<String>,
    pub skipped_steps: Vec<String>,
    pub awaiting_restart: Option<AwaitingRestart>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "kebab-case")]
pub enum InstallOutcome {
    Installed,
    AlreadyInstalled { installed_version: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstalledPackage {
    pub package: String,
    pub id: String,
    pub version: String,
    pub outcome: InstallOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionReport {
    pub context: ExecutionContext,
    pub plan_version: String,
    pub flow_id: String,
    pub selected_features: Vec<String>,
    pub needed_packages: Vec<String>,
    pub completed_steps: Vec<String>,
    pub skipped_steps: Vec<String>,
    pub installed: Vec<InstalledPackage>,
    pub logs: Vec<String>,
    pub state: ExecutionState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "kebab-case")]
pub enum StopReason {
    RestartDeclined { step_id: String },
    UserActionIncomplete { step_id: String, action_id: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecutionOutcome {
    Completed(ExecutionReport),
    AwaitingRestart(ExecutionReport),
    Stopped { report: ExecutionReport, reason: StopReason },
}

impl ExecutionOutcome {
    pub fn report(&self) -> &ExecutionReport {
        match self {
            ExecutionOutcome::Completed(report) | ExecutionOutcome::AwaitingRestart(report) | ExecutionOutcome::Stopped { report, .. } => {
                report
            }
        }
    }

    pub fn state(&self) -> &ExecutionState {
        &self.report().state
    }
}

/// Runs a verified setup plan against a device through the backend traits.
///
/// The flow is selected from the Tizen version and architecture of the device.
/// TV-Store refuses host-only or non-store flows before it resolves features or runs a step.
pub fn execute(verified: &VerifiedPlan, options: ExecuteOptions, backend: Backend<'_>) -> Result<ExecutionOutcome, ExecutorError> {
    let plan = verified.plan();
    let device = backend.probe.probe()?;
    let flow = select_flow(plan, &device)?;

    if options.context == ExecutionContext::TvStore && (flow.host_only || flow.store_policy != StorePolicy::Supported) {
        let message = match flow.store_policy {
            StorePolicy::RedirectToCli => "Use TizenForge setup from the CLI on the host PC.".to_string(),
            StorePolicy::Unsupported => "Use TizenForge setup from the CLI or the package UI.".to_string(),
            StorePolicy::Supported => "This flow is host-only and needs the CLI on the host PC.".to_string(),
        };
        return Err(ExecutorError::StoreExecutionUnsupported { flow_id: flow.id.clone(), policy: flow.store_policy, message });
    }

    let (resolution, mut state, start_index) = match &options.resume {
        Some(previous) => {
            let (resolution, state) = validate_resume(plan, flow, &device, previous)?;
            let next_step = state.next_step;
            (resolution, state, next_step)
        }
        None => {
            let resolution = resolve(plan, flow, &device, options.features.as_deref())?;
            let state = ExecutionState {
                format_version: STATE_FORMAT_VERSION,
                plan_version: plan.plan_version.clone(),
                flow_id: flow.id.clone(),
                selected_features: resolution.selected_features.iter().cloned().collect(),
                needed_packages: resolution.needed_packages.iter().cloned().collect(),
                next_step: 0,
                completed_steps: Vec::new(),
                skipped_steps: Vec::new(),
                awaiting_restart: None,
            };
            (resolution, state, 0)
        }
    };

    let mut installed: Vec<InstalledPackage> = Vec::new();
    let mut logs: Vec<String> = Vec::new();

    for index in start_index..flow.steps.len() {
        let step = &flow.steps[index];
        if let Some(condition) = &step.when
            && !condition_holds(condition, &resolution, &device)?
        {
            state.skipped_steps.push(step.id.clone());
            state.next_step = index + 1;
            logs.push(format!("{}: skipped because the condition is false", step.id));
            continue;
        }

        match &step.action {
            Action::Preflight { checks } => {
                for check in checks {
                    match evaluate_preflight(check, &device, flow)? {
                        PreflightResult::Passed(detail) => {
                            logs.push(format!("{}: preflight {} passed: {detail}", step.id, check.name()));
                        }
                        PreflightResult::Warning(detail) => {
                            logs.push(format!("{}: preflight {} warning: {detail}", step.id, check.name()));
                        }
                        PreflightResult::Failed(message) => {
                            return Err(ExecutorError::PreflightFailed {
                                step_id: step.id.clone(),
                                check: check.name().to_string(),
                                message,
                            });
                        }
                    }
                }
                logs.push(format!("{}: preflight is complete", step.id));
            }
            Action::InstallPackage { package: name, autostart } => {
                let package = plan.package(name).ok_or_else(|| ExecutorError::UnknownPackage { package: name.clone() })?;
                let installed_version =
                    backend.installer.installed_version(package).map_err(|error| backend_error(&step.id, "install-package", error))?;
                if let Some(version) = installed_version.filter(|version| installed_satisfies(version, &package.version)) {
                    logs.push(format!("{}: {} {} is already installed", step.id, package.name, version));
                    installed.push(InstalledPackage {
                        package: package.name.clone(),
                        id: package.id.clone(),
                        version: package.version.clone(),
                        outcome: InstallOutcome::AlreadyInstalled { installed_version: version },
                    });
                } else {
                    let artifact = backend.installer.fetch(package).map_err(|error| backend_error(&step.id, "install-package", error))?;
                    verify_artifact(package, &artifact)?;
                    backend
                        .installer
                        .install(package, &artifact, InstallOptions { autostart: *autostart })
                        .map_err(|error| ExecutorError::InstallFailed { package: package.name.clone(), message: error.to_string() })?;
                    logs.push(format!("{}: installed {} {}", step.id, package.name, package.version));
                    installed.push(InstalledPackage {
                        package: package.name.clone(),
                        id: package.id.clone(),
                        version: package.version.clone(),
                        outcome: InstallOutcome::Installed,
                    });
                }
            }
            Action::LaunchApp { app_id, hidden } => {
                backend.actions.launch_app(app_id, *hidden).map_err(|error| backend_error(&step.id, "launch-app", error))?;
                let hidden_text = if *hidden { " (hidden)" } else { "" };
                logs.push(format!("{}: launched {app_id}{hidden_text}", step.id));
            }
            Action::Wait { seconds, reason } => {
                backend.clock.sleep(Duration::from_secs(*seconds));
                logs.push(format!("{}: waited {seconds} s: {reason}", step.id));
            }
            Action::RequireRestart { reason } => {
                let confirmed =
                    backend.prompt.confirm_restart(step, reason).map_err(|error| backend_error(&step.id, "require-restart", error))?;
                if !confirmed {
                    let report = finish_report(options.context, plan, flow, state, installed, logs);
                    return Ok(ExecutionOutcome::Stopped { report, reason: StopReason::RestartDeclined { step_id: step.id.clone() } });
                }
                logs.push(format!("{}: the user confirmed the restart: {reason}", step.id));
                state.completed_steps.push(step.id.clone());
                state.next_step = index + 1;
                state.awaiting_restart = Some(AwaitingRestart { step_id: step.id.clone(), reason: reason.clone() });
                let report = finish_report(options.context, plan, flow, state, installed, logs);
                return Ok(ExecutionOutcome::AwaitingRestart(report));
            }
            Action::VerifyRootService { timeout_seconds } => {
                backend
                    .actions
                    .verify_root_service(Duration::from_secs(*timeout_seconds))
                    .map_err(|error| backend_error(&step.id, "verify-root-service", error))?;
                logs.push(format!("{}: the root service is available", step.id));
            }
            Action::VerifyService { package: name, service, port, login, timeout_seconds } => {
                let package = plan.package(name).ok_or_else(|| ExecutorError::UnknownPackage { package: name.clone() })?;
                backend
                    .actions
                    .verify_service(package, service.as_deref(), *port, login.as_deref(), Duration::from_secs(*timeout_seconds))
                    .map_err(|error| backend_error(&step.id, "verify-service", error))?;
                logs.push(format!("{}: verified the service of {}", step.id, package.name));
            }
            Action::VerifyPackage { package: name } => {
                let package = plan.package(name).ok_or_else(|| ExecutorError::UnknownPackage { package: name.clone() })?;
                backend.actions.verify_package(package).map_err(|error| backend_error(&step.id, "verify-package", error))?;
                logs.push(format!("{}: verified package {} {}", step.id, package.name, package.version));
            }
            Action::SetHome { app_id } => {
                backend.actions.set_home(app_id).map_err(|error| backend_error(&step.id, "set-home", error))?;
                logs.push(format!("{}: set the Home app to {app_id}", step.id));
            }
            Action::VerifyHome { app_id } => {
                backend.actions.verify_home(app_id).map_err(|error| backend_error(&step.id, "verify-home", error))?;
                logs.push(format!("{}: verified the Home app {app_id}", step.id));
            }
            Action::StartService { package: name, service } => {
                let package = plan.package(name).ok_or_else(|| ExecutorError::UnknownPackage { package: name.clone() })?;
                backend
                    .actions
                    .start_service(package, service.as_deref())
                    .map_err(|error| backend_error(&step.id, "start-service", error))?;
                logs.push(format!("{}: started the service of {}", step.id, package.name));
            }
            Action::UserAction { id, kind, prompt } => {
                let outcome =
                    backend.prompt.user_action(step, *kind, prompt).map_err(|error| backend_error(&step.id, "user-action", error))?;
                if outcome == UserActionOutcome::Incomplete {
                    let report = finish_report(options.context, plan, flow, state, installed, logs);
                    return Ok(ExecutionOutcome::Stopped {
                        report,
                        reason: StopReason::UserActionIncomplete { step_id: step.id.clone(), action_id: id.clone() },
                    });
                }
                logs.push(format!("{}: user action {id} is complete", step.id));
            }
            Action::HostOnly { operation, description, parameters } => {
                if options.context == ExecutionContext::TvStore {
                    return Err(ExecutorError::HostOnlyInStore { step_id: step.id.clone(), operation: operation.clone() });
                }
                let request = HostOnlyRequest { step_id: &step.id, operation, description, parameters };
                backend.actions.host_only(request).map_err(|error| backend_error(&step.id, "host-only", error))?;
                logs.push(format!("{}: host operation {operation} is complete", step.id));
            }
        }

        state.completed_steps.push(step.id.clone());
        state.next_step = index + 1;
    }

    state.next_step = flow.steps.len();
    state.awaiting_restart = None;
    let report = finish_report(options.context, plan, flow, state, installed, logs);
    Ok(ExecutionOutcome::Completed(report))
}

fn validate_resume(
    plan: &Plan,
    flow: &Flow,
    device: &DeviceInfo,
    previous: &ExecutionState,
) -> Result<(Resolution, ExecutionState), ExecutorError> {
    if previous.format_version > STATE_FORMAT_VERSION {
        return Err(ExecutorError::InvalidResumeState {
            message: format!(
                "the saved state format version {} is newer than the supported version {STATE_FORMAT_VERSION}",
                previous.format_version
            ),
        });
    }
    if previous.format_version != STATE_FORMAT_VERSION {
        return Err(ExecutorError::InvalidResumeState {
            message: format!("the saved state format version {} is not supported", previous.format_version),
        });
    }
    if previous.plan_version != plan.plan_version {
        return Err(ExecutorError::InvalidResumeState {
            message: format!(
                "the saved state is for plan version {}, but this plan is version {}",
                previous.plan_version, plan.plan_version
            ),
        });
    }
    if previous.flow_id != flow.id {
        return Err(ExecutorError::InvalidResumeState {
            message: format!("the saved state is for flow {}, but the device needs flow {}", previous.flow_id, flow.id),
        });
    }
    if previous.next_step > flow.steps.len() {
        return Err(ExecutorError::InvalidResumeState {
            message: format!("the saved next step {} is outside the flow", previous.next_step),
        });
    }
    for step_id in previous.completed_steps.iter().chain(previous.skipped_steps.iter()) {
        if !flow.steps.iter().any(|step| &step.id == step_id) {
            return Err(ExecutorError::InvalidResumeState { message: format!("the saved state names the unknown step {step_id}") });
        }
    }
    if let Some(awaiting) = &previous.awaiting_restart {
        let position = flow.steps.iter().position(|step| step.id == awaiting.step_id);
        let aligned = matches!(position, Some(index) if previous.next_step == index + 1)
            && previous.completed_steps.last() == Some(&awaiting.step_id);
        if !aligned {
            return Err(ExecutorError::InvalidResumeState {
                message: format!("the saved restart step {} does not align with the saved progress", awaiting.step_id),
            });
        }
    }

    let resolution = resolve(plan, flow, device, Some(&previous.selected_features))?;
    let saved_features: BTreeSet<String> = previous.selected_features.iter().cloned().collect();
    if resolution.selected_features != saved_features {
        return Err(ExecutorError::InvalidResumeState { message: "the saved feature selection no longer matches the plan".to_string() });
    }
    let saved_packages: BTreeSet<String> = previous.needed_packages.iter().cloned().collect();
    if resolution.needed_packages != saved_packages {
        return Err(ExecutorError::InvalidResumeState { message: "the saved package selection no longer matches the plan".to_string() });
    }

    let mut state = previous.clone();
    state.selected_features = resolution.selected_features.iter().cloned().collect();
    state.needed_packages = resolution.needed_packages.iter().cloned().collect();
    state.awaiting_restart = None;
    Ok((resolution, state))
}

fn backend_error(step_id: &str, action: &'static str, error: ExecutorError) -> ExecutorError {
    ExecutorError::Backend { step_id: step_id.to_string(), action, message: error.to_string() }
}

fn verify_artifact(package: &PackageFact, artifact: &Artifact) -> Result<(), ExecutorError> {
    let valid_hex = artifact.sha256.len() == 64 && artifact.sha256.bytes().all(|byte| byte.is_ascii_hexdigit());
    if !valid_hex || !artifact.sha256.eq_ignore_ascii_case(&package.sha256) {
        return Err(ExecutorError::HashMismatch {
            package: package.name.clone(),
            expected: package.sha256.clone(),
            actual: artifact.sha256.clone(),
        });
    }
    Ok(())
}

fn finish_report(
    context: ExecutionContext,
    plan: &Plan,
    flow: &Flow,
    state: ExecutionState,
    installed: Vec<InstalledPackage>,
    logs: Vec<String>,
) -> ExecutionReport {
    ExecutionReport {
        context,
        plan_version: plan.plan_version.clone(),
        flow_id: flow.id.clone(),
        selected_features: state.selected_features.clone(),
        needed_packages: state.needed_packages.clone(),
        completed_steps: state.completed_steps.clone(),
        skipped_steps: state.skipped_steps.clone(),
        installed,
        logs,
        state,
    }
}

enum PreflightResult {
    Passed(String),
    Warning(String),
    Failed(String),
}

fn evaluate_preflight(check: &PreflightCheck, device: &DeviceInfo, flow: &Flow) -> Result<PreflightResult, ExecutorError> {
    let result = match check {
        PreflightCheck::DeviceInfo => {
            if device.model.is_empty() || device.tizen_version.is_empty() {
                PreflightResult::Failed("the TV did not report its model and Tizen version".to_string())
            } else {
                PreflightResult::Passed(format!("{} on Tizen {} with firmware {}", device.model, device.tizen_version, device.firmware))
            }
        }
        PreflightCheck::Compatibility => {
            if compatibility_matches(&flow.compatibility, device)? {
                PreflightResult::Passed(format!("Tizen {} on {} is compatible", device.tizen_version, device.architecture))
            } else {
                PreflightResult::Failed(format!(
                    "Tizen {} on {} is not compatible with flow {}",
                    device.tizen_version, device.architecture, flow.id
                ))
            }
        }
        PreflightCheck::DeveloperMode => {
            if device.developer_mode {
                PreflightResult::Passed("Developer Mode is on".to_string())
            } else {
                PreflightResult::Failed("turn on Developer Mode on the TV".to_string())
            }
        }
        PreflightCheck::Sdb => {
            if device.sdb_connected {
                PreflightResult::Passed("SDB is connected".to_string())
            } else {
                PreflightResult::Failed("SDB is not connected to the TV".to_string())
            }
        }
        PreflightCheck::Certificates => {
            if device.certificates_ok {
                PreflightResult::Passed("the signer certificates are ready".to_string())
            } else {
                PreflightResult::Failed("the signer certificates are not ready".to_string())
            }
        }
        PreflightCheck::FreeSpace { min_bytes } => {
            if device.free_bytes >= *min_bytes {
                PreflightResult::Passed(format!("{} bytes are free", device.free_bytes))
            } else {
                PreflightResult::Failed(format!("{} bytes are free, but {min_bytes} bytes are needed", device.free_bytes))
            }
        }
        PreflightCheck::InstalledPackages => PreflightResult::Passed(format!("{} packages are installed", device.installed_packages.len())),
        PreflightCheck::RootState => {
            if device.capabilities.contains("root") {
                PreflightResult::Passed("root is available".to_string())
            } else {
                PreflightResult::Warning("root is not available yet; the flow prepares it".to_string())
            }
        }
        PreflightCheck::Tfr1State => {
            if device.capabilities.contains("tfr1") {
                PreflightResult::Passed("TFR1 is available".to_string())
            } else {
                PreflightResult::Warning("TFR1 is not available yet; the flow prepares it".to_string())
            }
        }
        PreflightCheck::Probe => {
            if device.probe_ok {
                PreflightResult::Passed("the TizenForge probe passed".to_string())
            } else {
                PreflightResult::Failed("the TizenForge probe failed".to_string())
            }
        }
        PreflightCheck::HomeApp => match &device.home_app {
            Some(app) => PreflightResult::Passed(format!("the Home app is {app}")),
            None => PreflightResult::Passed("the Home app is not reported".to_string()),
        },
    };
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installed_versions_satisfy_the_pinned_version() {
        assert!(installed_satisfies("0.2.0", "0.2.0"));
        assert!(installed_satisfies("0.2.1", "0.2.0"));
        assert!(!installed_satisfies("0.1.9", "0.2.0"));
        assert!(!installed_satisfies("installed", "0.2.0"));
    }
}
