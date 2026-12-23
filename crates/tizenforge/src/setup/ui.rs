//! The questions and the progress lines of setup. All output is plain lines, so that a screen reader can read it.

use super::manifest::Package;
use crate::error::{Error, Result};
use std::io::{BufRead, IsTerminal, Write};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const HEARTBEAT: Duration = Duration::from_secs(30);

pub fn color() -> bool {
    color_for(&std::io::stdout())
}

fn color_for(stream: &impl IsTerminal) -> bool {
    stream.is_terminal()
        && std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty())
        && std::env::var_os("TERM").is_none_or(|value| value != "dumb")
}

pub fn paint(color: bool, code: u8, text: &str) -> String {
    if color { format!("\x1b[{code}m{text}\x1b[0m") } else { text.to_owned() }
}

pub fn dim(text: &str) -> String {
    paint(color(), 2, text)
}

pub fn success() -> String {
    paint(color(), 32, "✓")
}

pub fn failure() -> String {
    paint(color(), 31, "✗")
}

pub fn warning() -> String {
    paint(color(), 33, "!")
}

pub fn error_color() -> bool {
    color_for(&std::io::stderr())
}

/// The start of the error line on standard error.
pub fn error_label() -> String {
    paint(error_color(), 31, "error:")
}

pub fn interactive() -> bool {
    std::io::stdin().is_terminal()
}

pub fn ask(question: &str) -> Result<String> {
    eprint!("{question} ");
    std::io::stderr().flush()?;
    let mut line = String::new();
    if std::io::stdin().lock().read_line(&mut line)? == 0 {
        return Err(Error::message("the input ended"));
    }
    Ok(line.trim().to_string())
}

pub fn yes_no(question: &str, default: bool) -> Result<bool> {
    let hint = if default { "[Y/n]" } else { "[y/N]" };
    loop {
        match ask(&format!("{question} {hint}"))?.to_ascii_lowercase().as_str() {
            "" => return Ok(default),
            "y" | "yes" => return Ok(true),
            "n" | "no" => return Ok(false),
            _ => eprintln!("Type y or n."),
        }
    }
}

/// Asks for one of the two SSH packages. Without a terminal, the error has the command for each.
pub fn choose_ssh(command: &str) -> Result<&'static str> {
    if !interactive() {
        return Err(Error::message(format!(
            "TizenForge has two SSH packages. Choose one:\n  tizenforge {command} ssh-user    without root, on port 2222\n  tizenforge {command} ssh-root    full control of the TV, on port 22"
        )));
    }
    eprintln!("TizenForge has two SSH packages:");
    eprintln!("  1. SSH (User): without root, on port 2222.");
    eprintln!("  2. SSH (Root): full control of the TV, on port 22.");
    loop {
        match ask("Type 1 or 2:")?.as_str() {
            "1" => return Ok("ssh-user"),
            "2" => return Ok("ssh-root"),
            _ => {}
        }
    }
}

pub fn count(number: u64, noun: &str) -> String {
    if number == 1 { format!("1 {noun}") } else { format!("{number} {noun}s") }
}

pub fn duration(time: Duration) -> String {
    let seconds = time.as_secs().max(1);
    match (seconds / 60, seconds % 60) {
        (0, seconds) => count(seconds, "second"),
        (minutes, 0) => count(minutes, "minute"),
        (minutes, seconds) => format!("{} {}", count(minutes, "minute"), count(seconds, "second")),
    }
}

