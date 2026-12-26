//! The versioned setup plan types, shared by the CLI and TV-Store.

use crate::error::PlanError;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::fmt;

/// The value of the `schema` field of a setup plan payload.
pub const PLAN_SCHEMA: &str = "tizenforge-setup-plan";
/// The setup plan schema version implemented by this crate.
pub const PLAN_SCHEMA_VERSION: u32 = 1;

/// A signed setup plan payload. Unknown fields stop the parse.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub schema: String,
    pub schema_version: u32,
    pub plan_version: String,
    pub publisher: String,
    pub generated_at: String,
    pub packages: Vec<PackageFact>,
    pub features: Vec<Feature>,
    pub flows: Vec<Flow>,
    pub recovery: Recovery,
}

/// Which tools own teardown and deep recovery. Setup flows never run them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recovery {
    pub teardown: RecoveryHandler,
    pub deep_recovery: RecoveryHandler,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RecoveryHandler {
    Cli,
    PackageUi,
    CliAndPackageUi,
    Unsupported,
}

impl fmt::Display for RecoveryHandler {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            RecoveryHandler::Cli => "cli",
            RecoveryHandler::PackageUi => "package-ui",
            RecoveryHandler::CliAndPackageUi => "cli-and-package-ui",
            RecoveryHandler::Unsupported => "unsupported",
        };
        f.write_str(name)
    }
}

/// The release facts of one TPK.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageFact {
    /// The short name that steps, features and conditions use.
    pub name: String,
    /// The Tizen package ID.
    pub id: String,
    pub version: String,
    pub source: PackageSource,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_tizen: Option<String>,
    #[serde(default)]
    pub architectures: Vec<String>,
    #[serde(default)]
    pub requires_root: bool,
    #[serde(default)]
    pub requires_system: bool,
    /// Capabilities that this package gives to other packages.
    #[serde(default)]
    pub provides: Vec<String>,
    /// Packages that this package needs.
    #[serde(default)]
    pub requires: Vec<String>,
    /// Packages of which this package needs at least one.
    #[serde(default)]
    pub requires_any: Vec<String>,
    /// Package names or package IDs that cannot be installed together with this package.
    #[serde(default)]
    pub conflicts: Vec<String>,
    #[serde(default)]
    pub optional: bool,
    #[serde(default)]
    pub tool: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum PackageSource {
    Url { url: String },
    File { path: String },
}

impl PackageSource {
    pub fn description(&self) -> &str {
        match self {
            PackageSource::Url { url } => url,
            PackageSource::File { path } => path,
        }
    }
}

/// A named selection of packages, for example `ssh-root` or `full`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Feature {
    pub id: String,
    pub title: String,
    pub description: String,
    /// Feature IDs that this feature also selects.
    #[serde(default)]
    pub includes: Vec<String>,
    /// Package names that this feature selects.
    #[serde(default)]
    pub packages: Vec<String>,
    /// Feature IDs or package names that this feature needs.
    #[serde(default)]
    pub requires: Vec<String>,
    #[serde(default)]
    pub optional: bool,
}

/// One Tizen version range with its ordered steps.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Flow {
    pub id: String,
    pub title: String,
    pub description: String,
    pub compatibility: Compatibility,
    pub store_policy: StorePolicy,
    /// A host-only flow needs the CLI on the host PC. TV-Store refuses it.
    #[serde(default)]
    pub host_only: bool,
    /// Capabilities that the flow itself establishes before dependent packages, for example `root`.
    #[serde(default)]
    pub capabilities: Vec<String>,
    /// The feature selection when the caller gives none.
    #[serde(default)]
    pub default_features: Vec<String>,
    pub steps: Vec<Step>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Compatibility {
    /// Inclusive lower bound, for example `4.0`.
    pub min_tizen: String,
    /// Exclusive upper bound, for example `4.0` for a Tizen 3 flow.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tizen_exclusive: Option<String>,
    /// Supported architectures. An empty list allows all architectures.
    #[serde(default)]
    pub architectures: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StorePolicy {
    Supported,
    RedirectToCli,
    Unsupported,
}

impl StorePolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            StorePolicy::Supported => "supported",
            StorePolicy::RedirectToCli => "redirect-to-cli",
            StorePolicy::Unsupported => "unsupported",
        }
    }
}

