use std::fmt;

/// A user-facing tizenforge error.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// A command, validation or TV error.
    Message(String),
    /// An invalid command option.
    Usage(String),
    /// The SDB link or TV session transport failed.
    Link(String),
    /// An install stops because only root can keep or turn on autostart. The user can answer `question` in a terminal.
    AutostartNeedsRoot { question: String, text: String },
    /// Root setup wrote the boot script and needs one TV restart to finish. This is the normal halfway point, not a failure.
    RestartNeeded(String),
    /// A local file or socket operation failed.
    Io(std::io::Error),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl Error {
    pub fn message(text: impl Into<String>) -> Error {
        Error::Message(text.into())
    }

    pub fn usage(text: impl Into<String>) -> Error {
        Error::Usage(text.into())
    }

    pub fn link(host: &str, cause: impl fmt::Display) -> Error {
        Error::Link(format!("the SDB link to {host} failed: {cause}"))
    }

    /// The exit code for an error that ends a command.
    pub fn exit_code(&self) -> i32 {
        match self {
            Error::Usage(_) => 2,
            _ => 1,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Message(text)
            | Error::Usage(text)
            | Error::Link(text)
            | Error::AutostartNeedsRoot { text, .. }
            | Error::RestartNeeded(text) => f.write_str(text),
            Error::Io(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<tizenforge_apk_wrapper::Error> for Error {
    fn from(error: tizenforge_apk_wrapper::Error) -> Error {
        Error::message(error.to_string())
    }
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Error {
        Error::Io(error)
    }
}

pub fn tail_chars(text: &str, count: usize) -> String {
    let mut chars: Vec<char> = text.chars().collect();
    if chars.len() > count {
        chars.drain(..chars.len() - count);
    }
    chars.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn option_errors_exit_with_code_2() {
        assert_eq!(Error::usage("bad option").exit_code(), 2);
        assert_eq!(Error::message("setup stopped").exit_code(), 1);
    }
}
