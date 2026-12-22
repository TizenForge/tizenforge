//! Builds the signed wrapper of an APK on the PC. TizenForge System does the same work on the TV with the same crate.

use crate::error::{Error, Result};
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use tizenforge_apk_wrapper::{App, Built, Icon, Keys, Limits, Options, Runtime, build};

/// Opens an APK and its split APKs, and verifies their signatures.
pub fn open(apks: &[PathBuf]) -> Result<App> {
    let open = |path: &PathBuf| File::open(path).map_err(|error| Error::message(format!("cannot open {}: {error}", path.display())));
    let files = apks.iter().map(open).collect::<Result<_>>()?;
    Ok(App::open(files, &Limits::default())?)
}

/// Writes the signed wrapper to `output`. `atl_root` is the `shared/res` folder of the ATL package on the TV.
pub fn build_wrapper(app: &App, atl_root: &str, output: &Path, sign_dir: Option<&str>) -> Result<Built> {
    let host_dll = payload_file("TizenForge.Loader.dll")?;
    let elf_loader = payload_file("libtfloader.so")?;
    let runtime = Runtime { host_dll: host_dll.path(), elf_loader: elf_loader.path(), atl_root };
    let options = Options { runtime, icon: Icon::FromApk, art_options: Vec::new() };
    let (author, distributor) = crate::signing::keys(sign_dir)?;
    let file = File::create(output)?;
    Ok(build(app, &options, &Keys { author: &author, distributor: &distributor }, file)?)
}

/// The wrapper build takes the path of each host file.
fn payload_file(name: &str) -> Result<tempfile::NamedTempFile> {
    let mut file = tempfile::NamedTempFile::new()?;
    file.write_all(&crate::session::payload(name)?)?;
    Ok(file)
}
