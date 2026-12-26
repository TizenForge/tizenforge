//! Conformance tests for the signed setup plan format and the reference executor.
//! The fixtures in `tests/fixtures` are shared conformance plans for TV-Store.

use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;
use tizenforge_setup_plan::{
    Artifact, Backend, Clock, DeviceActions, DeviceInfo, DeviceProbe, ExecuteOptions, ExecutionContext, ExecutionOutcome, ExecutionState,
    ExecutorError, HostOnlyRequest, InstallOptions, InstallOutcome, Installer, PackageFact, PlanError, Prompt, Signer, Step, StorePolicy,
    TIZENFORGE_DEVELOPER_KEY_ID, TrustedKeys, UserActionKind, UserActionOutcome, VerifiedPlan, execute, resolve, select_flow,
    verify_envelope_bytes,
};

const SHIPPED_PLAN: &str = include_str!("../../../setup-plan.json");
const MINIMAL_PAYLOAD: &str = include_str!("fixtures/plan-minimal.payload.json");
const UNKNOWN_ACTION_PAYLOAD: &str = include_str!("fixtures/plan-unknown-action.payload.json");
const NEWER_SCHEMA_PAYLOAD: &str = include_str!("fixtures/plan-newer-schema.payload.json");
const MISSING_CAPABILITY_PAYLOAD: &str = include_str!("fixtures/plan-missing-capability.payload.json");
const CONFLICT_PAYLOAD: &str = include_str!("fixtures/plan-conflict.payload.json");
const TEST_SIGNER_PKCS8: &[u8] = include_bytes!("keys/test-signer-pkcs8.der");
const TEST_SIGNER_SPKI: &[u8] = include_bytes!("keys/test-signer-spki.der");

fn shipped() -> VerifiedPlan {
    verify_envelope_bytes(SHIPPED_PLAN.as_bytes(), &TrustedKeys::tizenforge_developer()).expect("the shipped plan verifies")
}

fn test_trusted() -> TrustedKeys {
    let mut keys = TrustedKeys::new();
    keys.add_spki_der(TEST_SIGNER_SPKI).expect("the test key is valid");
    keys
}

fn sign_payload(payload: &str) -> String {
    let value: Value = serde_json::from_str(payload).expect("the fixture is JSON");
    let signer = Signer::from_pkcs8_der(TEST_SIGNER_PKCS8).expect("the test key loads");
    signer.sign(value).expect("the fixture signs").to_json_pretty().expect("the envelope serializes")
}

fn device(tizen: &str) -> DeviceInfo {
    DeviceInfo {
        model: "Samsung S90C".to_string(),
        tizen_version: tizen.to_string(),
        firmware: "T-PTMCDEUC-2005.3".to_string(),
        architecture: "armv7".to_string(),
        developer_mode: true,
        sdb_connected: true,
        certificates_ok: true,
        free_bytes: 1 << 30,
        home_app: Some("com.samsung.tv.csfs".to_string()),
        installed_packages: BTreeMap::new(),
        capabilities: BTreeSet::new(),
        probe_ok: true,
    }
}

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|name| (*name).to_string()).collect()
}

struct StaticProbe {
    device: DeviceInfo,
    calls: usize,
}

impl DeviceProbe for StaticProbe {
    fn probe(&mut self) -> Result<DeviceInfo, ExecutorError> {
        self.calls += 1;
        Ok(self.device.clone())
    }
}

struct MockInstaller {
    installed: BTreeMap<String, String>,
    fetched: Vec<String>,
    install_calls: Vec<String>,
    tamper: Option<(String, String)>,
}

impl MockInstaller {
    fn new() -> Self {
        Self { installed: BTreeMap::new(), fetched: Vec::new(), install_calls: Vec::new(), tamper: None }
    }
}

impl Installer for MockInstaller {
    fn installed_version(&mut self, package: &PackageFact) -> Result<Option<String>, ExecutorError> {
        Ok(self.installed.get(&package.id).cloned())
    }

    fn fetch(&mut self, package: &PackageFact) -> Result<Artifact, ExecutorError> {
        self.fetched.push(package.name.clone());
        let sha256 = match &self.tamper {
            Some((name, sha256)) if name == &package.name => sha256.clone(),
            _ => package.sha256.clone(),
        };
        Ok(Artifact { location: format!("/tmp/{}-{}.tpk", package.id, package.version), sha256 })
    }

    fn install(&mut self, package: &PackageFact, _artifact: &Artifact, _options: InstallOptions) -> Result<(), ExecutorError> {
        self.install_calls.push(package.name.clone());
        self.installed.insert(package.id.clone(), package.version.clone());
        Ok(())
    }
}

struct MockActions {
    calls: Vec<String>,
}

impl MockActions {
    fn new() -> Self {
        Self { calls: Vec::new() }
    }
}

impl DeviceActions for MockActions {
    fn launch_app(&mut self, app_id: &str, hidden: bool) -> Result<(), ExecutorError> {
        self.calls.push(format!("launch-app:{app_id}:hidden={hidden}"));
        Ok(())
    }

