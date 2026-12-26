//! The signed setup plan envelope, its canonical payload and the trusted keys.

use crate::error::PlanError;
use crate::model::{ACTION_TYPES, CONDITION_TYPES, PLAN_SCHEMA, PLAN_SCHEMA_VERSION, Plan};
use p12_keystore::{KeyStore, Pkcs12ImportPolicy};
use rsa::pkcs8::{DecodePrivateKey, DecodePublicKey, EncodePublicKey};
use rsa::sha2::Sha512;
use rsa::{PrivateKey, PublicKey};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt;

pub const ENVELOPE_FORMAT: &str = "tizenforge-setup-plan-envelope";
pub const ENVELOPE_FORMAT_VERSION: u64 = 1;
pub const ALGORITHM_RSA_PKCS1V15_SHA512: &str = "rsa-pkcs1v15-sha512";
/// The signature covers these bytes and then the canonical payload JSON.
pub const SIGNATURE_DOMAIN: &[u8] = b"tizenforge-setup-plan-v1\n";

/// The SPKI DER of the TizenForge public developer author key.
pub const TIZENFORGE_DEVELOPER_SPKI_DER: &[u8] = include_bytes!("../keys/tizenforge-developer.der");
/// The key ID of the TizenForge public developer author key.
pub const TIZENFORGE_DEVELOPER_KEY_ID: &str = "sha256:cff31d190078fd8d6dbb234f1def81673fbd77fdbc2fc8590b774d648d628d11";

/// The signed envelope that release channels publish as `setup-plan.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Envelope {
    pub format: String,
    pub format_version: u64,
    pub algorithm: String,
    pub key_id: String,
    pub payload_sha256: String,
    pub signature: String,
    pub payload: Value,
}

impl Envelope {
    pub fn to_json_pretty(&self) -> Result<String, PlanError> {
        Ok(format!("{}\n", serde_json::to_string_pretty(self)?))
    }
}

/// A setup plan whose envelope signature and payload were verified.
#[derive(Debug, Clone)]
pub struct VerifiedPlan {
    plan: Plan,
    key_id: String,
    payload_sha256: String,
}

impl VerifiedPlan {
    pub fn plan(&self) -> &Plan {
        &self.plan
    }

    pub fn key_id(&self) -> &str {
        &self.key_id
    }

    pub fn payload_sha256(&self) -> &str {
        &self.payload_sha256
    }

    pub fn into_plan(self) -> Plan {
        self.plan
    }
}

/// A set of trusted public keys, each with its `sha256:<SPKI SHA-256>` key ID.
#[derive(Clone, Default)]
pub struct TrustedKeys {
    keys: BTreeMap<String, PublicKey>,
}

impl TrustedKeys {
    pub fn new() -> Self {
        Self::default()
    }

    /// The trust store with only the TizenForge public developer key.
    pub fn tizenforge_developer() -> Self {
        let mut keys = Self::new();
        let key_id = keys.add_spki_der(TIZENFORGE_DEVELOPER_SPKI_DER).expect("the embedded TizenForge public key is valid");
        debug_assert_eq!(key_id, TIZENFORGE_DEVELOPER_KEY_ID);
        keys
    }

    /// Adds a public key from its SPKI DER and returns its key ID.
    pub fn add_spki_der(&mut self, der: &[u8]) -> Result<String, PlanError> {
        let key = PublicKey::from_public_key_der(der).map_err(|error| PlanError::Key { message: error.to_string() })?;
        let key_id = Self::key_id_for_spki_der(der);
        self.keys.insert(key_id.clone(), key);
        Ok(key_id)
    }

    pub fn key_id_for_spki_der(der: &[u8]) -> String {
        format!("sha256:{}", sha256_hex(der))
    }

    pub fn contains(&self, key_id: &str) -> bool {
        self.keys.contains_key(key_id)
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }
}

impl fmt::Debug for TrustedKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TrustedKeys").field("key_ids", &self.keys.keys().collect::<Vec<_>>()).finish()
    }
}

/// A setup plan signing key and its public key ID.
#[derive(Clone)]
pub struct Signer {
    key: PrivateKey,
    key_id: String,
}

impl fmt::Debug for Signer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Signer").field("key_id", &self.key_id).finish()
    }
}

impl Signer {
    /// Loads a PKCS #8 DER private key and derives the key ID from its SPKI.
    pub fn from_pkcs8_der(der: &[u8]) -> Result<Self, PlanError> {
        let key = PrivateKey::from_pkcs8_der(der).map_err(|error| PlanError::Key { message: error.to_string() })?;
        let public = key.to_public_key();
        let document = public.to_public_key_der().map_err(|error| PlanError::Key { message: error.to_string() })?;
        let key_id = TrustedKeys::key_id_for_spki_der(document.as_bytes());
        Ok(Self { key, key_id })
    }

