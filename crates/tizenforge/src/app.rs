use crate::error::{Error, Result, tail_chars};
use crate::hint::again;
use crate::install::{Autostart, Options, install_package, validate_app_id, validate_package_id};
use crate::logs::{self, LogKind};
use crate::paths::{APPS_RW, KEY_NODE, PARSER_DB};
use crate::session::{Host, quote as q};
use flate2::Compression;
use flate2::write::ZlibEncoder;
use regex::Regex;
use serde::Serialize;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

pub const KEYS: &[(&str, u16)] =
    &[("up", 103), ("down", 108), ("left", 105), ("right", 106), ("enter", 28), ("back", 1), ("home", 63), ("menu", 396)];
pub const KEY_GAP: f64 = 0.6;
const KEY_COST: f64 = 1.0;
pub const LONGEST_RUN: i32 = 240;
const LOG_LINES: usize = 2000;
const MANIFEST: &str = "tizen-manifest.xml";

pub const NO_ROOT: &str =
    "tizenforge only started the app. It gives the log, the exit code and the screenshots, and stops the app, only with --root";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct App {
    pub package: String,
    pub app_id: String,
    pub service: bool,
    pub web: bool,
}

impl App {
    pub fn data(&self) -> String {
        format!("{APPS_RW}/{}/data", self.package)
    }

    pub fn running(&self) -> String {
        format!("app_launcher -r {} | grep -q 'result: running'", q(&self.app_id))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Key(String),
    Pause(f64),
    Screenshot,
}

#[derive(Debug, Serialize)]
pub struct RunResult {
    pub app: String,
    pub package: String,
    pub service: bool,
    pub web: bool,
    pub root: bool,
    pub running: Option<bool>,
    pub ended: Option<String>,
    pub exit_code: Option<i32>,
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub screenshots: Vec<String>,
    pub log: Vec<String>,
    pub host_log: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub art_log: Option<Vec<String>>,
}

pub fn parse_manifest(text: &str) -> Result<App> {
    let apps = crate::install::parse_tizen_manifest(text)?;
    apps.into_iter()
        .min_by_key(|app| app.service)
        .map(|app| App { package: app.package, app_id: app.app_id, service: app.service, web: false })
        .ok_or_else(|| Error::message("the manifest has no application"))
}

pub fn parse_apps(package: &str, text: &str) -> Result<App> {
    validate_package_id(package)?;
    let mut apps = Vec::new();
    for line in text.lines() {
        let mut fields = line.split('|');
        let (Some(app_id), Some(component), Some(kind), None) = (fields.next(), fields.next(), fields.next(), fields.next()) else {
            continue;
        };
        let service = match component {
            "uiapp" => false,
            "svcapp" => true,
            _ => continue,
        };
        validate_app_id(app_id)?;
        apps.push(App { package: package.to_string(), app_id: app_id.to_string(), service, web: kind == "webapp" });
    }
    if apps.is_empty() {
        return Err(Error::message(format!("{package} is not installed or has no application")));
    }
    Ok(apps.into_iter().min_by_key(|app| app.service).expect("apps is not empty"))
}

fn parse_appinfo_all(package: &str, text: &str) -> Result<Vec<App>> {
    validate_package_id(package)?;
    let Some(line) = text.lines().find_map(|line| line.trim_end_matches('\0').strip_prefix("appcmd_returnstr:")) else {
        return Err(Error::message(format!("{package} is not installed or has no application")));
    };
    let fields: Vec<&str> = line.split(':').filter(|field| !field.is_empty()).collect();
    let mut apps = Vec::new();
    for pair in fields.chunks(2) {
        let [app_id, kind] = pair else { continue };
        validate_app_id(app_id)?;
        apps.push(App {
            package: package.to_string(),
            app_id: app_id.to_string(),
            service: app_id.ends_with(".service"),
            web: *kind == "webapp",
        });
    }
    if apps.is_empty() {
        return Err(Error::message(format!("{package} is not installed or has no application")));
    }
    Ok(apps)
}

#[cfg(test)]
fn parse_appinfo(package: &str, text: &str) -> Result<App> {
    Ok(parse_appinfo_all(package, text)?.into_iter().min_by_key(|app| app.service).expect("apps is not empty"))
}

/// Returns the app whose ID is `target`, or the main app of the package `target`.
pub fn installed_app(host: &dyn Host, target: &str) -> Result<App> {
    validate_package_id(target)?;
    if !host.has_root()? {
        let mut package = target;
        loop {
            let info = host.sdb_service(&format!("appcmd:appinfo:{package}"), 60);
            if let Ok(info) = info
                && let Ok(apps) = parse_appinfo_all(package, &info)
            {
                if package == target {
                    return Ok(apps.into_iter().min_by_key(|app| app.service).expect("apps is not empty"));
                }
                if let Some(app) = apps.into_iter().find(|app| app.app_id == target) {
                    return Ok(app);
                }
            }
            match package.rfind('.') {
                Some(index) => package = &package[..index],
                None => return Err(Error::message(format!("{target} is not installed or has no application"))),
            }
        }
    }
    let sql = format!(
        "select app_id, app_component, app_type from package_app_info where package={} order by rowid",
        crate::install::sql_literal(target)
    );
    let text = host.read(&format!("sqlite3 -readonly {PARSER_DB} {}", q(&sql)))?;
    if let Ok(app) = parse_apps(target, &text) {
        return Ok(app);
    }
    let sql = format!(
        "select package, app_id, app_component, app_type from package_app_info where app_id={} order by rowid",
        crate::install::sql_literal(target)
    );
    let text = host.read(&format!("sqlite3 -readonly {PARSER_DB} {}", q(&sql)))?;
    let mut apps = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split('|').collect();
        let [package, app_id, component, kind] = fields.as_slice() else { continue };
        let _ = kind;
        let service = match *component {
            "uiapp" => false,
            "svcapp" => true,
            _ => continue,
        };
        validate_package_id(package)?;
        validate_app_id(app_id)?;
        apps.push(App { package: (*package).to_string(), app_id: (*app_id).to_string(), service, web: false });
    }
    apps.into_iter().next().ok_or_else(|| Error::message(format!("{target} is not installed or has no application")))
}

