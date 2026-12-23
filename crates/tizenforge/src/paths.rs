use std::path::PathBuf;

pub const SDK_TMP: &str = "/home/owner/share/tmp/sdk_tools";
pub const APPS_RW: &str = "/home/owner/apps_rw";
pub const HARDENING: &str = "/opt/var/tv-hardening";
pub const WORK: &str = "/opt/var/tv-hardening/tizenforge";
pub const PARSER_DB: &str = "/opt/dbspace/.pkgmgr_parser.db";
pub const SECURITY_DB: &str = "/opt/dbspace/.security-manager.db";
pub const CERT_DB: &str = "/opt/dbspace/.pkgmgr_cert.db";
pub const CYNARA_DIR: &str = "/opt/var/cynara/db/";
pub const INSTALLER_LOG: &str = "/opt/var/log/appfw/app-installers";
pub const MARKER_DIR: &str = "/opt/usr/share/systemd/system";
pub const CA_BUNDLE: &str = "/opt/data/cert/vdca.pem";
pub const KEY_NODE: &str = "/dev/input/event1";
/// The boot script and the saved copy of the vendor script.
pub const ROOT_BOOT_SCRIPT: &str = "/opt/etc/parseinfo.sh";
pub const ROOT_BACKUP: &str = "/home/owner/apps_rw/io.github.tizenforge.root/data/tizenforge-parseinfo.sh.vendor";
/// The Home helper folder over SSH (Root), over SSH (User), and the status file of the root service.
pub const ROOT_HELPER_DIR: &str = "/opt/etc/tizenforge-root";
pub const HOME_HELPER_DIR: &str = "/home/owner/share/tmp/sdk_tools/tizenforge-home";
pub const ROOT_STATUS: &str = "/opt/usr/home/owner/share/tizenforge-root.status";

pub fn cache_root() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME").filter(|value| !value.is_empty()) {
        return PathBuf::from(xdg);
    }
    match std::env::var_os("HOME").filter(|value| !value.is_empty()) {
        Some(home) => PathBuf::from(home).join(".cache"),
        None => std::env::temp_dir(),
    }
}

pub fn cache_dir() -> PathBuf {
    cache_root().join("tizenforge")
}

pub fn dirname(path: &str) -> &str {
    match path.rfind('/') {
        Some(0) => "/",
        Some(index) => &path[..index],
        None => "",
    }
}

pub fn safe_name(value: &str) -> String {
    if value.is_empty() {
        return "~empty".to_string();
    }
    if value == "." || value == ".." {
        return format!("~{value}");
    }
    let mut name = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-') {
            name.push(byte as char);
        } else {
            name.push_str(&format!("%{byte:02X}"));
        }
    }
    name
}
