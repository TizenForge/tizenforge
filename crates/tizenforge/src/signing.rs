//! Signs packages on the PC, with the public development certificates or with the certificates in `TV_SIGN_DIR`.

use crate::error::{Error, Result};
use p12_keystore::{KeyStore, Pkcs12ImportPolicy};
use std::fs::File;
use std::path::Path;
use tizenforge_apk_wrapper::{Keys, Limits, RsaKey, sign_package};

/// The passwords of the development certificates. The certificates and their keys are public.
const AUTHOR_PASSWORD: &str = "developer";
const DISTRIBUTOR_PASSWORD: &str = "tizenpkcs12passfordsigner";

/// Loads an RSA key and its certificates from PKCS #12 bytes. The first certificate is the certificate of the key.
fn load_key(data: &[u8], password: &str) -> Result<RsaKey> {
    let store = open_store(data, password)?;
    let (_, chain) = store.private_key_chain().ok_or_else(|| Error::message("the PKCS #12 file has no private key"))?;
    let certificates: Vec<Vec<u8>> = chain.certs().iter().map(|certificate| certificate.as_der().to_vec()).collect();
    if certificates.is_empty() {
        return Err(Error::message("the PKCS #12 file has no certificate"));
    }
    RsaKey::from_pkcs8(chain.key().as_der(), certificates)
        .map_err(|error| Error::message(format!("the signing key is not usable: {error}")))
}

/// Opens a keystore. Some tools export PKCS #12 files with BER indefinite lengths, which p12-keystore does not read, so
/// the framing is converted to DER and the file is tried again.
fn open_store(data: &[u8], password: &str) -> Result<KeyStore> {
    let error = match KeyStore::from_pkcs12(data, password, Pkcs12ImportPolicy::default()) {
        Ok(store) => return Ok(store),
        Err(error) => error,
    };
    match crate::ber::to_der(data) {
        Ok(der) if der != data => KeyStore::from_pkcs12(&der, password, Pkcs12ImportPolicy::default()).map_err(|error| {
            Error::message(format!(
                "the signing key is not a valid PKCS #12 file: {error} (after converting the outer BER framing to DER; a file that still fails can be re-exported as DER with openssl pkcs12 -export)"
            ))
        }),
        _ => Err(Error::message(format!("the signing key is not a valid PKCS #12 file: {error}"))),
    }
}

fn key_from_dir(dir: &Path, role: &str) -> Result<RsaKey> {
    let read = |name: &str| {
        std::fs::read(dir.join(name)).map_err(|error| Error::message(format!("cannot read {name} in {}: {error}", dir.display())))
    };
    let password = String::from_utf8(read("password")?).map_err(|_| Error::message("the password file is not text"))?;
    load_key(&read(&format!("{role}.p12"))?, password.trim())
}

/// The author key and the distributor key.
pub fn keys(sign_dir: Option<&str>) -> Result<(RsaKey, RsaKey)> {
    match sign_dir.map(Path::new) {
        Some(dir) => Ok((key_from_dir(dir, "author")?, key_from_dir(dir, "distributor")?)),
        None => Ok((
            load_key(&crate::session::asset("sign/author.p12")?, AUTHOR_PASSWORD)?,
            load_key(&crate::session::asset("sign/distributor.p12")?, DISTRIBUTOR_PASSWORD)?,
        )),
    }
}

/// Returns the package with new signatures in place of its old ones.
pub fn sign(package: &Path, sign_dir: Option<&str>) -> Result<Vec<u8>> {
    let (author, distributor) = keys(sign_dir)?;
    let mut output = std::io::Cursor::new(Vec::new());
    sign_package(File::open(package)?, &Limits::default(), &Keys { author: &author, distributor: &distributor }, &mut output)
        .map_err(|error| Error::message(format!("cannot sign {}: {error}", package.display())))?;
    Ok(output.into_inner())
}
