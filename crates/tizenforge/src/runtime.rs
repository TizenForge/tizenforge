//! Shared .NET runtime discovery on the TV.

use tizenforge_root_core::bootstrap::{Runtime, parse_apphost_version, parse_runtime_listing, select_runtime};

/// The command that lists the runtimes on a TV with a newer .NET host.
pub const LIST_RUNTIMES: &str = "/usr/bin/dotnet --list-runtimes";
/// The error text of an older .NET host that has no `--list-runtimes` option.
pub const LIST_FAILURE: &str = "Unknown option --list-runtimes";
/// The probe shell that reports the exit code of [`LIST_RUNTIMES`] in the output.
pub const LIST_PROBE: &str = "/usr/bin/dotnet --list-runtimes 2>&1; printf '\\n__tizenforge_exit:%s\\n' \"$?\"";
/// The exit marker of [`LIST_PROBE`].
pub const EXIT_MARKER: &str = "__tizenforge_exit:";
/// The shell that finds the active runtime when `--list-runtimes` is absent.
pub const FALLBACK_PROBE: &str = "p=; \
    for base in /usr/share/dotnet/shared/Microsoft.NETCore.App /usr/share/dotnet.tizen/netcoreapp /usr/share/dotnet.tizen; do \
      if [ -r \"$base/libcoreclr.so\" ] && [ -r \"$base/System.Private.CoreLib.dll\" ]; then p=$(readlink -f \"$base\"); break; fi; \
      for entry in \"$base\"/*; do \
        if [ -r \"$entry/libcoreclr.so\" ] && [ -r \"$entry/System.Private.CoreLib.dll\" ]; then p=$(readlink -f \"$entry\"); fi; \
      done; \
      [ -n \"$p\" ] && break; \
    done; \
    printf 'path=%s\\n' \"$p\"; \
    if [ -n \"$p\" ] && [ -r \"$p/libcoreclr.so\" ] && [ -r \"$p/System.Private.CoreLib.dll\" ]; then printf 'readable=1\\n'; \
    else printf 'readable=0\\n'; fi";

/// Returns the supported runtime from the output of [`LIST_RUNTIMES`].
pub fn parse_listing(output: &str) -> Option<Runtime> {
    select_runtime(&parse_runtime_listing(output))
}

/// Returns the path field of the output of [`FALLBACK_PROBE`].
pub fn fallback_path(text: &str) -> &str {
    text.lines().find_map(|line| line.strip_prefix("path=")).unwrap_or("")
}

/// Returns whether the output of [`FALLBACK_PROBE`] reports readable runtime files.
pub fn fallback_readable(text: &str) -> bool {
    text.lines().find_map(|line| line.strip_prefix("readable=")) == Some("1")
}

/// Returns the supported runtime from the output of [`FALLBACK_PROBE`].
pub fn parse_fallback(text: &str) -> Option<Runtime> {
    if !fallback_readable(text) {
        return None;
    }
    let name = fallback_path(text).rsplit('/').next().unwrap_or("");
    let (major, minor) = parse_apphost_version(name)?;
    select_runtime(&[(major, minor)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_runtime_fallback_detects_the_active_runtime() {
        assert_eq!(parse_fallback("path=/opt/dotnet/6.0.9\nreadable=1\n"), Some(Runtime::Net6));
        assert_eq!(parse_fallback("path=/opt/dotnet/3.1.3\nreadable=1\n"), Some(Runtime::Net31));
        assert_eq!(parse_fallback("path=/opt/dotnet/6.0.9\nreadable=0\n"), None);
        assert_eq!(parse_fallback("path=/opt/dotnet/not-a-version\nreadable=1\n"), None);
        assert_eq!(parse_fallback("no fields\n"), None);
    }

    #[test]
    fn the_fallback_probe_is_valid_shell() {
        let script = format!("{}; true", FALLBACK_PROBE);
        assert!(std::process::Command::new("sh").args(["-n", "-c", &script]).status().unwrap().success());
    }

    #[test]
    fn the_listing_parser_selects_a_supported_runtime() {
        assert_eq!(parse_listing("Microsoft.NETCore.App 6.0.9 [/usr/share/dotnet]\n"), Some(Runtime::Net6));
        assert_eq!(parse_listing("Microsoft.NETCore.App 3.1.3 [/opt]\n"), Some(Runtime::Net31));
        assert_eq!(parse_listing("Microsoft.NETCore.App 8.0.1 [/opt]\n"), Some(Runtime::Net6));
        assert_eq!(parse_listing("Microsoft.NETCore.App 2.0.0 [/opt]\n"), None);
    }
}
