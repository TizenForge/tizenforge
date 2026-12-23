//! Reads the identity of the TV and finds the cause of a failed SDB connection.

use crate::error::Result;
use crate::session::Host;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::time::Duration;

pub const SDB_PORT: u16 = 26101;
/// The newest firmware build month that the project tests, as `YYYY-MM`.
pub const TESTED_BUILD_MONTH: &str = "2026-11";
const TESTED_BUILD: (u32, u32) = (2026, 11);

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TvInfo {
    /// The model code of the firmware, for example `T-PTMCDEUC`.
    pub model: String,
    /// The Tizen version, for example `7.0.0`.
    pub tizen: String,
    /// The firmware version, for example `T-PTMCDEUC-2000.2`.
    pub firmware: String,
    /// The build date of the firmware, as `YYYY-MM-DD`.
    #[serde(default)]
    pub build: String,
    /// The SoC name of the device tree.
    #[serde(default)]
    pub board: String,
}

/// Prints the product file, the OS release file and the device tree model.
pub const INFO_SCRIPT: &str = "cat /etc/prd_info.ini 2>/dev/null; echo; cat /etc/os-release 2>/dev/null; echo; printf 'Board=%s\\n' \"$(tr -d '\\0' < /proc/device-tree/model 2>/dev/null)\"";

fn field<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines().find_map(|line| {
        let (name, value) = line.split_once('=')?;
        (name.trim() == key).then(|| value.trim().trim_end_matches(';').trim_matches('"').trim())
    })
}

/// Returns the date in a build string as `YYYY-MM-DD`.
pub fn build_date(text: &str) -> Option<String> {
    let mut run = String::new();
    for ch in text.chars().chain(std::iter::once(' ')) {
        if ch.is_ascii_digit() {
            run.push(ch);
        } else {
            if run.len() >= 8
                && let Some(date) = date_from_digits(&run[..8])
            {
                return Some(date);
            }
            run.clear();
        }
    }
    let digits: String = text.chars().filter(char::is_ascii_digit).collect();
    (digits.len() == 8).then(|| date_from_digits(&digits)).flatten()
}

fn date_from_digits(digits: &str) -> Option<String> {
    let year: u32 = digits[0..4].parse().ok()?;
    let month: u32 = digits[4..6].parse().ok()?;
    let day: u32 = digits[6..8].parse().ok()?;
    ((1990..=2100).contains(&year) && (1..=12).contains(&month) && (1..=31).contains(&day))
        .then(|| format!("{year:04}-{month:02}-{day:02}"))
}

fn info_build(text: &str) -> String {
    field(text, "Date")
        .and_then(build_date)
        .or_else(|| field(text, "Build").and_then(build_date))
        .or_else(|| field(text, "BUILD_ID").and_then(build_date))
        .unwrap_or_default()
}

/// Returns whether a build date is newer than the newest build that the project tests.
pub fn firmware_is_newer(build: &str) -> bool {
    let digits: String = build.chars().filter(char::is_ascii_digit).collect();
    if digits.len() < 6 {
        return false;
    }
    match (digits[0..4].parse::<u32>(), digits[4..6].parse::<u32>()) {
        (Ok(year), Ok(month)) => (year, month) > TESTED_BUILD,
        _ => false,
    }
}

pub fn parse_info(text: &str) -> TvInfo {
    TvInfo {
        model: field(text, "Model").unwrap_or("").to_string(),
        tizen: field(text, "VERSION_ID").unwrap_or("").to_string(),
        firmware: field(text, "Version").unwrap_or("").to_string(),
        build: info_build(text),
        board: field(text, "Board").unwrap_or("").to_string(),
    }
}

/// Reads the identity of the TV. Without SSH (Root), only the architecture is readable over SDB.
pub fn read_info(host: &dyn Host) -> Result<TvInfo> {
    match host.read(INFO_SCRIPT) {
        Ok(output) => Ok(parse_info(&output)),
        Err(root_error) => match host.sdb_service("shell:0 uname", 30) {
            Ok(arch) if !arch.trim().is_empty() => Ok(TvInfo { board: arch.trim().to_string(), ..Default::default() }),
            _ => Err(root_error),
        },
    }
}

