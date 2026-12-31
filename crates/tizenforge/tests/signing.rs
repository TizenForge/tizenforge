//! `asset` gives no certificates in unit tests, so this test uses the library from the outside.

use p12_keystore::{KeyStore, Pkcs12ImportPolicy};
use std::io::Write;
use std::path::Path;

const AUTHOR_PASSWORD: &str = "developer";

fn assets() -> Option<std::path::PathBuf> {
    std::env::var_os("TIZENFORGE_ASSETS_DIR").map(std::path::PathBuf::from)
}

fn write_package(path: &Path) {
    let mut archive = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    archive.start_file("config.xml", zip::write::SimpleFileOptions::default()).unwrap();
    archive.write_all(b"<widget/>").unwrap();
    archive.finish().unwrap();
}

/// Re-encodes every constructed element of a DER value with an indefinite length, as some PKCS #12 exporters do.
/// Primitive contents stay byte for byte, so the MAC keeps its input.
fn ber_indefinite(der: &[u8]) -> Vec<u8> {
    fn element(der: &[u8], pos: &mut usize, out: &mut Vec<u8>) {
        let start = *pos;
        let first = der[*pos];
        *pos += 1;
        if first & 0x1f == 0x1f {
            while der[*pos] & 0x80 != 0 {
                *pos += 1;
            }
            *pos += 1;
        }
        let tag_end = *pos;
        let len_byte = der[*pos];
        *pos += 1;
        let content_start;
        let content_end;
        if len_byte < 0x80 {
            content_start = *pos;
            content_end = content_start + usize::from(len_byte);
        } else {
            let count = usize::from(len_byte & 0x7f);
            content_start = *pos + count;
            content_end = content_start + der[*pos..content_start].iter().fold(0usize, |len, byte| (len << 8) | usize::from(*byte));
        }
        if first & 0x20 == 0 {
            out.extend_from_slice(&der[start..content_end]);
        } else {
            out.extend_from_slice(&der[start..tag_end]);
            out.push(0x80);
            let mut inner = content_start;
            while inner < content_end {
                element(der, &mut inner, out);
            }
            out.extend_from_slice(&[0, 0]);
        }
        *pos = content_end;
    }

    let mut out = Vec::new();
    element(der, &mut 0, &mut out);
    out
}

#[test]
fn an_unsigned_package_gets_both_signatures() {
    if std::env::var_os("TIZENFORGE_ASSETS_DIR").is_none() {
        eprintln!("skipped: TIZENFORGE_ASSETS_DIR is not set");
        return;
    }
    let folder = tempfile::tempdir().unwrap();
    let package = folder.path().join("a.wgt");
    write_package(&package);
    assert!(!tizenforge::install::is_signed(&package).unwrap());
    let signed = folder.path().join("signed.wgt");
    std::fs::write(&signed, tizenforge::install::signed_bytes(&package, None).unwrap()).unwrap();
    assert!(tizenforge::install::is_signed(&signed).unwrap());
}

#[test]
fn a_ber_pkcs12_sign_dir_signs_an_unsigned_package() {
    let Some(assets) = assets() else {
        eprintln!("skipped: TIZENFORGE_ASSETS_DIR is not set");
        return;
    };
    let author = std::fs::read(assets.join("sign/author.p12")).unwrap();
    let store = KeyStore::from_pkcs12(&author, AUTHOR_PASSWORD, Pkcs12ImportPolicy::default()).unwrap();
    let der = store.writer(AUTHOR_PASSWORD).write().unwrap();
    let ber = ber_indefinite(&der);
    assert!(
        KeyStore::from_pkcs12(&ber, AUTHOR_PASSWORD, Pkcs12ImportPolicy::default()).is_err(),
        "the test file must be valid BER that p12-keystore rejects as DER"
    );

    let folder = tempfile::tempdir().unwrap();
    let sign = folder.path().join("sign");
    std::fs::create_dir(&sign).unwrap();
    for role in ["author", "distributor"] {
        std::fs::write(sign.join(format!("{role}.p12")), &ber).unwrap();
    }
    std::fs::write(sign.join("password"), AUTHOR_PASSWORD).unwrap();
    let package = folder.path().join("a.wgt");
    write_package(&package);
    let signed = folder.path().join("signed.wgt");
    std::fs::write(&signed, tizenforge::install::signed_bytes(&package, Some(sign.to_str().unwrap())).unwrap()).unwrap();
    assert!(tizenforge::install::is_signed(&signed).unwrap());
}
