//! The log files of an app, the kernel log and the platform log. `tizenforge run` and `tizenforge log` use this code.

use crate::app::App;
use crate::error::{Error, Result};
use crate::session::{Host, quote as q};
use std::io::Write;
use std::time::Duration;

pub const DLOG_OFF: &str = "/opt/etc/disable_dlogutil";
pub const POLL: Duration = Duration::from_secs(1);
const MARK: &str = "\n@@tizenforge-log ";
const DLOG_OFF_MARK: &str = "@@tizenforge-dlog-off@@";
const DLOG_MISSING_MARK: &str = "@@tizenforge-dlog-missing@@";
const KERNEL_FOLLOW_LINES: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogKind {
    /// `host.log` of the TizenForge Loader.
    Host,
    /// `<app ID>.log` of the app, or the newest other log file.
    App,
    /// `art.log` of ART and ATL in an ATL wrapper.
    Art,
}

impl LogKind {
    fn tag(self) -> &'static str {
        match self {
            LogKind::Host => "host",
            LogKind::App => "app",
            LogKind::Art => "art",
        }
    }

    fn from_tag(tag: &str) -> Option<LogKind> {
        [LogKind::Host, LogKind::App, LogKind::Art].into_iter().find(|kind| kind.tag() == tag)
    }

    /// A shell expression that prints the file name in the data folder.
    fn name_expr(self, app: &App) -> String {
        match self {
            LogKind::Host => "echo host.log".to_string(),
            LogKind::Art => "echo art.log".to_string(),
            LogKind::App => format!(
                "{{ [ -f {0} ] && echo {0}; }} || ls -t *.log 2>/dev/null | grep -v -e '^host[.]log$' -e '^art[.]log$' | head -1",
                q(&format!("{}.log", app.app_id))
            ),
        }
    }
}

/// The log files of the app: the host log, the app log, and `art.log` for an ATL wrapper.
pub fn kinds(host: &dyn Host, app: &App) -> Result<Vec<LogKind>> {
    let mut kinds = vec![LogKind::Host, LogKind::App];
    if crate::apk::is_wrapper(host, &app.package)? {
        kinds.push(LogKind::Art);
    }
    Ok(kinds)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chunk {
    pub kind: LogKind,
    pub name: String,
    /// The size of the file when the TV read it.
    pub size: u64,
    pub text: String,
}

fn marker(kind: LogKind) -> String {
    format!("printf '\\n@@tizenforge-log {} %s %s@@\\n' \"$s\" \"$f\"", kind.tag())
}

/// Prints the last lines of each file that changed at or after `since`, in seconds since the epoch.
pub fn snapshot_script(app: &App, kinds: &[LogKind], lines: usize, since: i64) -> String {
    let mut script = format!("cd {} 2>/dev/null || exit 0\n", q(&app.data()));
    for kind in kinds {
        script.push_str(&format!(
            "f=$({})\nif [ -n \"$f\" ] && [ -f \"$f\" ] && [ \"$(stat -c %Y \"$f\")\" -ge {since} ]; then s=$(stat -c %s \"$f\"); {}; head -c \"$s\" \"$f\" | tail -n {lines} | tr -d '\\000'; fi\n",
            kind.name_expr(app),
            marker(*kind)
        ));
    }
    script.push_str("true");
    script
}

/// Prints the bytes of each file after its offset. A file that is shorter than its offset is new, so it prints from the start.
pub fn follow_script(data: &str, files: &[(LogKind, String, u64)]) -> String {
    let mut script = format!("cd {} 2>/dev/null || exit 0\n", q(data));
    for (kind, name, offset) in files {
        script.push_str(&format!(
            "f={}; s=$(stat -c %s \"$f\" 2>/dev/null || echo 0); o={offset}; [ \"$s\" -lt $o ] && o=0; {}; [ \"$s\" -gt $o ] && tail -c +$((o+1)) \"$f\" | head -c $((s-o)) | tr -d '\\000'\n",
            q(name),
            marker(*kind)
        ));
    }
    script.push_str("true");
    script
}

pub fn parse_chunks(output: &str) -> Vec<Chunk> {
    let mut chunks = Vec::new();
    for piece in output.split(MARK).skip(1) {
        let Some((header, text)) = piece.split_once("@@\n") else { continue };
        let mut fields = header.splitn(3, ' ');
        let (Some(kind), Some(size), Some(name)) = (fields.next(), fields.next(), fields.next()) else { continue };
        let (Some(kind), Ok(size)) = (LogKind::from_tag(kind), size.parse()) else { continue };
        chunks.push(Chunk { kind, name: name.to_string(), size, text: text.to_string() });
    }
    chunks
}

pub fn read(host: &dyn Host, app: &App, kinds: &[LogKind], lines: usize, since: i64) -> Result<Vec<Chunk>> {
    Ok(parse_chunks(&host.run(&snapshot_script(app, kinds, lines, since), 60, true)?))
}

pub fn text_of(chunks: &[Chunk], kind: LogKind) -> String {
    chunks.iter().find(|chunk| chunk.kind == kind).map(|chunk| chunk.text.clone()).unwrap_or_default()
}

fn header(name: &str) -> String {
    format!("==> {name} <==\n")
}

/// Writes the chunks. With more than one file, a header with the file name comes before each block.
pub fn write_chunks(out: &mut dyn Write, chunks: &[Chunk], labels: bool, last: &mut Option<String>) -> Result<()> {
    for chunk in chunks.iter().filter(|chunk| !chunk.text.is_empty()) {
        if labels && last.as_deref() != Some(chunk.name.as_str()) {
            out.write_all(header(&chunk.name).as_bytes())?;
            *last = Some(chunk.name.clone());
        }
        out.write_all(chunk.text.as_bytes())?;
        if !chunk.text.ends_with('\n') {
            out.write_all(b"\n")?;
        }
    }
    out.flush()?;
    Ok(())
}

/// Prints the log files of an installed app, and with `follow` prints new lines until the process stops.
pub fn app_log(host: &dyn Host, package: &str, lines: usize, follow: bool) -> Result<()> {
    let app = crate::app::installed_app(host, package)?;
    let kinds = kinds(host, &app)?;
    let chunks = read(host, &app, &kinds, lines, 0)?;
    let mut stdout = std::io::stdout();
    let labels = kinds.len() > 1;
    let mut last = None;
    if chunks.is_empty() && !follow {
        eprintln!("tizenforge: {} has no log file in {}", app.app_id, app.data());
        return Ok(());
    }
    write_chunks(&mut stdout, &chunks, labels, &mut last)?;
    if !follow {
        return Ok(());
    }
    let mut files: Vec<(LogKind, String, u64)> = kinds
        .iter()
        .map(|kind| match chunks.iter().find(|chunk| chunk.kind == *kind) {
            Some(chunk) => (*kind, chunk.name.clone(), chunk.size),
            None => (*kind, default_name(&app, *kind), 0),
        })
        .collect();
    loop {
        std::thread::sleep(POLL);
        let chunks = parse_chunks(&host.run(&follow_script(&app.data(), &files), 60, true)?);
        for chunk in &chunks {
            if let Some(file) = files.iter_mut().find(|file| file.0 == chunk.kind) {
                file.2 = chunk.size;
            }
        }
        write_chunks(&mut stdout, &chunks, labels, &mut last)?;
    }
}

fn default_name(app: &App, kind: LogKind) -> String {
    match kind {
        LogKind::Host => "host.log".to_string(),
        LogKind::App => format!("{}.log", app.app_id),
        LogKind::Art => "art.log".to_string(),
    }
}

pub fn kernel_script(lines: usize) -> String {
    format!("command -v dmesg > /dev/null || {{ echo 'the TV has no dmesg' >&2; exit 1; }}; dmesg | tail -n {lines}")
}

/// The lines after the last line that tizenforge printed. When that line is gone, all lines are new.
pub fn new_lines<'a>(last: Option<&str>, text: &'a str) -> Vec<&'a str> {
    let lines: Vec<&str> = text.lines().collect();
    match last.and_then(|last| lines.iter().rposition(|line| *line == last)) {
        Some(index) => lines[index + 1..].to_vec(),
        None if last.is_some() && lines.is_empty() => Vec::new(),
        None => lines,
    }
}

