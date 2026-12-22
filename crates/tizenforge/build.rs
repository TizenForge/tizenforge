//! Embeds the root payload when `TIZENFORGE_EMBED_PAYLOAD` names its folder, so that a standalone tizenforge needs no Nix.

use std::fmt::Write as _;
use std::path::PathBuf;

const FILES: &[&str] = &[
    "TizenForge.Loader.dll",
    "libtfloader.so",
    "res/app/libtizenforge_home_control.so",
    "res/app/libtizenforge_root_archive.so",
    "res/app/libtizenforge_root_session.so",
    "sign/author.p12",
    "sign/distributor.p12",
];

fn main() {
    println!("cargo:rerun-if-env-changed=TIZENFORGE_EMBED_PAYLOAD");
    let mut code = String::from("pub static EMBEDDED: &[(&str, &[u8])] = &[\n");
    if let Some(folder) = std::env::var_os("TIZENFORGE_EMBED_PAYLOAD").filter(|folder| !folder.is_empty()) {
        let folder = PathBuf::from(folder);
        for name in FILES {
            let path = folder.join(name);
            assert!(path.is_file(), "TIZENFORGE_EMBED_PAYLOAD has no {}", path.display());
            println!("cargo:rerun-if-changed={}", path.display());
            writeln!(code, "    ({name:?}, include_bytes!({:?})),", path.display().to_string()).unwrap();
        }
    }
    code.push_str("];\n");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("cargo sets OUT_DIR")).join("payload.rs");
    std::fs::write(out, code).expect("write payload.rs");
}
