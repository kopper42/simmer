//! Provider presets for hosted AI models (docs/MCP.md#provider-presets).
//!
//! A preset only fills in the AI settings on the settings screens: the address of the
//! endpoint, where to get a key, and model names to suggest. The settings themselves stay a
//! plain address, key and model, so nothing is stored about the preset that was picked.
//!
//! The list is compiled into the program ([`builtins`]). The optional file
//! `<data_dir>/ai-providers.toml` changes it: an entry with the `id` of a built-in replaces
//! it in its place, `hidden = true` removes it, and a new `id` is added at the end. A file
//! that cannot be read or is not valid is never fatal: it is logged, the built-in list is
//! used, and the reason is shown on the settings screen.
//!
//! A preset can name a key check: a path below its address that answers 2xx only with a
//! valid key ([`Provider::key_check_path`]). The endpoint tests of the settings screens ask it,
//! because a provider can list its models without a key, so a list that answers proves
//! nothing about the key ([`key_check_for`]).
//!
//! A preset can carry quirks: request fields its provider refuses. The AI client
//! ([`crate::llm`]) matches each endpoint address to a preset ([`quirks_for`]) and leaves
//! those fields out. The client reads the file when it is built: at start, and when a
//! setting of the text model changes.
//!
//! A preset that makes pictures can also carry picture quirks: fields of the picture request
//! its provider refuses ([`PictureQuirks`]). They are kept apart from the text quirks, because a
//! provider can refuse a field in one request and take it in the other (OpenAI's picture models
//! refuse `response_format`, its chat endpoint takes it). The picture client
//! ([`crate::imagegen`]) matches its address to a preset ([`picture_quirks_for`]) and leaves
//! those fields out from the first request on.

use std::io::Read;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

/// The name of the override file in the data directory.
pub const FILE_NAME: &str = "ai-providers.toml";
/// The largest override file read.
pub const MAX_FILE_BYTES: u64 = 256 * 1024;
/// The most entries the override file may have.
pub const MAX_ENTRIES: usize = 100;

/// The most headers a preset may add to the request for the list of models.
pub const MAX_HEADERS: usize = 8;
/// Headers a preset may not set: the key goes in `authorization`, the rest is the HTTP client's.
const RESERVED_HEADERS: &[&str] = &["authorization", "host", "cookie", "content-length", "transfer-encoding", "connection", "proxy-authorization"];

/// Where an OpenAI-compatible endpoint makes pictures, below its address.
pub const PICTURE_PATH: &str = "images/generations";
/// Where an OpenAI-compatible endpoint lists its models, below its address.
pub const MODELS_PATH: &str = "models";

/// One preset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Provider {
    /// Lowercase letters, digits, `-` and `_`.
    pub id: String,
    pub name: String,
    /// The OpenAI-compatible address, without a trailing `/`.
    pub base_url: String,
    pub needs_key: bool,
    /// Where an administrator gets a key.
    pub key_url: Option<String>,
    /// Suggested model names for the text endpoint.
    pub model: Option<String>,
    pub vision_model: Option<String>,
    /// The same address also makes pictures.
    pub pictures: bool,
    pub picture_model: Option<String>,
    /// Where pictures are made, below the address. `None`: [`PICTURE_PATH`], the OpenAI one.
    pub picture_path: Option<String>,
    /// Where the picture models are listed, below the address. `None`: [`MODELS_PATH`].
    pub picture_models_path: Option<String>,
    /// A path below the address that answers 2xx only with a valid key (OpenRouter: `key`).
    /// `None`: the key cannot be checked without making something.
    pub key_check_path: Option<String>,
    /// Headers sent with the request for the list of models, besides the key (Anthropic lists
    /// its models only with `anthropic-version`). Names in lowercase.
    pub models_headers: Vec<(String, String)>,
    pub quirks: Quirks,
    /// Fields of the picture request the provider refuses; only used when `pictures` is set.
    pub picture_quirks: PictureQuirks,
}

/// Request fields a provider refuses; the AI client leaves them out.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Quirks {
    /// Leave out `temperature`.
    pub no_temperature: bool,
    /// Leave out `response_format`.
    pub no_response_format: bool,
}

impl Quirks {
    /// The request fields to leave out, in the order of the names.
    pub fn omitted_fields(&self) -> Vec<&'static str> {
        let mut v = vec![];
        if self.no_temperature {
            v.push("temperature");
        }
        if self.no_response_format {
            v.push("response_format");
        }
        v
    }

    /// The quirk names that are set, as the settings API shows them.
    pub fn names(&self) -> Vec<&'static str> {
        let mut v = vec![];
        if self.no_temperature {
            v.push("no_temperature");
        }
        if self.no_response_format {
            v.push("no_response_format");
        }
        v
    }
}

/// Fields of the picture request a provider refuses; the picture client leaves them out. Apart
/// from [`Quirks`], which are about the text requests only.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PictureQuirks {
    /// Leave out `size`.
    pub no_size: bool,
    /// Leave out `response_format`.
    pub no_response_format: bool,
}

impl PictureQuirks {
    /// The request fields to leave out, in the order of the names.
    pub fn omitted_fields(&self) -> Vec<&'static str> {
        let mut v = vec![];
        if self.no_size {
            v.push("size");
        }
        if self.no_response_format {
            v.push("response_format");
        }
        v
    }

    /// The picture quirk names that are set, as the settings API shows them.
    pub fn names(&self) -> Vec<&'static str> {
        let mut v = vec![];
        if self.no_size {
            v.push("no_size");
        }
        if self.no_response_format {
            v.push("no_response_format");
        }
        v
    }
}