    fn verify_package(&mut self, package: &PackageFact) -> Result<(), ExecutorError> {
        self.calls.push(format!("verify-package:{}", package.id));
        Ok(())
    }

    fn verify_root_service(&mut self, timeout: Duration) -> Result<(), ExecutorError> {
        self.calls.push(format!("verify-root-service:{}s", timeout.as_secs()));
        Ok(())
    }

    fn verify_service(
        &mut self,
        package: &PackageFact,
        service: Option<&str>,
        port: Option<u16>,
        login: Option<&str>,
        timeout: Duration,
    ) -> Result<(), ExecutorError> {
        let port = port.map(|port| port.to_string()).unwrap_or_else(|| "-".to_string());
        self.calls.push(format!(
            "verify-service:{}:{}:{port}:{}:{}s",
            package.id,
            service.unwrap_or("-"),
            login.unwrap_or("-"),
            timeout.as_secs()
        ));
        Ok(())
    }

    fn set_home(&mut self, app_id: &str) -> Result<(), ExecutorError> {
        self.calls.push(format!("set-home:{app_id}"));
        Ok(())
    }

    fn verify_home(&mut self, app_id: &str) -> Result<(), ExecutorError> {
        self.calls.push(format!("verify-home:{app_id}"));
        Ok(())
    }

    fn start_service(&mut self, package: &PackageFact, service: Option<&str>) -> Result<(), ExecutorError> {
        self.calls.push(format!("start-service:{}:{}", package.id, service.unwrap_or("-")));
        Ok(())
    }

    fn host_only(&mut self, request: HostOnlyRequest<'_>) -> Result<(), ExecutorError> {
        self.calls.push(format!("host-only:{}", request.operation));
        Ok(())
    }
}

struct MockPrompt {
    confirm: bool,
    restart_calls: Vec<String>,
    user_action_outcome: UserActionOutcome,
    user_actions: Vec<String>,
}

impl MockPrompt {
    fn new() -> Self {
        Self { confirm: true, restart_calls: Vec::new(), user_action_outcome: UserActionOutcome::Completed, user_actions: Vec::new() }
    }
}

impl Prompt for MockPrompt {
    fn confirm_restart(&mut self, step: &Step, reason: &str) -> Result<bool, ExecutorError> {
        self.restart_calls.push(format!("{}:{reason}", step.id));
        Ok(self.confirm)
    }

    fn user_action(&mut self, step: &Step, kind: UserActionKind, prompt: &str) -> Result<UserActionOutcome, ExecutorError> {
        self.user_actions.push(format!("{}:{kind:?}:{prompt}", step.id));
        Ok(self.user_action_outcome)
    }
}

#[derive(Default)]
struct MockClock {
    sleeps: Vec<u64>,
}

impl Clock for MockClock {
    fn sleep(&mut self, duration: Duration) {
        self.sleeps.push(duration.as_secs());
    }
}

struct Harness {
    probe: StaticProbe,
    installer: MockInstaller,
    actions: MockActions,
    prompt: MockPrompt,
    clock: MockClock,
}

impl Harness {
    fn new(device: DeviceInfo) -> Self {
        Self {
            probe: StaticProbe { device, calls: 0 },
            installer: MockInstaller::new(),
            actions: MockActions::new(),
            prompt: MockPrompt::new(),
            clock: MockClock::default(),
        }
    }

    fn run(&mut self, verified: &VerifiedPlan, options: ExecuteOptions) -> Result<ExecutionOutcome, ExecutorError> {
        let backend = Backend {
            probe: &mut self.probe,
            installer: &mut self.installer,
            actions: &mut self.actions,
            prompt: &mut self.prompt,
            clock: &mut self.clock,
        };
        execute(verified, options, backend)
    }
}

fn roundtrip(state: &ExecutionState) -> ExecutionState {
    let text = serde_json::to_string(state).expect("the state serializes");
    serde_json::from_str(&text).expect("the state deserializes")
}

