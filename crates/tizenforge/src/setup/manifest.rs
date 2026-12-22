//! The packages that `tizenforge setup` installs, with their pinned versions.

use crate::error::{Error, Result};
use serde::Deserialize;
use std::sync::OnceLock;

const MANIFEST: &str = include_str!("manifest.json");

#[derive(Debug, Clone, Deserialize)]
pub struct Manifest {
    /// The GitHub owner of the repositories.
    pub owner: String,
    pub packages: Vec<Package>,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct Package {
    /// The short name for flags, for example `sshd`.
    pub name: String,
    pub title: String,
    /// The Tizen package ID.
    pub id: String,
    pub repo: String,
    /// A service of the package runs as root, so the package does nothing on a TV without root.
    #[serde(default)]
    pub root: bool,
    /// The tag of the release without the `v`. The `.tpk` file can have another version.
    pub version: String,
    pub optional: bool,
    /// An optional package that only `--with` selects. The question of setup does not offer it.
    #[serde(default)]
    pub addon: bool,
    /// The flake package of the repository, when it is not `default`.
    #[serde(default)]
    pub attr: Option<String>,
    /// The optional package that this package needs, for example `sshd` for the SSH tools.
    #[serde(default)]
    pub requires: Option<String>,
    /// One line for the question of setup.
    #[serde(default)]
    pub about: String,
}

impl Package {
    pub fn tag(&self) -> String {
        format!("v{}", self.version)
    }

    pub fn asset(&self) -> String {
        format!("{}.tpk", self.id)
    }

    pub fn release_url(&self, owner: &str, file: &str) -> String {
        format!("https://github.com/{owner}/{}/releases/download/{}/{file}", self.repo, self.tag())
    }

    pub fn flake(&self, owner: &str) -> String {
        let flake = format!("github:{owner}/{}/{}", self.repo, self.tag());
        match &self.attr {
            Some(attr) => format!("{flake}#{attr}"),
            None => flake,
        }
    }
}

pub fn manifest() -> &'static Manifest {
    static PARSED: OnceLock<Manifest> = OnceLock::new();
    PARSED.get_or_init(|| serde_json::from_str(MANIFEST).expect("the embedded setup manifest is valid JSON"))
}

pub fn find(name: &str) -> Result<&'static Package> {
    manifest()
        .packages
        .iter()
        .find(|package| package.name == name)
        .ok_or_else(|| Error::message(format!("setup has no package {name}; the packages are {}", names(false).join(", "))))
}

pub fn names(optional_only: bool) -> Vec<&'static str> {
    manifest().packages.iter().filter(|package| !optional_only || package.optional).map(|package| package.name.as_str()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_manifest_starts_with_the_core_packages_in_order() {
        let core: Vec<&str> = manifest().packages.iter().filter(|package| !package.optional).map(|package| package.name.as_str()).collect();
        assert_eq!(core, ["system", "launcher"]);
        for package in &manifest().packages {
            assert!(crate::validate::valid_id(&package.id), "{}", package.id);
            assert!(package.id.starts_with("io.github.tizenforge."), "{}", package.id);
        }
    }

    #[test]
    fn the_release_url_uses_the_tag_and_the_asset() {
        let system = find("system").unwrap();
        assert_eq!(
            system.release_url("TizenForge", &system.asset()),
            format!("https://github.com/TizenForge/system/releases/download/v{0}/io.github.tizenforge.system.tpk", system.version)
        );
        assert_eq!(system.flake("TizenForge"), format!("github:TizenForge/system/v{}", system.version));
        let python = find("python3").unwrap();
        assert_eq!(python.flake("TizenForge"), format!("github:TizenForge/sshd/v{}#python3", python.version));
        assert_eq!(python.requires.as_deref(), Some("sshd"));
        assert!(find("nothing").is_err());
    }
}
