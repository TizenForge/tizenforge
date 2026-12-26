//! Maintainer tool to sign and verify TizenForge setup plans.

use clap::{Parser, Subcommand};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use tizenforge_setup_plan::{Signer, TIZENFORGE_DEVELOPER_KEY_ID, TrustedKeys, parse_plan_value, verify_envelope_bytes};

#[derive(Parser)]
#[command(name = "tizenforge-setup-plan", about = "Sign and verify TizenForge signed setup plans")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Sign an unsigned plan payload and write the signed envelope.
    Sign {
        /// The unsigned plan payload JSON file.
        #[arg(long)]
        payload: PathBuf,
        /// A PKCS #12 file such as author.p12, or a PKCS #8 DER private key when --password is empty.
        #[arg(long)]
        key: PathBuf,
        /// The password of the PKCS #12 file. Use an empty value for a PKCS #8 DER key.
        #[arg(long, default_value = "developer")]
        password: String,
        /// The signed envelope output file.
        #[arg(long)]
        out: PathBuf,
    },
    /// Verify the envelope, parse the plan and print its flows.
    Verify {
        /// The signed setup plan envelope file.
        envelope: PathBuf,
    },
    /// Print the key ID of a public key in SPKI DER.
    KeyId {
        /// The SPKI DER file.
        spki: PathBuf,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::from(1)
        }
    }
}

fn run(cli: Cli) -> Result<(), Box<dyn std::error::Error>> {
    match cli.command {
        Command::Sign { payload, key, password, out } => sign(&payload, &key, &password, &out),
        Command::Verify { envelope } => verify(&envelope),
        Command::KeyId { spki } => {
            let der = fs::read(&spki)?;
            println!("{}", TrustedKeys::key_id_for_spki_der(&der));
            Ok(())
        }
    }
}

fn sign(payload_path: &Path, key_path: &Path, password: &str, out_path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let payload: serde_json::Value = serde_json::from_slice(&fs::read(payload_path)?)?;
    let plan = parse_plan_value(&payload)?;
    let key_bytes = fs::read(key_path)?;
    let signer = if password.is_empty() { Signer::from_pkcs8_der(&key_bytes)? } else { Signer::from_pkcs12(&key_bytes, password)? };
    let envelope = signer.sign(payload)?;
    let text = envelope.to_json_pretty()?;
    // Verify the exact bytes that this tool writes, with the public key of the signer.
    let mut trusted = TrustedKeys::new();
    let key_id = trusted.add_spki_der(&signer.spki_der()?)?;
    let verified = verify_envelope_bytes(text.as_bytes(), &trusted)?;
    if verified.key_id() != key_id {
        return Err("the signed envelope uses another key ID".into());
    }
    fs::write(out_path, &text)?;
    println!(
        "signed {} with key {}{} (plan version {}, {} flows, payload sha256 {})",
        out_path.display(),
        key_id,
        if key_id == TIZENFORGE_DEVELOPER_KEY_ID { "" } else { " [not the TizenForge developer key]" },
        plan.plan_version,
        plan.flows.len(),
        verified.payload_sha256()
    );
    Ok(())
}

fn verify(path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let bytes = fs::read(path)?;
    let trusted = TrustedKeys::tizenforge_developer();
    let verified = verify_envelope_bytes(&bytes, &trusted)?;
    let plan = verified.plan();
    println!("plan version: {}", plan.plan_version);
    println!("publisher: {}", plan.publisher);
    println!("generated at: {}", plan.generated_at);
    println!("schema: {} v{}", plan.schema, plan.schema_version);
    println!("key id: {}", verified.key_id());
    println!("payload sha256: {}", verified.payload_sha256());
    println!("recovery: teardown={}, deep_recovery={}", plan.recovery.teardown, plan.recovery.deep_recovery);
    println!("packages: {}", plan.packages.len());
    println!("features: {}", plan.features.iter().map(|feature| feature.id.as_str()).collect::<Vec<_>>().join(", "));
    for flow in &plan.flows {
        println!(
            "flow {}: Tizen {}..{} on {:?}, store={}, host_only={}, steps={}, default_features={}",
            flow.id,
            flow.compatibility.min_tizen,
            flow.compatibility.max_tizen_exclusive.as_deref().unwrap_or(""),
            flow.compatibility.architectures,
            flow.store_policy.as_str(),
            flow.host_only,
            flow.steps.len(),
            flow.default_features.join(", ")
        );
    }
    Ok(())
}
