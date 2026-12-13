//! Where settings come from: for every setting in [`super::settings::SETTINGS`], the first of
//!
//! 1. a command-line flag (`--data-dir` and `--config` only),
//! 2. the environment variable `SIMMER_<NAME>` (a secret also as `SIMMER_<NAME>_FILE`),
//! 3. the old variable name `<NAME>` from before the prefix (this release only, with a warning;
//!    an old name that contradicts the new one is an error),
//! 4. the config file (`<data directory>/config.toml` unless named otherwise),
//! 5. the default.
//!
//! An empty value counts as unset everywhere. Nothing here opens the database, the repository,
//! LDAP or the AI endpoint; the only files read are the config file and the files that hold
//! secrets.

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};

use super::settings::{self, CONFIG_VERSION, DATA_DIR_PLACEHOLDER, ENV_PREFIX, Kind, Legacy, SETTINGS, Setting, TABLES};

/// What the command line gave.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// `--data-dir`
    pub data_dir: Option<PathBuf>,
    /// `--config`
    pub config: Option<PathBuf>,
}

/// Where the value of a setting came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Default,
    Flag(&'static str),
    /// The environment variable of this name.
    Env(String),
    /// The variable name from before the `SIMMER_` prefix.
    OldEnv(String),
    /// The config file at this path.
    File(PathBuf),
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Source::Default => write!(f, "default"),
            Source::Flag(flag) => write!(f, "flag {flag}"),
            Source::Env(v) => write!(f, "variable {v}"),
            Source::OldEnv(v) => write!(f, "old variable name {v}"),
            Source::File(p) => write!(f, "file {}", p.display()),
        }
    }
}

/// One setting with its effective value.
#[derive(Debug, Clone)]
pub struct Entry {
    pub setting: &'static Setting,
    /// `None`: unset.
    pub value: Option<String>,
    pub source: Source,
    /// For a secret that was read from a file: that file.
    pub secret_file: Option<PathBuf>,
}

/// Every setting resolved to a value and a source, before the values are parsed.
#[derive(Debug, Clone)]
pub struct Resolved {
    pub data_dir: PathBuf,
    pub config_path: PathBuf,
    /// Whether the config file exists (it is optional at its default place).
    pub config_found: bool,
    pub entries: Vec<Entry>,
    /// Old variable names in use, and `SIMMER_` variables that are not settings.
    pub warnings: Vec<String>,
}

impl Resolved {
    /// The value of the setting with this name (the variable name without the prefix).
    pub fn get(&self, name: &str) -> Option<String> {
        self.entries.iter().find(|e| e.setting.name == name).and_then(|e| e.value.clone())
    }

    pub fn entry(&self, name: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.setting.name == name)
    }

    /// The table `check-config` prints: every setting, its value and where it came from.
    /// A secret is shown as set or not set, never its value or its length.
    pub fn report(&self) -> String {
        let mut out = String::new();
        let found = if self.config_found { "found" } else { "not found; the file is optional" };
        out.push_str(&format!("config file: {} ({found})\n", self.config_path.display()));
        for (table, title) in TABLES {
            let rows: Vec<&Entry> = self.entries.iter().filter(|e| e.setting.table() == *table).collect();
            if rows.is_empty() {
                continue;
            }
            out.push('\n');
            if table.is_empty() {
                out.push_str(&format!("# {title}\n"));
            } else {
                out.push_str(&format!("[{table}]  # {title}\n"));
            }
            for e in rows {
                let key = if e.setting.key.is_empty() { "(config file)" } else { e.setting.key };
                let value = match (&e.value, e.setting.secret) {
                    (None, _) => "(not set)".to_string(),
                    (Some(_), true) => "(set, hidden)".to_string(),
                    (Some(v), false) => v.clone(),
                };
                let mut source = e.source.to_string();
                if let Some(p) = &e.secret_file {
                    source.push_str(&format!(", read from {}", p.display()));
                }
                out.push_str(&format!("{key:<34} = {value:<40}  <- {source}\n"));
            }
        }
        out
    }
}