/// Reads the DUID with the SDB shell, which needs no root.
pub fn read_duid(host: &dyn Host) -> Option<String> {
    let output = host.sdb_service("shell:0 getduid", 30).ok()?;
    let duid = output.trim().lines().last()?.trim().to_string();
    (!duid.is_empty() && duid.bytes().all(|byte| byte.is_ascii_alphanumeric())).then_some(duid)
}

pub fn duid_hash(duid: &str) -> String {
    hex::encode(Sha256::digest(duid.as_bytes()))[..16].to_string()
}

/// The address of the PC on the route to the TV. Developer Mode on the TV must name this address.
pub fn pc_address(host: &str) -> Option<String> {
    let target = (host, SDB_PORT).to_socket_addrs().ok()?.next()?;
    let socket = UdpSocket::bind(if target.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }).ok()?;
    socket.connect(target).ok()?;
    Some(socket.local_addr().ok()?.ip().to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    /// The SDB session works.
    Ready,
    /// The address does not resolve.
    BadAddress,
    /// Nothing answers: the TV is off, or the address is not the TV.
    NoAnswer,
    /// The TV refuses the port: Developer Mode is off, or the TV did not restart after the change.
    Refused,
    /// The port accepts, but SDB ends the connection: the Host PC IP is another address, the TV did not restart, or another
    /// program or PC has the only SDB connection. The TV resets the connection in each case, so the PC cannot tell them apart.
    SdbRefused,
}

pub fn probe(host: &str, sdb_ok: impl FnOnce() -> bool) -> Link {
    let Some(address): Option<SocketAddr> = (host, SDB_PORT).to_socket_addrs().ok().and_then(|mut addresses| addresses.next()) else {
        return Link::BadAddress;
    };
    // sdbd resets an SDB connection that comes directly after a bare TCP connection, so the TCP test comes after.
    if sdb_ok() {
        return Link::Ready;
    }
    match TcpStream::connect_timeout(&address, Duration::from_secs(5)) {
        Ok(_) => Link::SdbRefused,
        Err(error) if error.kind() == std::io::ErrorKind::ConnectionRefused => Link::Refused,
        Err(_) => Link::NoAnswer,
    }
}

/// One sentence with the cause of a link that does not work.
pub fn diagnosis(link: Link, host: &str, pc: Option<&str>) -> String {
    let pc = pc.unwrap_or("the IPv4 address of this PC");
    match link {
        Link::Ready => String::new(),
        Link::BadAddress => format!("{host} is not an IP address or a host name."),
        Link::NoAnswer => format!("Nothing answers on {host} port {SDB_PORT}."),
        Link::Refused => {
            format!("The TV at {host} refuses the connection. Developer Mode is off, or the TV did not restart after the change.")
        }
        Link::SdbRefused => {
            format!(
                "The TV at {host} answers, but it ends the SDB connection. The TV allows only one connection, so another program or PC possibly uses it. If not, the TV does not accept this PC: the Host PC IP in Developer Mode must be {pc}."
            )
        }
    }
}

/// The instructions for a link that does not work, one for each line.
fn instructions(link: Link, host: &str, pc: Option<&str>) -> Vec<String> {
    const FIND: &str = "On the TV, find the IP address in Settings, General, Network, Network Status, IP Settings.";
    let mut steps = Vec::new();
    match link {
        Link::Ready => return steps,
        Link::BadAddress => return vec![FIND.into()],
        Link::NoAnswer => {
            steps.push("Make sure that the TV is on, and that the PC and the TV are on the same network.".into());
            steps.push(format!("Make sure that {host} is the address of the TV. {FIND}"));
        }
        Link::Refused => {}
        Link::SdbRefused => steps.push(
            "Close other programs that use SDB on this PC and on other PCs, for example Tizen Studio. Run `sdb kill-server`. Then try again."
                .into(),
        ),
    }
    steps.push("On the TV, open Apps and press 1 2 3 4 5 on the remote. On Tizen 10, open App Settings in Apps first.".into());
    steps.push("Set Developer Mode to On.".into());
    steps.push(match pc {
        Some(pc) => format!("Enter {pc} as Host PC IP. This is the address of this PC."),
        None => "Enter the IPv4 address of this PC as Host PC IP.".into(),
    });
    steps.push(
        "Read the saved address. If its numbers are in reverse order, set the menu language of the TV to English and enter it again."
            .into(),
    );
    steps.push("Restart the TV: hold the power button of the remote until the logo shows. Standby is not a restart.".into());
    steps
}

