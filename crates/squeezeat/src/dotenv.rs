//! Minimal, dependency-free `.env` loader.
//!
//! SqueezeAT reads all configuration (including API keys) from the process
//! environment. As a convenience for local development, on startup we also load
//! a `.env` file if one is present, so users can keep their keys in a file
//! instead of exporting them by hand every session.
//!
//! # Rules
//! * **Real environment variables always win.** A key already present in the
//!   process environment is never overwritten by the file.
//! * Values are **never logged or printed** — this loader only sets variables.
//! * Supports `KEY=VALUE` lines, `#` comments, blank lines, an optional
//!   leading `export `, and single/double quoted values.
//!
//! This is deliberately small; it is not a full dotenv implementation (no
//! variable interpolation), which keeps the dependency surface at zero.

use std::path::Path;

/// Search order for a `.env` file: the current working directory first, then
/// `$HOME/.squeezeat/.env`. The first file found is loaded; later files are not
/// consulted (so a project-local `.env` takes precedence over the global one).
pub fn load_default() {
    let mut candidates: Vec<std::path::PathBuf> = vec![std::path::PathBuf::from(".env")];
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() {
            candidates.push(Path::new(&home).join(".squeezeat").join(".env"));
        }
    }
    for path in candidates {
        if path.is_file() {
            load_file(&path);
            return;
        }
    }
}

/// Load a specific `.env` file, setting any variables not already present.
fn load_file(path: &Path) {
    let Ok(contents) = std::fs::read_to_string(path) else {
        return; // unreadable file: silently skip (never fatal)
    };
    for raw in contents.lines() {
        if let Some((key, value)) = parse_line(raw) {
            // SAFETY-of-intent: shell environment takes precedence.
            if std::env::var_os(&key).is_none() {
                // SAFETY: single-threaded startup, before the runtime spawns
                // any tasks that read the environment concurrently.
                unsafe {
                    std::env::set_var(&key, &value);
                }
            }
        }
    }
}

/// Parse a single `.env` line into `(key, value)`, or `None` for blanks,
/// comments and malformed lines.
fn parse_line(raw: &str) -> Option<(String, String)> {
    let line = raw.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    // Optional `export ` prefix (common when a file doubles as a shell script).
    let line = line.strip_prefix("export ").map(str::trim).unwrap_or(line);

    let (key, value) = line.split_once('=')?;
    let key = key.trim();
    if key.is_empty() {
        return None;
    }
    let value = unquote(value.trim());
    Some((key.to_string(), value))
}

/// Strip a single matching pair of surrounding single or double quotes.
fn unquote(v: &str) -> String {
    let bytes = v.as_bytes();
    if v.len() >= 2 {
        let first = bytes[0];
        let last = bytes[v.len() - 1];
        if (first == b'"' && last == b'"') || (first == b'\'' && last == b'\'') {
            return v[1..v.len() - 1].to_string();
        }
    }
    v.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_basic_pairs() {
        assert_eq!(
            parse_line("OPENAI_API_KEY=sk-123"),
            Some(("OPENAI_API_KEY".into(), "sk-123".into()))
        );
    }

    #[test]
    fn ignores_comments_and_blanks() {
        assert_eq!(parse_line(""), None);
        assert_eq!(parse_line("   "), None);
        assert_eq!(parse_line("# a comment"), None);
    }

    #[test]
    fn handles_export_prefix_and_quotes() {
        assert_eq!(
            parse_line("export ANTHROPIC_API_KEY=\"sk-ant-xyz\""),
            Some(("ANTHROPIC_API_KEY".into(), "sk-ant-xyz".into()))
        );
        assert_eq!(
            parse_line("KEY='single quoted'"),
            Some(("KEY".into(), "single quoted".into()))
        );
    }

    #[test]
    fn rejects_lines_without_key() {
        assert_eq!(parse_line("=value"), None);
        assert_eq!(parse_line("noequalshere"), None);
    }
}
