use crate::error::{Error, Result};
use crate::session::{Host, quote as q};
use crate::validate::validate_vconf_key;
use regex::Regex;
use serde::Serialize;
use std::collections::BTreeMap;
use std::sync::OnceLock;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VconfEntry {
    #[serde(rename = "type")]
    pub kind: String,
    pub value: String,
}

/// The shell lines that print one `vconf<TAB>key<TAB>output` line for each key.
pub fn read_lines(keys: &[String]) -> Vec<String> {
    keys.iter().map(|key| format!("printf 'vconf\\t%s\\t%s\\n' {} \"$(vconftool get {} 2>&1)\"", q(key), q(key))).collect()
}

/// Splits the output of `vconftool get` into the value and the type. Without a match, the value is `None` and the type holds the output.
pub fn parse_output(output: &str) -> (Option<String>, String) {
    static VCONF: OnceLock<Regex> = OnceLock::new();
    let pattern = VCONF.get_or_init(|| Regex::new(r"^(\S+), value = (.*) \((\w+)\)$").unwrap());
    match pattern.captures(output) {
        Some(captures) => (Some(captures[2].to_string()), captures[3].to_string()),
        None => (None, output.to_string()),
    }
}

pub fn read_vconf(host: &dyn Host, keys: &[String]) -> Result<BTreeMap<String, (Option<String>, String)>> {
    let output = host.run(&read_lines(keys).join("\n"), 120, true)?;
    let mut values = BTreeMap::new();
    for line in output.lines() {
        let mut parts = line.splitn(3, '\t');
        if parts.next() == Some("vconf") {
            let key = parts.next().unwrap_or("");
            values.insert(key.to_string(), parse_output(parts.next().unwrap_or("")));
        }
    }
    Ok(values)
}

fn normalize_value(kind: &str, value: &str) -> Result<String> {
    match kind {
        "string" => Ok(value.to_string()),
        "int" => value.parse::<i32>().map(|number| number.to_string()).map_err(|_| Error::message(format!("not an int: {value}"))),
        "double" => {
            value.parse::<f64>().map_err(|_| Error::message(format!("not a double: {value}")))?;
            Ok(value.to_string())
        }
        "bool" => match value {
            "1" | "true" | "True" => Ok("1".to_string()),
            "0" | "false" | "False" => Ok("0".to_string()),
            _ => Err(Error::message(format!("not a bool: {value}"))),
        },
        _ => Err(Error::message(format!("not a vconf type: {kind}"))),
    }
}

fn bool_value(value: &str) -> Option<&str> {
    match value {
        "1" | "true" | "True" => Some("1"),
        "0" | "false" | "False" => Some("0"),
        _ => None,
    }
}

fn values_match(kind: &str, wanted: &str, have: &str) -> bool {
    match kind {
        "int" => match (wanted.parse::<i64>(), have.parse::<i64>()) {
            (Ok(wanted), Ok(have)) => wanted == have,
            _ => wanted == have,
        },
        "double" => match (wanted.parse::<f64>(), have.parse::<f64>()) {
            (Ok(wanted), Ok(have)) => wanted == have,
            _ => wanted == have,
        },
        "bool" => bool_value(wanted).is_some() && bool_value(wanted) == bool_value(have),
        _ => wanted == have,
    }
}

pub fn get(host: &dyn Host, keys: &[String]) -> Result<BTreeMap<String, VconfEntry>> {
    if keys.is_empty() {
        return Err(Error::message("vconf get needs at least one key"));
    }
    for key in keys {
        validate_vconf_key(key)?;
    }
    let values = read_vconf(host, keys)?;
    let mut result = BTreeMap::new();
    for key in keys {
        let Some((value, kind)) = values.get(key) else {
            return Err(Error::message(format!("vconf get gave no value for {key}")));
        };
        let Some(value) = value else {
            return Err(Error::message(format!("cannot read vconf key {key}: {kind}")));
        };
        result.insert(key.clone(), VconfEntry { kind: kind.clone(), value: value.clone() });
    }
    Ok(result)
}

