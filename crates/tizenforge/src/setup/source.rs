//! Gets the `.tpk` files for setup: from the GitHub releases, from the flakes, or from a local folder.

use super::manifest::Package;
use crate::error::{Error, Result};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, Default)]
pub struct Sources {
    /// Build each package from its flake at the pinned tag.
    pub from_source: bool,
    /// Flake references that replace the pinned flake of one package.
    pub flakes: BTreeMap<String, String>,
    /// A folder with `<package ID>.tpk` files.
    pub folder: Option<PathBuf>,
}

impl Sources {
    pub fn describe(&self, owner: &str, package: &Package) -> String {
        if let Some(flake) = self.flakes.get(&package.name) {
            return format!("nix build {flake}");
        }
        if let Some(folder) = &self.folder {
            return folder.join(package.asset()).display().to_string();
        }
        if self.from_source {
            return format!("nix build {}", package.flake(owner));
        }
        package.release_url(owner, &package.asset())
    }

    /// Returns the path of the `.tpk` file of the package.
    pub fn obtain(&self, owner: &str, package: &Package) -> Result<PathBuf> {
        if let Some(flake) = self.flakes.get(&package.name) {
            return build(flake);
        }
        if let Some(folder) = &self.folder {
            let path = folder.join(package.asset());
            if !path.is_file() {
                return Err(Error::message(format!("{} does not exist", path.display())));
            }
            return Ok(path);
        }
        if self.from_source {
            return build(&package.flake(owner));
        }
        download(owner, package)
    }
}

/// Parses `NAME=REF` of `--flake`.
pub fn parse_flake(value: &str) -> Result<(String, String)> {
    let (name, reference) = value.split_once('=').ok_or_else(|| Error::usage(format!("--flake needs NAME=REF: {value}")))?;
    super::manifest::find(name).map_err(|error| Error::usage(error.to_string()))?;
    let reference = crate::apk::resolve_flake_ref(reference, &std::env::current_dir()?);
    Ok((name.to_string(), reference))
}

fn build(flake: &str) -> Result<PathBuf> {
    eprintln!("tizenforge: nix build {flake}");
    let paths = crate::apk::nix_build(&["build".into(), "--no-link".into(), "--print-out-paths".into(), flake.into()], &[])?;
    crate::apk::single_tpk(&paths, flake)
}

fn curl(url: &str, file: &Path) -> Result<()> {
    let status = Command::new("curl")
        .args(["--fail", "--silent", "--show-error", "--location", "--retry", "3", "--output"])
        .arg(file)
        .arg(url)
        .status()
        .map_err(|error| Error::message(format!("cannot run curl to download {url}: {error}")))?;
    match status.code() {
        Some(0) => Ok(()),
        // The curl codes for an HTTP error, and for a failed name lookup, connection or timeout.
        Some(22) => Err(Error::message(format!("the server does not give {url}"))),
        Some(6 | 7 | 28) => Err(Error::message(format!("the download of {url} failed; check the internet connection of this PC"))),
        _ => Err(Error::message(format!("the download of {url} failed"))),
    }
}

/// Returns the digest of `name` in a file of the `sha256sum` format.
pub fn digest_of(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let (digest, file) = line.split_once(char::is_whitespace)?;
        let file = file.trim_start().trim_start_matches('*');
        (file == name && digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())).then(|| digest.to_ascii_lowercase())
    })
}

fn file_sha256(path: &Path) -> Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    Ok(hex::encode(hasher.finalize()))
}

fn download(owner: &str, package: &Package) -> Result<PathBuf> {
    let folder = crate::paths::cache_dir().join("packages").join(format!("{}-{}", package.repo, package.tag()));
    fs::create_dir_all(&folder)?;
    let sums_file = folder.join("SHA256SUMS");
    let target = folder.join(package.asset());
    let sums_url = package.release_url(owner, "SHA256SUMS");
    curl(&sums_url, &sums_file)?;
    let sums = fs::read_to_string(&sums_file)?;
    let expected =
        digest_of(&sums, &package.asset()).ok_or_else(|| Error::message(format!("{sums_url} has no line for {}", package.asset())))?;
    if target.is_file() && file_sha256(&target)? == expected {
        return Ok(target);
    }
    let partial = folder.join(format!("{}.part", package.asset()));
    eprintln!("  Downloading {} {}.", package.title, package.version);
    curl(&package.release_url(owner, &package.asset()), &partial)?;
    let actual = file_sha256(&partial)?;
    if actual != expected {
        let _ = fs::remove_file(&partial);
        return Err(Error::message(format!("the SHA-256 of {} is {actual}, but SHA256SUMS gives {expected}", package.asset())));
    }
    fs::rename(&partial, &target)?;
    eprintln!("  Verified download ({:.1} MB).", fs::metadata(&target)?.len() as f64 / 1e6);
    Ok(target)
}

/// Returns the `version` attribute of the manifest in a `.tpk` file.
pub fn tpk_version(path: &Path) -> Result<String> {
    let file = fs::File::open(path)?;
    let mut archive = zip::ZipArchive::new(file).map_err(|error| Error::message(format!("{}: {error}", path.display())))?;
    let mut entry = archive.by_name("tizen-manifest.xml").map_err(|error| Error::message(format!("{}: {error}", path.display())))?;
    let mut text = String::new();
    entry.read_to_string(&mut text)?;
    let document = roxmltree::Document::parse(&text).map_err(|error| Error::message(format!("{}: {error}", path.display())))?;
    document
        .root_element()
        .attribute("version")
        .map(str::to_string)
        .ok_or_else(|| Error::message(format!("{}: the manifest has no version", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_digest_comes_from_the_matching_line() {
        let a = "a".repeat(64);
        let b = "B".repeat(64);
        let sums = format!("{a}  one.tpk\n{b} *two.tpk\nshort  three.tpk\n");
        assert_eq!(digest_of(&sums, "one.tpk"), Some(a));
        assert_eq!(digest_of(&sums, "two.tpk"), Some("b".repeat(64)));
        assert_eq!(digest_of(&sums, "three.tpk"), None);
        assert_eq!(digest_of(&sums, "four.tpk"), None);
    }

    #[test]
    fn a_flake_override_names_a_package() {
        let (name, reference) = parse_flake("system=github:example/system").unwrap();
        assert_eq!((name.as_str(), reference.as_str()), ("system", "github:example/system"));
        assert!(matches!(parse_flake("nothing=github:example/x"), Err(Error::Usage(_))));
        assert!(matches!(parse_flake("system"), Err(Error::Usage(_))));
    }
}