impl Provider {
    fn builtin(id: &str, name: &str, base_url: &str, key_url: &str, pictures: bool) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            base_url: base_url.into(),
            needs_key: true,
            key_url: Some(key_url.into()),
            model: None,
            vision_model: None,
            pictures,
            picture_model: None,
            picture_path: None,
            picture_models_path: None,
            key_check_path: None,
            models_headers: vec![],
            quirks: Quirks::default(),
            picture_quirks: PictureQuirks::default(),
        }
    }

    /// A built-in whose models refuse some fields of the text request.
    fn with_quirks(mut self, q: Quirks) -> Self {
        self.quirks = q;
        self
    }

    /// A built-in whose picture models refuse some fields of the picture request.
    fn with_picture_quirks(mut self, q: PictureQuirks) -> Self {
        self.picture_quirks = q;
        self
    }

    /// A built-in whose pictures are not at the OpenAI paths.
    fn with_picture_paths(mut self, path: &str, models_path: &str) -> Self {
        self.picture_path = Some(path.into());
        self.picture_models_path = Some(models_path.into());
        self
    }

    /// A built-in whose key can be checked at `path` below its address.
    fn with_key_check(mut self, path: &str) -> Self {
        self.key_check_path = Some(path.into());
        self
    }

    /// A built-in that lists its models only with a header besides the key.
    fn with_models_header(mut self, name: &str, value: &str) -> Self {
        self.models_headers.push((name.into(), value.into()));
        self
    }

    /// The preset as the settings API shows it.
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "base_url": self.base_url,
            "needs_key": self.needs_key,
            "key_url": self.key_url,
            "model": self.model,
            "vision_model": self.vision_model,
            "pictures": self.pictures,
            "picture_model": self.picture_model,
            "picture_path": self.picture_path,
            "picture_models_path": self.picture_models_path,
            "key_check_path": self.key_check_path,
            "models_headers": self.models_headers.iter().map(|(k, v)| (k.clone(), json!(v))).collect::<serde_json::Map<_, _>>(),
            "quirks": self.quirks.names(),
            "picture_quirks": self.picture_quirks.names(),
        })
    }
}

/// The presets compiled into the program, by name. None has model names (they go stale).
/// Text quirks are set only where the provider was seen to refuse the field: Anthropic's
/// models refuse `temperature` and a `response_format` of `json_object` (tried on 2026-12-25
/// with `claude-sonnet-5-6` and `claude-haiku-5-5`). A key check is set only
/// where it was tried against the provider. Two have a picture quirk, because each was seen to
/// refuse that field: xAI refuses `size` (tried on 2026-12-16), and OpenAI's picture models
/// refuse `response_format` (tried with `gpt-image-2`, and so OpenAI's API reference says).
pub fn builtins() -> Vec<Provider> {
    vec![
        // with only the key the list of models answers 400 "anthropic-version: header is
        // required"; with the header it lists (tried with a real key on 2026-12-25). The chat
        // requests need no such header, but answer 400 to `temperature` ("deprecated for this
        // model") and to `response_format` ("Input should be 'json_schema'")
        Provider::builtin("anthropic", "Anthropic", "https://api.anthropic.com/v1", "https://console.anthropic.com/settings/keys", false)
            .with_models_header("anthropic-version", "2023-06-01")
            .with_quirks(Quirks { no_temperature: true, no_response_format: true }),
        Provider::builtin("google", "Google Gemini", "https://generativelanguage.googleapis.com/v1beta/openai", "https://aistudio.google.com/apikey", true),
        Provider::builtin("mistral", "Mistral", "https://api.mistral.ai/v1", "https://console.mistral.ai/api-keys", false),
        // the gpt-image models always answer in base64 and refuse `response_format`; the older
        // models that needed it are no longer offered
        Provider::builtin("openai", "OpenAI", "https://api.openai.com/v1", "https://platform.openai.com/api-keys", true)
            .with_picture_quirks(PictureQuirks { no_size: false, no_response_format: true }),
        // OpenRouter makes pictures at /images and lists the picture models at /images/models;
        // the request and the answer have the OpenAI shape. Its model lists answer without a
        // key; GET /key answers 200 only with a valid key (tried on 2026-12-12)
        Provider::builtin("openrouter", "OpenRouter", "https://openrouter.ai/api/v1", "https://openrouter.ai/keys", true)
            .with_picture_paths("images", "images/models")
            .with_key_check("key"),
        // grok-imagine-image refuses `size` with a 400 that names no field (tried on 2026-12-16)
        Provider::builtin("xai", "xAI", "https://api.x.ai/v1", "https://console.x.ai", true).with_picture_quirks(PictureQuirks { no_size: true, no_response_format: false }),
    ]
}

/// The list in use and what became of the override file.
#[derive(Debug, Clone)]
pub struct Loaded {
    pub list: Vec<Provider>,
    pub file: PathBuf,
    pub file_found: bool,
    /// Why the file was not used (the built-in list is used instead).
    pub file_error: Option<String>,
}

impl Loaded {
    /// The `ai_providers` value of `GET /api/settings` and `GET /api/setup/state`.
    pub fn to_json(&self) -> Value {
        json!({
            "list": self.list.iter().map(Provider::to_json).collect::<Vec<_>>(),
            "file": self.file.display().to_string(),
            "file_found": self.file_found,
            "file_error": self.file_error,
        })
    }
}