pub fn parse_steps(text: &str) -> Result<Vec<Step>> {
    let number = Regex::new(r"^\d+(\.\d+)?$").expect("valid number pattern");
    let mut steps = Vec::new();
    for word in text.split([',', ' ', '\t', '\n', '\r']).filter(|word| !word.is_empty()) {
        if word == "screenshot" {
            steps.push(Step::Screenshot);
        } else if KEYS.iter().any(|(name, _)| *name == word) {
            steps.push(Step::Key(word.to_string()));
        } else if number.is_match(word) {
            let value: f64 = word.parse().map_err(|_| Error::message(format!("bad pause: {word}")))?;
            if value > LONGEST_RUN as f64 {
                return Err(Error::message(format!("a pause can be at most {LONGEST_RUN} s: {word}")));
            }
            steps.push(Step::Pause(value));
        } else {
            let names: Vec<&str> = KEYS.iter().map(|(name, _)| *name).collect();
            return Err(Error::message(format!("unknown key {word}, use a number, screenshot or one of the {}", names.join(", "))));
        }
    }
    Ok(steps)
}

fn key_code(name: &str) -> u16 {
    KEYS.iter().find(|(key, _)| *key == name).map(|(_, code)| *code).expect("parse_steps only accepts known keys")
}

fn event(kind: u16, code: u16, value: i32) -> [u8; 16] {
    let mut bytes = [0u8; 16];
    bytes[8..10].copy_from_slice(&kind.to_le_bytes());
    bytes[10..12].copy_from_slice(&code.to_le_bytes());
    bytes[12..16].copy_from_slice(&value.to_le_bytes());
    bytes
}

pub fn key_events(code: u16) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(64);
    bytes.extend_from_slice(&event(1, code, 1));
    bytes.extend_from_slice(&event(0, 0, 0));
    bytes.extend_from_slice(&event(1, code, 0));
    bytes.extend_from_slice(&event(0, 0, 0));
    bytes
}

fn python_number(value: f64) -> String {
    if value.fract() == 0.0 { format!("{value:.1}") } else { format!("{value}") }
}

fn octal_bytes(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 4);
    for byte in bytes {
        text.push_str(&format!("\\{byte:03o}"));
    }
    text
}

/// Groups the steps in shell scripts that each fit in one session command. A screenshot is the step None.
pub fn step_scripts(app: &App, steps: &[Step]) -> Vec<Option<String>> {
    let mut scripts = Vec::new();
    let mut script: Vec<String> = Vec::new();
    let mut seconds = 0.0f64;
    for step in steps {
        let cost = match step {
            Step::Pause(value) => *value,
            Step::Key(_) => KEY_COST,
            Step::Screenshot => 0.0,
        };
        if !script.is_empty() && (matches!(step, Step::Screenshot) || seconds + cost > LONGEST_RUN as f64) {
            scripts.push(Some(script.join("\n")));
            script.clear();
            seconds = 0.0;
        }
        match step {
            Step::Screenshot => {
                scripts.push(None);
                continue;
            }
            Step::Pause(value) => script.push(format!("sleep {}", python_number(*value))),
            Step::Key(name) => {
                let octal = octal_bytes(&key_events(key_code(name)));
                script.push(format!("{} || exit 0\nprintf '{}' > {KEY_NODE}\nsleep {KEY_GAP}", app.running(), octal));
            }
        }
        seconds += cost;
    }
    if !script.is_empty() {
        scripts.push(Some(script.join("\n")));
    }
    scripts
}

fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(kind);
    hasher.update(data);
    let crc = hasher.finalize();
    let mut chunk = Vec::with_capacity(8 + data.len() + 4);
    chunk.extend_from_slice(&(data.len() as u32).to_be_bytes());
    chunk.extend_from_slice(kind);
    chunk.extend_from_slice(data);
    chunk.extend_from_slice(&crc.to_be_bytes());
    chunk
}

fn whitespace(bytes: &[u8], index: &mut usize) -> usize {
    let start = *index;
    while *index < bytes.len() && bytes[*index].is_ascii_whitespace() {
        *index += 1;
    }
    *index - start
}

fn number(bytes: &[u8], index: &mut usize) -> Option<usize> {
    let start = *index;
    while *index < bytes.len() && bytes[*index].is_ascii_digit() {
        *index += 1;
    }
    if *index == start {
        return None;
    }
    std::str::from_utf8(&bytes[start..*index]).ok()?.parse().ok()
}

pub fn png(ppm: &[u8]) -> Result<Vec<u8>> {
    let bad = || Error::message("the frame is not a P6 image");
    let mut index = 0;
    if !ppm.starts_with(b"P6") {
        return Err(bad());
    }
    index += 2;
    if whitespace(ppm, &mut index) == 0 {
        return Err(bad());
    }
    let width = number(ppm, &mut index).ok_or_else(bad)?;
    if whitespace(ppm, &mut index) == 0 {
        return Err(bad());
    }
    let height = number(ppm, &mut index).ok_or_else(bad)?;
    if whitespace(ppm, &mut index) == 0 {
        return Err(bad());
    }
    if !ppm[index..].starts_with(b"255") {
        return Err(bad());
    }
    index += 3;
    // Exactly one byte separates the maxval from the pixels, and the first pixel can be a whitespace byte.
    if !ppm.get(index).is_some_and(u8::is_ascii_whitespace) {
        return Err(bad());
    }
    index += 1;
    let stride = width.checked_mul(3).ok_or_else(|| Error::message("the frame is not a P6 image"))?;
    let expected = stride.checked_mul(height).ok_or_else(|| Error::message("the frame is not a P6 image"))?;
    let pixels = &ppm[index..];
    if pixels.len() != expected {
        return Err(Error::message(format!("the frame has {} bytes, and {expected} bytes are necessary", pixels.len())));
    }
    let mut rows = Vec::with_capacity(expected + height);
    for y in 0..height {
        rows.push(0);
        rows.extend_from_slice(&pixels[y * stride..(y + 1) * stride]);
    }
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::new(6));
    encoder.write_all(&rows)?;
    let compressed = encoder.finish()?;
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&(width as u32).to_be_bytes());
    ihdr.extend_from_slice(&(height as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    let mut image = b"\x89PNG\r\n\x1a\n".to_vec();
    image.extend_from_slice(&png_chunk(b"IHDR", &ihdr));
    image.extend_from_slice(&png_chunk(b"IDAT", &compressed));
    image.extend_from_slice(&png_chunk(b"IEND", b""));
    Ok(image)
}

pub fn exit_code(logs: &[&str]) -> Option<i32> {
    let pattern = Regex::new(r"(?m)(?:app: exit code|host: the app returned) (-?\d+)\s*$").expect("valid exit pattern");
    for log in logs {
        if let Some(captures) = pattern.captures_iter(log).last()
            && let Some(code) = captures.get(1).and_then(|matched| matched.as_str().parse::<i32>().ok())
        {
            return Some(code);
        }
    }
    None
}

fn shell_split(text: &str) -> Result<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut has_word = false;
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        match ch {
            ' ' | '\t' | '\n' | '\r' => {
                if has_word {
                    words.push(std::mem::take(&mut word));
                    has_word = false;
                }
            }
            '\'' => {
                has_word = true;
                for inner in chars.by_ref() {
                    if inner == '\'' {
                        break;
                    }
                    word.push(inner);
                }
            }
            '"' => {
                has_word = true;
                let mut closed = false;
                while let Some(inner) = chars.next() {
                    if inner == '"' {
                        closed = true;
                        break;
                    }
                    if inner == '\\' {
                        if let Some(next) = chars.next() {
                            word.push(next);
                        }
                    } else {
                        word.push(inner);
                    }
                }
                if !closed {
                    return Err(Error::message("unterminated quote in --nix-args"));
                }
            }
            '\\' => {
                has_word = true;
                if let Some(next) = chars.next() {
                    word.push(next);
                }
            }
            _ => {
                has_word = true;
                word.push(ch);
            }
        }
    }
    if has_word {
        words.push(word);
    }
    Ok(words)
}

