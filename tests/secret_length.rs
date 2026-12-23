//! Operator-set secrets that are too short (security review S21): a session secret, MCP token
//! or webhook secret of fewer than 32 characters stops the start, from every place it can be
//! set (variable, variable naming a file, old variable name, `_file` in the config file). The
//! message names the setting and its variables, the length found and the minimum, and never
//! the secret. The secrets the server makes itself are long enough. No database is needed.

use std::collections::HashMap;
use std::path::Path;
use std::process::Command;

use simmer::config::load::Options;
use simmer::config::{MIN_SECRET_CHARS, load_from};

const BIN: &str = env!("CARGO_BIN_EXE_simmer");
const DB: &str = "postgres://simmer:db-pass-7731@db.example.org/simmer";
/// 31 characters: one short of the minimum. Easy to spot if it ever leaks into a message.
const SHORT: &str = "short-secret-XYZZY-0123456789ab";
/// Exactly 32 characters.
const LONG: &str = "0123456789abcdef0123456789abcdef";

/// (setting name, config key, variable)
const SECRETS: [(&str, &str, &str); 3] = [
    ("SESSION_SECRET", "auth.session_secret", "SIMMER_SESSION_SECRET"),
    ("MCP_TOKEN", "mcp.token", "SIMMER_MCP_TOKEN"),
    ("WEBHOOK_SECRET", "storage.webhook_secret", "SIMMER_WEBHOOK_SECRET"),
];

fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

fn load(dir: &Path, pairs: &[(&str, &str)]) -> anyhow::Result<simmer::config::Loaded> {
    let mut all = vec![("DATABASE_URL", DB)];
    all.extend_from_slice(pairs);
    load_from(&Options { data_dir: Some(dir.to_path_buf()), config: None }, &env(&all))
}

/// The config file `[table] leaf_file = "<file>"` for a config key such as `mcp.token`.
fn config_naming(key: &str, file: &Path) -> String {
    let (table, leaf) = key.rsplit_once('.').unwrap();
    format!("version = 1\n[{table}]\n{leaf}_file = \"{}\"\n", file.display())
}

fn assert_refused(e: &str, key: &str, var: &str, found: usize, from: &str) {
    assert!(e.contains(&format!("{key} is too short: it has {found} characters, and it must have at least 32")), "{e}");
    assert!(e.contains(&format!("{key}_file in the config file")) && e.contains(var) && e.contains(&format!("{var}_FILE")), "names the setting and its variables: {e}");
    assert!(e.contains("openssl rand -hex 32"), "says how to make one: {e}");
    assert!(e.contains(from), "says where it came from ({from}): {e}");
    assert!(!e.contains(SHORT) && !e.contains("XYZZY"), "never the secret: {e}");
}

#[test]
fn the_minimum_is_32() {
    assert_eq!(MIN_SECRET_CHARS, 32);
    assert_eq!(SHORT.chars().count(), 31);
    assert_eq!(LONG.chars().count(), 32);
}

#[test]
fn a_short_secret_in_a_variable_is_refused() {
    for (_, key, var) in SECRETS {
        let dir = tempfile::tempdir().unwrap();
        let e = load(dir.path(), &[(var, SHORT)]).unwrap_err().to_string();
        assert_refused(&e, key, var, 31, &format!("variable {var}"));
    }
}

#[test]
fn a_short_secret_in_a_file_named_by_a_variable_is_refused() {
    for (_, key, var) in SECRETS {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("secret");
        // the line end of the file does not count
        std::fs::write(&file, format!("{SHORT}\n")).unwrap();
        let by_file = format!("{var}_FILE");
        let e = load(dir.path(), &[(&by_file, file.to_str().unwrap())]).unwrap_err().to_string();
        assert_refused(&e, key, var, 31, &format!("variable {by_file}, read from {}", file.display()));
    }
}

#[test]
fn a_short_secret_in_a_file_named_by_the_config_file_is_refused() {
    for (_, key, var) in SECRETS {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("secret");
        std::fs::write(&file, format!("{SHORT}\r\n")).unwrap();
        std::fs::write(dir.path().join("config.toml"), config_naming(key, &file)).unwrap();
        let e = load(dir.path(), &[]).unwrap_err().to_string();
        assert_refused(&e, key, var, 31, &format!("read from {}", file.display()));
    }
}

#[test]
fn a_short_secret_under_the_old_variable_name_is_refused() {
    for (name, key, var) in SECRETS {
        let dir = tempfile::tempdir().unwrap();
        let e = load(dir.path(), &[(name, SHORT)]).unwrap_err().to_string();
        assert_refused(&e, key, var, 31, &format!("old variable name {name}"));
    }
}