pub fn set(host: &dyn Host, kind: &str, pairs: &[String]) -> Result<BTreeMap<String, VconfEntry>> {
    let (pairs, rest) = pairs.as_chunks::<2>();
    if pairs.is_empty() || !rest.is_empty() {
        return Err(Error::message("vconf set needs one or more key and value pairs"));
    }
    let mut wanted = Vec::new();
    for pair in pairs {
        validate_vconf_key(&pair[0])?;
        let value = normalize_value(kind, &pair[1])?;
        wanted.push((pair[0].clone(), value));
    }
    let mut lines = Vec::new();
    for (key, value) in &wanted {
        lines.push(format!("vconftool set -f -t {} {} {}", q(kind), q(key), q(value)));
    }
    host.run(&lines.join(" && "), 120, true)?;
    let keys: Vec<String> = wanted.iter().map(|(key, _)| key.clone()).collect();
    let state = get(host, &keys)?;
    for (key, wanted) in &wanted {
        let value = &state[key].value;
        if !values_match(kind, wanted, value) {
            return Err(Error::message(format!("readback failed for {key}: got {value}, want {wanted}")));
        }
    }
    Ok(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Result;
    use std::cell::RefCell;

    struct MockHost {
        output: String,
        runs: RefCell<Vec<String>>,
    }

    impl Host for MockHost {
        fn run(&self, script: &str, _timeout: u64, _check: bool) -> Result<String> {
            self.runs.borrow_mut().push(script.to_string());
            if script.contains("vconftool get") { Ok(self.output.clone()) } else { Ok(String::new()) }
        }

        fn pull(&self, _remote: &str, _local: &str) -> Result<String> {
            Ok(String::new())
        }

        fn push(&self, _data: &[u8], _remote: &str, _mode: u32) -> Result<()> {
            Ok(())
        }

        fn push_to_sdk_tmp(&self, _data: &[u8], _remote: &str, _mode: u32) -> Result<()> {
            Ok(())
        }

        fn sdb_service(&self, _name: &str, _timeout: u64) -> Result<String> {
            Ok(String::new())
        }

        fn has_root(&self) -> Result<bool> {
            Ok(true)
        }

        fn run_sdk(&self, _command: &str, _timeout: u64) -> Result<()> {
            Ok(())
        }

        fn run_sdk_output(&self, _command: &str, _timeout: u64) -> Result<crate::session::SdkOutput> {
            Ok(crate::session::SdkOutput { output: String::new(), code: 0 })
        }

        fn reachable(&self, _timeout: u64) -> bool {
            true
        }
    }

    #[test]
    fn get_reads_all_keys_in_one_script() {
        let host = MockHost {
            output: "vconf\tdb/a\tdb/a, value = one (string)\nvconf\tdb/b\tdb/b, value = 1 (int)\n".to_string(),
            runs: Default::default(),
        };
        let state = get(&host, &["db/a".to_string(), "db/b".to_string()]).unwrap();
        assert_eq!(state["db/a"].kind, "string");
        assert_eq!(state["db/a"].value, "one");
        assert_eq!(state["db/b"].kind, "int");
        assert_eq!(state["db/b"].value, "1");
        assert_eq!(host.runs.borrow().len(), 1);
    }

    #[test]
    fn set_writes_a_batch_and_reads_it_back() {
        let host = MockHost {
            output: "vconf\tdb/a\tdb/a, value = one (string)\nvconf\tdb/b\tdb/b, value = two (string)\n".to_string(),
            runs: Default::default(),
        };
        let pairs = vec!["db/a".to_string(), "one".to_string(), "db/b".to_string(), "two".to_string()];
        let state = set(&host, "string", &pairs).unwrap();
        assert_eq!(state["db/b"].value, "two");
        let runs = host.runs.borrow();
        assert_eq!(runs.len(), 2);
        assert!(runs[0].contains("vconftool set -f -t string db/a one"), "{runs:?}");
        assert!(runs[0].contains("vconftool set -f -t string db/b two"), "{runs:?}");
    }

    #[test]
    fn set_rejects_bad_input_and_readback_mismatch() {
        let host = MockHost { output: String::new(), runs: Default::default() };
        assert!(set(&host, "string", &["db/a".to_string()]).is_err());
        assert!(set(&host, "int", &["db/a".to_string(), "one".to_string()]).is_err());
        assert!(set(&host, "bool", &["db/a".to_string(), "yes".to_string()]).is_err());
        assert!(set(&host, "string", &["db/a b".to_string(), "x".to_string()]).is_err());
        let host = MockHost { output: "vconf\tdb/a\tdb/a, value = other (string)\n".to_string(), runs: Default::default() };
        let error = set(&host, "string", &["db/a".to_string(), "one".to_string()]).unwrap_err().to_string();
        assert!(error.contains("readback failed"), "{error}");
    }

    #[test]
    fn matches_bool_and_number_spellings() {
        assert!(values_match("bool", "1", "True"));
        assert!(!values_match("bool", "1", "0"));
        assert!(values_match("int", "1", "01"));
        assert!(values_match("double", "1.0", "1"));
    }
}