pub fn build(target: &str, nix_args: &str) -> Result<String> {
    if target.ends_with(".tpk") {
        return Ok(target.to_string());
    }
    let args: Vec<String> = ["build", "--no-link", "--print-out-paths", target].iter().map(|arg| arg.to_string()).collect();
    let paths = crate::apk::nix_build(&args, &shell_split(nix_args)?)?;
    Ok(crate::apk::single_tpk(&paths, target)?.to_string_lossy().into_owned())
}

/// Returns the checkouts beside the folder that take the place of its flake inputs.
fn local_inputs(folder: &Path) -> Vec<String> {
    let lock: Option<serde_json::Value> =
        fs::read_to_string(folder.join("flake.lock")).ok().and_then(|text| serde_json::from_str(&text).ok());
    ["loader", "platform"]
        .into_iter()
        .filter(|name| lock.as_ref().is_some_and(|lock| !lock["nodes"]["root"]["inputs"][*name].is_null()))
        .filter_map(|name| Some((name, folder.parent()?.join(name))))
        .filter(|(_, path)| path.join("flake.nix").is_file())
        .flat_map(|(name, path)| ["--override-input".to_string(), name.to_string(), path.to_string_lossy().into_owned()])
        .collect()
}

/// Builds the app of a local flake with cargo in its folder, which keeps the results of the last build.
fn build_dev(target: &str, nix_args: &str) -> Result<String> {
    let (folder, package) = target.split_once('#').unwrap_or((target, "default"));
    let folder = fs::canonicalize(folder).map_err(|error| Error::message(format!("--dev needs a local folder: {folder}: {error}")))?;
    let out = crate::paths::cache_dir().join("dev");
    let output = Command::new("nix")
        .current_dir(&folder)
        .arg("run")
        .args(local_inputs(&folder))
        .args(shell_split(nix_args)?)
        .arg(format!(".#{package}.dev"))
        .arg("--")
        .arg(&out)
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .output()
        .map_err(|error| Error::message(format!("nix run failed: {error}")))?;
    if !output.status.success() {
        return Err(Error::message(format!("the build of {target} failed")));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let path = text.lines().last().unwrap_or_default();
    if !path.ends_with(".tpk") {
        return Err(Error::message(format!("the build of {target} printed no .tpk file")));
    }
    Ok(path.to_string())
}

fn manifest_from_package(path: &str) -> Result<App> {
    let file = File::open(path)?;
    let mut archive = zip::ZipArchive::new(file).map_err(|error| Error::message(format!("{path}: {error}")))?;
    let mut entry = archive.by_name(MANIFEST).map_err(|error| Error::message(format!("{path}: {error}")))?;
    let mut text = String::new();
    entry.read_to_string(&mut text)?;
    parse_manifest(&text)
}

pub fn is_running(host: &dyn Host, app: &App) -> Result<bool> {
    Ok(host.run(&format!("{} && echo yes; true", app.running()), 30, false)?.trim() == "yes")
}

pub fn compositor_screenshot(host: &dyn Host, local: &Path) -> Result<Option<String>> {
    let dump = format!("/tmp/tizenforge-shot-{}.png", std::process::id());
    let name = Path::new(&dump).file_name().and_then(|name| name.to_str()).unwrap_or("shot.png");
    let script = format!(
        "rm -f {0}\nXDG_RUNTIME_DIR=/run WAYLAND_DISPLAY=wayland-0 enlightenment_info -dump_screen -p /tmp/ -n {1} > /dev/null 2>&1\nfor i in $(seq 40); do [ -s {0} ] && break; sleep 0.25; done\nsleep 0.5; [ -s {0} ] && echo ok",
        q(&dump),
        q(name)
    );
    let out = host.run(&script, 60, false)?;
    if out.trim() != "ok" {
        host.run(&format!("rm -f {}", q(&dump)), 30, false)?;
        return Ok(None);
    }
    let local_text = local.to_string_lossy().into_owned();
    let pulled = host.pull(&dump, &local_text);
    host.run(&format!("rm -f {}", q(&dump)), 30, false)?;
    pulled?;
    Ok(Some(local_text))
}

/// The compositor cannot capture a GL window, so a native app writes the frame itself while the file dump exists.
/// An ATL app that writes no frame gets the compositor screenshot.
pub fn screenshot(host: &dyn Host, app: &App, local: &Path) -> Result<Option<String>> {
    if !is_running(host, app)? {
        return Ok(None);
    }
    if app.web {
        return compositor_screenshot(host, local);
    }
    let dump = format!("{}/dump", app.data());
    let frame = format!("{}/frame.ppm", app.data());
    let script = format!(
        "rm -f {1}; touch {0}\nfor i in $(seq 40); do [ -e {0} ] || break; sleep 0.25; done\n[ ! -e {0} ] && [ -s {1} ] && echo ok; rm -f {0}",
        q(&dump),
        q(&frame)
    );
    let out = host.run(&script, 60, false)?;
    if out.trim() != "ok" {
        // An ATL app draws no new frame while its screen does not change, and the compositor captures its window.
        return if crate::apk::is_wrapper(host, &app.package)? { compositor_screenshot(host, local) } else { Ok(None) };
    }
    let ppm = local.with_extension("ppm");
    let result = (|| -> Result<()> {
        host.pull(&frame, &ppm.to_string_lossy())?;
        let data = fs::read(&ppm)?;
        let image = png(&data)?;
        fs::write(local, image)?;
        Ok(())
    })();
    let _ = fs::remove_file(&ppm);
    let cleaned = host.run(&format!("rm -f {}", q(&frame)), 30, false);
    result?;
    cleaned?;
    Ok(Some(local.to_string_lossy().into_owned()))
}

/// Takes a screenshot without a start, a stop or a focus change. With a package ID, a native app writes its own frame.
pub fn take_screenshot(host: &dyn Host, package: Option<&str>, local: &Path) -> Result<String> {
    if !host.has_root()? {
        return Err(Error::message("a screenshot needs root"));
    }
    if let Some(parent) = local.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    let shot = match package {
        Some(package) => {
            let app = installed_app(host, package)?;
            if !is_running(host, &app)? {
                return Err(Error::message(format!("{} does not run", app.app_id)));
            }
            screenshot(host, &app, local)?.ok_or_else(|| Error::message(format!("{} wrote no frame", app.app_id)))?
        }
        None => compositor_screenshot(host, local)?.ok_or_else(|| Error::message("the compositor wrote no screenshot"))?,
    };
    Ok(shot)
}

#[derive(Debug, Serialize)]
pub struct KeyResult {
    pub keys: usize,
    pub screenshots: Vec<String>,
}

/// Presses remote keys for whatever app has the focus. `screenshot` takes a compositor screenshot into `out`.
pub fn press_keys(host: &dyn Host, text: &str, out: &Path) -> Result<KeyResult> {
    let steps = parse_steps(text)?;
    if steps.is_empty() {
        return Err(Error::message("key needs at least one key"));
    }
    if !host.has_root()? {
        return Err(Error::message(format!("remote keys need root. {}", crate::hint::GET_ROOT)));
    }
    let mut result = KeyResult { keys: 0, screenshots: Vec::new() };
    let mut script: Vec<String> = Vec::new();
    let mut seconds = 0.0f64;
    let flush = |script: &mut Vec<String>, seconds: &mut f64| -> Result<()> {
        if !script.is_empty() {
            host.run(&script.join("\n"), LONGEST_RUN as u64 + 30, true)?;
            script.clear();
            *seconds = 0.0;
        }
        Ok(())
    };
    for step in &steps {
        let cost = match step {
            Step::Pause(value) => *value,
            Step::Key(_) => KEY_COST,
            Step::Screenshot => 0.0,
        };
        if seconds + cost > LONGEST_RUN as f64 {
            flush(&mut script, &mut seconds)?;
        }
        match step {
            Step::Screenshot => {
                flush(&mut script, &mut seconds)?;
                fs::create_dir_all(out)?;
                let local = out.join(format!("key-{}.png", result.screenshots.len() + 1));
                let shot = compositor_screenshot(host, &local)?.ok_or_else(|| Error::message("the compositor wrote no screenshot"))?;
                result.screenshots.push(shot);
                continue;
            }
            Step::Pause(value) => script.push(format!("sleep {}", python_number(*value))),
            Step::Key(name) => {
                let octal = octal_bytes(&key_events(key_code(name)));
                script.push(format!("printf '{octal}' > {KEY_NODE}\nsleep {KEY_GAP}"));
                result.keys += 1;
            }
        }
        seconds += cost;
    }
    flush(&mut script, &mut seconds)?;
    Ok(result)
}

pub fn start(host: &dyn Host, app: &App) -> Result<()> {
    let out = host.sdb_service(&format!("appcmd:runapp:{}", app.app_id), 60)?;
    if !out.contains("successfully launched") {
        return Err(Error::message(format!("the TV did not start {}: {}", app.app_id, tail_chars(out.trim(), 300))));
    }
    Ok(())
}

/// Return the start time of the TV, or 0 if the app already ran.
pub fn start_and_time(host: &dyn Host, app: &App) -> Result<i64> {
    let since = host.run(&format!("if {}; then echo 0; else date +%s; fi", app.running()), 30, false)?;
    let since = since.trim().to_string();
    start(host, app)?;
    since.parse().map_err(|_| Error::message(format!("bad start time: {since}")))
}

/// Return how the app ended: itself, terminated or killed.
/// The app writes its exit line after the TV reports it as ended, so the script also waits for the process.
pub fn stop(host: &dyn Host, app: &App) -> Result<String> {
    let script = format!(
        "{0} || {{ echo itself; exit 0; }}\n\
         pid=$(app_launcher -S 2>/dev/null | awk -v a={1} '$1 == a {{ gsub(/[()]/, \"\", $2); print $2; exit }}')\n\
         gone() {{ for i in $(seq 40); do [ -n \"$pid\" ] && [ -d /proc/$pid ] || return; sleep 0.25; done; }}\n\
         app_launcher -t {1} > /dev/null 2>&1\n\
         for i in $(seq 20); do {0} || {{ gone; echo terminated; exit 0; }}; sleep 0.5; done\n\
         app_launcher -k {1} > /dev/null 2>&1; gone; echo killed",
        app.running(),
        q(&app.app_id)
    );
    Ok(host.run(&script, 60, false)?.trim().to_string())
}

/// Return the app log, the host log and for an ATL wrapper `art.log`. A log from before the start is empty.
pub fn read_logs(host: &dyn Host, app: &App, since: i64) -> Result<(String, String, Option<String>)> {
    let kinds = logs::kinds(host, app)?;
    let chunks = logs::read(host, app, &kinds, LOG_LINES, since)?;
    let art = kinds.contains(&LogKind::Art).then(|| logs::text_of(&chunks, LogKind::Art));
    Ok((logs::text_of(&chunks, LogKind::App), logs::text_of(&chunks, LogKind::Host), art))
}

fn python_error_name(error: &Error) -> &'static str {
    match error {
        Error::Message(_) | Error::Usage(_) | Error::AutostartNeedsRoot { .. } | Error::RestartNeeded(_) => "TVError",
        Error::Link(_) => "LinkError",
        Error::Io(_) => "OSError",
    }
}