pub fn kernel_log(host: &dyn Host, lines: usize, follow: bool) -> Result<()> {
    let text = host.run(&kernel_script(lines), 60, true)?;
    let mut stdout = std::io::stdout();
    if text.trim().is_empty() && !follow {
        eprintln!("tizenforge: the kernel log is empty");
        return Ok(());
    }
    stdout.write_all(text.as_bytes())?;
    stdout.flush()?;
    if !follow {
        return Ok(());
    }
    let mut last = text.lines().last().map(str::to_string);
    loop {
        std::thread::sleep(POLL);
        let text = host.run(&kernel_script(KERNEL_FOLLOW_LINES), 60, true)?;
        let lines = new_lines(last.as_deref(), &text);
        for line in &lines {
            writeln!(stdout, "{line}")?;
        }
        stdout.flush()?;
        if let Some(line) = lines.last() {
            last = Some(line.to_string());
        }
    }
}

/// Without arguments, dlogutil prints the last lines and ends.
pub fn dlog_args(args: &[String], lines: usize) -> Vec<String> {
    if args.is_empty() { vec!["-d".to_string(), "-t".to_string(), lines.to_string()] } else { args.to_vec() }
}

pub fn dlog_script(args: &[String]) -> String {
    let args: Vec<String> = args.iter().map(|arg| q(arg)).collect();
    format!(
        "if [ -e {DLOG_OFF} ]; then echo '{DLOG_OFF_MARK}'; exit 0; fi\ncommand -v dlogutil > /dev/null || {{ echo '{DLOG_MISSING_MARK}'; exit 0; }}\ndlogutil {} 2>&1",
        args.join(" ")
    )
}

