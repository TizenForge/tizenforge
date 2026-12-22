use crate::error::{Error, Result};

pub fn valid_id(value: &str) -> bool {
    let mut bytes = value.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    first.is_ascii_alphanumeric() && bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

pub fn validate_id(kind: &str, value: &str) -> Result<()> {
    if valid_id(value) { Ok(()) } else { Err(Error::message(format!("not a {kind}: {value}"))) }
}

pub fn valid_component(value: &str) -> bool {
    !value.is_empty()
        && value != "."
        && value != ".."
        && !value.starts_with('-')
        && value.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b'+' | b'@'))
}

pub fn validate_component(kind: &str, value: &str) -> Result<()> {
    if valid_component(value) { Ok(()) } else { Err(Error::message(format!("not a {kind}: {value}"))) }
}

pub fn valid_vconf_key(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('-')
        && value.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'.' | b'_' | b'-'))
}

pub fn validate_vconf_key(value: &str) -> Result<()> {
    if valid_vconf_key(value) { Ok(()) } else { Err(Error::message(format!("not a vconf key: {value}"))) }
}

pub fn valid_unit(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('-')
        && value.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'@' | b'-' | b':'))
}

pub fn validate_unit(value: &str) -> Result<()> {
    if valid_unit(value) { Ok(()) } else { Err(Error::message(format!("not a systemd unit: {value}"))) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifiers_reject_paths_and_shell_characters() {
        assert!(valid_id("org.example.one"));
        assert!(!valid_id("../escape"));
        assert!(!valid_id("bad'id"));
        assert!(!valid_id(""));
        assert!(valid_component("marker.conf"));
        assert!(!valid_component("a/b"));
        assert!(!valid_component("-flag"));
        assert!(!valid_component(".."));
        assert!(valid_vconf_key("db/appfw/home_appid"));
        assert!(!valid_vconf_key("db/a b"));
        assert!(valid_unit("foo@1.service"));
        assert!(!valid_unit("-x.service"));
    }
}