#[test]
fn shipped_plan_verifies_with_the_developer_key_and_matches_release_order() {
    let verified = shipped();
    assert_eq!(verified.key_id(), TIZENFORGE_DEVELOPER_KEY_ID);
    let plan = verified.plan();
    assert_eq!(plan.schema, "tizenforge-setup-plan");
    assert_eq!(plan.schema_version, 1);
    assert_eq!(plan.plan_version, "2026-12-26.1");
    assert_eq!(plan.publisher, "TizenForge");
    assert_eq!(plan.generated_at, "2026-12-26T00:00:00Z");
    assert_eq!(plan.packages.len(), 9);
    assert_eq!(plan.recovery.teardown.to_string(), "cli-and-package-ui");
    assert_eq!(plan.recovery.deep_recovery.to_string(), "cli-and-package-ui");

    let root = plan.package("root").expect("root package");
    assert_eq!(root.source.description(), "https://github.com/TizenForge/root/releases/download/v0.2.0/io.github.tizenforge.root.tpk");
    assert_eq!(root.sha256, "3cdb9e7d86d0a2ca5391f7dd980a92816663e4a7d73b9cdfde3ad1db9ad71773");

    let tizen4 = plan.flow("tizen-4-plus").expect("Tizen 4+ flow");
    assert_eq!(tizen4.store_policy, StorePolicy::Supported);
    assert!(!tizen4.host_only);
    assert_eq!(tizen4.compatibility.min_tizen, "4.0");
    assert_eq!(tizen4.compatibility.max_tizen_exclusive, None);
    assert_eq!(tizen4.default_features, ["standard"]);
    let step_ids: Vec<&str> = tizen4.steps.iter().map(|step| step.id.as_str()).collect();
    assert_eq!(
        step_ids,
        [
            "preflight",
            "install-root",
            "verify-root-package",
            "launch-root-bootstrap",
            "wait-root-hook",
            "restart-for-root",
            "verify-root-service",
            "install-system",
            "verify-system-package",
            "install-system-root",
            "verify-system-root-package",
            "install-launcher",
            "verify-launcher-package",
            "install-ssh-root",
            "verify-ssh-root-package",
            "ssh-root-pairing",
            "start-ssh-root",
            "verify-ssh-root-service",
            "install-python3",
            "verify-python3-package",
            "install-strace",
            "verify-strace-package",
            "set-home-startup",
            "verify-home-startup",
            "install-firewall",
            "verify-firewall-package",
            "install-ssh-user",
            "verify-ssh-user-package",
            "ssh-user-pairing",
            "start-ssh-user",
            "verify-ssh-user-service"
        ]
    );

    let tizen3 = plan.flow("tizen-3-host").expect("Tizen 3 flow");
    assert_eq!(tizen3.store_policy, StorePolicy::RedirectToCli);
    assert!(tizen3.host_only);
    assert_eq!(tizen3.compatibility.min_tizen, "3.0");
    assert_eq!(tizen3.compatibility.max_tizen_exclusive.as_deref(), Some("4.0"));
    assert_eq!(tizen3.default_features, ["tizen3-ssh-root"]);
    let host_operations: Vec<&str> = tizen3
        .steps
        .iter()
        .filter_map(|step| match &step.action {
            tizenforge_setup_plan::Action::HostOnly { operation, .. } => Some(operation.as_str()),
            _ => None,
        })
        .collect();
    for operation in ["sdb-appcmd", "install-systemd-user-unit", "jpmsd-rootd", "start-tfr1", "bind-readonly-vfs"] {
        assert!(host_operations.contains(&operation), "missing Tizen 3 operation {operation}");
    }
}

#[test]
fn sign_and_verify_roundtrip_with_a_test_key() {
    let signed = sign_payload(MINIMAL_PAYLOAD);
    let trusted = test_trusted();
    let signer_key_id = TrustedKeys::key_id_for_spki_der(TEST_SIGNER_SPKI);
    let verified = verify_envelope_bytes(signed.as_bytes(), &trusted).expect("the signed fixture verifies");
    assert_eq!(verified.key_id(), signer_key_id);
    assert_eq!(verified.plan().plan_version, "conformance-1");
    assert_eq!(verified.plan().flows[0].id, "example-flow");

    // The shipped trust store does not trust the test key.
    let error = verify_envelope_bytes(signed.as_bytes(), &TrustedKeys::tizenforge_developer()).unwrap_err();
    match error {
        PlanError::UnknownKeyId { key_id } => assert_eq!(key_id, signer_key_id),
        other => panic!("unexpected error: {other}"),
    }

    let mut envelope: Value = serde_json::from_str(&signed).expect("the envelope is JSON");

    let mut bad_signature = envelope.clone();
    bad_signature["signature"] = json!("00".repeat(256));
    let error = verify_envelope_bytes(serde_json::to_string(&bad_signature).unwrap().as_bytes(), &trusted).unwrap_err();
    assert!(matches!(error, PlanError::SignatureInvalid));

    let mut changed_payload = envelope.clone();
    changed_payload["payload"]["publisher"] = json!("Mallory");
    let error = verify_envelope_bytes(serde_json::to_string(&changed_payload).unwrap().as_bytes(), &trusted).unwrap_err();
    assert!(matches!(error, PlanError::PayloadHashMismatch { .. }));

    envelope["algorithm"] = json!("none");
    let error = verify_envelope_bytes(serde_json::to_string(&envelope).unwrap().as_bytes(), &trusted).unwrap_err();
    assert!(matches!(error, PlanError::UnsupportedAlgorithm { .. }));

    envelope["algorithm"] = json!("rsa-pkcs1v15-sha512");
    envelope["format_version"] = json!(2);
    let error = verify_envelope_bytes(serde_json::to_string(&envelope).unwrap().as_bytes(), &trusted).unwrap_err();
    match error {
        PlanError::UnsupportedEnvelopeVersion { found, supported } => {
            assert_eq!((found, supported), (2, 1));
        }
        other => panic!("unexpected error: {other}"),
    }
}

