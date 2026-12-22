//! `payload` gives no certificates in unit tests, so this test uses the library from the outside.

use std::io::Write;

#[test]
fn an_unsigned_package_gets_both_signatures() {
    if std::env::var_os("TIZENFORGE_PAYLOAD_DIR").is_none() {
        eprintln!("skipped: TIZENFORGE_PAYLOAD_DIR is not set");
        return;
    }
    let folder = tempfile::tempdir().unwrap();
    let package = folder.path().join("a.wgt");
    let mut archive = zip::ZipWriter::new(std::fs::File::create(&package).unwrap());
    archive.start_file("config.xml", zip::write::SimpleFileOptions::default()).unwrap();
    archive.write_all(b"<widget/>").unwrap();
    archive.finish().unwrap();
    assert!(!tizenforge::install::is_signed(&package).unwrap());
    let signed = folder.path().join("signed.wgt");
    std::fs::write(&signed, tizenforge::install::signed_bytes(&package, None).unwrap()).unwrap();
    assert!(tizenforge::install::is_signed(&signed).unwrap());
}