/// Returns the output of dlogutil, or an error that tells why the TV gives no platform log.
pub fn parse_dlog(output: &str) -> Result<&str> {
    match output.trim() {
        DLOG_OFF_MARK => Err(Error::message(format!(
            "the platform log is off on this TV: the file {DLOG_OFF} exists, so dlogutil prints nothing. Use tizenforge log <app> or tizenforge log --kernel"
        ))),
        DLOG_MISSING_MARK => Err(Error::message("the TV has no dlogutil")),
        _ => Ok(output),
    }
}

pub fn dlog(host: &dyn Host, args: &[String], lines: usize) -> Result<()> {
    let output = host.run(&dlog_script(&dlog_args(args, lines)), 300, false)?;
    let text = parse_dlog(&output)?;
    if text.trim().is_empty() {
        eprintln!("tizenforge: dlogutil printed no lines");
        return Ok(());
    }
    let mut stdout = std::io::stdout();
    stdout.write_all(text.as_bytes())?;
    stdout.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(package: &str) -> App {
        App { package: package.to_string(), app_id: package.to_string(), service: false, web: false }
    }

    #[test]
    fn the_snapshot_reads_each_file_in_the_data_folder() {
        let script = snapshot_script(&app("org.example.app"), &[LogKind::Host, LogKind::App, LogKind::Art], 50, 7);
        assert!(script.starts_with("cd /home/owner/apps_rw/org.example.app/data 2>/dev/null || exit 0\n"), "{script}");
        assert!(script.contains("f=$(echo host.log)"), "{script}");
        assert!(script.contains("f=$(echo art.log)"), "{script}");
        assert!(script.contains("[ -f org.example.app.log ] && echo org.example.app.log"), "{script}");
        assert!(script.contains("-ge 7 ]"), "{script}");
        assert!(script.contains("tail -n 50"), "{script}");
        assert!(script.contains("@@tizenforge-log art %s %s@@"), "{script}");
    }

    #[test]
    fn the_follow_script_starts_a_new_file_from_the_start() {
        let script = follow_script("/d", &[(LogKind::Art, "art.log".to_string(), 120)]);
        assert!(script.contains("f=art.log; s=$(stat -c %s \"$f\" 2>/dev/null || echo 0); o=120; [ \"$s\" -lt $o ] && o=0;"), "{script}");
        assert!(script.contains("tail -c +$((o+1)) \"$f\" | head -c $((s-o))"), "{script}");
    }

    #[test]
    fn chunks_parse_with_their_file_names() {
        let output = "\n@@tizenforge-log host 10 host.log@@\na\nb\n@@tizenforge-log art 0 art.log@@\n\n@@tizenforge-log bad 1 x@@\nz";
        assert_eq!(
            parse_chunks(output),
            vec![
                Chunk { kind: LogKind::Host, name: "host.log".to_string(), size: 10, text: "a\nb".to_string() },
                Chunk { kind: LogKind::Art, name: "art.log".to_string(), size: 0, text: String::new() },
            ]
        );
    }

    #[test]
    fn more_than_one_file_gets_headers() {
        let chunks = parse_chunks("\n@@tizenforge-log host 2 host.log@@\na\n@@tizenforge-log app 2 p.log@@\nb\n");
        let mut out = Vec::new();
        let mut last = None;
        write_chunks(&mut out, &chunks, true, &mut last).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), "==> host.log <==\na\n==> p.log <==\nb\n");
        let mut out = Vec::new();
        write_chunks(&mut out, &chunks[1..], true, &mut last).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), "b\n");
        let mut out = Vec::new();
        write_chunks(&mut out, &chunks, false, &mut None).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), "a\nb\n");
    }

    #[test]
    fn the_kernel_log_reads_dmesg() {
        assert!(kernel_script(30).ends_with("dmesg | tail -n 30"));
        assert_eq!(new_lines(None, "a\nb\n"), vec!["a", "b"]);
        assert_eq!(new_lines(Some("b"), "a\nb\nc\n"), vec!["c"]);
        assert_eq!(new_lines(Some("c"), "a\nb\nc\n"), Vec::<&str>::new());
        assert_eq!(new_lines(Some("gone"), "x\ny\n"), vec!["x", "y"]);
    }

    #[test]
    fn dlogutil_dumps_the_last_lines_by_default() {
        assert_eq!(dlog_args(&[], 40), ["-d", "-t", "40"]);
        let args = vec!["-v".to_string(), "time".to_string(), "APP;x".to_string()];
        assert_eq!(dlog_args(&args, 40), args);
        let script = dlog_script(&args);
        assert!(script.starts_with("if [ -e /opt/etc/disable_dlogutil ]; then"), "{script}");
        assert!(script.ends_with("dlogutil '-v' time 'APP;x' 2>&1"), "{script}");
    }

    #[test]
    fn an_off_platform_log_names_the_file() {
        let error = parse_dlog("@@tizenforge-dlog-off@@\n").unwrap_err().to_string();
        assert!(error.contains("/opt/etc/disable_dlogutil") && error.contains("platform log is off"), "{error}");
        assert!(parse_dlog("@@tizenforge-dlog-missing@@\n").unwrap_err().to_string().contains("no dlogutil"));
        assert_eq!(parse_dlog("line\n").unwrap(), "line\n");
    }
}
