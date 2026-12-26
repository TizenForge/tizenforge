//! Signed setup plans for TizenForge.
//!
//! A setup plan is a versioned JSON payload inside a signed envelope. Both the
//! CLI and TV-Store verify the envelope with the TizenForge public developer
//! key before they parse the payload or run any step. The shared action
//! vocabulary and the generic executor live in this crate, so neither executor
//! hardcodes TizenForge package IDs or package order.
//!
//! - [`envelope`] holds the signature, canonical JSON and trust store.
//! - [`model`] holds the versioned plan schema and validation.
//! - [`resolve`] selects the flow and resolves features, packages and conflicts.
//! - [`executor`] runs a verified plan through trait-based device backends.

pub mod envelope;
pub mod error;
pub mod executor;
pub mod model;
pub mod resolve;

pub use envelope::{
    ALGORITHM_RSA_PKCS1V15_SHA512, ENVELOPE_FORMAT, ENVELOPE_FORMAT_VERSION, Envelope, SIGNATURE_DOMAIN, Signer,
    TIZENFORGE_DEVELOPER_KEY_ID, TIZENFORGE_DEVELOPER_SPKI_DER, TrustedKeys, VerifiedPlan, canonical_json, parse_plan_value, sha256_hex,
    verify_envelope_bytes,
};
pub use error::{ExecutorError, PlanError};
pub use executor::{
    Artifact, AwaitingRestart, Backend, Clock, DeviceActions, DeviceInfo, DeviceProbe, ExecuteOptions, ExecutionContext, ExecutionOutcome,
    ExecutionReport, ExecutionState, HostOnlyRequest, InstallOptions, InstallOutcome, InstalledPackage, Installer, Prompt,
    STATE_FORMAT_VERSION, StopReason, SystemClock, UserActionOutcome, execute, installed_satisfies,
};
pub use model::{
    ACTION_TYPES, Action, Autostart, CONDITION_TYPES, Compatibility, Condition, Feature, Flow, PLAN_SCHEMA, PLAN_SCHEMA_VERSION,
    PackageFact, PackageSource, Plan, PreflightCheck, Recovery, RecoveryHandler, Step, StorePolicy, UserActionKind, compare_versions,
    parse_version,
};
pub use resolve::{Resolution, compatibility_matches, condition_holds, resolve, select_flow};