/// The environment of this process as a map (variables that are not UTF-8 are left out).
pub fn process_env() -> HashMap<String, String> {
    std::env::vars_os().filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?))).collect()
}

fn env_get(env: &HashMap<String, String>, name: &str) -> Option<String> {
    env.get(name).filter(|v| !v.trim().is_empty()).cloned()
}

/// The data directory of a start with nothing configured: `$XDG_DATA_HOME/simmer`, else
/// `$HOME/.local/share/simmer`, else `simmer-data` in the working directory.
pub fn default_data_dir(env: &HashMap<String, String>) -> PathBuf {
    let abs = |name: &str| env_get(env, name).map(PathBuf::from).filter(|p| p.is_absolute());
    if let Some(x) = abs("XDG_DATA_HOME") {
        return x.join("simmer");
    }
    if let Some(h) = abs("HOME") {
        return h.join(".local/share/simmer");
    }
    absolute(Path::new("simmer-data"))
}

fn absolute(p: &Path) -> PathBuf {
    std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf())
}

/// What the config file holds, by setting name.
#[derive(Debug, Default, Clone)]
pub struct FileValues {
    pub values: HashMap<&'static str, String>,
    /// `<key>_file` entries of secrets.
    pub secret_files: HashMap<&'static str, PathBuf>,
}

fn is_table(key: &str) -> bool {
    TABLES.iter().any(|(t, _)| !t.is_empty() && (*t == key || t.starts_with(&format!("{key}."))))
}

fn keys_of(table: &str) -> String {
    let mut keys: Vec<String> = vec![];
    for s in SETTINGS.iter().filter(|s| !s.key.is_empty() && s.table() == table) {
        keys.push(if s.secret { format!("{}_file", s.leaf()) } else { s.leaf().to_string() });
    }
    if table.is_empty() {
        keys.insert(0, "version".into());
    }
    keys.join(", ")
}

/// A value of the file as the text form the rest of the loader works with.
fn file_value(s: &Setting, v: &toml::Value) -> Result<String, String> {
    let strings = |sep: &str, forbidden: &[char]| -> Result<String, String> {
        let toml::Value::Array(items) = v else {
            return Err(format!("must be a list of strings, for example [\"a\", \"b\"] (found {})", v.type_str()));
        };
        let mut out = vec![];
        for item in items {
            let toml::Value::String(item) = item else {
                return Err(format!("must be a list of strings (found {} in the list)", item.type_str()));
            };
            let item = item.trim();
            if item.is_empty() || item.contains(forbidden) {
                return Err(format!("has the entry {item:?}, which is empty or contains a separator character"));
            }
            out.push(item.to_string());
        }
        Ok(out.join(sep))
    };
    match (s.kind, v) {
        (Kind::Text | Kind::Path, toml::Value::String(x)) => Ok(x.clone()),
        (Kind::Text | Kind::Path, _) => Err(format!("must be a string in quotes (found {})", v.type_str())),
        (Kind::Int, toml::Value::Integer(i)) if *i >= 0 => Ok(i.to_string()),
        (Kind::Int, toml::Value::Integer(_)) => Err("must not be negative".into()),
        (Kind::Int, _) => Err(format!("must be a whole number without quotes (found {})", v.type_str())),
        (Kind::Bool, toml::Value::Boolean(b)) => Ok(b.to_string()),
        (Kind::Bool, _) => Err(format!("must be true or false without quotes (found {})", v.type_str())),
        (Kind::List, _) => strings(",", &[',', ' ', '\n']),
        (Kind::PathList, _) => strings(":", &[':']),
    }
}