#[test]
fn blanks_at_either_end_do_not_count_and_characters_are_counted_not_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let padded = format!("   {SHORT}   ");
    let e = load(dir.path(), &[("SIMMER_MCP_TOKEN", &padded)]).unwrap_err().to_string();
    assert!(e.contains("it has 31 characters"), "{e}");
    // 16 characters of 3 bytes each are 48 bytes, and still too short
    let wide = "é€€€€€€€€€€€€€€€";
    assert!(wide.len() >= 32);
    let e = load(dir.path(), &[("SIMMER_SESSION_SECRET", wide)]).unwrap_err().to_string();
    assert!(e.contains(&format!("it has {} characters", wide.chars().count())), "{e}");
}

#[test]
fn thirty_two_characters_are_accepted_from_every_source() {
    for (name, key, var) in SECRETS {
        let dir = tempfile::tempdir().unwrap();
        let l = load(dir.path(), &[(var, LONG)]).unwrap_or_else(|e| panic!("{var}: {e}"));
        assert_eq!(l.resolved.get(name).as_deref(), Some(LONG));

        let file = dir.path().join("secret");
        std::fs::write(&file, format!("{LONG}\n")).unwrap();
        let by_file = format!("{var}_FILE");
        load(dir.path(), &[(&by_file, file.to_str().unwrap())]).unwrap_or_else(|e| panic!("{by_file}: {e}"));

        std::fs::write(dir.path().join("config.toml"), config_naming(key, &file)).unwrap();
        let l = load(dir.path(), &[]).unwrap_or_else(|e| panic!("{key}_file: {e}"));
        assert_eq!(l.resolved.get(name).as_deref(), Some(LONG));
    }
}

#[test]
fn nothing_set_loads_and_the_secrets_the_server_makes_are_long_enough() {
    let dir = tempfile::tempdir().unwrap();
    let l = load(dir.path(), &[]).unwrap();
    assert!(l.config.session_secret.is_none() && l.config.mcp_token.is_none() && l.config.webhook_secret.is_none());

    let session = simmer::auth::ensure_session_secret(dir.path()).unwrap();
    assert!(session.chars().count() >= MIN_SECRET_CHARS, "{} characters", session.len());

    let mut cfg = simmer::config::Config::for_tests(DB);
    cfg.data_dir = dir.path().to_path_buf();
    cfg.mcp_token = None;
    let store = simmer::mcp_token::McpTokenStore::open(&cfg);
    let token = store.generate(false).unwrap();
    assert!(token.chars().count() >= MIN_SECRET_CHARS, "{} characters", token.len());

    // the files they are kept in are not settings: the next load does not check them, and passes
    let l = load(dir.path(), &[]).unwrap();
    assert!(l.config.session_secret.is_none());
}

fn run(dir: &Path, args: &[&str], pairs: &[(&str, &str)]) -> (i32, String) {
    let mut c = Command::new(BIN);
    c.env_clear().env("PATH", std::env::var("PATH").unwrap_or_default()).env("HOME", dir).env("DATABASE_URL", DB);
    for (k, v) in pairs {
        c.env(k, v);
    }
    let out = c.args(["--data-dir", dir.to_str().unwrap()]).args(args).output().unwrap();
    (out.status.code().unwrap_or(-1), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
}

#[test]
fn serve_does_not_start_and_check_config_reports_it() {
    let dir = tempfile::tempdir().unwrap();
    let (code, out) = run(dir.path(), &["serve"], &[("SIMMER_WEBHOOK_SECRET", SHORT), ("SIMMER_BIND", "127.0.0.1:0")]);
    assert_ne!(code, 0, "{out}");
    assert!(out.contains("storage.webhook_secret is too short: it has 31 characters"), "{out}");
    assert!(!out.contains(SHORT), "{out}");

    let (code, out) = run(dir.path(), &["check-config"], &[("SIMMER_WEBHOOK_SECRET", SHORT)]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("The settings are NOT valid") && out.contains("storage.webhook_secret is too short"), "{out}");
    assert!(!out.contains(SHORT), "{out}");

    let (code, out) = run(dir.path(), &["check-config"], &[("SIMMER_WEBHOOK_SECRET", LONG)]);
    assert_eq!(code, 0, "{out}");
}

#[test]
fn the_settings_api_cannot_save_these_secrets() {
    use simmer::setup::change::{ChangeBody, Phase, parse};
    for (_, key, _) in SECRETS {
        let body: ChangeBody = serde_json::from_value(serde_json::json!({ "secrets": { key: SHORT } })).unwrap();
        let e = parse(&body, Phase::Running).unwrap_err();
        assert_eq!(e.status, axum::http::StatusCode::CONFLICT, "{key}");
        let e = parse(&body, Phase::Setup).unwrap_err();
        assert_eq!(e.status, axum::http::StatusCode::CONFLICT, "{key}");
    }
}