/// The presets of a data directory: the built-in list changed by `<data_dir>/ai-providers.toml`.
/// A missing file is normal. A file that cannot be read or is not valid is logged once per
/// call and the built-in list is used; the reason is in [`Loaded::file_error`].
pub fn load(data_dir: &Path) -> Loaded {
    let file = data_dir.join(FILE_NAME);
    let text = match read_file(&file) {
        Ok(None) => return Loaded { list: builtins(), file, file_found: false, file_error: None },
        Ok(Some(t)) => Ok(t),
        Err(e) => Err(e),
    };
    match text.and_then(|t| apply(builtins(), &t)) {
        Ok(list) => Loaded { list, file, file_found: true, file_error: None },
        Err(e) => {
            tracing::warn!(file = %file.display(), error = %e, "the AI provider file is not used; the built-in provider list is used instead");
            Loaded { list: builtins(), file, file_found: true, file_error: Some(e) }
        }
    }
}

/// The text of the file, `None` when there is none.
fn read_file(file: &Path) -> Result<Option<String>, String> {
    let f = match std::fs::File::open(file) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("the file cannot be read: {e}")),
    };
    let mut buf = vec![];
    f.take(MAX_FILE_BYTES + 1).read_to_end(&mut buf).map_err(|e| format!("the file cannot be read: {e}"))?;
    if buf.len() as u64 > MAX_FILE_BYTES {
        return Err(format!("the file is larger than {} KiB", MAX_FILE_BYTES / 1024));
    }
    String::from_utf8(buf).map(Some).map_err(|_| "the file is not UTF-8 text".to_string())
}

const FIELDS: &[&str] = &[
    "id",
    "name",
    "base_url",
    "needs_key",
    "key_url",
    "model",
    "vision_model",
    "pictures",
    "picture_model",
    "picture_path",
    "picture_models_path",
    "key_check_path",
    "models_headers",
    "no_temperature",
    "no_response_format",
    "picture_no_size",
    "picture_no_response_format",
    "hidden",
];

/// Apply the override file's text to `list`. The error names the entry and the field.
pub fn apply(mut list: Vec<Provider>, text: &str) -> Result<Vec<Provider>, String> {
    let doc: toml::Table = text.parse().map_err(|e: toml::de::Error| format!("the file is not valid TOML: {}", e.message()))?;
    if let Some(k) = doc.keys().find(|k| *k != "provider") {
        return Err(format!("unknown key \"{k}\" (the file holds [[provider]] entries only)"));
    }
    let entries = match doc.get("provider") {
        None => return Ok(list),
        Some(toml::Value::Array(a)) => a,
        Some(_) => return Err("\"provider\" must be a list of [[provider]] entries".into()),
    };
    if entries.len() > MAX_ENTRIES {
        return Err(format!("the file has {} entries; the limit is {MAX_ENTRIES}", entries.len()));
    }
    let mut seen: Vec<String> = vec![];
    for (i, entry) in entries.iter().enumerate() {
        let n = i + 1;
        let toml::Value::Table(t) = entry else {
            return Err(format!("entry {n} is not a [[provider]] table"));
        };
        let id = match t.get("id") {
            Some(toml::Value::String(s)) => s.trim().to_string(),
            Some(_) => return Err(format!("entry {n}: \"id\" must be text")),
            None => return Err(format!("entry {n}: \"id\" is missing")),
        };
        if !valid_id(&id) {
            return Err(format!("entry {n}: the id \"{id}\" may only have lowercase letters, digits, - and _"));
        }
        let at = format!("entry {n} (id \"{id}\")");
        if seen.contains(&id) {
            return Err(format!("{at}: the id is used twice in the file"));
        }
        seen.push(id.clone());
        if let Some(k) = t.keys().find(|k| !FIELDS.contains(&k.as_str())) {
            return Err(format!("{at}: unknown field \"{k}\""));
        }
        let e = Entry { at: &at, t };
        if e.bool("hidden")?.unwrap_or(false) {
            list.retain(|p| p.id != id);
            continue;
        }
        let name = e.text("name")?.ok_or_else(|| format!("{at}: \"name\" is missing"))?;
        let base_url = e.text("base_url")?.ok_or_else(|| format!("{at}: \"base_url\" is missing"))?;
        let base_url = base_url.trim_end_matches('/').to_string();
        check_url(&base_url).map_err(|why| format!("{at}: \"base_url\" {why}"))?;
        let key_url = e.text("key_url")?;
        if let Some(u) = &key_url {
            check_url(u).map_err(|why| format!("{at}: \"key_url\" {why}"))?;
        }
        let picture_path = e.path("picture_path")?;
        let picture_models_path = e.path("picture_models_path")?;
        let key_check_path = e.path("key_check_path")?;
        let p = Provider {
            id: id.clone(),
            name,
            base_url,
            needs_key: e.bool("needs_key")?.unwrap_or(true),
            key_url,
            model: e.text("model")?,
            vision_model: e.text("vision_model")?,
            pictures: e.bool("pictures")?.unwrap_or(false),
            picture_model: e.text("picture_model")?,
            picture_path,
            picture_models_path,
            key_check_path,
            models_headers: e.headers("models_headers")?,
            quirks: Quirks { no_temperature: e.bool("no_temperature")?.unwrap_or(false), no_response_format: e.bool("no_response_format")?.unwrap_or(false) },
            picture_quirks: PictureQuirks {
                no_size: e.bool("picture_no_size")?.unwrap_or(false),
                no_response_format: e.bool("picture_no_response_format")?.unwrap_or(false),
            },
        };
        match list.iter_mut().find(|q| q.id == id) {
            Some(q) => *q = p,
            None => list.push(p),
        }
    }
    Ok(list)
}