#[test]
fn unknown_actions_are_refused_before_typed_parsing() {
    let signed = sign_payload(UNKNOWN_ACTION_PAYLOAD);
    let error = verify_envelope_bytes(signed.as_bytes(), &test_trusted()).unwrap_err();
    match error {
        PlanError::UnsupportedAction { step_id, action } => {
            assert_eq!(step_id, "future");
            assert_eq!(action, "future-action");
        }
        other => panic!("unexpected error: {other}"),
    }
}

#[test]
fn newer_schemas_are_refused() {
    let signed = sign_payload(NEWER_SCHEMA_PAYLOAD);
    let error = verify_envelope_bytes(signed.as_bytes(), &test_trusted()).unwrap_err();
    match error {
        PlanError::UnsupportedSchemaVersion { found, supported } => {
            assert_eq!((found, supported), (2, 1));
        }
        other => panic!("unexpected error: {other}"),
    }
}

#[test]
fn tizen_3_store_setup_redirects_to_cli_and_cli_runs_host_only_steps() {
    let verified = shipped();

    let mut store = Harness::new(device("3.0"));
    let error = store.run(&verified, ExecuteOptions::new(ExecutionContext::TvStore)).unwrap_err();
    match error {
        ExecutorError::StoreExecutionUnsupported { flow_id, policy, message } => {
            assert_eq!(flow_id, "tizen-3-host");
            assert_eq!(policy, StorePolicy::RedirectToCli);
            assert!(message.contains("CLI"), "the redirect must name the CLI: {message}");
        }
        other => panic!("unexpected error: {other}"),
    }
    assert_eq!(store.probe.calls, 1);
    assert!(store.installer.fetched.is_empty());
    assert!(store.installer.install_calls.is_empty());
    assert!(store.actions.calls.is_empty());
    assert!(store.prompt.restart_calls.is_empty());
    assert!(store.prompt.user_actions.is_empty());
    assert!(store.clock.sleeps.is_empty());

    let mut cli = Harness::new(device("3.0"));
    let outcome = cli.run(&verified, ExecuteOptions::new(ExecutionContext::Cli)).expect("the CLI runs the Tizen 3 flow");
    let ExecutionOutcome::Completed(report) = outcome else {
        panic!("the Tizen 3 flow completes without a restart");
    };
    assert_eq!(report.flow_id, "tizen-3-host");
    assert_eq!(cli.installer.install_calls, ["ssh-root", "python3", "strace"]);
    let host_operations: Vec<&str> = cli.actions.calls.iter().filter_map(|call| call.strip_prefix("host-only:")).collect();
    assert_eq!(
        host_operations,
        ["sdb-appcmd", "install-systemd-user-unit", "jpmsd-rootd", "start-tfr1", "bind-readonly-vfs", "copy-ssh-keys"]
    );
    assert_eq!(cli.actions.calls.first().map(String::as_str), Some("host-only:sdb-appcmd"));
    assert!(cli.actions.calls.contains(&"verify-package:io.github.tizenforge.sshd.root".to_string()));
    assert!(
        cli.actions
            .calls
            .contains(&"verify-service:io.github.tizenforge.sshd.root:io.github.tizenforge.sshd.root.service:22:root:30s".to_string())
    );
}

#[test]
fn missing_prerequisites_are_refused() {
    let verified = shipped();

    let mut no_developer_mode = Harness::new(DeviceInfo { developer_mode: false, ..device("7.0") });
    let error = no_developer_mode.run(&verified, ExecuteOptions::new(ExecutionContext::Cli)).unwrap_err();
    match error {
        ExecutorError::PreflightFailed { step_id, check, .. } => {
            assert_eq!(step_id, "preflight");
            assert_eq!(check, "developer-mode");
        }
        other => panic!("unexpected error: {other}"),
    }
    assert!(no_developer_mode.installer.fetched.is_empty());

    let mut low_space = Harness::new(DeviceInfo { free_bytes: 100, ..device("7.0") });
    let error = low_space.run(&verified, ExecuteOptions::new(ExecutionContext::Cli)).unwrap_err();
    match error {
        ExecutorError::PreflightFailed { check, .. } => assert_eq!(check, "free-space"),
        other => panic!("unexpected error: {other}"),
    }

    let mut wrong_arch = Harness::new(DeviceInfo { architecture: "x86_64".to_string(), ..device("7.0") });
    let error = wrong_arch.run(&verified, ExecuteOptions::new(ExecutionContext::Cli)).unwrap_err();
    assert!(matches!(error, ExecutorError::IncompatibleDevice { .. }));

    let mut unknown_feature = Harness::new(device("7.0"));
    let options = ExecuteOptions { context: ExecutionContext::Cli, features: Some(vec!["no-such-feature".to_string()]), resume: None };
    let error = unknown_feature.run(&verified, options).unwrap_err();
    match error {
        ExecutorError::UnknownFeature { feature } => assert_eq!(feature, "no-such-feature"),
        other => panic!("unexpected error: {other}"),
    }

    let signed = sign_payload(MISSING_CAPABILITY_PAYLOAD);
    let missing = verify_envelope_bytes(signed.as_bytes(), &test_trusted()).expect("the fixture verifies");
    let mut harness = Harness::new(device("7.0"));
    let error = harness.run(&missing, ExecuteOptions::new(ExecutionContext::Cli)).unwrap_err();
    match error {
        ExecutorError::MissingRequirement { package, requirement } => {
            assert_eq!(package, "needs-root");
            assert_eq!(requirement, "root");
        }
        other => panic!("unexpected error: {other}"),
    }
    assert!(harness.installer.fetched.is_empty());

    let mut tizen3_root = Harness::new(device("3.0"));
    let options = ExecuteOptions { context: ExecutionContext::Cli, features: Some(vec!["ssh-root".to_string()]), resume: None };
    let error = tizen3_root.run(&verified, options).unwrap_err();
    match error {
        ExecutorError::IncompatiblePackage { package, message } => {
            assert_eq!(package, "root");
            assert!(message.contains("4.0"), "the message must name the required Tizen version: {message}");
        }
        other => panic!("unexpected error: {other}"),
    }
    assert!(tizen3_root.installer.fetched.is_empty());

    let signed = sign_payload(CONFLICT_PAYLOAD);
    let conflict = verify_envelope_bytes(signed.as_bytes(), &test_trusted()).expect("the conflict fixture verifies");
    let mut harness = Harness::new(device("7.0"));
    let error = harness.run(&conflict, ExecuteOptions::new(ExecutionContext::Cli)).unwrap_err();
    match error {
        ExecutorError::Conflict { first, second } => {
            assert_eq!(first, "app");
            assert_eq!(second, "other");
        }
        other => panic!("unexpected error: {other}"),
    }
    assert!(harness.installer.fetched.is_empty());
}