fn walk(prefix: &str, table: &toml::Table, path: &Path, out: &mut FileValues) -> anyhow::Result<()> {
    let file = path.display();
    for (k, v) in table {
        let key = if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") };
        if prefix.is_empty() && k == "version" {
            continue;
        }
        if let Some(s) = settings::by_key(&key) {
            if s.secret {
                anyhow::bail!(
                    "{file}: {key} is a secret and may not be written into the config file. Put the value into a file only the \
                     server can read and name that file with {key}_file (or set the variable {})",
                    s.env_file()
                );
            }
            let text = file_value(s, v).map_err(|e| anyhow::anyhow!("{file}: {key} {e}"))?;
            out.values.insert(s.name, text);
            continue;
        }
        if let Some(s) = key.strip_suffix("_file").and_then(settings::by_key).filter(|s| s.secret) {
            let toml::Value::String(p) = v else {
                anyhow::bail!("{file}: {key} must be a path in quotes (found {})", v.type_str());
            };
            if !p.trim().is_empty() {
                out.secret_files.insert(s.name, PathBuf::from(p));
            }
            continue;
        }
        match v {
            toml::Value::Table(t) if is_table(&key) => walk(&key, t, path, out)?,
            toml::Value::Table(_) => {
                let known: Vec<String> = TABLES.iter().filter(|(t, _)| !t.is_empty()).map(|(t, _)| format!("[{t}]")).collect();
                anyhow::bail!("{file}: unknown table [{key}]. The tables are: {}", known.join(", "));
            }
            _ if is_table(&key) => anyhow::bail!("{file}: {key} is a table; write it as [{key}] followed by its settings"),
            _ => {
                let place = if prefix.is_empty() { "at the top level".to_string() } else { format!("in [{prefix}]") };
                anyhow::bail!("{file}: unknown setting {key:?}. The settings {place} are: {}", keys_of(prefix));
            }
        }
    }
    Ok(())
}

/// Read and check the config file. `Ok(None)`: there is no file at `path`.
pub fn read_file(path: &Path) -> anyhow::Result<Option<FileValues>> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => anyhow::bail!("cannot read the config file {}: {e}", path.display()),
    };
    parse_file(&text, path).map(Some)
}

/// Check the text of a config file; `path` is where it is (or will be), for the messages.
fn parse_file(text: &str, path: &Path) -> anyhow::Result<FileValues> {
    let file = path.display();
    let table: toml::Table = text.parse().map_err(|e: toml::de::Error| anyhow::anyhow!("{file} is not valid TOML: {}", e.to_string().trim_end()))?;
    match table.get("version") {
        Some(toml::Value::Integer(v)) if *v == CONFIG_VERSION => {}
        Some(toml::Value::Integer(v)) => {
            anyhow::bail!("{file}: version = {v} is not a config file version this build of Simmer reads (it reads version = {CONFIG_VERSION})")
        }
        Some(_) => anyhow::bail!("{file}: version must be the number {CONFIG_VERSION}"),
        None => anyhow::bail!("{file}: the line `version = {CONFIG_VERSION}` is missing (it must be at the top, before the first table)"),
    }
    let mut out = FileValues::default();
    walk("", &table, path, &mut out)?;
    Ok(out)
}

/// The contents of a file that holds a secret, without the line end.
fn read_secret(named_by: &str, path: &Path) -> anyhow::Result<String> {
    let s = std::fs::read_to_string(path).map_err(|e| anyhow::anyhow!("{named_by}={}: cannot read the file ({})", path.display(), e.kind()))?;
    let s = s.trim_end_matches(['\n', '\r']);
    if s.trim().is_empty() {
        anyhow::bail!("{named_by}={} is empty", path.display());
    }
    Ok(s.to_string())
}