/// The cause and the numbered instructions for a link that does not work.
pub fn advice(link: Link, host: &str, pc: Option<&str>) -> String {
    let mut text = diagnosis(link, host, pc);
    for (index, step) in instructions(link, host, pc).iter().enumerate() {
        text.push_str(&format!("\n  {}. {step}", index + 1));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_info_comes_from_the_product_and_release_files() {
        let text = "[Version]\nModel=T-PTMCDEUC;\nVersion=T-PTMCDEUC-2000.2;\nBuild=x;\n\nNAME=Tizen\nVERSION_ID=7.0.0\nBUILD_ID=T-PTMCDEUC-REL\nBoard=Samsung DTV based on PontusM SoC \n";
        assert_eq!(
            parse_info(text),
            TvInfo {
                model: "T-PTMCDEUC".into(),
                tizen: "7.0.0".into(),
                firmware: "T-PTMCDEUC-2000.2".into(),
                build: String::new(),
                board: "Samsung DTV based on PontusM SoC".into()
            }
        );
        assert_eq!(parse_info(""), TvInfo::default());
    }

    #[test]
    fn the_build_date_comes_from_the_build_fields() {
        assert_eq!(build_date("2026-11-13"), Some("2026-11-13".into()));
        assert_eq!(build_date("TIZEN-TRUNK2023-PontusM-HOTFIX-RELEASE_20261113.2"), Some("2026-11-13".into()));
        assert_eq!(build_date("T-PTMCDEUC-REL-202611131302"), Some("2026-11-13".into()));
        assert_eq!(build_date("x"), None);
        let text = "[Version]\nModel=T-PTMCDEUC;\nVersion=T-PTMCDEUC-2005.3;\nBuild=TIZEN-TRUNK2023-RELEASE_20261113.2;\nDate=2026-11-13;\n\nNAME=Tizen\nVERSION_ID=7.0.0\n";
        assert_eq!(parse_info(text).build, "2026-11-13");
        assert!(firmware_is_newer("2026-12-01"));
        assert!(!firmware_is_newer("2026-11-13"));
        assert!(!firmware_is_newer("2025-01-01"));
        assert!(!firmware_is_newer(""));
    }

    #[test]
    fn the_duid_hash_is_short_and_stable() {
        assert_eq!(duid_hash("ABC").len(), 16);
        assert_eq!(duid_hash("ABC"), duid_hash("ABC"));
        assert_ne!(duid_hash("ABC"), duid_hash("ABD"));
    }

    #[test]
    fn a_closed_port_is_a_refusal() {
        // A free port from the system can go to a parallel test, and port 1 cannot.
        let address: SocketAddr = "127.0.0.1:1".parse().unwrap();
        assert!(TcpStream::connect_timeout(&address, Duration::from_secs(1)).is_err());
        assert_eq!(probe("not a host name", || true), Link::BadAddress);
        assert!(advice(Link::SdbRefused, "192.0.2.50", Some("192.0.2.10")).contains("must be 192.0.2.10"));
        assert!(advice(Link::SdbRefused, "192.0.2.50", None).contains("\n  1. Close other programs"));
        assert!(!advice(Link::Refused, "192.0.2.50", None).contains("Close other programs"));
        assert!(advice(Link::NoAnswer, "192.0.2.50", None).contains("\n  1. Make sure"));
    }
}