/// One ordered action with a stable ID.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub id: String,
    pub title: String,
    pub action: Action,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<Condition>,
}

/// The action vocabulary that the CLI and TV-Store share.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Action {
    Preflight {
        checks: Vec<PreflightCheck>,
    },
    InstallPackage {
        package: String,
        #[serde(default)]
        autostart: Autostart,
    },
    LaunchApp {
        app_id: String,
        #[serde(default)]
        hidden: bool,
    },
    Wait {
        seconds: u64,
        reason: String,
    },
    RequireRestart {
        reason: String,
    },
    VerifyRootService {
        timeout_seconds: u64,
    },
    VerifyService {
        package: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        service: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        port: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        login: Option<String>,
        timeout_seconds: u64,
    },
    VerifyPackage {
        package: String,
    },
    SetHome {
        app_id: String,
    },
    VerifyHome {
        app_id: String,
    },
    StartService {
        package: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        service: Option<String>,
    },
    UserAction {
        id: String,
        kind: UserActionKind,
        prompt: String,
    },
    /// An operation that only the CLI on the host PC can run.
    HostOnly {
        operation: String,
        description: String,
        #[serde(default)]
        parameters: serde_json::Map<String, serde_json::Value>,
    },
}

/// The action type tags that schema version 1 defines.
pub const ACTION_TYPES: &[&str] = &[
    "preflight",
    "install-package",
    "launch-app",
    "wait",
    "require-restart",
    "verify-root-service",
    "verify-service",
    "verify-package",
    "set-home",
    "verify-home",
    "start-service",
    "user-action",
    "host-only",
];

/// The condition type tags that schema version 1 defines.
pub const CONDITION_TYPES: &[&str] =
    &["always", "feature-selected", "package-selected", "all", "any", "not", "tizen-at-least", "tizen-below"];