    /// Loads the RSA private key of a PKCS #12 file, such as `author.p12`.
    pub fn from_pkcs12(bytes: &[u8], password: &str) -> Result<Self, PlanError> {
        let store = KeyStore::from_pkcs12(bytes, password, Pkcs12ImportPolicy::default())
            .map_err(|error| PlanError::Key { message: format!("invalid PKCS #12 file: {error}") })?;
        let (_, chain) =
            store.private_key_chain().ok_or_else(|| PlanError::Key { message: "the PKCS #12 file has no private key".to_string() })?;
        Self::from_pkcs8_der(chain.key().as_der())
    }

    pub fn key_id(&self) -> &str {
        &self.key_id
    }

    /// The SPKI DER of the public key of this signer.
    pub fn spki_der(&self) -> Result<Vec<u8>, PlanError> {
        let document = self.key.to_public_key().to_public_key_der().map_err(|error| PlanError::Key { message: error.to_string() })?;
        Ok(document.as_bytes().to_vec())
    }

    /// Wraps the payload in an envelope and signs its canonical JSON.
    pub fn sign(&self, payload: Value) -> Result<Envelope, PlanError> {
        let canonical = canonical_json(&payload);
        let payload_sha256 = sha256_hex(&canonical);
        let signature = self
            .key
            .pkcs1v15_sign::<Sha512>(&signature_message(&canonical))
            .map_err(|error| PlanError::Key { message: format!("cannot sign the plan: {error}") })?;
        Ok(Envelope {
            format: ENVELOPE_FORMAT.to_string(),
            format_version: ENVELOPE_FORMAT_VERSION,
            algorithm: ALGORITHM_RSA_PKCS1V15_SHA512.to_string(),
            key_id: self.key_id.clone(),
            payload_sha256,
            signature: hex::encode(signature),
            payload,
        })
    }
}

/// Returns the compact canonical JSON bytes of a payload:
/// object keys sorted in byte order, no whitespace and standard string escaping.
pub fn canonical_json(value: &Value) -> Vec<u8> {
    let mut out = String::new();
    write_canonical(value, &mut out);
    out.into_bytes()
}

fn write_canonical(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(number) => out.push_str(&number.to_string()),
        Value::String(text) => {
            out.push_str(&serde_json::to_string(text).expect("a JSON string serializes to a JSON string"));
        }
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_canonical(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by(|(first, _), (second, _)| first.as_bytes().cmp(second.as_bytes()));
            out.push('{');
            for (index, (key, item)) in entries.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(key).expect("a JSON key serializes to a JSON string"));
                out.push(':');
                write_canonical(item, out);
            }
            out.push('}');
        }
    }
}

fn signature_message(canonical: &[u8]) -> Vec<u8> {
    let mut message = Vec::with_capacity(SIGNATURE_DOMAIN.len() + canonical.len());
    message.extend_from_slice(SIGNATURE_DOMAIN);
    message.extend_from_slice(canonical);
    message
}