#[test]
fn invalid_resume_state_is_refused() {
    let verified = shipped();
    let mut harness = Harness::new(device("7.0"));
    let first = harness.run(&verified, ExecuteOptions::new(ExecutionContext::Cli)).expect("the first run stops at the restart");
    let ExecutionOutcome::AwaitingRestart(report) = first else {
        panic!("the first run must stop for the restart");
    };

    let mut newer_format = report.state.clone();
    newer_format.format_version = 2;
    let mut harness = Harness::new(device("7.0"));
    let options = ExecuteOptions { context: ExecutionContext::Cli, features: None, resume: Some(newer_format) };
    let error = harness.run(&verified, options).unwrap_err();
    match error {
        ExecutorError::InvalidResumeState { message } => assert!(message.contains("version 2"), "unexpected message: {message}"),
        other => panic!("unexpected error: {other}"),
    }
    assert!(harness.installer.fetched.is_empty());

    let mut other_plan = report.state.clone();
    other_plan.plan_version = "older-plan".to_string();
    let mut harness = Harness::new(device("7.0"));
    let options = ExecuteOptions { context: ExecutionContext::Cli, features: None, resume: Some(other_plan) };
    let error = harness.run(&verified, options).unwrap_err();
    match error {
        ExecutorError::InvalidResumeState { message } => assert!(message.contains("older-plan"), "unexpected message: {message}"),
        other => panic!("unexpected error: {other}"),
    }
    assert!(harness.installer.fetched.is_empty());
}