/// One entry of the file, for typed reads that name the entry and the field.
struct Entry<'a> {
    at: &'a str,
    t: &'a toml::Table,
}

impl Entry<'_> {
    /// A text field; empty text is the same as no field.
    fn text(&self, k: &str) -> Result<Option<String>, String> {
        match self.t.get(k) {
            None => Ok(None),
            Some(toml::Value::String(s)) => Ok(Some(s.trim().to_string()).filter(|s| !s.is_empty())),
            Some(_) => Err(format!("{}: \"{k}\" must be text", self.at)),
        }
    }

    /// A path below the address, such as `images/generations`: no `/` at either end, no `..`,
    /// no query.
    fn path(&self, k: &str) -> Result<Option<String>, String> {
        let Some(p) = self.text(k)? else { return Ok(None) };
        let ok = !p.starts_with('/')
            && !p.ends_with('/')
            && p.len() <= 200
            && p.split('/').all(|part| !part.is_empty() && part != "." && part != ".." && part.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':')));
        if ok {
            Ok(Some(p))
        } else {
            Err(format!("{}: \"{k}\" must be a path below the address, such as images/generations (letters, digits, - _ . : and /, no / at either end): {p}", self.at))
        }
    }

    /// A table of request headers, `{ anthropic-version = "2023-06-01" }`: at most
    /// [`MAX_HEADERS`], names in any case (kept in lowercase), and none that carries the key or
    /// that the HTTP client sets itself.
    fn headers(&self, k: &str) -> Result<Vec<(String, String)>, String> {
        let t = match self.t.get(k) {
            None => return Ok(vec![]),
            Some(toml::Value::Table(t)) => t,
            Some(_) => return Err(format!("{}: \"{k}\" must be a table of header names and values, such as {{ anthropic-version = \"2023-06-01\" }}", self.at)),
        };
        if t.len() > MAX_HEADERS {
            return Err(format!("{}: \"{k}\" has {} headers; the limit is {MAX_HEADERS}", self.at, t.len()));
        }
        let mut out = vec![];
        for (name, value) in t {
            let name = name.trim().to_ascii_lowercase();
            let name_ok = !name.is_empty() && name.len() <= 64 && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
            if !name_ok {
                return Err(format!("{}: \"{k}\": a header name may only have letters, digits, - and _: {name}", self.at));
            }
            if RESERVED_HEADERS.contains(&name.as_str()) {
                return Err(format!("{}: \"{k}\": the header {name} is set by Simmer and cannot be given here", self.at));
            }
            let toml::Value::String(value) = value else {
                return Err(format!("{}: \"{k}\": the value of {name} must be text", self.at));
            };
            let value = value.trim();
            if value.is_empty() || value.len() > 200 || !value.chars().all(|c| c == ' ' || c.is_ascii_graphic()) {
                return Err(format!("{}: \"{k}\": the value of {name} must be 1 to 200 plain ASCII characters", self.at));
            }
            if out.iter().any(|(n, _): &(String, String)| *n == name) {
                return Err(format!("{}: \"{k}\": the header {name} is given twice", self.at));
            }
            out.push((name, value.to_string()));
        }
        Ok(out)
    }

    fn bool(&self, k: &str) -> Result<Option<bool>, String> {
        match self.t.get(k) {
            None => Ok(None),
            Some(toml::Value::Boolean(b)) => Ok(Some(*b)),
            Some(_) => Err(format!("{}: \"{k}\" must be true or false", self.at)),
        }
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// An `http://` or `https://` address with a host, without credentials, query or fragment.
/// The error completes a sentence that starts with the field's name.
fn check_url(u: &str) -> Result<(), String> {
    let parsed = url::Url::parse(u).map_err(|_| format!("is not a web address: {u}"))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none_or(str::is_empty) {
        return Err(format!("must be an http:// or https:// address with a host: {u}"));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("must not carry a user name or password".into());
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(format!("must not have a query (?) or fragment (#): {u}"));
    }
    Ok(())
}

/// An address in the form addresses are compared in: scheme and host in lowercase (the URL
/// parser does that), the default port left out, no trailing `/`.
fn normalize(u: &str) -> String {
    let u = u.trim();
    match url::Url::parse(u) {
        Ok(p) => p.as_str().trim_end_matches('/').to_string(),
        Err(_) => u.trim_end_matches('/').to_lowercase(),
    }
}

/// Are `a` and `b` the same address, compared as presets are matched (scheme and host in any
/// case, the default port left out or not, a trailing `/` or not, the path as it is)? Two
/// empty addresses are not the same.
pub fn same_address(a: &str, b: &str) -> bool {
    let a = normalize(a);
    !a.is_empty() && a == normalize(b)
}

/// The quirks of the preset whose address is `base_url`; none when no preset has it.
pub fn quirks_for(list: &[Provider], base_url: &str) -> Quirks {
    let want = normalize(base_url);
    if want.is_empty() {
        return Quirks::default();
    }
    list.iter().find(|p| normalize(&p.base_url) == want).map(|p| p.quirks).unwrap_or_default()
}

/// Where the picture endpoint with the address `base_url` makes pictures and lists its models:
/// the paths of the preset with that address that makes pictures, else the OpenAI ones.
pub fn picture_paths_for(list: &[Provider], base_url: &str) -> (String, String) {
    let want = normalize(base_url);
    let p = list.iter().find(|p| p.pictures && !want.is_empty() && normalize(&p.base_url) == want);
    (
        p.and_then(|p| p.picture_path.clone()).unwrap_or_else(|| PICTURE_PATH.into()),
        p.and_then(|p| p.picture_models_path.clone()).unwrap_or_else(|| MODELS_PATH.into()),
    )
}

/// The picture quirks of the preset with the address `base_url` that makes pictures; none when
/// no such preset has it.
pub fn picture_quirks_for(list: &[Provider], base_url: &str) -> PictureQuirks {
    let want = normalize(base_url);
    list.iter().find(|p| p.pictures && !want.is_empty() && normalize(&p.base_url) == want).map(|p| p.picture_quirks).unwrap_or_default()
}

/// The headers to send with the request for the list of models of the endpoint with the address
/// `base_url`: those of the preset with that address, none when no preset has it.
pub fn models_headers_for(list: &[Provider], base_url: &str) -> Vec<(String, String)> {
    list.iter().find(|p| same_address(&p.base_url, base_url)).map(|p| p.models_headers.clone()).unwrap_or_default()
}

/// Where the key of the endpoint with the address `base_url` can be checked: the name of the
/// preset with that address that has a key check, and the path below the address.
pub fn key_check_for(list: &[Provider], base_url: &str) -> Option<(String, String)> {
    list.iter().filter(|p| same_address(&p.base_url, base_url)).find_map(|p| p.key_check_path.clone().map(|k| (p.name.clone(), k)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(list: &[Provider]) -> Vec<&str> {
        list.iter().map(|p| p.id.as_str()).collect()
    }

    #[test]
    fn the_built_in_list_is_sane() {
        let list = builtins();
        assert_eq!(ids(&list), ["anthropic", "google", "mistral", "openai", "openrouter", "xai"]);
        let mut names: Vec<&str> = list.iter().map(|p| p.name.as_str()).collect();
        let sorted = {
            let mut s = names.clone();
            s.sort_by_key(|n| n.to_lowercase());
            s
        };
        assert_eq!(names, sorted, "built-ins are in the order of their names");
        names.dedup();
        assert_eq!(names.len(), list.len());
        for p in &list {
            assert!(valid_id(&p.id), "{}", p.id);
            assert!(check_url(&p.base_url).is_ok(), "{}", p.base_url);
            assert!(p.base_url.starts_with("https://") && !p.base_url.ends_with('/'));
            check_url(p.key_url.as_deref().unwrap()).unwrap();
            assert!(p.needs_key);
            assert!(p.id == "anthropic" || p.quirks == Quirks::default(), "no text quirk is set until it is tried against the provider: {}", p.id);
            assert!(p.model.is_none() && p.vision_model.is_none() && p.picture_model.is_none());
        }
        let pictures: Vec<&str> = list.iter().filter(|p| p.pictures).map(|p| p.id.as_str()).collect();
        assert_eq!(pictures, ["google", "openai", "openrouter", "xai"]);
        // only OpenRouter makes pictures somewhere else than the OpenAI paths
        let own: Vec<(&str, Option<&str>, Option<&str>)> =
            list.iter().filter(|p| p.picture_path.is_some() || p.picture_models_path.is_some()).map(|p| (p.id.as_str(), p.picture_path.as_deref(), p.picture_models_path.as_deref())).collect();
        assert_eq!(own, [("openrouter", Some("images"), Some("images/models"))]);
        assert_eq!(picture_paths_for(&list, "https://OpenRouter.ai/api/v1/"), ("images".to_string(), "images/models".to_string()));
        assert_eq!(picture_paths_for(&list, "https://api.openai.com/v1"), (PICTURE_PATH.to_string(), MODELS_PATH.to_string()));
        assert_eq!(picture_paths_for(&list, "http://192.0.2.7:8080/v1"), (PICTURE_PATH.to_string(), MODELS_PATH.to_string()), "an address of one's own");
        assert_eq!(picture_paths_for(&list, "https://api.anthropic.com/v1"), (PICTURE_PATH.to_string(), MODELS_PATH.to_string()), "a preset without pictures");
        // only OpenRouter has a key check: it was tried against the provider, the others not
        let checks: Vec<(&str, &str)> = list.iter().filter_map(|p| p.key_check_path.as_deref().map(|k| (p.id.as_str(), k))).collect();
        assert_eq!(checks, [("openrouter", "key")]);
        assert_eq!(key_check_for(&list, "HTTPS://openrouter.AI:443/api/v1/"), Some(("OpenRouter".to_string(), "key".to_string())));
        assert_eq!(key_check_for(&list, "https://api.openai.com/v1"), None);
        assert_eq!(key_check_for(&list, "https://openrouter.ai/api/v2"), None);
        assert_eq!(key_check_for(&list, ""), None);
        // picture quirks: only where a provider was seen to refuse the field
        let pq: Vec<(&str, Vec<&str>)> = list.iter().filter(|p| p.picture_quirks != PictureQuirks::default()).map(|p| (p.id.as_str(), p.picture_quirks.names())).collect();
        assert_eq!(pq, [("openai", vec!["no_response_format"]), ("xai", vec!["no_size"])]);
        assert_eq!(picture_quirks_for(&list, "https://API.x.ai/v1/"), PictureQuirks { no_size: true, no_response_format: false });
        assert_eq!(picture_quirks_for(&list, "https://api.openai.com/v1").omitted_fields(), ["response_format"]);
        assert_eq!(picture_quirks_for(&list, "https://openrouter.ai/api/v1"), PictureQuirks::default());
        assert_eq!(picture_quirks_for(&list, "http://192.0.2.7:8080/v1"), PictureQuirks::default(), "an address of one's own");
        assert_eq!(picture_quirks_for(&list, ""), PictureQuirks::default());
        // the picture quirks do not reach the text client
        // text quirks: only where a provider was seen to refuse the field
        let tq: Vec<(&str, Vec<&str>)> = list.iter().filter(|p| p.quirks != Quirks::default()).map(|p| (p.id.as_str(), p.quirks.names())).collect();
        assert_eq!(tq, [("anthropic", vec!["no_temperature", "no_response_format"])]);
        assert_eq!(quirks_for(&list, "https://API.anthropic.com/v1/").omitted_fields(), ["temperature", "response_format"]);
        assert_eq!(quirks_for(&list, "https://api.openai.com/v1"), Quirks::default());
        assert_eq!(quirks_for(&list, "https://api.x.ai/v1"), Quirks::default());
    }

    #[test]
    fn two_addresses_are_the_same_as_presets_are_matched() {
        assert!(same_address("https://openrouter.ai/api/v1", "HTTPS://OpenRouter.AI:443/api/v1/"));
        assert!(same_address(" http://192.0.2.7:8080/v1 ", "http://192.0.2.7:8080/v1/"));
        assert!(!same_address("https://openrouter.ai/api/v1", "https://openrouter.ai/API/v1"), "the path is compared as it is");
        assert!(!same_address("https://openrouter.ai/api/v1", "http://openrouter.ai/api/v1"));
        assert!(!same_address("http://192.0.2.7:8080/v1", "http://192.0.2.7:8081/v1"));
        assert!(!same_address("", ""), "nothing is not an address");
        assert!(!same_address("https://openrouter.ai/api/v1", ""));
    }

    #[test]
    fn the_json_shape_is_the_one_the_ui_reads() {
        let p = &builtins()[4];
        assert_eq!(
            p.to_json(),
            json!({ "id": "openrouter", "name": "OpenRouter", "base_url": "https://openrouter.ai/api/v1",
                    "needs_key": true, "key_url": "https://openrouter.ai/keys",
                    "model": null, "vision_model": null, "pictures": true, "picture_model": null,
                    "picture_path": "images", "picture_models_path": "images/models", "key_check_path": "key", "models_headers": {}, "quirks": [],
                    "picture_quirks": [] })
        );
        assert_eq!(builtins()[5].to_json()["picture_quirks"], json!(["no_size"]));
        assert_eq!(builtins()[3].to_json()["picture_quirks"], json!(["no_response_format"]));
        assert_eq!(builtins()[3].to_json()["quirks"], json!([]));
        let pq = PictureQuirks { no_size: true, no_response_format: true };
        assert_eq!(pq.names(), ["no_size", "no_response_format"]);
        assert_eq!(pq.omitted_fields(), ["size", "response_format"]);
        let q = Quirks { no_temperature: true, no_response_format: true };
        assert_eq!(q.names(), ["no_temperature", "no_response_format"]);
        assert_eq!(q.omitted_fields(), ["temperature", "response_format"]);
    }

    #[test]
    fn a_preset_can_name_headers_for_the_list_of_models() {
        let list = builtins();
        let anthropic = [("anthropic-version".to_string(), "2023-06-01".to_string())];
        assert_eq!(models_headers_for(&list, "https://API.anthropic.com/v1/"), anthropic);
        assert!(models_headers_for(&list, "https://api.openai.com/v1").is_empty());
        assert!(models_headers_for(&list, "http://192.0.2.7:8080/v1").is_empty(), "an address of one's own");
        assert_eq!(list[0].to_json()["models_headers"], json!({ "anthropic-version": "2023-06-01" }));

        let entry = |headers: &str| format!("[[provider]]\nid = \"p\"\nname = \"P\"\nbase_url = \"http://192.0.2.10/v1\"\nmodels_headers = {headers}\n");
        let list = apply(builtins(), &entry("{ X-Api-Version = \" 7 \", other = \"a b\" }")).unwrap();
        assert_eq!(list.last().unwrap().models_headers, [("x-api-version".to_string(), "7".to_string()), ("other".to_string(), "a b".to_string())]);
        for (bad, why) in [
            ("\"x: 1\"", "must be a table"),
            ("{ Authorization = \"Bearer k\" }", "is set by Simmer"),
            ("{ \"a b\" = \"1\" }", "a header name may only have"),
            ("{ a = 1 }", "must be text"),
            ("{ a = \"\" }", "plain ASCII"),
            ("{ a = \"line\\nbreak\" }", "plain ASCII"),
            ("{ a = \"1\", A = \"2\" }", "given twice"),
            ("{ a = \"1\", b = \"1\", c = \"1\", d = \"1\", e = \"1\", f = \"1\", g = \"1\", h = \"1\", i = \"1\" }", "the limit is 8"),
        ] {
            let e = apply(builtins(), &entry(bad)).unwrap_err();
            assert!(e.contains(why) && e.contains("entry 1 (id \"p\")"), "{bad}: {e}");
        }
    }

    #[test]
    fn an_entry_replaces_hides_or_appends() {
        let text = r#"
            [[provider]]
            id = "openai"
            name = "OpenAI (work)"
            base_url = "https://api.openai.com/v1/"
            model = "gpt-x"
            no_temperature = true

            [[provider]]
            id = "anthropic"
            hidden = true

            [[provider]]
            id = "my-proxy"
            name = "Office proxy"
            base_url = "http://192.0.2.10:4000/v1"
            needs_key = false
            pictures = true
            picture_model = "pic-1"
            picture_path = "images"
            picture_models_path = "images/models"
            key_check_path = "auth/key"
            vision_model = ""
            picture_no_size = true

            [[provider]]
            id = "openrouter"
            name = "OpenRouter (own check)"
            base_url = "https://openrouter.ai/api/v1"
            pictures = true
            key_check_path = "me"
        "#;
        let list = apply(builtins(), text).unwrap();
        assert_eq!(ids(&list), ["google", "mistral", "openai", "openrouter", "xai", "my-proxy"]);
        let openai = &list[2];
        assert_eq!(openai.name, "OpenAI (work)");
        assert_eq!(openai.base_url, "https://api.openai.com/v1");
        assert_eq!(openai.model.as_deref(), Some("gpt-x"));
        // replaced entirely: what the entry leaves out is the default, not the built-in's value
        assert_eq!(openai.key_url, None);
        assert!(!openai.pictures);
        assert!(openai.quirks.no_temperature && !openai.quirks.no_response_format);
        // the built-in's picture quirk is gone with the rest of it
        assert_eq!(openai.picture_quirks, PictureQuirks::default());
        let mine = &list[5];
        assert!(!mine.needs_key && mine.pictures);
        assert_eq!(mine.picture_model.as_deref(), Some("pic-1"));
        assert_eq!(mine.picture_quirks, PictureQuirks { no_size: true, no_response_format: false });
        assert_eq!(mine.quirks, Quirks::default(), "a picture quirk is not a text quirk");
        assert_eq!(picture_quirks_for(&list, "http://192.0.2.10:4000/v1/"), mine.picture_quirks);
        assert_eq!(quirks_for(&list, "http://192.0.2.10:4000/v1"), Quirks::default());
        assert_eq!(picture_paths_for(&list, "http://192.0.2.10:4000/v1/"), ("images".to_string(), "images/models".to_string()));
        // the entry that replaced OpenAI says nothing about pictures: it makes none
        assert_eq!(picture_paths_for(&list, "https://api.openai.com/v1"), (PICTURE_PATH.to_string(), MODELS_PATH.to_string()));
        assert_eq!(mine.vision_model, None);
        assert_eq!(mine.key_check_path.as_deref(), Some("auth/key"));
        assert_eq!(key_check_for(&list, "http://192.0.2.10:4000/v1"), Some(("Office proxy".to_string(), "auth/key".to_string())));
        // the replaced OpenRouter has its own key check, and no picture paths any more
        assert_eq!(key_check_for(&list, "https://openrouter.ai/api/v1"), Some(("OpenRouter (own check)".to_string(), "me".to_string())));
        assert_eq!(list[3].picture_path, None);
        // an entry that replaces OpenRouter without a key check has none
        let plain = apply(builtins(), "[[provider]]\nid = \"openrouter\"\nname = \"OR\"\nbase_url = \"https://openrouter.ai/api/v1\"\n").unwrap();
        assert_eq!(key_check_for(&plain, "https://openrouter.ai/api/v1"), None);
        // an empty file, or one without entries, changes nothing
        assert_eq!(apply(builtins(), "").unwrap(), builtins());
        // hiding an id that is not there is harmless
        assert_eq!(apply(builtins(), "[[provider]]\nid = \"nope\"\nhidden = true\n").unwrap(), builtins());
    }

    fn err(text: &str) -> String {
        apply(builtins(), text).unwrap_err()
    }

    #[test]
    fn each_mistake_is_named_with_its_entry_and_field() {
        assert!(err("[[provider]\n").starts_with("the file is not valid TOML"));
        assert!(err("other = 1\n").contains("unknown key \"other\""));
        assert!(err("provider = 1\n").contains("must be a list"));
        assert!(err("[[provider]]\nname = \"X\"\n").contains("entry 1: \"id\" is missing"));
        assert!(err("[[provider]]\nid = 3\n").contains("\"id\" must be text"));
        assert!(err("[[provider]]\nid = \"Big\"\nname = \"X\"\nbase_url = \"https://x.example/v1\"\n").contains("the id \"Big\""));
        let e = err("[[provider]]\nid = \"a\"\nname = \"X\"\nbase_url = \"https://x.example/v1\"\ncolour = \"red\"\n");
        assert!(e.contains("entry 1 (id \"a\")") && e.contains("unknown field \"colour\""), "{e}");
        assert!(err("[[provider]]\nid = \"a\"\nbase_url = \"https://x.example/v1\"\n").contains("\"name\" is missing"));
        assert!(err("[[provider]]\nid = \"a\"\nname = \"  \"\nbase_url = \"https://x.example/v1\"\n").contains("\"name\" is missing"));
        assert!(err("[[provider]]\nid = \"a\"\nname = \"A\"\n").contains("\"base_url\" is missing"));
        assert!(err("[[provider]]\nid = \"a\"\nname = \"A\"\nbase_url = \"ftp://x.example/v1\"\n").contains("\"base_url\" must be an http://"));
        assert!(err("[[provider]]\nid = \"a\"\nname = \"A\"\nbase_url = \"not an address\"\n").contains("\"base_url\" is not a web address"));
        assert!(err("[[provider]]\nid = \"a\"\nname = \"A\"\nbase_url = \"https://u:p@x.example/v1\"\n").contains("user name or password"));
        assert!(err("[[provider]]\nid = \"a\"\nname = \"A\"\nbase_url = \"https://x.example/v1?k=1\"\n").contains("query"));
        assert!(err("[[provider]]\nid = \"a\"\nname = \"A\"\nbase_url = \"https://x.example/v1\"\nkey_url = \"https://x.example/#keys\"\n").contains("\"key_url\" must not have a query"));
        assert!(err("[[provider]]\nid = \"a\"\nname = \"A\"\nbase_url = \"https://x.example/v1\"\npictures = \"yes\"\n").contains("\"pictures\" must be true or false"));
        assert!(err("[[provider]]\nid = \"a\"\nname = \"A\"\nbase_url = \"https://x.example/v1\"\npicture_no_size = 1\n").contains("\"picture_no_size\" must be true or false"));
        assert!(err("[[provider]]\nid = \"a\"\nname = \"A\"\nbase_url = \"https://x.example/v1\"\npicture_no_response_format = \"yes\"\n").contains("\"picture_no_response_format\" must be true or false"));
        for bad in ["/images", "images/", "../admin", "images//x", "images?x=1", "https://other.example/images", ""] {
            let e = apply(builtins(), &format!("[[provider]]\nid = \"a\"\nname = \"A\"\nbase_url = \"https://x.example/v1\"\npicture_path = \"{bad}\"\n"));
            if bad.is_empty() {
                assert!(e.is_ok(), "empty means unset");
            } else {
                assert!(e.unwrap_err().contains("\"picture_path\" must be a path below the address"), "{bad}");
            }
        }
        for bad in ["/key", "key/", "../key", "key?x=1", "https://other.example/key"] {
            let e = err(&format!("[[provider]]\nid = \"a\"\nname = \"A\"\nbase_url = \"https://x.example/v1\"\nkey_check_path = \"{bad}\"\n"));
            assert!(e.contains("\"key_check_path\" must be a path below the address"), "{bad}: {e}");
        }
        assert!(err("[[provider]]\nid = \"a\"\nname = \"A\"\nbase_url = \"https://x.example/v1\"\nkey_check_path = true\n").contains("\"key_check_path\" must be text"));
        assert!(err("[[provider]]\nid = \"a\"\nname = \"A\"\nbase_url = \"https://x.example/v1\"\nmodel = 4\n").contains("\"model\" must be text"));
        let twice = "[[provider]]\nid = \"a\"\nhidden = true\n[[provider]]\nid = \"a\"\nhidden = true\n";
        assert!(err(twice).contains("entry 2 (id \"a\"): the id is used twice"));
        let many: String = (0..=MAX_ENTRIES).map(|i| format!("[[provider]]\nid = \"p{i}\"\nhidden = true\n")).collect();
        assert!(err(&many).contains(&format!("the limit is {MAX_ENTRIES}")));
    }

    #[test]
    fn a_missing_file_is_normal_and_a_bad_one_falls_back_with_the_reason() {
        let dir = tempfile::tempdir().unwrap();
        let l = load(dir.path());
        assert!(!l.file_found && l.file_error.is_none());
        assert_eq!(l.list, builtins());
        assert_eq!(l.file, dir.path().join(FILE_NAME));

        std::fs::write(dir.path().join(FILE_NAME), "[[provider]]\nid = \"xai\"\nhidden = true\n").unwrap();
        let l = load(dir.path());
        assert!(l.file_found && l.file_error.is_none());
        assert!(!ids(&l.list).contains(&"xai"));

        std::fs::write(dir.path().join(FILE_NAME), "[[provider]]\nid = \"xai\"\nhiden = true\n").unwrap();
        let l = load(dir.path());
        assert!(l.file_found);
        assert!(l.file_error.as_deref().unwrap().contains("unknown field \"hiden\""));
        assert_eq!(l.list, builtins());

        let big = format!("# {}\n", "x".repeat(MAX_FILE_BYTES as usize));
        std::fs::write(dir.path().join(FILE_NAME), big).unwrap();
        let l = load(dir.path());
        assert!(l.file_error.as_deref().unwrap().contains("larger than 256 KiB"));
        assert_eq!(l.list, builtins());

        std::fs::write(dir.path().join(FILE_NAME), [0xff, 0xfe, 0x00]).unwrap();
        assert!(load(dir.path()).file_error.as_deref().unwrap().contains("not UTF-8"));

        // a directory where the file should be cannot be read
        std::fs::remove_file(dir.path().join(FILE_NAME)).unwrap();
        std::fs::create_dir(dir.path().join(FILE_NAME)).unwrap();
        let l = load(dir.path());
        assert!(l.file_found);
        assert!(l.file_error.as_deref().unwrap().contains("cannot be read"), "{:?}", l.file_error);
        assert_eq!(l.list, builtins());
    }

    #[test]
    fn an_endpoint_is_matched_to_a_preset_by_its_address() {
        let mut list = builtins();
        list[4].quirks.no_temperature = true;
        let q = Quirks { no_temperature: true, no_response_format: false };
        assert_eq!(quirks_for(&list, "https://openrouter.ai/api/v1"), q);
        assert_eq!(quirks_for(&list, "https://openrouter.ai/api/v1/"), q);
        assert_eq!(quirks_for(&list, "HTTPS://OpenRouter.AI/api/v1"), q);
        assert_eq!(quirks_for(&list, " https://openrouter.ai:443/api/v1 "), q);
        // the path is compared as it is
        assert_eq!(quirks_for(&list, "https://openrouter.ai/API/v1"), Quirks::default());
        assert_eq!(quirks_for(&list, "http://openrouter.ai/api/v1"), Quirks::default());
        assert_eq!(quirks_for(&list, "https://openrouter.ai/api/v2"), Quirks::default());
        assert_eq!(quirks_for(&list, ""), Quirks::default());
        assert_eq!(quirks_for(&list, "http://127.0.0.1:8080/v1"), Quirks::default());
    }
}