/// `used` (a variable with the prefix) is set. If the old name is set as well and says
/// something else, refuse: the two usually come from different places (a unit file and an
/// env file, say) and which of them was meant cannot be known. Picking one silently could, for
/// example, open a listening address that the other one had closed.
fn conflict_with_old_name(s: &Setting, used: &str, env: &HashMap<String, String>) -> anyhow::Result<()> {
    let old_names = [s.name.to_string(), format!("{}_FILE", s.name)];
    let old_names = if s.secret { &old_names[..] } else { &old_names[..1] };
    for old in old_names {
        let Some(old_value) = env_get(env, old) else { continue };
        // the same kind of variable (a value, or a file name) with the same content is harmless
        let same = used.strip_prefix(ENV_PREFIX) == Some(old.as_str()) && env_get(env, used).as_deref().map(str::trim) == Some(old_value.trim());
        if !same {
            anyhow::bail!(
                "{used} and the old variable name {old} are both set, and not to the same thing. Old names are read only when the new one is unset, \
                 so {old} would be ignored: remove it, or rename it to {ENV_PREFIX}{old} in the place that should win"
            );
        }
    }
    Ok(())
}

pub(crate) fn default_of(s: &Setting, data_dir: &Path) -> Option<String> {
    if s.name == "MCP_STDIO_ACTOR" {
        return Some(super::default_stdio_actor());
    }
    if s.default.is_empty() {
        return None;
    }
    if s.default.contains(DATA_DIR_PLACEHOLDER) {
        return Some(s.default.replace(DATA_DIR_PLACEHOLDER, &data_dir.to_string_lossy()));
    }
    // a default in other angle brackets is worked out by whoever uses the setting
    (!s.default.starts_with('<')).then(|| s.default.to_string())
}

/// A config file that is not written yet: its text, and the values of the secrets it names
/// (their files do not exist yet either). The setup screen and the settings API check a
/// change with it before anything is written.
pub struct Candidate<'a> {
    pub text: &'a str,
    /// By setting name; used in place of reading the secret's file.
    pub secrets: &'a HashMap<&'static str, String>,
}

/// Resolve every setting from the flags, `env` and the config file.
pub fn resolve(opts: &Options, env: &HashMap<String, String>) -> anyhow::Result<Resolved> {
    resolve_with(opts, env, None)
}

/// [`resolve`] as it would come out if the config file held `candidate`. Everything else (the
/// flags, the variables, the checks, the messages) is the same, so what passes here loads.
pub fn resolve_candidate(opts: &Options, env: &HashMap<String, String>, candidate: &Candidate<'_>) -> anyhow::Result<Resolved> {
    resolve_with(opts, env, Some(candidate))
}