#[test]
fn root_bootstrap_requires_user_confirmed_restart_and_resumes() {
    let verified = shipped();
    let mut harness = Harness::new(device("7.0"));
    let first = harness.run(&verified, ExecuteOptions::new(ExecutionContext::Cli)).expect("the first run stops at the restart");
    let ExecutionOutcome::AwaitingRestart(first_report) = first else {
        panic!("the first run must stop for the restart");
    };
    assert_eq!(first_report.state.flow_id, "tizen-4-plus");
    assert_eq!(first_report.state.awaiting_restart.as_ref().map(|restart| restart.step_id.as_str()), Some("restart-for-root"));
    assert_eq!(
        first_report.completed_steps,
        ["preflight", "install-root", "verify-root-package", "launch-root-bootstrap", "wait-root-hook", "restart-for-root"]
    );
    assert_eq!(first_report.state.next_step, 6);
    assert_eq!(first_report.installed.len(), 1);
    assert_eq!(first_report.installed[0].package, "root");
    assert_eq!(first_report.installed[0].outcome, InstallOutcome::Installed);
    assert_eq!(harness.prompt.restart_calls.len(), 1);
    assert!(harness.prompt.restart_calls[0].starts_with("restart-for-root:"));
    assert_eq!(harness.clock.sleeps, [10]);
    assert!(harness.actions.calls.contains(&"launch-app:io.github.tizenforge.root.bootstrap:hidden=true".to_string()));
    assert!(!harness.actions.calls.iter().any(|call| call.starts_with("verify-root-service")));
    assert_eq!(harness.installer.install_calls, ["root"]);

    // Simulate the restart on the same TV, then resume from the saved state.
    harness.probe.device.capabilities.insert("root".to_string());
    harness.probe.device.capabilities.insert("tfr1".to_string());
    let state = roundtrip(&first_report.state);
    let actions_before = harness.actions.calls.len();
    let sleeps_before = harness.clock.sleeps.len();
    let options = ExecuteOptions { context: ExecutionContext::Cli, features: None, resume: Some(state) };
    let second = harness.run(&verified, options).expect("the resumed run completes");
    let ExecutionOutcome::Completed(second_report) = second else {
        panic!("the resumed run must complete");
    };
    let resumed_actions = &harness.actions.calls[actions_before..];
    assert_eq!(resumed_actions.first().map(String::as_str), Some("verify-root-service:90s"));
    assert!(!resumed_actions.iter().any(|call| call.starts_with("launch-app")));
    assert_eq!(harness.clock.sleeps.len(), sleeps_before);
    assert_eq!(harness.prompt.restart_calls.len(), 1);
    assert_eq!(harness.prompt.user_actions.len(), 1);
    assert!(harness.prompt.user_actions[0].starts_with("ssh-root-pairing:SshPairing:"));
    assert_eq!(harness.installer.install_calls, ["root", "system", "system-root", "launcher", "ssh-root", "python3", "strace"]);
    assert_eq!(
        second_report.installed.iter().map(|package| package.package.as_str()).collect::<Vec<_>>(),
        ["system", "system-root", "launcher", "ssh-root", "python3", "strace"]
    );
    assert_eq!(second_report.state.awaiting_restart, None);
    assert_eq!(second_report.state.next_step, 31);
    assert_eq!(second_report.completed_steps.len(), 24);
    assert_eq!(
        second_report.skipped_steps,
        [
            "install-firewall",
            "verify-firewall-package",
            "install-ssh-user",
            "verify-ssh-user-package",
            "ssh-user-pairing",
            "start-ssh-user",
            "verify-ssh-user-service"
        ]
    );
    let set_home = harness.actions.calls.iter().position(|call| call == "set-home:io.github.tizenforge.system.startup");
    let verify_home = harness.actions.calls.iter().position(|call| call == "verify-home:io.github.tizenforge.system.startup");
    assert!(set_home.is_some() && verify_home.is_some() && set_home < verify_home);
    assert!(
        harness
            .actions
            .calls
            .contains(&"verify-service:io.github.tizenforge.sshd.root:io.github.tizenforge.sshd.root.service:22:root:30s".to_string())
    );
}

#[test]
fn restart_declined_stops_without_advancing_or_rebooting() {
    let verified = shipped();
    let mut harness = Harness::new(device("7.0"));
    harness.prompt.confirm = false;
    let outcome = harness.run(&verified, ExecuteOptions::new(ExecutionContext::Cli)).expect("decline is an outcome");
    let ExecutionOutcome::Stopped { report, reason } = outcome else {
        panic!("a declined restart must stop the flow");
    };
    assert!(matches!(
        reason,
        tizenforge_setup_plan::StopReason::RestartDeclined { step_id } if step_id == "restart-for-root"
    ));
    assert_eq!(report.state.next_step, 5);
    assert_eq!(report.state.awaiting_restart, None);
    assert_eq!(report.completed_steps.len(), 5);
    assert_eq!(report.completed_steps.last().map(String::as_str), Some("wait-root-hook"));
    assert!(!harness.actions.calls.iter().any(|call| call.starts_with("verify-root-service")));
    assert_eq!(harness.installer.install_calls, ["root"]);
}

#[test]
fn package_hash_mismatch_is_refused_before_install() {
    let verified = shipped();
    let mut harness = Harness::new(device("7.0"));
    let bad = "f".repeat(64);
    harness.installer.tamper = Some(("root".to_string(), bad.clone()));
    let error = harness.run(&verified, ExecuteOptions::new(ExecutionContext::Cli)).unwrap_err();
    match error {
        ExecutorError::HashMismatch { package, expected, actual } => {
            assert_eq!(package, "root");
            assert_eq!(expected, "3cdb9e7d86d0a2ca5391f7dd980a92816663e4a7d73b9cdfde3ad1db9ad71773");
            assert_eq!(actual, bad);
        }
        other => panic!("unexpected error: {other}"),
    }
    assert_eq!(harness.installer.fetched, ["root"]);
    assert!(harness.installer.install_calls.is_empty());
    assert!(harness.actions.calls.is_empty());
}