/// Prints a line at intervals until the drop, so that a long step is not silent.
pub struct Heartbeat {
    stop: Option<Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Heartbeat {
    pub fn start() -> Heartbeat {
        let (stop, stopped) = channel::<()>();
        let started = Instant::now();
        let thread = std::thread::spawn(move || {
            while stopped.recv_timeout(HEARTBEAT) == Err(RecvTimeoutError::Timeout) {
                println!("  Still working after {}…", duration(started.elapsed()));
            }
        });
        Heartbeat { stop: Some(stop), thread: Some(thread) }
    }
}

impl Drop for Heartbeat {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Reads the numbers or the names of the offered packages.
pub fn parse_selection(answer: &str, offered: &[&Package]) -> std::result::Result<Vec<String>, String> {
    let mut selected: Vec<String> = Vec::new();
    for word in answer.split(|ch: char| ch == ',' || ch.is_whitespace()).filter(|word| !word.is_empty()) {
        let word = word.to_ascii_lowercase();
        let package = match word.parse::<usize>() {
            Ok(number) => number.checked_sub(1).and_then(|index| offered.get(index)),
            Err(_) => offered.iter().find(|package| package.name == word),
        };
        let package = package.ok_or_else(|| format!("{word} is not in the list. Type numbers from 1 to {}.", offered.len()))?;
        if !selected.contains(&package.name) {
            selected.push(package.name.clone());
        }
    }
    Ok(selected)
}

/// Reads the numbers or the file names of the offered SSH public keys. An empty answer selects all.
pub fn parse_key_selection(answer: &str, offered: &[std::path::PathBuf]) -> std::result::Result<Vec<std::path::PathBuf>, String> {
    let words: Vec<&str> = answer.split(|ch: char| ch == ',' || ch.is_whitespace()).filter(|word| !word.is_empty()).collect();
    if words.is_empty() {
        return Ok(offered.to_vec());
    }
    let mut selected: Vec<std::path::PathBuf> = Vec::new();
    for word in words {
        let file = match word.parse::<usize>() {
            Ok(number) => number.checked_sub(1).and_then(|index| offered.get(index)),
            Err(_) => offered
                .iter()
                .find(|path| path.display().to_string() == word || path.file_name().and_then(|name| name.to_str()) == Some(word)),
        };
        let file = file.ok_or_else(|| format!("{word} is not in the list. Type numbers from 1 to {}.", offered.len()))?;
        if !selected.contains(file) {
            selected.push(file.clone());
        }
    }
    Ok(selected)
}

/// Asks for a selection of the offered packages, and adds the packages that the selection needs.
pub fn select(offered: &[&Package], present: &[String]) -> Result<Vec<String>> {
    println!();
    println!("Setup can also install these optional packages:");
    for (index, package) in offered.iter().enumerate() {
        println!("  {}. {}: {}.", index + 1, package.title, package.about);
    }
    println!("Type the numbers of the packages that you want, for example 1 2. Press Enter for none.");
    let mut selected = loop {
        match parse_selection(&ask("Packages:")?, offered) {
            Ok(selected) => break selected,
            Err(text) => println!("{text}"),
        }
    };
    for package in offered.iter().filter(|package| selected.contains(&package.name)).collect::<Vec<_>>() {
        if package.lacks(&selected) && package.lacks(present) {
            println!("{} needs an SSH package, so setup also installs one.", package.title);
            // A setup without root does not offer SSH (Root).
            let root = offered.iter().any(|package| package.name == "ssh-root");
            selected.push(if root { choose_ssh("setup --with")? } else { "ssh-user" }.into());
        }
    }
    Ok(selected)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::setup::manifest::manifest;

    #[test]
    fn a_selection_has_numbers_or_names() {
        let offered: Vec<&Package> = manifest().packages.iter().filter(|package| package.optional).collect();
        assert_eq!(parse_selection("", &offered).unwrap(), Vec::<String>::new());
        assert_eq!(parse_selection("2, 1 2", &offered).unwrap(), [offered[1].name.clone(), offered[0].name.clone()]);
        assert_eq!(parse_selection("ATL", &offered).unwrap(), ["atl"]);
        for wrong in ["0", "99", "1 nothing", "-1"] {
            assert!(parse_selection(wrong, &offered).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_key_selection_has_numbers_and_file_names() {
        let offered: Vec<std::path::PathBuf> =
            ["/home/user/.ssh/id_ed25519.pub", "/home/user/.ssh/id_rsa.pub"].map(std::path::PathBuf::from).to_vec();
        assert_eq!(parse_key_selection("", &offered).unwrap(), offered);
        assert_eq!(parse_key_selection("2, 1 2", &offered).unwrap(), [offered[1].clone(), offered[0].clone()]);
        assert_eq!(parse_key_selection("id_rsa.pub", &offered).unwrap(), [offered[1].clone()]);
        for wrong in ["0", "9", "nothing"] {
            assert!(parse_key_selection(wrong, &offered).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_duration_reads_as_words() {
        assert_eq!(duration(Duration::from_millis(5)), "1 second");
        assert_eq!(duration(Duration::from_secs(60)), "1 minute");
        assert_eq!(duration(Duration::from_secs(125)), "2 minutes 5 seconds");
    }
}