fn shoot(host: &dyn Host, app: &App, folder: &Path, shots: &mut Vec<String>) -> Result<()> {
    if app.service {
        return Ok(());
    }
    let local = folder.join(format!("{}-{}.png", app.app_id, shots.len() + 1));
    if let Some(path) = screenshot(host, app, &local)? {
        shots.push(path);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn run_app(
    host: &dyn Host,
    target: &str,
    sign_dir: Option<&str>,
    (installed, nix_build, dev): (bool, bool, bool),
    seconds: f64,
    keys: &str,
    keep: bool,
    out: &str,
    nix_args: &str,
    atl: &str,
) -> Result<RunResult> {
    if !(0.0..=LONGEST_RUN as f64).contains(&seconds) {
        return Err(Error::message(format!("--seconds must be 0 to {LONGEST_RUN}")));
    }
    let steps = parse_steps(keys)?;
    let root = host.has_root()?;
    if !root && !steps.is_empty() {
        return Err(Error::message(format!("--keys needs root:\n  {}", again(&["--root"]))));
    }
    let app = if installed {
        validate_package_id(target)?;
        installed_app(host, target)?
    } else if crate::apk::is_apk(Path::new(target))? && !nix_build {
        let package = crate::apk::install_apk(host, &[target.into()], sign_dir, None)?.package;
        App { app_id: package.clone(), package, service: false, web: false }
    } else {
        let package = if crate::apk::is_apk(Path::new(target))? {
            let (wrapper, _) = crate::apk::prepare(host, Path::new(target), atl, sign_dir, &shell_split(nix_args)?)?;
            wrapper.to_string_lossy().into_owned()
        } else if dev {
            build_dev(target, nix_args)?
        } else {
            build(target, nix_args)?
        };
        let app = manifest_from_package(&package)?;
        install_package(host, Path::new(&package), &Options { sign_dir, autostart: Autostart::Keep, confirm: None })?;
        app
    };
    if !root {
        start(host, &app)?;
        return Ok(RunResult {
            app: app.app_id,
            package: app.package,
            service: app.service,
            web: app.web,
            root: false,
            running: None,
            ended: None,
            exit_code: None,
            error: None,
            note: Some(NO_ROOT.to_string()),
            screenshots: Vec::new(),
            log: Vec::new(),
            host_log: Vec::new(),
            art_log: None,
        });
    }
    let folder = Path::new(out);
    fs::create_dir_all(folder)?;
    let since = start_and_time(host, &app)?;
    if seconds > 0.0 {
        std::thread::sleep(Duration::from_secs_f64(seconds));
    }
    let mut shots = Vec::new();
    let mut error = None;
    let outcome = (|| -> Result<()> {
        for script in step_scripts(&app, &steps) {
            match script {
                Some(script) => {
                    host.run(&script, 300, false)?;
                }
                None => shoot(host, &app, folder, &mut shots)?,
            }
        }
        if !steps.iter().any(|step| matches!(step, Step::Screenshot)) {
            shoot(host, &app, folder, &mut shots)?;
        }
        Ok(())
    })();
    if let Err(failure) = outcome {
        error = Some(format!("{}: {failure}", python_error_name(&failure)));
    }
    let mut running = is_running(host, &app)?;
    let mut ended = None;
    if !running || !keep {
        ended = Some(stop(host, &app)?);
        running = false;
    }
    let (log, host_log, art_log) = read_logs(host, &app, since)?;
    let code = if running || app.web { None } else { exit_code(&[log.as_str(), host_log.as_str()]) };
    if matches!(ended.as_deref(), Some("itself" | "terminated")) && code.is_none() && !app.web {
        ended = Some("crashed".to_string());
    }
    for (name, text) in [("log", Some(&log)), ("host.log", Some(&host_log)), ("art.log", art_log.as_ref())] {
        if let Some(text) = text {
            fs::write(folder.join(format!("{}.{}", app.app_id, name)), text)?;
        }
    }
    Ok(RunResult {
        app: app.app_id,
        package: app.package,
        service: app.service,
        web: app.web,
        root: true,
        running: Some(running),
        ended,
        exit_code: code,
        error,
        note: None,
        screenshots: shots,
        log: log.lines().map(str::to_string).collect(),
        host_log: host_log.lines().map(str::to_string).collect(),
        art_log: art_log.map(|text| text.lines().map(str::to_string).collect()),
    })
}

pub fn run_passed(result: &RunResult, keep: bool) -> bool {
    !result.root
        || result.exit_code == Some(0)
        || (keep && result.running == Some(true))
        || (result.web && matches!(result.ended.as_deref(), Some("itself" | "terminated")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Host;
    use std::cell::RefCell;
    use std::collections::VecDeque;

    const MANIFEST: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<manifest xmlns="http://tizen.org/ns/packages" package="org.example.one" version="1.0.0" api-version="6.0">
    <profile name="tv"/>
    <{kind} appid="org.example.one.main" exec="One.dll" type="dotnet"><label>One</label></{kind}>
</manifest>
"#;

    fn manifest(kind: &str) -> String {
        MANIFEST.replace("{kind}", kind)
    }

    fn one() -> App {
        App { package: "org.example.one".to_string(), app_id: "org.example.one.main".to_string(), service: false, web: false }
    }

    #[test]
    fn local_inputs_are_checkouts_that_the_flake_uses() {
        let root = tempfile::tempdir().unwrap();
        let app = root.path().join("app");
        for name in ["app", "loader", "platform"] {
            fs::create_dir(root.path().join(name)).unwrap();
            fs::write(root.path().join(name).join("flake.nix"), "{ }").unwrap();
        }
        assert!(local_inputs(&app).is_empty());
        fs::write(app.join("flake.lock"), r#"{"nodes":{"root":{"inputs":{"loader":"loader"}}},"root":"root"}"#).unwrap();
        let loader = root.path().join("loader").to_string_lossy().into_owned();
        assert_eq!(local_inputs(&app), ["--override-input", "loader", &loader]);
        fs::remove_file(root.path().join("loader/flake.nix")).unwrap();
        assert!(local_inputs(&app).is_empty());
    }

    #[test]
    fn window_app_manifest() {
        assert_eq!(parse_manifest(&manifest("ui-application")).unwrap(), one());
    }

    #[test]
    fn service_manifest() {
        assert!(parse_manifest(&manifest("service-application")).unwrap().service);
    }

    #[test]
    fn no_application_manifest() {
        assert!(parse_manifest(&manifest("widget")).is_err());
    }

    #[test]
    fn manifest_ids_are_validated() {
        let bad_package = manifest("ui-application").replace("package=\"org.example.one\"", "package=\"../escape\"");
        assert!(parse_manifest(&bad_package).unwrap_err().to_string().contains("not a package ID"));
        let bad_app = manifest("ui-application").replace("appid=\"org.example.one.main\"", "appid=\"org.example.one.main'\"");
        assert!(parse_manifest(&bad_app).unwrap_err().to_string().contains("not an app ID"));
        assert!(parse_apps("org.example.one", "bad'id|uiapp|dotnet\n").is_err());
    }

    #[test]
    fn native_installed_app() {
        assert_eq!(parse_apps("org.example.one", "org.example.one.main|uiapp|dotnet\n").unwrap(), one());
    }

    #[test]
    fn web_app_before_its_service() {
        let rows = "MoonfinApp.service|svcapp|webapp\nMoonfinApp.moonfin|uiapp|webapp\n";
        assert_eq!(
            parse_apps("MoonfinApp", rows).unwrap(),
            App { package: "MoonfinApp".to_string(), app_id: "MoonfinApp.moonfin".to_string(), service: false, web: true }
        );
    }

    #[test]
    fn web_service_app() {
        assert_eq!(
            parse_apps("P", "P.s|svcapp|webapp\n").unwrap(),
            App { package: "P".to_string(), app_id: "P.s".to_string(), service: true, web: true }
        );
    }

    #[test]
    fn installed_app_without_application() {
        for rows in ["", "P.w|widgetapp|capp\n"] {
            assert!(parse_apps("P", rows).is_err());
        }
    }

    #[test]
    fn appinfo_gives_the_ui_app() {
        let text = "appcmd_returnstr:P.ui:dotnet:P.bootstrap:dotnet:P.service:dotnet\n\0\nappcmd_exitcode:0\n";
        assert_eq!(
            parse_appinfo("P", text).unwrap(),
            App { package: "P".to_string(), app_id: "P.ui".to_string(), service: false, web: false }
        );
        assert!(parse_appinfo("P", "\nappcmd_returnstr\n\0\nappcmd_exitcode:255\n").is_err());
    }

    #[test]
    fn without_root_installed_app_uses_appinfo() {
        let mut host = MockHost::new();
        host.root = false;
        host.service.borrow_mut().push_back("appcmd_returnstr:TvClock001.TvClock:capp\n\0\nappcmd_exitcode:0\n".to_string());
        let app = installed_app(&host, "TvClock001").unwrap();
        assert_eq!(app.app_id, "TvClock001.TvClock");
        assert!(host.scripts.borrow().is_empty());
        assert_eq!(host.service_calls.borrow().as_slice(), &[("appcmd:appinfo:TvClock001".to_string(), 60)]);
    }

    #[test]
    fn without_root_installed_app_finds_an_app_id_in_its_package() {
        let mut host = MockHost::new();
        host.root = false;
        host.service.borrow_mut().push_back(String::new());
        host.service
            .borrow_mut()
            .push_back("appcmd_returnstr:P.ui:dotnet:P.bootstrap:dotnet:P.service:dotnet\n\0\nappcmd_exitcode:0\n".to_string());
        let app = installed_app(&host, "P.bootstrap").unwrap();
        assert_eq!(app.package, "P");
        assert_eq!(app.app_id, "P.bootstrap");
        assert!(!app.service);
        assert_eq!(
            host.service_calls.borrow().as_slice(),
            &[("appcmd:appinfo:P.bootstrap".to_string(), 60), ("appcmd:appinfo:P".to_string(), 60)]
        );
    }

    #[test]
    fn package_id_goes_into_sql_only_when_valid() {
        let host = MockHost::new();
        assert!(installed_app(&host, "x' or '1'='1").is_err());
        assert!(host.scripts.borrow().is_empty());
        *host.apps.borrow_mut() = "TvClock001.TvClock|uiapp|webapp\n".to_string();
        assert!(installed_app(&host, "TvClock001").unwrap().web);
        let script = &host.scripts.borrow()[0];
        assert!(script.contains(r"package='\''TvClock001'\''"), "{script}");
    }

    #[test]
    fn steps_parse() {
        assert_eq!(
            parse_steps("down, enter,1.5,screenshot,back").unwrap(),
            vec![
                Step::Key("down".to_string()),
                Step::Key("enter".to_string()),
                Step::Pause(1.5),
                Step::Screenshot,
                Step::Key("back".to_string()),
            ]
        );
        assert_eq!(parse_steps("").unwrap(), Vec::<Step>::new());
        for text in ["power", "-1", "999"] {
            assert!(parse_steps(text).is_err(), "{text}");
        }
    }

    #[test]
    fn scripts_split_at_a_screenshot_and_at_the_limit() {
        let steps = parse_steps("down, screenshot, 200.0, 100.0, back").unwrap();
        let scripts = step_scripts(&one(), &steps);
        let is_none: Vec<bool> = scripts.iter().map(Option::is_none).collect();
        assert_eq!(is_none, vec![false, true, false, false]);
        assert_eq!(scripts[2].as_deref(), Some("sleep 200.0"));
        assert!(scripts[3].as_deref().unwrap().starts_with("sleep 100.0\n"), "{scripts:?}");
    }

    #[test]
    fn each_key_needs_the_running_app() {
        let steps = parse_steps("down, back").unwrap();
        let scripts = step_scripts(&one(), &steps);
        let script = scripts[0].as_deref().unwrap();
        assert_eq!(script.matches("|| exit 0").count(), 2, "{script}");
    }

    #[test]
    fn key_events_have_four_records() {
        let events = key_events(108);
        let mut parsed = Vec::new();
        for chunk in events.chunks(16) {
            let kind = u16::from_le_bytes([chunk[8], chunk[9]]);
            let code = u16::from_le_bytes([chunk[10], chunk[11]]);
            let value = i32::from_le_bytes([chunk[12], chunk[13], chunk[14], chunk[15]]);
            parsed.push((kind, code, value));
        }
        assert_eq!(parsed, vec![(1, 108, 1), (0, 0, 0), (1, 108, 0), (0, 0, 0)]);
    }

    #[test]
    fn png_encodes_the_frame() {
        let mut raw = b"P6\n2 2\n255\n".to_vec();
        raw.extend((0u8..12).collect::<Vec<_>>());
        let image = png(&raw).unwrap();
        assert_eq!(u32::from_be_bytes(image[16..20].try_into().unwrap()), 2);
        assert_eq!(u32::from_be_bytes(image[20..24].try_into().unwrap()), 2);
        let start = image.windows(4).position(|window| window == b"IDAT").unwrap() + 4;
        let size = u32::from_be_bytes(image[start - 8..start - 4].try_into().unwrap()) as usize;
        let mut decoder = flate2::read::ZlibDecoder::new(&image[start..start + size]);
        let mut rows = Vec::new();
        decoder.read_to_end(&mut rows).unwrap();
        let mut expected = vec![0u8];
        expected.extend(0u8..6);
        expected.push(0);
        expected.extend(6u8..12);
        assert_eq!(rows, expected);
    }

    #[test]
    fn a_first_pixel_with_a_whitespace_value_stays() {
        let mut raw = b"P6\n1 1\n255\n".to_vec();
        raw.extend([b' ', b'\n', 9]);
        assert!(png(&raw).is_ok());
    }

    #[test]
    fn a_short_frame_is_an_error() {
        let mut raw = b"P6\n2 2\n255\n".to_vec();
        raw.extend(std::iter::repeat_n(0u8, 11));
        assert!(png(&raw).is_err());
    }

    #[test]
    fn exit_codes_come_from_the_last_line() {
        assert_eq!(exit_code(&["a\n12:00 INFO app: exit code 0\nb\n12:01 INFO app: exit code 3\n"]), Some(3));
        assert_eq!(exit_code(&["no line", "1.0 pid=1 host: the app returned 2\n"]), Some(2));
        assert_eq!(exit_code(&["no line", ""]), None);
    }

    struct MockHost {
        root: bool,
        apps: RefCell<String>,
        log: RefCell<String>,
        host_log: RefCell<String>,
        stop: String,
        service: RefCell<VecDeque<String>>,
        service_calls: RefCell<Vec<(String, u64)>>,
        scripts: RefCell<Vec<String>>,
        pulls: RefCell<Vec<(String, String)>>,
        pull_fail: bool,
        dump_ok: bool,
    }

    impl MockHost {
        fn new() -> MockHost {
            MockHost {
                root: true,
                apps: RefCell::new("org.example.one.main|uiapp|dotnet\n".to_string()),
                log: RefCell::new("1.0 app: exit code 0\n".to_string()),
                host_log: RefCell::new(String::new()),
                stop: "terminated".to_string(),
                service: RefCell::new(VecDeque::new()),
                service_calls: RefCell::new(Vec::new()),
                scripts: RefCell::new(Vec::new()),
                pulls: RefCell::new(Vec::new()),
                pull_fail: false,
                dump_ok: true,
            }
        }
    }

    impl Host for MockHost {
        fn run(&self, script: &str, _timeout: u64, _check: bool) -> Result<String> {
            self.scripts.borrow_mut().push(script.to_string());
            if script.contains("select app_id, app_component") {
                Ok(self.apps.borrow().clone())
            } else if script.starts_with("if app_launcher") {
                Ok("0\n".to_string())
            } else if script.ends_with("&& echo yes; true") {
                Ok("yes\n".to_string())
            } else if script.contains("app_launcher -t") {
                Ok(format!("{}\n", self.stop))
            } else if script.contains("@@tizenforge-log") {
                let mut out = String::new();
                for (tag, name, text) in [("app", "x.log", self.log.borrow().clone()), ("host", "host.log", self.host_log.borrow().clone())]
                {
                    if !text.is_empty() {
                        out.push_str(&format!("\n@@tizenforge-log {tag} {} {name}@@\n{text}", text.len()));
                    }
                }
                Ok(out)
            } else if script.contains("enlightenment_info") || (script.contains("frame.ppm") && script.contains("touch")) {
                Ok(if self.dump_ok { "ok\n".to_string() } else { String::new() })
            } else {
                Ok(String::new())
            }
        }

        fn pull(&self, remote: &str, local: &str) -> Result<String> {
            self.pulls.borrow_mut().push((remote.to_string(), local.to_string()));
            if self.pull_fail {
                return Err(Error::message("bad frame"));
            }
            if remote.ends_with("frame.ppm") {
                let mut raw = b"P6\n2 2\n255\n".to_vec();
                raw.extend((0u8..12).collect::<Vec<_>>());
                fs::write(local, raw)?;
            } else {
                fs::write(local, b"png")?;
            }
            Ok("digest".to_string())
        }

        fn push(&self, _data: &[u8], _remote: &str, _mode: u32) -> Result<()> {
            Ok(())
        }

        fn push_to_sdk_tmp(&self, _data: &[u8], _remote: &str, _mode: u32) -> Result<()> {
            Ok(())
        }

        fn sdb_service(&self, name: &str, timeout: u64) -> Result<String> {
            self.service_calls.borrow_mut().push((name.to_string(), timeout));
            if let Some(output) = self.service.borrow_mut().pop_front() {
                return Ok(output);
            }
            if name.starts_with("appcmd:appinfo:") {
                return Ok("appcmd_returnstr:org.example.one.main:dotnet\n".to_string());
            }
            Ok("... successfully launched pid = 2306\n".to_string())
        }

        fn has_root(&self) -> Result<bool> {
            Ok(self.root)
        }

        fn reachable(&self, _timeout: u64) -> bool {
            true
        }
    }

    fn run_case(host: &MockHost, target: &str, seconds: f64, keys: &str, keep: bool) -> Result<RunResult> {
        let out = tempfile::tempdir().unwrap();
        run_app(host, target, None, (true, false, false), seconds, keys, keep, out.path().to_str().unwrap(), "", crate::apk::DEFAULT_ATL)
    }

    #[test]
    fn run_result() {
        let host = MockHost::new();
        let result = run_case(&host, "org.example.one", 0.0, "", false).unwrap();
        assert_eq!(result.error, None);
        assert_eq!(result.exit_code, Some(0));
        assert_eq!(result.screenshots.len(), 1);
        assert!(result.screenshots[0].ends_with("org.example.one.main-1.png"), "{:?}", result.screenshots);
    }

    #[test]
    fn a_failed_screenshot_still_stops_the_app() {
        let mut host = MockHost::new();
        host.pull_fail = true;
        let result = run_case(&host, "org.example.one", 0.0, "", false).unwrap();
        let stops = host.scripts.borrow().iter().filter(|script| script.contains("app_launcher -t")).count();
        assert_eq!(stops, 1);
        assert_eq!(result.error.as_deref(), Some("TVError: bad frame"));
        assert_eq!(result.ended.as_deref(), Some("terminated"));
        assert_eq!(result.exit_code, Some(0));
    }

    #[test]
    fn a_web_app_has_no_exit_code_and_did_not_crash() {
        let host = MockHost::new();
        *host.apps.borrow_mut() = "org.example.one.main|uiapp|webapp\n".to_string();
        *host.log.borrow_mut() = String::new();
        let result = run_case(&host, "org.example.one", 0.0, "", false).unwrap();
        assert!(result.web);
        assert_eq!(result.ended.as_deref(), Some("terminated"));
        assert_eq!(result.exit_code, None);
    }

    #[test]
    fn without_root_the_app_only_starts() {
        let mut host = MockHost::new();
        host.root = false;
        let result = run_case(&host, "org.example.one", 0.0, "", false).unwrap();
        assert_eq!(
            host.service_calls.borrow().as_slice(),
            &[("appcmd:appinfo:org.example.one".to_string(), 60), ("appcmd:runapp:org.example.one.main".to_string(), 60)]
        );
        assert!(!host.scripts.borrow().iter().any(|script| script.contains("app_launcher -t")));
        assert!(!result.root);
        assert_eq!(result.exit_code, None);
        assert!(result.log.is_empty());
    }

    #[test]
    fn keys_need_root() {
        let mut host = MockHost::new();
        host.root = false;
        let error = run_case(&host, "org.example.one", 0.0, "down", false).unwrap_err().to_string();
        assert!(error.contains("--keys needs root"), "{error}");
    }

    #[test]
    fn a_native_app_without_an_exit_line_crashed() {
        let host = MockHost::new();
        *host.log.borrow_mut() = String::new();
        let result = run_case(&host, "org.example.one", 0.0, "", false).unwrap();
        assert!(!result.web);
        assert_eq!(result.ended.as_deref(), Some("crashed"));
    }

    #[test]
    fn start_launches_the_app() {
        let host = MockHost::new();
        let app = App { package: "P".to_string(), app_id: "P.w".to_string(), service: false, web: false };
        start(&host, &app).unwrap();
        assert_eq!(host.service_calls.borrow().as_slice(), &[("appcmd:runapp:P.w".to_string(), 60)]);
    }

    #[test]
    fn an_unknown_app_does_not_start() {
        let host = MockHost::new();
        host.service.borrow_mut().push_back("\nappcmd_exitcode:0\n".to_string());
        let app = App { package: "P".to_string(), app_id: "P.w".to_string(), service: false, web: false };
        let error = start(&host, &app).unwrap_err().to_string();
        assert!(error.contains("did not start"), "{error}");
    }

    #[test]
    fn a_web_app_uses_the_compositor() {
        let host = MockHost::new();
        let dir = tempfile::tempdir().unwrap();
        let local = dir.path().join("p.png");
        let web = App { package: "P".to_string(), app_id: "P.w".to_string(), service: false, web: true };
        let path = screenshot(&host, &web, &local).unwrap();
        assert_eq!(path.as_deref(), Some(local.to_str().unwrap()));
        assert!(host.scripts.borrow().iter().any(|script| script.contains("enlightenment_info")));
    }

    #[test]
    fn a_screenshot_without_an_app_uses_the_compositor() {
        let host = MockHost::new();
        let dir = tempfile::tempdir().unwrap();
        let local = dir.path().join("sub").join("s.png");
        assert_eq!(take_screenshot(&host, None, &local).unwrap(), local.to_str().unwrap());
        assert!(host.scripts.borrow().iter().any(|script| script.contains("enlightenment_info")));
        assert!(!host.scripts.borrow().iter().any(|script| script.contains("app_launcher")));
        assert!(host.service_calls.borrow().is_empty());
    }

    #[test]
    fn a_screenshot_of_a_native_app_uses_its_frame() {
        let host = MockHost::new();
        let dir = tempfile::tempdir().unwrap();
        let local = dir.path().join("s.png");
        take_screenshot(&host, Some("org.example.one"), &local).unwrap();
        assert!(host.pulls.borrow().iter().any(|(remote, _)| remote.ends_with("frame.ppm")));
        assert!(fs::read(&local).unwrap().starts_with(b"\x89PNG"));
        assert!(!host.scripts.borrow().iter().any(|script| script.contains("app_launcher -t")));
    }

    #[test]
    fn a_screenshot_needs_root() {
        let mut host = MockHost::new();
        host.root = false;
        let dir = tempfile::tempdir().unwrap();
        let error = take_screenshot(&host, None, &dir.path().join("s.png")).unwrap_err().to_string();
        assert!(error.contains("needs root"), "{error}");
        assert!(host.scripts.borrow().is_empty());
    }

    #[test]
    fn a_failed_dump_is_an_error() {
        let mut host = MockHost::new();
        host.dump_ok = false;
        let dir = tempfile::tempdir().unwrap();
        let error = take_screenshot(&host, None, &dir.path().join("s.png")).unwrap_err().to_string();
        assert!(error.contains("no screenshot"), "{error}");
    }

    #[test]
    fn keys_go_to_the_remote_node_without_an_app() {
        let host = MockHost::new();
        let dir = tempfile::tempdir().unwrap();
        let result = press_keys(&host, "down,0.5,enter,screenshot,back", dir.path()).unwrap();
        assert_eq!(result.keys, 3);
        assert_eq!(result.screenshots.len(), 1);
        let scripts = host.scripts.borrow();
        let key_scripts: Vec<&String> = scripts.iter().filter(|script| script.contains(KEY_NODE)).collect();
        assert_eq!(key_scripts.len(), 2);
        assert!(key_scripts[0].contains("sleep 0.5"));
        assert!(!scripts.iter().any(|script| script.contains("app_launcher")));
    }

    #[test]
    fn keys_need_root_and_a_key() {
        let mut host = MockHost::new();
        let dir = tempfile::tempdir().unwrap();
        assert!(press_keys(&host, "", dir.path()).unwrap_err().to_string().contains("at least one key"));
        assert!(press_keys(&host, "jump", dir.path()).unwrap_err().to_string().contains("unknown key"));
        host.root = false;
        assert!(press_keys(&host, "up", dir.path()).unwrap_err().to_string().contains("need root"));
        assert!(host.scripts.borrow().is_empty());
    }

    #[test]
    fn no_dump_gives_no_screenshot() {
        let mut host = MockHost::new();
        host.dump_ok = false;
        let dir = tempfile::tempdir().unwrap();
        let local = dir.path().join("p.png");
        assert_eq!(compositor_screenshot(&host, &local).unwrap(), None);
        assert!(host.pulls.borrow().is_empty());
    }
}
