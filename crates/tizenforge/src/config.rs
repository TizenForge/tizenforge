//! The settings that tizenforge saves on the PC.

use crate::error::Result;
use std::path::PathBuf;

pub fn config_root() -> PathBuf {
    if let Some(folder) = std::env::var_os("XDG_CONFIG_HOME").filter(|folder| !folder.is_empty()) {
        return PathBuf::from(folder).join("tizenforge");
    }
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    home.join(".config/tizenforge")
}

pub fn host_file() -> PathBuf {
    config_root().join("host")
}

/// The address that `tizenforge setup` saved, so that the other commands work without `TV_HOST`.
pub fn saved_host() -> Option<String> {
    let text = std::fs::read_to_string(host_file()).ok()?;
    let host = text.trim();
    (!host.is_empty()).then(|| host.to_string())
}

pub fn save_host(host: &str) -> Result<()> {
    let file = host_file();
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder)?;
    }
    std::fs::write(file, format!("{host}\n"))?;
    Ok(())
}