/// Returns the lowercase hexadecimal SHA-256 of bytes.
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Verifies the envelope signature and then parses and validates the plan.
/// The checks of the envelope format and version run before any payload parse.
pub fn verify_envelope_bytes(bytes: &[u8], trusted: &TrustedKeys) -> Result<VerifiedPlan, PlanError> {
    let raw: Value = serde_json::from_slice(bytes)?;
    let object = raw.as_object().ok_or_else(|| PlanError::EnvelopeFormat { message: "the envelope must be a JSON object".to_string() })?;
    let format = object
        .get("format")
        .and_then(Value::as_str)
        .ok_or_else(|| PlanError::EnvelopeFormat { message: "the envelope has no format field".to_string() })?;
    if format != ENVELOPE_FORMAT {
        return Err(PlanError::EnvelopeFormat { message: format!("the format must be {ENVELOPE_FORMAT}, but it is {format}") });
    }
    let version = object
        .get("format_version")
        .and_then(Value::as_u64)
        .ok_or_else(|| PlanError::EnvelopeFormat { message: "the envelope has no integer format_version".to_string() })?;
    if version > ENVELOPE_FORMAT_VERSION {
        return Err(PlanError::UnsupportedEnvelopeVersion { found: version, supported: ENVELOPE_FORMAT_VERSION });
    }
    if version != ENVELOPE_FORMAT_VERSION {
        return Err(PlanError::EnvelopeFormat { message: format!("the envelope format_version {version} is not supported") });
    }
    let algorithm = object
        .get("algorithm")
        .and_then(Value::as_str)
        .ok_or_else(|| PlanError::EnvelopeFormat { message: "the envelope has no algorithm field".to_string() })?;
    if algorithm != ALGORITHM_RSA_PKCS1V15_SHA512 {
        return Err(PlanError::UnsupportedAlgorithm { algorithm: algorithm.to_string() });
    }
    let key_id = object
        .get("key_id")
        .and_then(Value::as_str)
        .ok_or_else(|| PlanError::EnvelopeFormat { message: "the envelope has no key_id field".to_string() })?;
    if !trusted.contains(key_id) {
        return Err(PlanError::UnknownKeyId { key_id: key_id.to_string() });
    }
    let envelope: Envelope = serde_json::from_value(raw).map_err(|error| PlanError::Schema { message: error.to_string() })?;
    let key = trusted.keys.get(&envelope.key_id).ok_or_else(|| PlanError::UnknownKeyId { key_id: envelope.key_id.clone() })?;

    let canonical = canonical_json(&envelope.payload);
    let actual = sha256_hex(&canonical);
    if !actual.eq_ignore_ascii_case(&envelope.payload_sha256) {
        return Err(PlanError::PayloadHashMismatch { expected: envelope.payload_sha256, actual });
    }
    let signature = hex::decode(&envelope.signature).map_err(|_| PlanError::SignatureInvalid)?;
    key.pkcs1v15_verify::<Sha512>(&signature_message(&canonical), &signature).map_err(|_| PlanError::SignatureInvalid)?;

    let plan = parse_plan_value(&envelope.payload)?;
    Ok(VerifiedPlan { plan, key_id: envelope.key_id, payload_sha256: actual })
}

/// Parses and validates an unverified payload. Callers must verify the envelope first.
pub fn parse_plan_value(payload: &Value) -> Result<Plan, PlanError> {
    let object = payload.as_object().ok_or_else(|| PlanError::Schema { message: "the plan payload must be a JSON object".to_string() })?;
    let schema = object
        .get("schema")
        .and_then(Value::as_str)
        .ok_or_else(|| PlanError::Schema { message: "the plan has no schema field".to_string() })?;
    if schema != PLAN_SCHEMA {
        return Err(PlanError::UnsupportedSchema { schema: schema.to_string() });
    }
    let version = object
        .get("schema_version")
        .and_then(Value::as_u64)
        .ok_or_else(|| PlanError::Schema { message: "the plan has no integer schema_version".to_string() })?;
    if version != u64::from(PLAN_SCHEMA_VERSION) {
        return Err(PlanError::UnsupportedSchemaVersion { found: version, supported: u64::from(PLAN_SCHEMA_VERSION) });
    }
    prescan_plan(payload)?;
    let plan: Plan = serde_json::from_value(payload.clone()).map_err(|error| PlanError::Schema { message: error.to_string() })?;
    plan.validate()?;
    Ok(plan)
}

fn prescan_plan(payload: &Value) -> Result<(), PlanError> {
    if let Some(packages) = payload.get("packages").and_then(Value::as_array) {
        for package in packages {
            if let Some(source) = package.get("source") {
                let Some(object) = source.as_object() else {
                    return Err(PlanError::Schema { message: "a package source must be an object".to_string() });
                };
                match object.get("type").and_then(Value::as_str) {
                    Some("url") => reject_unknown_fields(object, &["type", "url"], "a url package source")?,
                    Some("file") => reject_unknown_fields(object, &["type", "path"], "a file package source")?,
                    _ => {}
                }
            }
        }
    }
    let Some(flows) = payload.get("flows").and_then(Value::as_array) else {
        return Ok(());
    };
    for flow in flows {
        let Some(steps) = flow.get("steps").and_then(Value::as_array) else {
            continue;
        };
        for step in steps {
            let step_id = step.get("id").and_then(Value::as_str).unwrap_or("<unknown>");
            if let Some(action) = step.get("action") {
                prescan_action(action, step_id)?;
            }
            if let Some(condition) = step.get("when") {
                prescan_condition(condition, step_id)?;
            }
        }
    }
    Ok(())
}

fn reject_unknown_fields(object: &serde_json::Map<String, Value>, allowed: &[&str], context: &str) -> Result<(), PlanError> {
    for key in object.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(PlanError::Schema { message: format!("{context} has the unknown field {key}") });
        }
    }
    Ok(())
}

