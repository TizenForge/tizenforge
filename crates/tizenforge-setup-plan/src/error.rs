//! Errors of setup plan parsing, verification and execution.

use crate::model::StorePolicy;
use std::fmt;

/// A setup plan envelope or payload is invalid, unsupported or untrusted.
#[derive(Debug)]
pub enum PlanError {
    Json(serde_json::Error),
    EnvelopeFormat { message: String },
    UnsupportedEnvelopeVersion { found: u64, supported: u64 },
    UnsupportedAlgorithm { algorithm: String },
    UnknownKeyId { key_id: String },
    PayloadHashMismatch { expected: String, actual: String },
    SignatureInvalid,
    UnsupportedSchema { schema: String },
    UnsupportedSchemaVersion { found: u64, supported: u64 },
    UnsupportedAction { step_id: String, action: String },
    UnsupportedCondition { step_id: String, condition: String },
    Schema { message: String },
    Validation { message: String },
    InvalidVersion { value: String },
    Key { message: String },
}

impl fmt::Display for PlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PlanError::Json(error) => write!(f, "the setup plan is not valid JSON: {error}"),
            PlanError::EnvelopeFormat { message } => write!(f, "invalid setup plan envelope: {message}"),
            PlanError::UnsupportedEnvelopeVersion { found, supported } => {
                write!(f, "the setup plan envelope version {found} is not supported; this executor supports version {supported}")
            }
            PlanError::UnsupportedAlgorithm { algorithm } => {
                write!(f, "the setup plan signature algorithm {algorithm} is not supported")
            }
            PlanError::UnknownKeyId { key_id } => write!(f, "the setup plan signing key {key_id} is not trusted"),
            PlanError::PayloadHashMismatch { expected, actual } => {
                write!(f, "the setup plan payload hash is {actual}, but the envelope gives {expected}")
            }
            PlanError::SignatureInvalid => write!(f, "the setup plan signature is invalid"),
            PlanError::UnsupportedSchema { schema } => write!(f, "the setup plan schema {schema} is not supported"),
            PlanError::UnsupportedSchemaVersion { found, supported } => {
                write!(f, "the setup plan schema version {found} is not supported; this executor supports version {supported}")
            }
            PlanError::UnsupportedAction { step_id, action } => {
                write!(f, "step {step_id} has the unsupported action {action}")
            }
            PlanError::UnsupportedCondition { step_id, condition } => {
                write!(f, "step {step_id} has the unsupported condition {condition}")
            }
            PlanError::Schema { message } => write!(f, "the setup plan does not match the schema: {message}"),
            PlanError::Validation { message } => write!(f, "the setup plan is not valid: {message}"),
            PlanError::InvalidVersion { value } => {
                write!(f, "the value {value} is not a version with dot-separated numbers")
            }
            PlanError::Key { message } => write!(f, "the signing key is not usable: {message}"),
        }
    }
}

impl std::error::Error for PlanError {}

impl From<serde_json::Error> for PlanError {
    fn from(error: serde_json::Error) -> Self {
        PlanError::Json(error)
    }
}

/// The executor cannot apply the setup plan to the device.
#[derive(Debug)]
pub enum ExecutorError {
    Plan(PlanError),
    Probe { message: String },
    IncompatibleDevice { message: String },
    StoreExecutionUnsupported { flow_id: String, policy: StorePolicy, message: String },
    HostOnlyInStore { step_id: String, operation: String },
    UnknownFeature { feature: String },
    UnknownPackage { package: String },
    UnknownRequirement { owner: String, requirement: String },
    MissingRequirement { package: String, requirement: String },
    Conflict { first: String, second: String },
    IncompatiblePackage { package: String, message: String },
    PreflightFailed { step_id: String, check: String, message: String },
    HashMismatch { package: String, expected: String, actual: String },
    InstallFailed { package: String, message: String },
    InvalidResumeState { message: String },
    Backend { step_id: String, action: &'static str, message: String },
}

impl fmt::Display for ExecutorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExecutorError::Plan(error) => write!(f, "{error}"),
            ExecutorError::Probe { message } => write!(f, "cannot probe the TV: {message}"),
            ExecutorError::IncompatibleDevice { message } => write!(f, "the TV is not compatible: {message}"),
            ExecutorError::StoreExecutionUnsupported { flow_id, policy, message } => {
                write!(f, "TV-Store cannot run setup flow {flow_id} ({policy:?}): {message}")
            }
            ExecutorError::HostOnlyInStore { step_id, operation } => {
                write!(f, "step {step_id} needs the host-only operation {operation}; TV-Store cannot run it")
            }
            ExecutorError::UnknownFeature { feature } => write!(f, "the setup plan has no feature {feature}"),
            ExecutorError::UnknownPackage { package } => write!(f, "the setup plan has no package {package}"),
            ExecutorError::UnknownRequirement { owner, requirement } => {
                write!(f, "{owner} requires the unknown feature or package {requirement}")
            }
            ExecutorError::MissingRequirement { package, requirement } => {
                write!(f, "package {package} requires {requirement}")
            }
            ExecutorError::Conflict { first, second } => write!(f, "package {first} conflicts with {second}"),
            ExecutorError::IncompatiblePackage { package, message } => {
                write!(f, "package {package} is not compatible with the TV: {message}")
            }
            ExecutorError::PreflightFailed { step_id, check, message } => {
                write!(f, "preflight step {step_id} failed at {check}: {message}")
            }
            ExecutorError::HashMismatch { package, expected, actual } => {
                write!(f, "package {package} has hash {actual}, but the plan requires {expected}")
            }
            ExecutorError::InstallFailed { package, message } => {
                write!(f, "cannot install package {package}: {message}")
            }
            ExecutorError::InvalidResumeState { message } => write!(f, "cannot resume setup: {message}"),
            ExecutorError::Backend { step_id, action, message } => {
                write!(f, "step {step_id} failed in {action}: {message}")
            }
        }
    }
}

impl std::error::Error for ExecutorError {}

impl From<PlanError> for ExecutorError {
    fn from(error: PlanError) -> Self {
        ExecutorError::Plan(error)
    }
}