#[test]
fn dependency_ordering_installs_root_before_ssh_root() {
    let verified = shipped();

    let plan = verified.plan();
    let full_device = device("7.0");
    let flow = select_flow(plan, &full_device).expect("Tizen 7 selects the Tizen 4+ flow");
    let full = resolve(plan, flow, &full_device, Some(&["full".to_string()])).expect("full resolves");
    assert_eq!(
        full.needed_packages,
        set(&["root", "system", "system-root", "launcher", "ssh-root", "python3", "strace", "firewall", "ssh-user"])
    );

    let mut harness = Harness::new(device("7.0"));
    let options = ExecuteOptions { context: ExecutionContext::Cli, features: Some(vec!["ssh-root".to_string()]), resume: None };
    let first = harness.run(&verified, options).expect("the first run stops at the restart");
    let ExecutionOutcome::AwaitingRestart(first_report) = first else {
        panic!("the root bootstrap needs a restart");
    };
    assert_eq!(first_report.state.needed_packages, ["python3", "root", "ssh-root", "strace"]);
    assert_eq!(first_report.installed.len(), 1);
    assert_eq!(first_report.installed[0].package, "root");
    assert_eq!(harness.installer.install_calls, ["root"]);

    harness.probe.device.capabilities.insert("root".to_string());
    harness.probe.device.capabilities.insert("tfr1".to_string());
    let state = roundtrip(&first_report.state);
    harness.prompt.confirm = false;
    let actions_before = harness.actions.calls.len();
    let options = ExecuteOptions { context: ExecutionContext::Cli, features: None, resume: Some(state) };
    let second = harness.run(&verified, options).expect("the resumed run completes");
    let ExecutionOutcome::Completed(second_report) = second else {
        panic!("the resumed run must complete");
    };
    assert_eq!(harness.prompt.restart_calls.len(), 1, "the resume must not ask for a second restart");
    assert_eq!(harness.actions.calls[actions_before..].first().map(String::as_str), Some("verify-root-service:90s"));
    assert_eq!(harness.installer.install_calls, ["root", "ssh-root", "python3", "strace"]);
    assert_eq!(
        second_report.installed.iter().map(|package| package.package.as_str()).collect::<Vec<_>>(),
        ["ssh-root", "python3", "strace"]
    );
    let combined: Vec<&str> = first_report.completed_steps.iter().chain(second_report.completed_steps.iter()).map(String::as_str).collect();
    let root_index = combined.iter().position(|step| *step == "install-root").expect("the root install step ran");
    let ssh_root_index = combined.iter().position(|step| *step == "install-ssh-root").expect("the SSH Root install step ran");
    assert!(root_index < ssh_root_index);
    for skipped in [
        "install-system",
        "verify-system-package",
        "install-system-root",
        "verify-system-root-package",
        "install-launcher",
        "verify-launcher-package",
        "set-home-startup",
        "verify-home-startup",
    ] {
        assert!(second_report.skipped_steps.iter().any(|step| step == skipped), "missing skipped step {skipped}");
    }
}

#[test]
fn user_action_incomplete_stops_the_flow() {
    let verified = shipped();
    let mut harness = Harness::new(device("7.0"));
    let options = ExecuteOptions { context: ExecutionContext::Cli, features: Some(vec!["ssh-root".to_string()]), resume: None };
    let first = harness.run(&verified, options).expect("the first run stops at the restart");
    let ExecutionOutcome::AwaitingRestart(first_report) = first else {
        panic!("the root bootstrap needs a restart");
    };
    harness.probe.device.capabilities.insert("root".to_string());
    harness.probe.device.capabilities.insert("tfr1".to_string());
    harness.prompt.confirm = false;
    harness.prompt.user_action_outcome = UserActionOutcome::Incomplete;
    let state = roundtrip(&first_report.state);
    let options = ExecuteOptions { context: ExecutionContext::Cli, features: None, resume: Some(state) };
    let outcome = harness.run(&verified, options).expect("an incomplete user action is an outcome");
    let ExecutionOutcome::Stopped { report, reason } = outcome else {
        panic!("an incomplete user action must stop the flow");
    };
    assert!(matches!(
        reason,
        tizenforge_setup_plan::StopReason::UserActionIncomplete { step_id, action_id }
            if step_id == "ssh-root-pairing" && action_id == "ssh-root-pairing"
    ));
    assert_eq!(report.state.next_step, 15);
    assert_eq!(report.completed_steps.last().map(String::as_str), Some("verify-ssh-root-package"));
    assert!(harness.prompt.user_actions.iter().any(|action| action.starts_with("ssh-root-pairing:")));
    assert!(!harness.actions.calls.iter().any(|call| call.starts_with("start-service")));
    assert_eq!(harness.installer.install_calls, ["root", "ssh-root"]);
}