fn prescan_action(action: &Value, step_id: &str) -> Result<(), PlanError> {
    let Some(object) = action.as_object() else {
        return Err(PlanError::Schema { message: format!("step {step_id} has an action that is not an object") });
    };
    let Some(kind) = object.get("type").and_then(Value::as_str) else {
        return Err(PlanError::Schema { message: format!("step {step_id} has an action without a type") });
    };
    if !ACTION_TYPES.contains(&kind) {
        return Err(PlanError::UnsupportedAction { step_id: step_id.to_string(), action: kind.to_string() });
    }
    let allowed: &[&str] = match kind {
        "preflight" => &["type", "checks"],
        "install-package" => &["type", "package", "autostart"],
        "launch-app" => &["type", "app_id", "hidden"],
        "wait" => &["type", "seconds", "reason"],
        "require-restart" => &["type", "reason"],
        "verify-root-service" => &["type", "timeout_seconds"],
        "verify-service" => &["type", "package", "service", "port", "login", "timeout_seconds"],
        "verify-package" => &["type", "package"],
        "set-home" => &["type", "app_id"],
        "verify-home" => &["type", "app_id"],
        "start-service" => &["type", "package", "service"],
        "user-action" => &["type", "id", "kind", "prompt"],
        "host-only" => &["type", "operation", "description", "parameters"],
        _ => unreachable!("the action type was checked above"),
    };
    reject_unknown_fields(object, allowed, &format!("the {kind} action of step {step_id}"))?;
    if kind == "preflight"
        && let Some(checks) = object.get("checks").and_then(Value::as_array)
    {
        for check in checks {
            let Some(check_object) = check.as_object() else {
                return Err(PlanError::Schema { message: format!("step {step_id} has a preflight check that is not an object") });
            };
            let Some(name) = check_object.get("check").and_then(Value::as_str) else {
                return Err(PlanError::Schema { message: format!("step {step_id} has a preflight check without a check field") });
            };
            let allowed: &[&str] = match name {
                "free-space" => &["check", "min_bytes"],
                "device-info" | "compatibility" | "developer-mode" | "sdb" | "certificates" | "installed-packages" | "root-state"
                | "tfr1-state" | "probe" | "home-app" => &["check"],
                _ => {
                    return Err(PlanError::Schema { message: format!("step {step_id} has the unknown preflight check {name}") });
                }
            };
            reject_unknown_fields(check_object, allowed, &format!("the {name} preflight check of step {step_id}"))?;
        }
    }
    Ok(())
}

fn prescan_condition(condition: &Value, step_id: &str) -> Result<(), PlanError> {
    let Some(object) = condition.as_object() else {
        return Err(PlanError::Schema { message: format!("step {step_id} has a condition that is not an object") });
    };
    let Some(kind) = object.get("type").and_then(Value::as_str) else {
        return Err(PlanError::Schema { message: format!("step {step_id} has a condition without a type") });
    };
    if !CONDITION_TYPES.contains(&kind) {
        return Err(PlanError::UnsupportedCondition { step_id: step_id.to_string(), condition: kind.to_string() });
    }
    let allowed: &[&str] = match kind {
        "always" => &["type"],
        "feature-selected" => &["type", "feature"],
        "package-selected" => &["type", "package"],
        "all" | "any" => &["type", "conditions"],
        "not" => &["type", "condition"],
        "tizen-at-least" | "tizen-below" => &["type", "version"],
        _ => unreachable!("the condition type was checked above"),
    };
    reject_unknown_fields(object, allowed, &format!("the {kind} condition of step {step_id}"))?;
    match kind {
        "all" | "any" => {
            if let Some(conditions) = object.get("conditions").and_then(Value::as_array) {
                for inner in conditions {
                    prescan_condition(inner, step_id)?;
                }
            }
        }
        "not" => {
            if let Some(inner) = object.get("condition") {
                prescan_condition(inner, step_id)?;
            }
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_json_sorts_keys_and_has_no_whitespace() {
        let value: Value = serde_json::from_str(r#"{ "b": [1, {"z": true, "a": null}], "a": "x y" }"#).unwrap();
        assert_eq!(canonical_json(&value), br#"{"a":"x y","b":[1,{"a":null,"z":true}]}"#);
    }

    #[test]
    fn the_embedded_key_has_the_published_key_id() {
        let keys = TrustedKeys::tizenforge_developer();
        assert!(keys.contains(TIZENFORGE_DEVELOPER_KEY_ID));
        assert_eq!(TrustedKeys::key_id_for_spki_der(TIZENFORGE_DEVELOPER_SPKI_DER), TIZENFORGE_DEVELOPER_KEY_ID);
    }
}
