//! Configuration file: `~/.config/pingering.conf` (or
//! `$XDG_CONFIG_HOME/pingering.conf`). Generated with every default
//! commented out when missing; parsed as `key = value` lines when present
//! (uncommented lines only — the template ships fully commented). Values
//! override the built-in defaults; argv flags override the file.

use std::fs;
use std::path::PathBuf;

use crate::cli::{Config, Family, IntervalMode};

/// The config file path: `$XDG_CONFIG_HOME/pingering.conf`, else
/// `$HOME/.config/pingering.conf`. None when neither is set.
pub fn path() -> Option<PathBuf> {
    let base = match std::env::var_os("XDG_CONFIG_HOME") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => {
            let home = std::env::var_os("HOME")?;
            PathBuf::from(home).join(".config")
        }
    };
    Some(base.join("pingering.conf"))
}

/// The generated template: every default, commented out.
const TEMPLATE: &str = "\
# pingering configuration
# Generated with every default commented out — uncomment a line to change
# it. Values here are overrides by argv flags. Delete this file to
# regenerate it.

# show the detail line under each graph
# details = true

# show the key-bindings legend row
# legend = false

# show the scale hints
# scale = false

# one line per host: label, bars, detail block
# compact = false

# at most one address per family per name
# single = true

# ping cadence in milliseconds
# interval = 1000

# how hosts share the cadence: burst | sequence | random
# interval-mode = sequence

# bind ping sockets and traceroute to this interface
# interface =

# bar height ramp, low to high (2-16 characters)
# bar-style = ⎽🬞🬦🮈

# comma-separated colors for the ramp levels, low to high
# bar-colors =

# per-element colors: title, bars, details, legend, scale, hop, ip, name,
# errors, message (bars also accepts random)
# color-style = title=green,details=#444444,bars=random,legends=#444444

# address families: v4 | v6 | both
# family = both
";

/// Write the commented template when the file does not exist yet.
pub fn ensure_template(path: &std::path::Path) -> std::io::Result<()> {
    if path.exists() {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(path, TEMPLATE)
}

/// Parse the config file into a [`Config`]: uncommented `key = value` lines
/// only; unknown keys or values are errors with the line number.
pub fn load(path: &std::path::Path) -> Result<Config, String> {
    let raw =
        fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut cfg = Config::default();
    for (lineno, line) in raw.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let bad = || {
            format!(
                "{}:{}: invalid config line '{line}'",
                path.display(),
                lineno + 1
            )
        };
        let Some((key, value)) = line.split_once('=') else {
            return Err(bad());
        };
        let key = key.trim();
        let value = value.trim();
        let err = |msg: String| format!("{}:{}: {msg}", path.display(), lineno + 1);
        match key {
            "details" => cfg.details = parse_bool(value).ok_or_else(|| err(bool_msg()))?,
            "legend" => cfg.legend = parse_bool(value).ok_or_else(|| err(bool_msg()))?,
            "scale" => cfg.scale = parse_bool(value).ok_or_else(|| err(bool_msg()))?,
            "compact" => cfg.compact = parse_bool(value).ok_or_else(|| err(bool_msg()))?,
            "single" => cfg.single = parse_bool(value).ok_or_else(|| err(bool_msg()))?,
            "interval" => {
                cfg.interval_ms = value.parse::<u64>().map_err(|_| {
                    err("--interval must be a number of milliseconds, at least 1".into())
                })?;
                if cfg.interval_ms == 0 {
                    return Err(err("--interval must be at least 1 ms".into()));
                }
            }
            "interval-mode" => {
                cfg.interval_mode = parse_interval_mode(value)
                    .ok_or_else(|| err("expected burst, sequence or random".into()))?;
            }
            "probe" => {
                cfg.probe = match value.to_ascii_lowercase().as_str() {
                    "icmp" => Some(crate::probe::ProbeKind::Icmp),
                    "udp" => Some(crate::probe::ProbeKind::Udp),
                    "tcp" | "syn" => Some(crate::probe::ProbeKind::TcpSyn),
                    _ => return Err(err("expected icmp, udp or tcp".into())),
                }
                .unwrap_or(crate::probe::ProbeKind::Udp);
            }
            "interface" => {
                cfg.interface = (!value.is_empty()).then(|| value.to_string());
            }
            "bar-style" => {
                let chars = value.chars().count();
                if !(2..=16).contains(&chars) {
                    return Err(err("bar-style needs 2-16 ramp characters".into()));
                }
                cfg.bar_style = Some(value.to_string());
            }
            "bar-colors" => {
                cfg.bar_colors = (!value.is_empty()).then(|| value.to_string());
            }
            "color-style" => {
                cfg.color_style = (!value.is_empty()).then(|| value.to_string());
            }
            "family" => {
                cfg.family = parse_family(value)
                    .ok_or_else(|| err("expected v4, ipv4, v6, ipv6 or both".into()))?;
            }
            other => {
                return Err(err(format!(
                    "unknown config key '{other}' (details, legend, scale, compact, single, interval, interval-mode, interface, bar-style, bar-colors, color-style, family)"
                )));
            }
        }
    }
    Ok(cfg)
}

fn bool_msg() -> String {
    "expected true or false".into()
}

fn parse_bool(value: &str) -> Option<bool> {
    match value.to_ascii_lowercase().as_str() {
        "true" | "yes" | "on" | "1" => Some(true),
        "false" | "no" | "off" | "0" => Some(false),
        _ => None,
    }
}

fn parse_interval_mode(value: &str) -> Option<IntervalMode> {
    match value.to_ascii_lowercase().as_str() {
        "burst" => Some(IntervalMode::Burst),
        "sequence" => Some(IntervalMode::Sequence),
        "random" => Some(IntervalMode::Random),
        _ => None,
    }
}

fn parse_family(value: &str) -> Option<Family> {
    match value.to_ascii_lowercase().as_str() {
        "v4" | "ipv4" | "4" => Some(Family::V4),
        "v6" | "ipv6" | "6" => Some(Family::V6),
        "both" | "all" => Some(Family::Both),
        _ => None,
    }
}