fn resolve_with(opts: &Options, env: &HashMap<String, String>, candidate: Option<&Candidate<'_>>) -> anyhow::Result<Resolved> {
    let mut warnings = vec![];

    // The data directory locates the config file, and the config file may name the data
    // directory (useful with --config); a flag or a variable wins over the file as always.
    let data_dir_setting = settings::by_name("DATA_DIR").expect("DATA_DIR is a setting");
    let config_setting = settings::by_name("CONFIG").expect("CONFIG is a setting");
    let given_data_dir = match (&opts.data_dir, env_get(env, &data_dir_setting.env())) {
        (Some(p), _) => Some((absolute(p), Source::Flag("--data-dir"))),
        (None, Some(v)) => Some((absolute(Path::new(&v)), Source::Env(data_dir_setting.env()))),
        (None, None) => None,
    };
    let fallback_data_dir = default_data_dir(env);
    let first_data_dir = given_data_dir.as_ref().map(|(p, _)| p.clone()).unwrap_or_else(|| fallback_data_dir.clone());
    let (config_path, config_source) = match (&opts.config, env_get(env, &config_setting.env())) {
        (Some(p), _) => (absolute(p), Source::Flag("--config")),
        (None, Some(v)) => (absolute(Path::new(&v)), Source::Env(config_setting.env())),
        (None, None) => (first_data_dir.join("config.toml"), Source::Default),
    };
    let file = match candidate {
        Some(c) => Some(parse_file(c.text, &config_path)?),
        None => read_file(&config_path)?,
    };
    if file.is_none() && config_source != Source::Default {
        anyhow::bail!("the config file {} ({config_source}) does not exist", config_path.display());
    }
    let config_found = file.is_some();
    let file = file.unwrap_or_default();
    let (data_dir, data_dir_source) = match (given_data_dir, file.values.get("DATA_DIR")) {
        (Some(given), _) => given,
        (None, Some(v)) => (absolute(Path::new(v)), Source::File(config_path.clone())),
        (None, None) => (fallback_data_dir, Source::Default),
    };

    let mut entries = Vec::with_capacity(SETTINGS.len());
    for s in SETTINGS {
        if s.name == "DATA_DIR" {
            entries.push(Entry { setting: s, value: Some(data_dir.to_string_lossy().into_owned()), source: data_dir_source.clone(), secret_file: None });
            continue;
        }
        if s.name == "CONFIG" {
            entries.push(Entry { setting: s, value: Some(config_path.to_string_lossy().into_owned()), source: config_source.clone(), secret_file: None });
            continue;
        }
        let mut entry = Entry { setting: s, value: None, source: Source::Default, secret_file: None };
        // (variable, variable naming a file, source of either)
        let mut names: Vec<(String, String, bool)> = vec![(s.env(), s.env_file(), false)];
        if s.legacy != Legacy::None {
            names.push((s.name.to_string(), format!("{}_FILE", s.name), s.legacy == Legacy::Warn));
        }
        let mut found = false;
        for (direct, by_file, old) in names {
            let source = |name: &str| if old { Source::OldEnv(name.to_string()) } else { Source::Env(name.to_string()) };
            if s.file_only && env_get(env, &direct).is_some() {
                anyhow::bail!(
                    "{direct} is not read: this secret is given in a file only. Put it into a file only the server can read and name that file with {by_file}"
                );
            }
            let used = if let Some(v) = env_get(env, &direct) {
                entry.value = Some(v);
                entry.source = source(&direct);
                Some(direct)
            } else if let Some(p) = env_get(env, &by_file).filter(|_| s.secret) {
                if !old && s.legacy == Legacy::Warn {
                    conflict_with_old_name(s, &by_file, env)?;
                }
                let p = PathBuf::from(p.trim());
                entry.value = Some(read_secret(&by_file, &p)?);
                entry.source = source(&by_file);
                entry.secret_file = Some(p);
                Some(by_file)
            } else {
                None
            };
            if let Some(used) = used {
                if old {
                    warnings.push(format!("{used} is an old variable name. It still works in this release only: rename it to {ENV_PREFIX}{used}"));
                } else if s.legacy == Legacy::Warn {
                    conflict_with_old_name(s, &used, env)?;
                }
                found = true;
                break;
            }
        }
        if !found {
            if let Some(v) = file.values.get(s.name).filter(|v| !v.trim().is_empty()) {
                entry.value = Some(v.clone());
                entry.source = Source::File(config_path.clone());
            } else if let Some(p) = file.secret_files.get(s.name) {
                entry.value = Some(match candidate.and_then(|c| c.secrets.get(s.name)) {
                    Some(v) => v.clone(),
                    None => read_secret(&format!("{}_file", s.key), p)?,
                });
                entry.source = Source::File(config_path.clone());
                entry.secret_file = Some(p.clone());
            } else {
                entry.value = default_of(s, &data_dir);
            }
        }
        entries.push(entry);
    }

    let mut unknown: Vec<&String> = env
        .keys()
        .filter(|k| k.starts_with(ENV_PREFIX) && !settings::OTHER_PREFIXED_VARS.contains(&k.as_str()))
        .filter(|k| !SETTINGS.iter().any(|s| **k == s.env() || (s.secret && **k == s.env_file())))
        .collect();
    unknown.sort();
    for k in unknown {
        warnings.push(format!("{k} is not a setting and is ignored (the settings are listed in docs/SETTINGS.md)"));
    }

    Ok(Resolved { data_dir, config_path, config_found, entries, warnings })
}
