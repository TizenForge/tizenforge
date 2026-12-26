//! Embeds the root assets when `TIZENFORGE_EMBED_ASSETS` names its folder, so that a standalone tizenforge needs no Nix.

use std::fmt::Write as _;
use std::path::PathBuf;

const FILES: &[&str] = &[
    "TizenForge.Loader.dll",
    "libtfloader.so",
    "probe.tpk",
    "teardown.tpk",
    "tfhost",
    "libtizenforge_root_service.so",
    "sign/author.p12",
    "sign/distributor.p12",
];

fn main() {
    println!("cargo:rerun-if-env-changed=TIZENFORGE_EMBED_ASSETS");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("cargo sets OUT_DIR")).join("assets.rs");
    let folder = std::env::var_os("TIZENFORGE_EMBED_ASSETS").filter(|folder| !folder.is_empty());
    // Keep embedded assets when a later Cargo command runs without the variable.
    if folder.is_none() && std::fs::read_to_string(&out).is_ok_and(|text| text.contains("include_bytes!")) {
        return;
    }
    let mut code = String::from("pub static EMBEDDED: &[(&str, &[u8])] = &[\n");
    if let Some(folder) = folder {
        let folder = PathBuf::from(folder);
        for name in FILES {
            let path = folder.join(name);
            assert!(path.is_file(), "TIZENFORGE_EMBED_ASSETS has no {}", path.display());
            println!("cargo:rerun-if-changed={}", path.display());
            writeln!(code, "    ({name:?}, include_bytes!({:?})),", path.display().to_string()).unwrap();
        }
    }
    code.push_str("];\n");
    std::fs::write(out, code).expect("write assets.rs");
}