impl Action {
    pub fn type_name(&self) -> &'static str {
        match self {
            Action::Preflight { .. } => "preflight",
            Action::InstallPackage { .. } => "install-package",
            Action::LaunchApp { .. } => "launch-app",
            Action::Wait { .. } => "wait",
            Action::RequireRestart { .. } => "require-restart",
            Action::VerifyRootService { .. } => "verify-root-service",
            Action::VerifyService { .. } => "verify-service",
            Action::VerifyPackage { .. } => "verify-package",
            Action::SetHome { .. } => "set-home",
            Action::VerifyHome { .. } => "verify-home",
            Action::StartService { .. } => "start-service",
            Action::UserAction { .. } => "user-action",
            Action::HostOnly { .. } => "host-only",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Autostart {
    #[default]
    On,
    Off,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "check", rename_all = "kebab-case")]
pub enum PreflightCheck {
    DeviceInfo,
    Compatibility,
    DeveloperMode,
    Sdb,
    Certificates,
    FreeSpace { min_bytes: u64 },
    InstalledPackages,
    RootState,
    Tfr1State,
    Probe,
    HomeApp,
}

impl PreflightCheck {
    pub fn name(&self) -> &'static str {
        match self {
            PreflightCheck::DeviceInfo => "device-info",
            PreflightCheck::Compatibility => "compatibility",
            PreflightCheck::DeveloperMode => "developer-mode",
            PreflightCheck::Sdb => "sdb",
            PreflightCheck::Certificates => "certificates",
            PreflightCheck::FreeSpace { .. } => "free-space",
            PreflightCheck::InstalledPackages => "installed-packages",
            PreflightCheck::RootState => "root-state",
            PreflightCheck::Tfr1State => "tfr1-state",
            PreflightCheck::Probe => "probe",
            PreflightCheck::HomeApp => "home-app",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Condition {
    Always,
    FeatureSelected { feature: String },
    PackageSelected { package: String },
    All { conditions: Vec<Condition> },
    Any { conditions: Vec<Condition> },
    Not { condition: Box<Condition> },
    TizenAtLeast { version: String },
    TizenBelow { version: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UserActionKind {
    SshPairing,
    Manual,
}

impl Plan {
    pub fn package(&self, name: &str) -> Option<&PackageFact> {
        self.packages.iter().find(|package| package.name == name)
    }

    pub fn feature(&self, id: &str) -> Option<&Feature> {
        self.features.iter().find(|feature| feature.id == id)
    }

    pub fn flow(&self, id: &str) -> Option<&Flow> {
        self.flows.iter().find(|flow| flow.id == id)
    }

    /// Checks the plan structure and its references without a device.
    pub fn validate(&self) -> Result<(), PlanError> {
        if self.schema != PLAN_SCHEMA {
            return Err(PlanError::UnsupportedSchema { schema: self.schema.clone() });
        }
        if self.schema_version != PLAN_SCHEMA_VERSION {
            return Err(PlanError::UnsupportedSchemaVersion {
                found: u64::from(self.schema_version),
                supported: u64::from(PLAN_SCHEMA_VERSION),
            });
        }
        require_non_empty("plan_version", &self.plan_version)?;
        require_non_empty("publisher", &self.publisher)?;
        validate_timestamp("generated_at", &self.generated_at)?;
        if self.packages.is_empty() {
            return Err(validation("the plan has no packages"));
        }
        if self.flows.is_empty() {
            return Err(validation("the plan has no flows"));
        }

        let mut package_names = BTreeSet::new();
        let mut package_ids = BTreeSet::new();
        for package in &self.packages {
            validate_package(package)?;
            if !package_names.insert(package.name.as_str()) {
                return Err(validation(format!("duplicate package name {}", package.name)));
            }
            if !package_ids.insert(package.id.as_str()) {
                return Err(validation(format!("duplicate package ID {}", package.id)));
            }
        }
        for package in &self.packages {
            for requirement in package.requires.iter().chain(package.requires_any.iter()) {
                if !package_names.contains(requirement.as_str()) {
                    return Err(validation(format!("package {} requires the unknown package {requirement}", package.name)));
                }
            }
            for conflict in &package.conflicts {
                if conflict == &package.name || conflict == &package.id {
                    return Err(validation(format!("package {} conflicts with itself", package.name)));
                }
            }
        }

        let mut feature_ids = BTreeSet::new();
        for feature in &self.features {
            require_non_empty("feature.id", &feature.id)?;
            require_non_empty("feature.title", &feature.title)?;
            require_non_empty("feature.description", &feature.description)?;
            if !feature_ids.insert(feature.id.as_str()) {
                return Err(validation(format!("duplicate feature {}", feature.id)));
            }
        }
        for feature in &self.features {
            for include in &feature.includes {
                if !feature_ids.contains(include.as_str()) {
                    return Err(validation(format!("feature {} includes the unknown feature {include}", feature.id)));
                }
            }
            for package in &feature.packages {
                if !package_names.contains(package.as_str()) {
                    return Err(validation(format!("feature {} selects the unknown package {package}", feature.id)));
                }
            }
            for requirement in &feature.requires {
                if !feature_ids.contains(requirement.as_str()) && !package_names.contains(requirement.as_str()) {
                    return Err(validation(format!("feature {} requires the unknown feature or package {requirement}", feature.id)));
                }
            }
        }

        let mut flow_ids = BTreeSet::new();
        for flow in &self.flows {
            validate_flow(flow, &package_names, &feature_ids)?;
            if !flow_ids.insert(flow.id.as_str()) {
                return Err(validation(format!("duplicate flow {}", flow.id)));
            }
        }
        Ok(())
    }
}

fn validate_package(package: &PackageFact) -> Result<(), PlanError> {
    require_non_empty("package.name", &package.name)?;
    require_non_empty("package.id", &package.id)?;
    require_non_empty("package.version", &package.version)?;
    match &package.source {
        PackageSource::Url { url } => {
            if !url.starts_with("https://") {
                return Err(validation(format!("package {} must use an https URL", package.name)));
            }
        }
        PackageSource::File { path } => require_non_empty("package.source.path", path)?,
    }
    if package.sha256.len() != 64 || !package.sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(validation(format!("package {} must give a SHA-256 as 64 hex digits", package.name)));
    }
    if let Some(min_tizen) = &package.min_tizen {
        parse_version(min_tizen)?;
    }
    for architecture in &package.architectures {
        require_non_empty("package.architectures", architecture)?;
    }
    for capability in &package.provides {
        require_non_empty("package.provides", capability)?;
    }
    Ok(())
}

fn validate_flow(flow: &Flow, packages: &BTreeSet<&str>, features: &BTreeSet<&str>) -> Result<(), PlanError> {
    require_non_empty("flow.id", &flow.id)?;
    require_non_empty("flow.title", &flow.title)?;
    require_non_empty("flow.description", &flow.description)?;
    let min = parse_version(&flow.compatibility.min_tizen)?;
    if let Some(max) = &flow.compatibility.max_tizen_exclusive {
        let max = parse_version(max)?;
        if compare_parsed(&max, &min) != Ordering::Greater {
            return Err(validation(format!("flow {} has an empty Tizen range", flow.id)));
        }
    }
    for architecture in &flow.compatibility.architectures {
        require_non_empty("flow.compatibility.architectures", architecture)?;
    }
    if flow.host_only && flow.store_policy == StorePolicy::Supported {
        return Err(validation(format!("host-only flow {} must not have store_policy supported", flow.id)));
    }
    for capability in &flow.capabilities {
        require_non_empty("flow.capabilities", capability)?;
    }
    for feature in &flow.default_features {
        if !features.contains(feature.as_str()) {
            return Err(validation(format!("flow {} selects the unknown default feature {feature}", flow.id)));
        }
    }
    if flow.steps.is_empty() {
        return Err(validation(format!("flow {} has no steps", flow.id)));
    }
    let mut step_ids = BTreeSet::new();
    for step in &flow.steps {
        require_non_empty("step.id", &step.id)?;
        require_non_empty("step.title", &step.title)?;
        if !step_ids.insert(step.id.as_str()) {
            return Err(validation(format!("flow {} has duplicate step {}", flow.id, step.id)));
        }
        if let Some(condition) = &step.when {
            validate_condition(condition, features, packages, &step.id)?;
        }
        validate_action(&step.action, packages, &step.id)?;
    }
    Ok(())
}

fn validate_condition(condition: &Condition, features: &BTreeSet<&str>, packages: &BTreeSet<&str>, step_id: &str) -> Result<(), PlanError> {
    match condition {
        Condition::Always => Ok(()),
        Condition::FeatureSelected { feature } => {
            if features.contains(feature.as_str()) {
                Ok(())
            } else {
                Err(validation(format!("step {step_id} checks the unknown feature {feature}")))
            }
        }
        Condition::PackageSelected { package } => {
            if packages.contains(package.as_str()) {
                Ok(())
            } else {
                Err(validation(format!("step {step_id} checks the unknown package {package}")))
            }
        }
        Condition::All { conditions } | Condition::Any { conditions } => {
            if conditions.is_empty() {
                return Err(validation(format!("step {step_id} has an empty condition list")));
            }
            for condition in conditions {
                validate_condition(condition, features, packages, step_id)?;
            }
            Ok(())
        }
        Condition::Not { condition } => validate_condition(condition, features, packages, step_id),
        Condition::TizenAtLeast { version } | Condition::TizenBelow { version } => {
            parse_version(version)?;
            Ok(())
        }
    }
}

fn validate_action(action: &Action, packages: &BTreeSet<&str>, step_id: &str) -> Result<(), PlanError> {
    let package = |name: &str| {
        if packages.contains(name) { Ok(()) } else { Err(validation(format!("step {step_id} uses the unknown package {name}"))) }
    };
    match action {
        Action::Preflight { checks } => {
            if checks.is_empty() {
                return Err(validation(format!("step {step_id} has an empty preflight check list")));
            }
            Ok(())
        }
        Action::InstallPackage { package: name, .. } => package(name),
        Action::LaunchApp { app_id, .. } | Action::SetHome { app_id } | Action::VerifyHome { app_id } => {
            require_non_empty("app_id", app_id)
        }
        Action::Wait { seconds, reason } => {
            if *seconds == 0 {
                return Err(validation(format!("step {step_id} waits for zero seconds")));
            }
            require_non_empty("wait.reason", reason)
        }
        Action::RequireRestart { reason } => require_non_empty("require-restart.reason", reason),
        Action::VerifyRootService { timeout_seconds } => require_timeout(*timeout_seconds, step_id),
        Action::VerifyService { package: name, port, timeout_seconds, .. } => {
            package(name)?;
            if *port == Some(0) {
                return Err(validation(format!("step {step_id} uses port 0")));
            }
            require_timeout(*timeout_seconds, step_id)
        }
        Action::VerifyPackage { package: name } => package(name),
        Action::StartService { package: name, .. } => package(name),
        Action::UserAction { id, prompt, .. } => {
            require_non_empty("user-action.id", id)?;
            require_non_empty("user-action.prompt", prompt)
        }
        Action::HostOnly { operation, description, .. } => {
            require_non_empty("host-only.operation", operation)?;
            require_non_empty("host-only.description", description)
        }
    }
}

fn require_timeout(seconds: u64, step_id: &str) -> Result<(), PlanError> {
    if seconds == 0 {
        return Err(validation(format!("step {step_id} has a timeout of zero seconds")));
    }
    Ok(())
}

fn require_non_empty(field: &str, value: &str) -> Result<(), PlanError> {
    if value.trim().is_empty() {
        return Err(validation(format!("{field} must not be empty")));
    }
    Ok(())
}

fn validation(message: impl Into<String>) -> PlanError {
    PlanError::Validation { message: message.into() }
}

/// Parses a version such as `3.0`, `7.0` or `0.2.3` into its number parts.
pub fn parse_version(text: &str) -> Result<Vec<u64>, PlanError> {
    if text.is_empty() || text.len() > 32 {
        return Err(PlanError::InvalidVersion { value: text.to_string() });
    }
    let parts: Result<Vec<u64>, PlanError> = text
        .split('.')
        .map(|part| {
            if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(PlanError::InvalidVersion { value: text.to_string() });
            }
            part.parse::<u64>().map_err(|_| PlanError::InvalidVersion { value: text.to_string() })
        })
        .collect();
    let parts = parts?;
    if parts.is_empty() || parts.len() > 8 {
        return Err(PlanError::InvalidVersion { value: text.to_string() });
    }
    Ok(parts)
}

/// Compares two dot-separated numeric versions. Missing trailing parts are zero.
pub fn compare_versions(first: &str, second: &str) -> Result<Ordering, PlanError> {
    Ok(compare_parsed(&parse_version(first)?, &parse_version(second)?))
}

fn compare_parsed(first: &[u64], second: &[u64]) -> Ordering {
    let length = first.len().max(second.len());
    for index in 0..length {
        let a = first.get(index).copied().unwrap_or(0);
        let b = second.get(index).copied().unwrap_or(0);
        match a.cmp(&b) {
            Ordering::Equal => continue,
            other => return other,
        }
    }
    Ordering::Equal
}

fn validate_timestamp(field: &str, value: &str) -> Result<(), PlanError> {
    let bytes = value.as_bytes();
    if bytes.len() != 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
        || bytes[19] != b'Z'
    {
        return Err(validation(format!("{field} must be a UTC timestamp such as 2026-12-26T00:00:00Z")));
    }
    let number = |range: std::ops::Range<usize>| -> Result<u32, PlanError> {
        let text = &value[range];
        if !text.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(validation(format!("{field} must be a UTC timestamp such as 2026-12-26T00:00:00Z")));
        }
        text.parse::<u32>().map_err(|_| validation(format!("{field} is not a valid timestamp")))
    };
    let month = number(5..7)?;
    let day = number(8..10)?;
    let hour = number(11..13)?;
    let minute = number(14..16)?;
    let second = number(17..19)?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 59 {
        return Err(validation(format!("{field} is not a valid timestamp")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_by_number() {
        assert_eq!(compare_versions("7.0", "4.0").unwrap(), Ordering::Greater);
        assert_eq!(compare_versions("3.0", "3").unwrap(), Ordering::Equal);
        assert_eq!(compare_versions("0.2.3", "0.2.10").unwrap(), Ordering::Less);
        assert_eq!(compare_versions("4.0", "4.0.0").unwrap(), Ordering::Equal);
        assert!(parse_version("7..0").is_err());
        assert!(parse_version("seven").is_err());
    }

    #[test]
    fn timestamps_must_be_utc_rfc3339_seconds() {
        assert!(validate_timestamp("generated_at", "2026-12-26T00:00:00Z").is_ok());
        assert!(validate_timestamp("generated_at", "2026-12-26 00:00:00").is_err());
        assert!(validate_timestamp("generated_at", "2026-13-26T00:00:00Z").is_err());
    }
}