#[test]
fn idempotent_rerun_skips_installed_packages() {
    let verified = shipped();
    let mut harness = Harness::new(device("7.0"));
    for id in ["io.github.tizenforge.sshd.tools.python3", "io.github.tizenforge.sshd.tools.strace", "io.github.tizenforge.sshd.user"] {
        harness.installer.installed.insert(id.to_string(), "0.2.0".to_string());
    }
    let options = ExecuteOptions { context: ExecutionContext::Cli, features: Some(vec!["ssh-user".to_string()]), resume: None };
    let outcome = harness.run(&verified, options).expect("the re-run completes without a restart");
    let ExecutionOutcome::Completed(report) = outcome else {
        panic!("the SSH (User) feature has no restart step");
    };
    assert_eq!(report.flow_id, "tizen-4-plus");
    assert!(harness.installer.fetched.is_empty());
    assert!(harness.installer.install_calls.is_empty());
    assert_eq!(report.installed.len(), 3);
    for package in &report.installed {
        assert!(matches!(package.outcome, InstallOutcome::AlreadyInstalled { .. }));
    }
    assert!(
        harness
            .actions
            .calls
            .contains(&"verify-service:io.github.tizenforge.sshd.user:io.github.tizenforge.sshd.user.service:2222:owner:30s".to_string())
    );

    // An older installed version is fetched and updated.
    let mut update = Harness::new(device("7.0"));
    update.installer.installed.insert("io.github.tizenforge.sshd.tools.python3".to_string(), "0.2.0".to_string());
    update.installer.installed.insert("io.github.tizenforge.sshd.tools.strace".to_string(), "0.2.0".to_string());
    update.installer.installed.insert("io.github.tizenforge.sshd.user".to_string(), "0.1.0".to_string());
    let options = ExecuteOptions { context: ExecutionContext::Cli, features: Some(vec!["ssh-user".to_string()]), resume: None };
    let outcome = update.run(&verified, options).expect("the update completes");
    let ExecutionOutcome::Completed(report) = outcome else {
        panic!("the SSH (User) feature has no restart step");
    };
    assert_eq!(update.installer.fetched, ["ssh-user"]);
    assert_eq!(update.installer.install_calls, ["ssh-user"]);
    let user = report.installed.iter().find(|package| package.package == "ssh-user").expect("the user package");
    assert_eq!(user.outcome, InstallOutcome::Installed);
}

fn assert_payload_schema_refused(value: &Value) {
    let signed = sign_payload(&value.to_string());
    let error = verify_envelope_bytes(signed.as_bytes(), &test_trusted()).unwrap_err();
    assert!(matches!(error, PlanError::Schema { .. }), "unexpected error: {error}");
}

#[test]
fn unknown_fields_are_refused_in_actions_conditions_and_preflight_checks() {
    let mut value: Value = serde_json::from_str(MINIMAL_PAYLOAD).unwrap();
    value["flows"][0]["steps"][0]["action"]["extra"] = json!(true);
    assert_payload_schema_refused(&value);

    let mut value: Value = serde_json::from_str(MINIMAL_PAYLOAD).unwrap();
    value["flows"][0]["steps"][0]["when"] = json!({"type": "always", "extra": true});
    assert_payload_schema_refused(&value);

    let mut value: Value = serde_json::from_str(MINIMAL_PAYLOAD).unwrap();
    value["flows"][0]["steps"][0]["action"]["checks"][0]["extra"] = json!(true);
    assert_payload_schema_refused(&value);

    let mut value: Value = serde_json::from_str(MINIMAL_PAYLOAD).unwrap();
    value["packages"][0]["source"]["extra"] = json!(true);
    assert_payload_schema_refused(&value);
}

#[test]
fn requires_any_selects_the_first_installed_or_first_listed_package() {
    let mut value: Value = serde_json::from_str(MINIMAL_PAYLOAD).unwrap();
    value["packages"][0]["requires_any"] = json!(["first", "second"]);
    for (name, id) in [("first", "org.example.first"), ("second", "org.example.second")] {
        value["packages"].as_array_mut().unwrap().push(json!({
            "name": name,
            "id": id,
            "version": "1.0.0",
            "source": {"type": "url", "url": "https://example.invalid/example.tpk"},
            "sha256": "0000000000000000000000000000000000000000000000000000000000000000",
            "architectures": ["armv7"]
        }));
    }
    let signed = sign_payload(&value.to_string());
    let trusted = test_trusted();
    let verified = verify_envelope_bytes(signed.as_bytes(), &trusted).expect("the requires_any fixture verifies");
    let plan = verified.plan();
    let flow = &plan.flows[0];
    let base = device("7.0");
    let resolution = resolve(plan, flow, &base, None).expect("the first listed package is selected");
    assert!(resolution.needed_packages.contains("first"));
    assert!(!resolution.needed_packages.contains("second"));

    let mut installed = base.clone();
    installed.installed_packages.insert("org.example.second".to_string(), "1.0.0".to_string());
    let resolution = resolve(plan, flow, &installed, None).expect("the installed package is selected");
    assert!(resolution.needed_packages.contains("second"));
    assert!(!resolution.needed_packages.contains("first"));
}

#[test]
fn a_conflict_name_is_checked_against_installed_package_ids() {
    let mut value: Value = serde_json::from_str(CONFLICT_PAYLOAD).unwrap();
    value["features"][0]["packages"] = json!(["app"]);
    let signed = sign_payload(&value.to_string());
    let trusted = test_trusted();
    let verified = verify_envelope_bytes(signed.as_bytes(), &trusted).expect("the conflict fixture verifies");
    let plan = verified.plan();
    let mut installed = device("7.0");
    installed.installed_packages.insert("org.example.other".to_string(), "1.0.0".to_string());
    let error = resolve(plan, &plan.flows[0], &installed, None).unwrap_err();
    match error {
        ExecutorError::Conflict { first, second } => {
            assert_eq!(first, "app");
            assert_eq!(second, "org.example.other");
        }
        other => panic!("unexpected error: {other}"),
    }
}
