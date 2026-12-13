//! Writing the config file and the files that hold secrets: what the setup screen and the
//! settings page do (docs/SETUP_API.md). The file is written whole, from the settings table,
//! so it stays tidy and a diff between two versions shows only what changed:
//!
//! * a header comment, then `version = 1`;
//! * only the settings whose value differs from the default, in the order of the settings
//!   table, each table (`[server]`, `[access]`, ...) once;
//! * a secret as `<key>_file`, naming a file in `<data directory>/secrets/` (mode 600 in a
//!   directory of mode 700). The secret itself is never in the config file.
//!
//! Comments a person added to the file are not kept. Every file is written beside its
//! target and renamed over it, so a reader never sees half a file.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use super::load::{self, FileValues};
use super::settings::{CONFIG_VERSION, Kind, SETTINGS, Setting, TABLES};

/// The directory of the secrets the server keeps itself.
pub fn secrets_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("secrets")
}

/// The file a secret typed into the screen is kept in.
pub fn secret_path(data_dir: &Path, s: &Setting) -> PathBuf {
    let name = match s.name {
        "DATABASE_URL" => "database-url".to_string(),
        "LLM_API_KEY" => "ai-api-key".to_string(),
        "IMAGE_GEN_API_KEY" => "picture-api-key".to_string(),
        "LDAP_BIND_PASSWORD" => "ldap-bind-password".to_string(),
        "WEBHOOK_SECRET" => "webhook-secret".to_string(),
        "SESSION_SECRET" => "session-secret".to_string(),
        "MCP_TOKEN" => "mcp-token".to_string(),
        "SHOPPING_DESTINATION_SECRET" => "shopping-destination".to_string(),
        _ => s.key.replace(['.', '_'], "-"),
    };
    secrets_dir(data_dir).join(name)
}

fn toml_string(s: &str) -> String {
    toml::Value::String(s.to_string()).to_string()
}

/// The text form of a setting (what a variable would hold) as a TOML value.
pub fn toml_value(s: &Setting, text: &str) -> String {
    let list = |sep: &[char]| format!("[{}]", text.split(sep).map(str::trim).filter(|x| !x.is_empty()).map(toml_string).collect::<Vec<_>>().join(", "));
    match s.kind {
        Kind::Text | Kind::Path => toml_string(text),
        Kind::Int => text.trim().to_string(),
        Kind::Bool => match text.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => "true".to_string(),
            _ => "false".to_string(),
        },
        Kind::List => list(&[',', ' ', '\n']),
        Kind::PathList => list(&[':']),
    }
}

/// Two text forms of one setting say the same thing.
fn same_value(s: &Setting, a: &str, b: &str) -> bool {
    toml_value(s, a) == toml_value(s, b)
}

/// Does the file need this line, or is it what the server would use anyway?
fn is_default(s: &Setting, text: &str, values: &FileValues, data_dir: &Path) -> bool {
    if s.name == "DATA_DIR" {
        return false;
    }
    // an access group's default is its level in the preset
    if let Some(group) = crate::access::Group::ALL.into_iter().find(|g| g.setting() == s.name) {
        let preset = values.values.get("ACCESS_PRESET").and_then(|p| crate::access::Preset::parse(p)).unwrap_or(crate::access::Preset::Shared);
        return crate::access::Level::parse(text).is_some_and(|l| l == preset.level(group));
    }
    match load::default_of(s, data_dir) {
        Some(d) => same_value(s, text, &d),
        None => text.trim().is_empty(),
    }
}

/// The config file for these values.
pub fn render(values: &FileValues, data_dir: &Path) -> String {
    let mut o = String::new();
    o.push_str(
        "# Simmer config file. Written by the setup screen and the settings page; it can be edited\n\
         # by hand too (comments are not kept when the server writes it again). Only what differs\n\
         # from the defaults is here: docs/SETTINGS.md lists every setting. An environment variable\n\
         # (SIMMER_ and the name in capitals) wins over this file. Secrets are not written here: a\n\
         # key ending in _file names a file that holds one. Check the file with `simmer check-config`.\n\
         # To run the first-time setup again, remove this file and restart the server.\n\n",
    );
    o.push_str(&format!("version = {CONFIG_VERSION}\n"));
    // table -> lines
    let mut by_table: BTreeMap<&'static str, Vec<String>> = BTreeMap::new();
    for s in SETTINGS.iter().filter(|s| !s.key.is_empty()) {
        if s.secret {
            if let Some(p) = values.secret_files.get(s.name) {
                by_table.entry(s.table()).or_default().push(format!("{}_file = {}\n", s.leaf(), toml_string(&p.to_string_lossy())));
            }
            continue;
        }
        let Some(text) = values.values.get(s.name) else { continue };
        if text.trim().is_empty() || is_default(s, text, values, data_dir) {
            continue;
        }
        by_table.entry(s.table()).or_default().push(format!("{} = {}\n", s.leaf(), toml_value(s, text)));
    }
    for (table, _) in TABLES {
        let Some(lines) = by_table.get(table) else { continue };
        if !table.is_empty() {
            o.push_str(&format!("\n[{table}]\n"));
        }
        for l in lines {
            o.push_str(l);
        }
    }
    o
}

/// Write `text` to `path` so that a reader sees the old file or the new one, never a part:
/// a new file beside it (mode `mode`), synced, then renamed over it.
pub fn write_atomic(path: &Path, text: &str, mode: u32) -> std::io::Result<()> {
    let dir = path.parent().ok_or_else(|| std::io::Error::other("the file has no directory"))?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(mode);
    }
    let written = (|| {
        let mut f = options.open(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)?;
        // the rename itself must survive a power cut
        if let Ok(d) = std::fs::File::open(dir) {
            let _ = d.sync_all();
        }
        Ok(())
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

/// Write a secret to `path` (mode 600), creating its directory (mode 700) when needed.
pub fn write_secret(path: &Path, value: &str) -> std::io::Result<()> {
    let dir = path.parent().ok_or_else(|| std::io::Error::other("the secret file has no directory"))?;
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)?;
    write_atomic(path, &format!("{value}\n"), 0o600)
}

/// Write the config file. A file that exists keeps its mode; a new one gets mode 600 (it
/// holds no secret, but it says who may do what).
pub fn write_config(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).map(|m| m.permissions().mode() & 0o777).unwrap_or(0o600)
    };
    #[cfg(not(unix))]
    let mode = 0o600;
    write_atomic(path, text, mode)
}
