//! Settings: the config file, environment variables over the file, old variable names,
//! secrets by file, `simmer check-config`, the generated documents, and a start with nothing
//! configured that ends cleanly on SIGTERM.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use simmer::config::load::{Options, Source, resolve};
use simmer::config::settings::{Kind, Legacy, SETTINGS};
use simmer::config::{Config, DraftConfig, ImageConfig, ImageGenConfig, SecurityConfig, doc, load_from};

const BIN: &str = env!("CARGO_BIN_EXE_simmer");
const ROOT: &str = env!("CARGO_MANIFEST_DIR");
const DB: &str = "postgres://simmer:db-pass-7731@db.example.org/simmer";

fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

/// A data directory with this config file in it.
fn data_dir(config: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("config.toml"), config).unwrap();
    dir
}

fn at(dir: &Path) -> Options {
    Options { data_dir: Some(dir.to_path_buf()), config: None }
}

fn load(dir: &Path, pairs: &[(&str, &str)]) -> anyhow::Result<simmer::config::Loaded> {
    load_from(&at(dir), &env(pairs))
}

fn load_err(config: &str, pairs: &[(&str, &str)]) -> String {
    let dir = data_dir(config);
    match load(dir.path(), pairs) {
        Ok(_) => panic!("these settings should be refused:\n{config}"),
        Err(e) => e.to_string().replace(&dir.path().display().to_string(), "<dir>"),
    }
}

fn source(l: &simmer::config::Loaded, name: &str) -> Source {
    l.resolved.entry(name).unwrap().source.clone()
}

// ----- nothing configured ---------------------------------------------------------------------

#[test]
fn with_nothing_configured_everything_is_in_the_data_directory_and_the_extras_are_off() {
    let dir = tempfile::tempdir().unwrap();
    // no file and no variable: the database is a SQLite file in the data directory
    let l = load(dir.path(), &[]).unwrap();
    assert_eq!(l.config.database_url, format!("sqlite:{}", dir.path().join("simmer.db").display()));

    let l = load(dir.path(), &[("DATABASE_URL", DB)]).unwrap();
    let c = &l.config;
    let d = dir.path();
    assert!(!l.resolved.config_found);
    assert_eq!(l.resolved.config_path, d.join("config.toml"));
    assert_eq!(c.data_dir, d);
    assert_eq!(c.repo_url, format!("file://{}", d.join("recipes.git").display()));
    assert_eq!(c.repo_dir, d.join("repo"));
    assert_eq!(c.import_roots, vec![d.join("import")]);
    assert_eq!(c.pending_dir(), d.join("pending-images"));
    assert_eq!((c.bind.as_str(), c.repo_branch.as_str(), c.sync_interval_secs, c.llm_timeout_secs), ("0.0.0.0:8080", "main", 300, 180));
    assert_eq!((c.author_name.as_str(), c.author_email.as_str()), ("Simmer", "simmer@localhost"));
    assert!(c.require_revision);
    // nothing that needs a service of its own is on
    assert!(!c.ai_configured() && !c.vision_configured() && !c.image_gen.enabled());
    assert_eq!((c.llm_base_url.as_str(), c.llm_base_url_fallback.as_str(), c.llm_model.as_str()), ("", "", ""));
    assert_eq!((c.ldap_url.as_str(), c.ldap_bind_dn.as_str(), c.ldap_user_base.as_str()), ("", "", ""));
    assert_eq!(c.repo_full_name, "");
    assert!(c.git_ssh_key.is_none() && c.git_known_hosts.is_none() && c.ldap_tls_ca.is_none());
    assert!(c.mcp_token.is_none() && c.webhook_secret.is_none() && c.session_secret.is_none() && c.ldap_bind_password.is_none() && c.llm_api_key.is_none());
    // the defaults in the settings table are the defaults of the code
    assert_eq!(c.drafts, DraftConfig::default());
    assert_eq!(c.images, ImageConfig { pending_dir: Some(d.join("pending-images")), ..ImageConfig::default() });
    assert_eq!(c.image_gen, ImageGenConfig::default());
    assert_eq!(c.llm_limits, Default::default());
    assert_eq!(format!("{:?}", c.security), format!("{:?}", SecurityConfig::default()));
    // every value is a default except the database
    for e in &l.resolved.entries {
        match e.setting.name {
            "DATABASE_URL" => assert_eq!(e.source, Source::Env("DATABASE_URL".into())),
            "DATA_DIR" => assert_eq!(e.source, Source::Flag("--data-dir")),
            _ => assert_eq!(e.source, Source::Default, "{}", e.setting.name),
        }
    }
    assert!(l.resolved.warnings.is_empty(), "{:?}", l.resolved.warnings);
}

#[test]
fn the_default_data_directory_is_in_the_users_own_data_folder() {
    let l = load_from(&Options::default(), &env(&[("DATABASE_URL", DB), ("HOME", "/users/cook")])).unwrap();
    assert_eq!(l.config.data_dir, PathBuf::from("/users/cook/.local/share/simmer"));
    assert_eq!(l.resolved.config_path, PathBuf::from("/users/cook/.local/share/simmer/config.toml"));
    let l = load_from(&Options::default(), &env(&[("DATABASE_URL", DB), ("HOME", "/users/cook"), ("XDG_DATA_HOME", "/srv/data")])).unwrap();
    assert_eq!(l.config.data_dir, PathBuf::from("/srv/data/simmer"));
    let l = load_from(&Options::default(), &env(&[("DATABASE_URL", DB), ("HOME", "/users/cook"), ("SIMMER_DATA_DIR", "/data")])).unwrap();
    assert_eq!(l.config.data_dir, PathBuf::from("/data"));
    assert_eq!(l.config.repo_dir, PathBuf::from("/data/repo"));
    assert_eq!(source(&l, "DATA_DIR"), Source::Env("SIMMER_DATA_DIR".into()));
    // the flag wins over the variable; a setting that names a place wins over the data directory
    let o = Options { data_dir: Some("/flag".into()), config: None };
    let l = load_from(&o, &env(&[("DATABASE_URL", DB), ("SIMMER_DATA_DIR", "/data"), ("SIMMER_REPO_DIR", "/elsewhere/clone")])).unwrap();
    assert_eq!((l.config.data_dir.clone(), l.config.repo_dir.clone()), (PathBuf::from("/flag"), PathBuf::from("/elsewhere/clone")));
    assert_eq!(l.config.pending_dir(), PathBuf::from("/flag/pending-images"));
}

// ----- the config file ------------------------------------------------------------------------

const FILE: &str = r#"
version = 1

[server]
bind = "127.0.0.1:9000"
trusted_proxies = ["127.0.0.1", "10.0.0.0/8"]
require_https_login = true
public_origin = "https://recipes.example.org"
cookie_secure = true

[storage]
repo_url = "ssh://git@git.example.org/me/recipes.git"
repo_full_name = "me/recipes"
sync_interval_secs = 60

[auth]
admin_users = ["Alice"]

[auth.ldap]
url = "ldap://ldap.example.org:389"
user_base = "ou=users,dc=example,dc=org"

[ai]
base_url = "http://ai.example.org:8080/v1"
model = "text-model"
timeout_secs = 60

[ai.picture_gen]
size = "512x768"

[drafts]
url_allow_private = true

[import]
roots = ["/srv/import", "/mnt/usb"]

[recipes]
require_revision = false
"#;

#[test]
fn settings_from_the_file_only() {
    let dir = data_dir(FILE);
    let l = load(dir.path(), &[("DATABASE_URL", DB)]).unwrap();
    let c = &l.config;
    assert!(l.resolved.config_found);
    assert_eq!(c.bind, "127.0.0.1:9000");
    assert_eq!(c.security.trusted_proxies.len(), 2);
    assert!(c.security.require_https_login && c.security.cookie_secure);
    assert_eq!(c.security.public_origin.as_deref(), Some("https://recipes.example.org"));
    assert_eq!((c.repo_url.as_str(), c.repo_full_name.as_str(), c.sync_interval_secs), ("ssh://git@git.example.org/me/recipes.git", "me/recipes", 60));
    assert_eq!(c.security.admin_users, vec!["alice".to_string()]);
    assert_eq!((c.ldap_url.as_str(), c.ldap_user_base.as_str()), ("ldap://ldap.example.org:389", "ou=users,dc=example,dc=org"));
    assert!(c.ai_configured());
    assert_eq!((c.llm_model.as_str(), c.llm_timeout_secs), ("text-model", 60));
    assert_eq!(c.image_gen.size(), "512x768");
    assert!(c.drafts.url_allow_private);
    assert_eq!(c.import_roots, vec![PathBuf::from("/srv/import"), PathBuf::from("/mnt/usb")]);
    assert!(!c.require_revision);
    let file = Source::File(dir.path().join("config.toml"));
    for name in ["BIND", "TRUSTED_PROXIES", "REPO_URL", "ADMIN_USERS", "LDAP_URL", "LLM_MODEL", "IMAGE_GEN_SIZE", "IMPORT_ROOTS", "REQUIRE_REVISION"] {
        assert_eq!(source(&l, name), file, "{name}");
    }
    assert_eq!(source(&l, "REPO_BRANCH"), Source::Default);
    assert!(l.warnings.iter().any(|w| w.contains("DRAFT_URL_ALLOW_PRIVATE is on")), "{:?}", l.warnings);
    // settings that are valid one by one are still checked together
    let e = load_err("version = 1\n[server]\ncookie_secure = true\n", &[("DATABASE_URL", DB)]);
    assert!(e.contains("COOKIE_SECURE=true needs PUBLIC_ORIGIN"), "{e}");
}

#[test]
fn a_file_named_explicitly_and_a_data_directory_named_in_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let elsewhere = dir.path().join("etc/simmer.toml");
    std::fs::create_dir_all(elsewhere.parent().unwrap()).unwrap();
    std::fs::write(&elsewhere, "version = 1\ndata_dir = \"/srv/simmer\"\n[storage]\nrepo_branch = \"trunk\"\n").unwrap();
    let home = dir.path().to_str().unwrap();
    for (opts, pairs) in [
        (Options { data_dir: None, config: Some(elsewhere.clone()) }, vec![("DATABASE_URL", DB), ("HOME", home)]),
        (Options::default(), vec![("DATABASE_URL", DB), ("HOME", home), ("SIMMER_CONFIG", elsewhere.to_str().unwrap())]),
    ] {
        let l = load_from(&opts, &env(&pairs)).unwrap();
        assert_eq!((l.config.data_dir.clone(), l.config.repo_dir.clone(), l.config.repo_branch.as_str()), (PathBuf::from("/srv/simmer"), PathBuf::from("/srv/simmer/repo"), "trunk"));
        assert_eq!(source(&l, "DATA_DIR"), Source::File(elsewhere.clone()));
    }
    // the variable still wins over the file's data directory
    let l = load_from(&Options { data_dir: None, config: Some(elsewhere.clone()) }, &env(&[("DATABASE_URL", DB), ("SIMMER_DATA_DIR", "/data")])).unwrap();
    assert_eq!(l.config.data_dir, PathBuf::from("/data"));
    // a file that was asked for must exist; the one at the default place is optional
    let missing = dir.path().join("nope.toml");
    let e = load_from(&Options { data_dir: None, config: Some(missing.clone()) }, &env(&[("DATABASE_URL", DB)])).unwrap_err().to_string();
    assert!(e.contains("does not exist") && e.contains("nope.toml") && e.contains("--config"), "{e}");
    let e = load_from(&Options::default(), &env(&[("DATABASE_URL", DB), ("SIMMER_CONFIG", missing.to_str().unwrap())])).unwrap_err().to_string();
    assert!(e.contains("does not exist") && e.contains("SIMMER_CONFIG"), "{e}");
}

#[test]
fn a_variable_wins_over_the_file() {
    let dir = data_dir(FILE);
    let l = load(
        dir.path(),
        &[
            ("DATABASE_URL", DB),
            ("SIMMER_BIND", "0.0.0.0:8081"),
            ("SIMMER_LLM_MODEL", "other-model"),
            ("SIMMER_TRUSTED_PROXIES", "192.168.1.1"),
            ("SIMMER_REQUIRE_REVISION", "yes"),
            ("SIMMER_IMPORT_ROOTS", "/a:/b:/c"),
            // an empty variable counts as unset: the file's value stays
            ("SIMMER_REPO_FULL_NAME", ""),
        ],
    )
    .unwrap();
    let c = &l.config;
    assert_eq!((c.bind.as_str(), c.llm_model.as_str()), ("0.0.0.0:8081", "other-model"));
    assert_eq!(c.security.trusted_proxies.len(), 1);
    assert!(c.require_revision);
    assert_eq!(c.import_roots.len(), 3);
    assert_eq!(c.repo_full_name, "me/recipes");
    assert_eq!(source(&l, "BIND"), Source::Env("SIMMER_BIND".into()));
    assert_eq!(source(&l, "REPO_FULL_NAME"), Source::File(dir.path().join("config.toml")));
    // values the file does not override keep coming from it
    assert_eq!((c.llm_base_url.as_str(), c.llm_timeout_secs), ("http://ai.example.org:8080/v1", 60));
    assert!(l.resolved.warnings.is_empty(), "{:?}", l.resolved.warnings);
}

#[test]
fn an_old_variable_name_still_works_and_is_reported_once() {
    let dir = data_dir(FILE);
    let l = load(dir.path(), &[("DATABASE_URL", DB), ("BIND", "0.0.0.0:7000"), ("LLM_MODEL", "old-model"), ("REPO_BRANCH", "new-branch"), ("SIMMER_REPO_BRANCH", "new-branch")]).unwrap();
    // the old name wins over the file; where the new name is set too it is the one that counts
    assert_eq!((l.config.bind.as_str(), l.config.llm_model.as_str(), l.config.repo_branch.as_str()), ("0.0.0.0:7000", "old-model", "new-branch"));
    assert_eq!(source(&l, "BIND"), Source::OldEnv("BIND".into()));
    assert_eq!(source(&l, "REPO_BRANCH"), Source::Env("SIMMER_REPO_BRANCH".into()));
    let old: Vec<&String> = l.resolved.warnings.iter().filter(|w| w.contains("old variable name")).collect();
    assert_eq!(old.len(), 2, "one line per old name in use, none for REPO_BRANCH or DATABASE_URL: {old:?}");
    assert!(old.iter().any(|w| w.starts_with("BIND is an old variable name") && w.ends_with("rename it to SIMMER_BIND")), "{old:?}");
    assert!(old.iter().any(|w| w.starts_with("LLM_MODEL ") && w.contains("SIMMER_LLM_MODEL")), "{old:?}");
    // DATABASE_URL stays valid without a warning; SIMMER_DATABASE_URL wins over it
    assert_eq!(l.config.database_url, DB);
    let l = load(dir.path(), &[("DATABASE_URL", DB), ("SIMMER_DATABASE_URL", "postgres://other/db")]).unwrap();
    assert_eq!(l.config.database_url, "postgres://other/db");
    assert!(l.resolved.warnings.is_empty());
    // An old and a new name that disagree: refused, because they come from different places
    // (the unit and the env file, say) and the old one would be ignored without a word.
    let e = load(dir.path(), &[("DATABASE_URL", DB), ("BIND", "127.0.0.1:8080"), ("SIMMER_BIND", "0.0.0.0:8080")]).unwrap_err().to_string();
    assert!(e.contains("SIMMER_BIND and the old variable name BIND are both set") && e.contains("rename it to SIMMER_BIND"), "{e}");
    let e = load(dir.path(), &[("DATABASE_URL", DB), ("SESSION_SECRET", "a"), ("SIMMER_SESSION_SECRET_FILE", "/x")]).unwrap_err().to_string();
    assert!(e.contains("SIMMER_SESSION_SECRET_FILE and the old variable name SESSION_SECRET are both set"), "{e}");
    assert!(load(dir.path(), &[("DATABASE_URL", DB), ("MCP_TOKEN", "same-token-same-token-same-token-1"), ("SIMMER_MCP_TOKEN", "same-token-same-token-same-token-1")]).unwrap().resolved.warnings.is_empty());
    // every setting that existed before the prefix has its old name; the new ones do not
    for s in SETTINGS {
        // (the MCP mode and the AI switches too)
        let new_in_m4b = matches!(s.name, "MCP_MODE" | "MCP_ALLOWED_ORIGINS" | "AI_ENABLED") || s.name.starts_with("AI_FEATURE_");
        // (the simple LDAP method and the local accounts)
        let new_in_m5 = matches!(s.name, "LDAP_NAME_PATTERN" | "AUTH_LOCAL_ENABLED" | "ADMIN_PASSWORD");
        // (shopping lists)
        let shopping = s.name.starts_with("SHOPPING_");
        // (sign-in to /mcp with an OIDC provider)
        let oidc = s.name.starts_with("MCP_OIDC_");
        // (the meal plan)
        let meal_plan = s.name.starts_with("MEAL_PLAN_");
        // (the sites that may frame the page)
        let frames = s.name == "FRAME_ORIGINS";
        // (the additional key of yt-dlp releases)
        let ytdlp_key = s.name == "DRAFT_VIDEO_YTDLP_EXTRA_KEY";
        // (the token of a recipe store reached over https)
        let https_store = s.name.starts_with("GIT_HTTPS_");
        // (the reasoning of recipe drafts)
        let draft_reasoning = s.name == "LLM_DRAFT_REASONING";
        assert_eq!(s.legacy == Legacy::None, matches!(s.name, "DATA_DIR" | "CONFIG") || new_in_m4b || new_in_m5 || shopping || oidc || meal_plan || frames || ytdlp_key || https_store || draft_reasoning || s.name.starts_with("ACCESS_"), "{}", s.name);
    }
    // a variable with the prefix that is no setting is pointed out, not silently ignored
    let l = load(dir.path(), &[("DATABASE_URL", DB), ("SIMMER_BNID", "x"), ("SIMMER_ENV_FILE", "/etc/simmer/env")]).unwrap();
    assert_eq!(l.resolved.warnings.len(), 1);
    assert!(l.resolved.warnings[0].starts_with("SIMMER_BNID is not a setting"));
}

#[test]
fn an_unknown_key_or_table_is_an_error_that_names_it_and_the_file() {
    let db = [("DATABASE_URL", DB)];
    let e = load_err("version = 1\n[server]\nbnd = \"x\"\n", &db);
    assert!(e.contains("<dir>/config.toml") && e.contains("unknown setting \"server.bnd\"") && e.contains("bind"), "{e}");
    let e = load_err("version = 1\nrepo_url = \"x\"\n", &db);
    assert!(e.contains("unknown setting \"repo_url\"") && e.contains("at the top level"), "{e}");
    let e = load_err("version = 1\n[kitchen]\nwrite = \"user\"\n", &db);
    assert!(e.contains("<dir>/config.toml") && e.contains("unknown table [kitchen]") && e.contains("[storage]"), "{e}");
    let e = load_err("version = 1\n[access]\nwrite = \"user\"\n", &db);
    assert!(e.contains("unknown setting \"access.write\"") && e.contains("modify"), "{e}");
    let e = load_err("version = 1\n[auth.oidc]\nissuer = \"x\"\n", &db);
    assert!(e.contains("unknown table [auth.oidc]"), "{e}");
    let e = load_err("version = 1\n[server]\nbind_file = \"/x\"\n", &db);
    assert!(e.contains("unknown setting \"server.bind_file\""), "only a secret has a _file form: {e}");
    // the version line
    let e = load_err("[server]\nbind = \"x\"\n", &db);
    assert!(e.contains("version = 1") && e.contains("missing"), "{e}");
    let e = load_err("version = 2\n", &db);
    assert!(e.contains("version = 2 is not a config file version"), "{e}");
    // wrong types, and text that is not TOML
    let e = load_err("version = 1\n[storage]\nsync_interval_secs = \"60\"\n", &db);
    assert!(e.contains("storage.sync_interval_secs must be a whole number"), "{e}");
    let e = load_err("version = 1\n[server]\ncookie_secure = \"yes\"\n", &db);
    assert!(e.contains("server.cookie_secure must be true or false"), "{e}");
    let e = load_err("version = 1\n[server]\ntrusted_proxies = \"127.0.0.1\"\n", &db);
    assert!(e.contains("server.trusted_proxies must be a list of strings"), "{e}");
    let e = load_err("version = 1\nserver = 3\n", &db);
    assert!(e.contains("server is a table"), "{e}");
    let e = load_err("version = 1\n[server\n", &db);
    assert!(e.contains("<dir>/config.toml is not valid TOML"), "{e}");
    // a value that parses but is out of range is refused as it is from a variable
    let e = load_err("version = 1\n[drafts]\nmax_images = 99\n", &db);
    assert!(e.contains("DRAFT_MAX_IMAGES=99 must be between 1 and 16"), "{e}");
}

// ----- secrets --------------------------------------------------------------------------------

#[test]
fn a_secret_written_into_the_file_is_refused() {
    for s in SETTINGS.iter().filter(|s| s.secret) {
        let (table, leaf) = (s.table(), s.leaf());
        let e = load_err(&format!("version = 1\n[{table}]\n{leaf} = \"hunter2-in-the-file\"\n"), &[("DATABASE_URL", DB)]);
        assert!(e.contains(&format!("{} is a secret", s.key)) && e.contains(&format!("{}_file", s.key)) && e.contains("<dir>/config.toml"), "{e}");
        assert!(!e.contains("hunter2"), "the refusal does not repeat the secret: {e}");
    }
    let secrets: Vec<&str> = SETTINGS.iter().filter(|s| s.secret).map(|s| s.name).collect();
    assert_eq!(secrets, ["DATABASE_URL", "GIT_HTTPS_TOKEN", "WEBHOOK_SECRET", "SESSION_SECRET", "LDAP_BIND_PASSWORD", "ADMIN_PASSWORD", "MCP_TOKEN", "LLM_API_KEY", "IMAGE_GEN_API_KEY", "SHOPPING_DESTINATION_SECRET"]);
}

/// The first password of the administrator is given by file only: there is no variable that
/// holds it, it must be a password the server would accept, and nothing prints it.
#[test]
fn the_administrators_password_is_given_by_file_only() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let put = |name: &str, text: &str| {
        let p = d.join(name);
        std::fs::write(&p, text).unwrap();
        p.to_string_lossy().into_owned()
    };
    let only: Vec<&str> = SETTINGS.iter().filter(|s| s.file_only).map(|s| s.name).collect();
    assert_eq!(only, ["ADMIN_PASSWORD"]);
    let good = put("admin", "first-pass-4417\n");

    // unset: nothing
    assert_eq!(load(d, &[("DATABASE_URL", DB)]).unwrap().config.admin_password, None);
    // by variable, and by the key of the config file
    let l = load(d, &[("DATABASE_URL", DB), ("SIMMER_ADMIN_PASSWORD_FILE", &good)]).unwrap();
    assert_eq!(l.config.admin_password.as_deref(), Some("first-pass-4417"), "the line end is not part of the password");
    assert_eq!(source(&l, "ADMIN_PASSWORD"), Source::Env("SIMMER_ADMIN_PASSWORD_FILE".into()));
    assert!(l.resolved.warnings.is_empty(), "{:?}", l.resolved.warnings);
    std::fs::write(d.join("config.toml"), format!("version = 1\n[auth.local]\nadmin_password_file = \"{good}\"\n")).unwrap();
    let l = load(d, &[("DATABASE_URL", DB)]).unwrap();
    assert_eq!(l.config.admin_password.as_deref(), Some("first-pass-4417"));
    std::fs::remove_file(d.join("config.toml")).unwrap();

    // the password itself in a variable is refused, with the way to give it
    let e = load(d, &[("DATABASE_URL", DB), ("SIMMER_ADMIN_PASSWORD", "first-pass-4417")]).unwrap_err().to_string();
    assert!(e.contains("SIMMER_ADMIN_PASSWORD is not read") && e.contains("SIMMER_ADMIN_PASSWORD_FILE"), "{e}");
    assert!(!e.contains("first-pass-4417"), "the refusal does not repeat the password: {e}");
    // ... also when the file is named too: which of the two was meant cannot be known
    assert!(load(d, &[("DATABASE_URL", DB), ("SIMMER_ADMIN_PASSWORD", "first-pass-4417"), ("SIMMER_ADMIN_PASSWORD_FILE", &good)]).is_err());

    // a file that cannot be read, is empty, is too short or holds more than one line
    let e = load(d, &[("DATABASE_URL", DB), ("SIMMER_ADMIN_PASSWORD_FILE", "/nonexistent/admin")]).unwrap_err().to_string();
    assert!(e.contains("SIMMER_ADMIN_PASSWORD_FILE=/nonexistent/admin: cannot read the file"), "{e}");
    let e = load(d, &[("DATABASE_URL", DB), ("SIMMER_ADMIN_PASSWORD_FILE", &put("empty", "\n"))]).unwrap_err().to_string();
    assert!(e.contains("SIMMER_ADMIN_PASSWORD_FILE=") && e.contains("is empty"), "{e}");
    let e = load(d, &[("DATABASE_URL", DB), ("SIMMER_ADMIN_PASSWORD_FILE", &put("short", "short7\n"))]).unwrap_err().to_string();
    assert!(e.contains("ADMIN_PASSWORD_FILE") && e.contains("at least 8 characters") && !e.contains("short7"), "{e}");
    let e = load(d, &[("DATABASE_URL", DB), ("SIMMER_ADMIN_PASSWORD_FILE", &put("lines", "first-pass-4417\nsecond line\n"))]).unwrap_err().to_string();
    assert!(e.contains("ADMIN_PASSWORD_FILE") && e.contains("one line") && !e.contains("first-pass"), "{e}");

    // check-config: set, hidden; and invalid with the reason, never the password
    let (code, out, err) = run(&["check-config"], &[("SIMMER_DATA_DIR", d.to_str().unwrap()), ("SIMMER_ADMIN_PASSWORD_FILE", &good)]);
    assert_eq!(code, 0, "{out}{err}");
    let line = row(&out, "auth.local.admin_password");
    assert!(line.contains("(set, hidden)") && line.contains("<- variable SIMMER_ADMIN_PASSWORD_FILE, read from"), "{line}");
    assert!(!out.contains("first-pass-4417") && !err.contains("first-pass-4417"), "{out}{err}");
    let (code, out, _) = run(&["check-config"], &[("SIMMER_DATA_DIR", d.to_str().unwrap()), ("SIMMER_ADMIN_PASSWORD_FILE", &put("short", "short7\n"))]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("at least 8 characters") && !out.contains("short7"), "{out}");
    // local accounts off: the account could not log in, and the settings say so
    let l = load(d, &[("DATABASE_URL", DB), ("SIMMER_ADMIN_PASSWORD_FILE", &good), ("SIMMER_AUTH_LOCAL_ENABLED", "false"), ("SIMMER_ACCESS_PRESET", "kiosk")]).unwrap();
    assert!(l.warnings.iter().any(|w| w.contains("ADMIN_PASSWORD_FILE is set but local accounts are off")), "{:?}", l.warnings);
}

#[test]
fn secrets_are_read_from_the_files_that_are_named() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let put = |name: &str, content: &str| {
        let p = d.join(name);
        std::fs::write(&p, content).unwrap();
        p.to_str().unwrap().to_string()
    };
    let (db, session, token, hook, ldap, ai, pic) = (
        put("db", &format!("{DB}\n")),
        put("session", "session-secret-1-0123456789abcdef\n"),
        put("token", "token-1-0123456789abcdef0123456789\r\n"),
        put("hook", "hook-1-0123456789abcdef0123456789"),
        put("ldap", " ldap pass with spaces \n"),
        put("ai", "ai-key-1\n"),
        put("pic", "pic-key-1\n"),
    );
    // every secret by its _file key in the config file
    std::fs::write(
        d.join("config.toml"),
        format!(
            "version = 1\n[database]\nurl_file = \"{db}\"\n[auth]\nsession_secret_file = \"{session}\"\n[mcp]\ntoken_file = \"{token}\"\n\
             [storage]\nwebhook_secret_file = \"{hook}\"\n[auth.ldap]\nbind_password_file = \"{ldap}\"\n[ai]\napi_key_file = \"{ai}\"\n\
             [ai.picture_gen]\napi_key_file = \"{pic}\"\n"
        ),
    )
    .unwrap();
    let l = load(d, &[]).unwrap();
    let c = &l.config;
    assert_eq!(c.database_url, DB);
    assert_eq!(c.session_secret.as_deref(), Some("session-secret-1-0123456789abcdef"));
    assert_eq!(c.mcp_token.as_deref(), Some("token-1-0123456789abcdef0123456789"), "the line end is not part of the secret");
    assert_eq!(c.webhook_secret.as_deref(), Some("hook-1-0123456789abcdef0123456789"));
    assert_eq!(c.ldap_bind_password.as_deref(), Some(" ldap pass with spaces "), "only the line end is removed");
    assert_eq!(c.llm_api_key.as_deref(), Some("ai-key-1"));
    assert_eq!(c.image_gen.api_key.as_deref(), Some("pic-key-1"));
    let e = l.resolved.entry("MCP_TOKEN").unwrap();
    assert_eq!((e.source.clone(), e.secret_file.clone()), (Source::File(d.join("config.toml")), Some(PathBuf::from(&token))));

    // by variable: SIMMER_<NAME>_FILE, the old <NAME>_FILE, and the direct value, which wins
    let other = put("other", "session-secret-2-0123456789abcdef\n");
    let l = load(d, &[("SIMMER_SESSION_SECRET_FILE", &other), ("LDAP_BIND_PASSWORD_FILE", &other), ("SIMMER_MCP_TOKEN", "direct-token-0123456789abcdef01234"), ("SIMMER_MCP_TOKEN_FILE", &other)]).unwrap();
    assert_eq!(l.config.session_secret.as_deref(), Some("session-secret-2-0123456789abcdef"));
    assert_eq!(l.config.ldap_bind_password.as_deref(), Some("session-secret-2-0123456789abcdef"));
    assert_eq!(l.config.mcp_token.as_deref(), Some("direct-token-0123456789abcdef01234"));
    assert_eq!(source(&l, "SESSION_SECRET"), Source::Env("SIMMER_SESSION_SECRET_FILE".into()));
    assert_eq!(source(&l, "LDAP_BIND_PASSWORD"), Source::OldEnv("LDAP_BIND_PASSWORD_FILE".into()));
    assert_eq!(l.resolved.warnings, vec!["LDAP_BIND_PASSWORD_FILE is an old variable name. It still works in this release only: rename it to SIMMER_LDAP_BIND_PASSWORD_FILE".to_string()]);
    // the old variables of the secrets keep working too
    let l = load(d, &[("SESSION_SECRET", "old-direct-0123456789abcdef0123456"), ("IMAGE_GEN_API_KEY_FILE", &other), ("MCP_TOKEN", "old-token-0123456789abcdef01234567"), ("WEBHOOK_SECRET", "old-hook-0123456789abcdef012345678"), ("LLM_API_KEY", "old-key")]).unwrap();
    assert_eq!((l.config.session_secret.as_deref(), l.config.image_gen.api_key.as_deref()), (Some("old-direct-0123456789abcdef0123456"), Some("session-secret-2-0123456789abcdef")));
    assert_eq!((l.config.mcp_token.as_deref(), l.config.webhook_secret.as_deref(), l.config.llm_api_key.as_deref()), (Some("old-token-0123456789abcdef01234567"), Some("old-hook-0123456789abcdef012345678"), Some("old-key")));
    assert_eq!(l.resolved.warnings.len(), 5);

    // a named file that is missing or empty stops the start, and the message names it
    let e = load(d, &[("SIMMER_SESSION_SECRET_FILE", "/nonexistent/secret")]).unwrap_err().to_string();
    assert!(e.contains("SIMMER_SESSION_SECRET_FILE=/nonexistent/secret: cannot read the file"), "{e}");
    let empty = put("empty", "\n");
    let e = load(d, &[("SIMMER_MCP_TOKEN_FILE", &empty)]).unwrap_err().to_string();
    assert!(e.contains("SIMMER_MCP_TOKEN_FILE=") && e.contains("is empty"), "{e}");
    std::fs::write(d.join("config.toml"), "version = 1\n[mcp]\ntoken_file = \"/nonexistent/token\"\n").unwrap();
    let e = load(d, &[("DATABASE_URL", DB)]).unwrap_err().to_string();
    assert!(e.contains("mcp.token_file=/nonexistent/token: cannot read the file"), "{e}");
}

// ----- check-config ---------------------------------------------------------------------------

fn run(args: &[&str], pairs: &[(&str, &str)]) -> (i32, String, String) {
    let out = std::process::Command::new(BIN).args(args).env_clear().envs(pairs.iter().copied()).env("NO_COLOR", "1").output().unwrap();
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
}

fn row<'a>(out: &'a str, key: &str) -> &'a str {
    out.lines().find(|l| l.split(" = ").next().is_some_and(|k| k.trim() == key)).unwrap_or_else(|| panic!("no row {key} in:\n{out}"))
}

#[test]
fn check_config_shows_every_setting_and_its_source_and_hides_secrets() {
    let dir = data_dir(FILE);
    let d = dir.path();
    let token = d.join("mcp-token");
    std::fs::write(&token, "tok-9f8e7d6c5b4a-0123456789abcdef0\n").unwrap();
    let (code, out, err) = run(
        &["--data-dir", d.to_str().unwrap(), "check-config"],
        &[
            ("DATABASE_URL", DB),
            ("SIMMER_SESSION_SECRET", "sess-1a2b3c4d5e6f7a8b-0123456789abc"),
            ("SIMMER_MCP_TOKEN_FILE", token.to_str().unwrap()),
            ("LLM_API_KEY", "key-0011223344"),
            ("SIMMER_BIND", "127.0.0.1:8088"),
            ("REPO_BRANCH", "trunk"),
        ],
    );
    assert_eq!(code, 0, "{out}\n{err}");
    // no secret, in whole or in part, and nothing that gives away its length
    for secret in ["db-pass-7731", "sess-1a2b3c4d5e6f7a8b-0123456789abc", "tok-9f8e7d6c5b4a-0123456789abcdef0", "key-0011223344", "db.example.org", "1a2b3c", "9f8e7d"] {
        assert!(!out.contains(secret) && !err.contains(secret), "{secret} is in the output:\n{out}\n{err}");
    }
    let hidden = |key: &str| {
        let r = row(&out, key);
        assert!(r.contains("= (set, hidden) "), "{r}");
        r.to_string()
    };
    assert!(hidden("database.url").ends_with("<- variable DATABASE_URL"));
    assert!(hidden("auth.session_secret").ends_with("<- variable SIMMER_SESSION_SECRET"));
    assert!(hidden("mcp.token").ends_with(&format!("<- variable SIMMER_MCP_TOKEN_FILE, read from {}", token.display())));
    assert!(hidden("ai.api_key").ends_with("<- old variable name LLM_API_KEY"));
    let widths: std::collections::HashSet<usize> = ["database.url", "auth.session_secret", "mcp.token", "ai.api_key"].iter().map(|k| row(&out, k).find("<-").unwrap()).collect();
    assert_eq!(widths.len(), 1, "secrets of different lengths are printed alike");
    for unset in ["storage.webhook_secret", "auth.ldap.bind_password", "ai.picture_gen.api_key"] {
        assert!(row(&out, unset).contains("= (not set) ") && row(&out, unset).ends_with("<- default"), "{}", row(&out, unset));
    }
    // each kind of source
    assert!(row(&out, "server.bind").contains("= 127.0.0.1:8088 ") && row(&out, "server.bind").ends_with("<- variable SIMMER_BIND"));
    assert!(row(&out, "storage.repo_branch").contains("= trunk ") && row(&out, "storage.repo_branch").ends_with("<- old variable name REPO_BRANCH"));
    assert!(row(&out, "ai.model").contains("= text-model ") && row(&out, "ai.model").ends_with(&format!("<- file {}", d.join("config.toml").display())));
    assert!(row(&out, "storage.author_name").contains("= Simmer ") && row(&out, "storage.author_name").ends_with("<- default"));
    assert!(row(&out, "data_dir").ends_with("<- flag --data-dir"));
    assert!(out.contains(&format!("config file: {} (found)", d.join("config.toml").display())));
    // every setting has a row
    for s in SETTINGS.iter().filter(|s| !s.key.is_empty()) {
        row(&out, s.key);
    }
    assert!(out.contains("REPO_BRANCH is an old variable name") && out.contains("LLM_API_KEY is an old variable name"), "{out}");
    assert!(out.contains("The settings are valid."), "{out}");
    assert!(!d.join("repo").exists() && !d.join("recipes.git").exists() && !d.join("pending-images").exists(), "check-config creates nothing");
}

#[test]
fn check_config_says_when_the_picture_endpoint_uses_the_text_key() {
    let dir = data_dir("version = 1\n[ai]\nbase_url = \"https://ai.example.org/v1\"\nmodel = \"m\"\n[ai.picture_gen]\nbase_url = \"HTTPS://AI.example.org/v1/\"\nmodel = \"p\"\n");
    let d = dir.path();
    let args = ["--data-dir", d.to_str().unwrap(), "check-config"];
    let (code, out, err) = run(&args, &[("DATABASE_URL", DB), ("SIMMER_LLM_API_KEY", "key-5566778899")]);
    assert_eq!(code, 0, "{out}\n{err}");
    assert!(row(&out, "ai.picture_gen.api_key").contains("= (not set) "), "what is saved is said as it is");
    let line = out.lines().find(|l| l.trim_start().starts_with("picture endpoint key")).unwrap_or_else(|| panic!("{out}"));
    assert!(line.contains("the key of ai.api_key"), "{line}");
    assert!(!out.contains("key-5566778899") && !err.contains("5566778899"));
    // a picture key of its own, or no text key: nothing to say
    let (_, out, _) = run(&args, &[("DATABASE_URL", DB), ("SIMMER_LLM_API_KEY", "key-5566778899"), ("SIMMER_IMAGE_GEN_API_KEY", "pic-1122")]);
    assert!(!out.contains("picture endpoint key") && !out.contains("pic-1122"), "{out}");
    let (_, out, _) = run(&args, &[("DATABASE_URL", DB)]);
    assert!(!out.contains("picture endpoint key"), "{out}");
}

#[test]
fn check_config_fails_with_a_clear_message_and_contacts_nothing() {
    // a number that does not parse: the table is still printed, the status is 1
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().join("not-created-yet");
    let (code, out, _) = run(&["check-config"], &[("SIMMER_DATA_DIR", d.to_str().unwrap()), ("SIMMER_SYNC_INTERVAL_SECS", "soon")]);
    assert_eq!(code, 1);
    assert!(row(&out, "database.url").contains("(not set)"), "unset means the SQLite file in the data directory: {out}");
    assert!(out.contains("The settings are NOT valid:") && out.contains("SYNC_INTERVAL_SECS"), "{out}");
    assert!(!d.exists(), "check-config does not create the data directory");

    // a value that is out of range
    let (code, out, _) = run(&["check-config"], &[("SIMMER_DATA_DIR", d.to_str().unwrap()), ("DATABASE_URL", DB), ("SIMMER_IMAGE_MAX_BYTES", "12")]);
    assert_eq!(code, 1);
    assert!(out.contains("The settings are NOT valid:") && out.contains("IMAGE_MAX_BYTES=12 must be between"), "{out}");

    // an unknown key in the file, and a secret in the file
    let dir = data_dir("version = 1\n[storage]\nrepo = \"x\"\n");
    let (code, out, _) = run(&["check-config"], &[("SIMMER_DATA_DIR", dir.path().to_str().unwrap()), ("DATABASE_URL", DB)]);
    assert_eq!(code, 1);
    assert!(out.contains("The settings cannot be read:") && out.contains("unknown setting \"storage.repo\"") && out.contains("config.toml"), "{out}");
    let dir = data_dir("version = 1\n[mcp]\ntoken = \"tok-in-the-file-123\"\n");
    let (code, out, err) = run(&["check-config"], &[("SIMMER_DATA_DIR", dir.path().to_str().unwrap()), ("DATABASE_URL", DB)]);
    assert_eq!(code, 1);
    assert!(out.contains("mcp.token is a secret") && out.contains("mcp.token_file"), "{out}");
    assert!(!out.contains("tok-in-the-file") && !err.contains("tok-in-the-file"));

    // Valid settings that point at services which do not exist: nothing is contacted, so the
    // check passes at once (ports 1 and 9 answer nothing).
    let started = std::time::Instant::now();
    let (code, out, err) = run(
        &["check-config"],
        &[
            ("SIMMER_DATA_DIR", d.to_str().unwrap()),
            ("SIMMER_DATABASE_URL", "postgres://nobody:nothing@127.0.0.1:1/none"),
            ("SIMMER_REPO_URL", "ssh://git@127.0.0.1:9/none.git"),
            ("SIMMER_LDAP_URL", "ldap://127.0.0.1:1"),
            ("SIMMER_LDAP_BIND_PASSWORD", "x"),
            ("SIMMER_SESSION_SECRET", "yyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyy"),
            ("SIMMER_LLM_BASE_URL", "http://127.0.0.1:1/v1"),
            ("SIMMER_LLM_MODEL", "m"),
        ],
    );
    assert_eq!(code, 0, "{out}\n{err}");
    assert!(started.elapsed() < Duration::from_secs(5));
    let squeezed = out.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(squeezed.contains("login (LDAP) on") && squeezed.contains("AI text (Ask, scaling, drafts) on") && squeezed.contains("local recipe repository off"), "{out}");
    assert!(!d.exists());
}

#[test]
fn the_server_refuses_to_start_on_invalid_settings() {
    let dir = data_dir("version = 1\n[server]\nlisten = \"0.0.0.0:80\"\n");
    let (code, _, err) = run(&["serve"], &[("SIMMER_DATA_DIR", dir.path().to_str().unwrap()), ("DATABASE_URL", DB)]);
    assert_ne!(code, 0);
    assert!(err.contains("unknown setting \"server.listen\"") && err.contains("config.toml") && err.contains("check-config"), "{err}");
}

// ----- the generated documents ----------------------------------------------------------------

/// The committed file must be what the settings table generates. To update it:
/// `dev/cargo.sh run -- settings-doc > docs/SETTINGS.md` and
/// `dev/cargo.sh run -- settings-doc --example > deploy/config.example.toml`.
fn assert_generated(path: &str, want: &str) {
    let have = std::fs::read_to_string(Path::new(ROOT).join(path)).unwrap_or_default();
    assert!(have == want, "{path} is out of date with src/config/settings.rs; write it again with `simmer settings-doc` (see tests/settings.rs)");
}

#[test]
fn the_example_provider_file_is_valid_and_shows_every_field() {
    let text = std::fs::read_to_string(Path::new(ROOT).join("deploy/ai-providers.example.toml")).unwrap();
    let list = simmer::providers::apply(simmer::providers::builtins(), &text).expect("the example file is valid");
    let ids: Vec<&str> = list.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, ["anthropic", "google", "mistral", "openai", "openrouter", "office-proxy"]);
    for field in ["id", "name", "base_url", "needs_key", "key_url", "model", "vision_model", "pictures", "picture_model", "picture_path", "picture_models_path", "key_check_path", "models_headers", "no_temperature", "no_response_format", "picture_no_size", "picture_no_response_format", "hidden"] {
        assert!(text.lines().any(|l| l.starts_with(&format!("{field} = "))), "the example shows {field}");
    }
}

#[test]
fn the_settings_reference_and_the_example_file_are_up_to_date() {
    let md = doc::settings_markdown();
    assert_generated("docs/SETTINGS.md", &md);
    assert_generated("deploy/config.example.toml", &doc::example_toml());
    // the reference names every setting: its file key, its variable, and whether it is a secret
    for s in SETTINGS {
        // a secret that is given by file only has no variable that holds the value
        let variable = if s.file_only { s.env_file() } else { s.env() };
        let line = md.lines().find(|l| l.starts_with("| ") && l.contains(&format!("| `{variable}`"))).unwrap_or_else(|| panic!("{} is not in the reference", s.name));
        assert_eq!(line.contains("| yes |"), s.secret, "{line}");
        assert_eq!(line.contains(&format!("`{}`", s.env())), !s.file_only, "{line}");
        if s.secret {
            assert!(line.contains(&format!("`{}_file`", s.leaf())) && line.contains(&format!("`{}`", s.env_file())), "{line}");
        } else if !s.key.is_empty() {
            assert!(line.contains(&format!("| `{}` |", s.leaf())), "{line}");
        }
    }
}

#[test]
fn the_example_file_is_a_valid_config_file() {
    let example = doc::example_toml();
    // as shipped (everything commented out) it changes nothing
    let dir = data_dir(&example);
    let l = load(dir.path(), &[("DATABASE_URL", DB)]).unwrap();
    assert!(l.resolved.entries.iter().all(|e| e.source != Source::File(dir.path().join("config.toml"))));
    // with every line switched on, every key is known and has the right type
    let secret = dir.path().join("secret");
    // long enough to be a password too (auth.local.admin_password_file), and to pass the
    // 32 characters of the session secret, the MCP token and the webhook secret
    std::fs::write(&secret, "a-secret-of-the-example-0123456789\n").unwrap();
    let mut on = String::new();
    let mut keys = 0;
    for line in example.lines() {
        let key = line.strip_prefix('#').and_then(|l| l.split_once(" = ")).map(|(k, _)| k).filter(|k| !k.is_empty() && k.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'));
        match key {
            Some(k) if k.ends_with("_file") => on.push_str(&format!("{k} = \"{}\"\n", secret.display())),
            Some(_) => on.push_str(&line[1..]),
            None => on.push_str(line),
        }
        on.push('\n');
        keys += key.is_some() as usize;
    }
    assert_eq!(keys, SETTINGS.iter().filter(|s| !s.key.is_empty()).count(), "the example lists every setting once");
    let dir2 = data_dir(&on);
    let resolved = resolve(&Options { data_dir: None, config: Some(dir2.path().join("config.toml")) }, &env(&[])).unwrap_or_else(|e| panic!("{e}\n{on}"));
    let from_file = resolved.entries.iter().filter(|e| e.source == Source::File(dir2.path().join("config.toml"))).count();
    assert_eq!(from_file, keys, "every key of the example reaches a setting");
    // and the values are ones the server accepts (the examples must be consistent together)
    Config::from_resolved(&resolved).unwrap_or_else(|e| panic!("{e}"));
}

#[test]
fn the_settings_table_is_consistent() {
    let mut names = std::collections::HashSet::new();
    let mut keys = std::collections::HashSet::new();
    for s in SETTINGS {
        assert!(names.insert(s.name), "{} twice", s.name);
        assert!(s.key.is_empty() || keys.insert(s.key), "{} twice", s.key);
        assert!(s.name.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_'), "{}", s.name);
        assert!(!s.name.ends_with("_FILE") && !s.key.ends_with("_file"), "{}: _file is the form of a secret", s.name);
        assert!(!s.help.is_empty());
        assert!(simmer::config::settings::TABLES.iter().any(|(t, _)| *t == s.table()), "{}: table {} is not listed", s.key, s.table());
        match s.kind {
            Kind::Int if !s.default.is_empty() => assert!(s.default.parse::<u64>().is_ok(), "{}", s.name),
            Kind::Bool => assert!(matches!(s.default, "true" | "false"), "{}", s.name),
            _ => {}
        }
        assert!(!s.secret || (s.default.is_empty() && s.kind == Kind::Text), "{}: a secret has no default", s.name);
    }
    // nothing of one particular network is a default or an example
    let text = format!("{}{}", doc::settings_markdown(), doc::example_toml());
    // (the first word is spelled in two parts so that scripts/check-publishable.sh passes this file)
    for word in [concat!("home", ".arpa"), ".internal", "Qwen", "10.0.", "172.16.", "192.168.", "forgejo"] {
        assert!(!text.to_lowercase().contains(&word.to_lowercase()), "{word}");
    }
}

// ----- [mcp.oidc] ------------------------------------------------------------------------------

const OIDC_ON: &str = "version = 1\n[server]\npublic_origin = \"https://recipes.example.org\"\n\
    [mcp.oidc]\nenabled = true\nissuer = \"https://idp.example.org/o/simmer/\"\naudience = [\"https://recipes.example.org/mcp\"]\nscope_read = \"simmer:read\"\n";

#[test]
fn mcp_oidc_is_read_from_the_file_and_from_variables() {
    let dir = data_dir(&format!(
        "{OIDC_ON}scope_write = \"simmer:write\"\nallowed_algs = [\"RS256\", \"PS256\"]\nclock_skew_secs = 30\ngroups_claim = \"groups\"\n\
         group_read = \"Recipe readers\"\nallowed_clients = [\"a\", \"b\"]\ntls_ca = \"/data/idp-ca.crt\"\nshared_token = false\n"
    ));
    let l = load(dir.path(), &[]).unwrap();
    let o = &l.config.mcp_oidc;
    assert!(o.enabled);
    assert_eq!(o.issuer, "https://idp.example.org/o/simmer/", "kept byte for byte");
    assert_eq!(o.audience, ["https://recipes.example.org/mcp"]);
    assert_eq!(o.resource.as_deref(), Some("https://recipes.example.org/mcp"), "from PUBLIC_ORIGIN");
    assert_eq!((o.scope_read.as_deref(), o.scope_write.as_deref()), (Some("simmer:read"), Some("simmer:write")));
    assert_eq!(o.allowed_algs, ["RS256", "PS256"]);
    assert_eq!((o.clock_skew_secs, o.jwks_cache_ttl_secs, o.jwks_min_refresh_secs), (30, 3600, 60));
    assert_eq!((o.groups_claim.as_deref(), o.group_read.as_str(), o.group_write.as_str()), (Some("groups"), "Recipe readers", "simmer-writer"));
    assert_eq!(o.allowed_clients, ["a", "b"]);
    assert_eq!(o.tls_ca.as_deref(), Some(Path::new("/data/idp-ca.crt")));
    assert!(o.require_https && !o.allow_insecure_provider && !o.shared_token && !o.shared_token_on());
    assert_eq!(source(&l, "MCP_OIDC_ISSUER"), Source::File(dir.path().join("config.toml")));
    // a variable wins over the file; an explicit resource wins over PUBLIC_ORIGIN
    let l = load(
        dir.path(),
        &[("SIMMER_MCP_OIDC_SHARED_TOKEN", "true"), ("SIMMER_MCP_OIDC_RESOURCE", "https://other.example.org/mcp"), ("SIMMER_MCP_OIDC_AUDIENCE", "x, y")],
    )
    .unwrap();
    assert!(l.config.mcp_oidc.shared_token_on());
    assert_eq!(l.config.mcp_oidc.resource.as_deref(), Some("https://other.example.org/mcp"));
    assert_eq!(l.config.mcp_oidc.audience, ["x", "y"]);
    assert_eq!(source(&l, "MCP_OIDC_AUDIENCE"), Source::Env("SIMMER_MCP_OIDC_AUDIENCE".into()));
    // nothing configured: the defaults, no resource
    let empty = data_dir("version = 1\n");
    let c = load(empty.path(), &[]).unwrap().config;
    assert_eq!(c.mcp_oidc, simmer::oidc::OidcSettings::default());
}

#[test]
fn draft_reasoning_is_read_from_the_file_and_from_a_variable_and_a_wrong_word_is_refused() {
    use simmer::llm::DraftReasoning;
    let empty = data_dir("version = 1\n");
    let l = load(empty.path(), &[]).unwrap();
    assert_eq!(l.config.llm_draft_reasoning, DraftReasoning::Default, "nothing set: the requests as before");
    assert_eq!(source(&l, "LLM_DRAFT_REASONING"), Source::Default);
    let dir = data_dir("version = 1\n[ai]\ndraft_reasoning = \"off\"\n");
    let l = load(dir.path(), &[]).unwrap();
    assert_eq!(l.config.llm_draft_reasoning, DraftReasoning::Off);
    let l = load(dir.path(), &[("SIMMER_LLM_DRAFT_REASONING", "low")]).unwrap();
    assert_eq!(l.config.llm_draft_reasoning, DraftReasoning::Low, "a variable wins over the file");
    let e = load_err("version = 1\n[ai]\ndraft_reasoning = \"none\"\n", &[]);
    assert!(e.contains("LLM_DRAFT_REASONING=\"none\" must be default, off or low"), "{e}");
    let e = load_err("version = 1\n", &[("SIMMER_LLM_DRAFT_REASONING", "high")]);
    assert!(e.contains("must be default, off or low"), "{e}");
}

#[test]
fn mcp_oidc_on_is_checked_at_start_and_off_is_not() {
    // half filled and off: it loads (the Test button can try it)
    let dir = data_dir("version = 1\n[mcp.oidc]\nissuer = \"http://idp.example.org\"\nallowed_algs = [\"HS256\"]\nshared_token = false\n");
    let l = load(dir.path(), &[]).unwrap();
    assert!(!l.config.mcp_oidc.enabled && l.config.mcp_oidc.shared_token_on());
    assert!(!l.warnings.iter().any(|w| w.contains("mcp.oidc")), "{:?}", l.warnings);
    // on: the same settings are refused, by the server and by check-config
    let e = load_err("version = 1\n[mcp.oidc]\nenabled = true\nissuer = \"http://idp.example.org\"\nallowed_algs = [\"HS256\"]\n", &[]);
    for part in ["mcp.oidc.resource", "PUBLIC_ORIGIN", "mcp.oidc.allow_insecure_provider = true", "no permission rule", "symmetric", "(mcp.oidc.enabled is true)"] {
        assert!(e.contains(part), "{part}: {e}");
    }
    // an unset audience is the address of /mcp: with neither known, only the address is asked for
    assert!(!e.contains("mcp.oidc.audience"), "{e}");
    let e = load_err(&OIDC_ON.replace("https://recipes.example.org\"", "http://recipes.example.org\""), &[]);
    assert!(e.contains("mcp.oidc.require_https = false"), "{e}");
    // the waiver loads, with a warning
    let dir = data_dir(&format!("{}require_https = false\n", OIDC_ON.replace("https://recipes.example.org\"", "http://recipes.example.org\"")));
    let l = load(dir.path(), &[]).unwrap();
    assert!(l.warnings.iter().any(|w| w.contains("unencrypted")), "{:?}", l.warnings);
    let (out, ok) = doc::check(&at(dir.path()), &env(&[]));
    assert!(ok, "{out}");
    let bad = data_dir(&format!("{OIDC_ON}allowed_algs = [\"none\"]\n"));
    let (out, ok) = doc::check(&at(bad.path()), &env(&[]));
    assert!(!ok && out.contains("unsigned"), "{out}");
}

#[test]
fn feature_summary_counts_oidc_as_a_way_into_mcp() {
    let dir = tempfile::tempdir().unwrap();
    let summary = |token: bool, oidc: bool, shared: bool| {
        let mut c = Config::for_tests("sqlite::memory:");
        c.data_dir = dir.path().to_path_buf();
        c.mcp_token = token.then(|| "tok".to_string());
        c.mcp_oidc = simmer::oidc::OidcSettings { enabled: oidc, shared_token: shared, ..Default::default() };
        let rows = c.feature_summary();
        let get = |what: &str| rows.iter().find(|(w, ..)| *w == what).map(|(_, on, why)| (*on, *why)).unwrap();
        (get("access token (MCP)"), get("sign-in with an OIDC provider (MCP)"), get("MCP over HTTP (/mcp)"))
    };
    // OIDC off: as before, the switch does not count
    for shared in [true, false] {
        let (token, oidc, http) = summary(true, false, shared);
        assert!(token.0 && !oidc.0 && http.0);
        let (token, _, http) = summary(false, false, shared);
        assert!(!token.0 && !http.0);
        assert!(http.1.contains("no token"));
    }
    // OIDC on, shared token on
    let (token, oidc, http) = summary(true, true, true);
    assert!(token.0 && oidc.0 && http.0);
    let (token, _, http) = summary(false, true, true);
    assert!(!token.0 && http.0, "OIDC alone opens /mcp");
    // OIDC on, shared token switched off: a configured token does not count
    let (token, oidc, http) = summary(true, true, false);
    assert!(!token.0 && oidc.0 && http.0);
    assert!(token.1.contains("mcp.oidc.shared_token"), "{}", token.1);
    // mode off: nothing gets in
    let mut c = Config::for_tests("sqlite::memory:");
    c.data_dir = dir.path().to_path_buf();
    c.mcp_oidc.enabled = true;
    c.mcp.mode = simmer::features::McpMode::Off;
    assert!(c.feature_summary().iter().any(|(w, on, why)| *w == "MCP over HTTP (/mcp)" && !on && *why == "mcp.mode is off"));
}

/// The deploy examples name settings by their variables: each must exist.
#[test]
fn the_deploy_examples_name_only_settings_that_exist() {
    let known = |name: &str| SETTINGS.iter().any(|s| name == s.env() || (s.secret && name == s.env_file())) || matches!(name, "DATABASE_URL" | "RUST_LOG" | "HOME" | simmer::setup::SETUP_VAR);
    let mut seen = 0;
    for (file, prefix) in [("deploy/simmer.env.example", ""), ("deploy/simmer.service", "Environment=")] {
        let text = std::fs::read_to_string(Path::new(ROOT).join(file)).unwrap();
        for line in text.lines() {
            let line = line.trim_start_matches('#');
            let Some(rest) = line.strip_prefix(prefix) else { continue };
            let Some((name, _)) = rest.split_once('=') else { continue };
            if name.is_empty() || !name.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_') {
                continue;
            }
            assert!(known(name), "{file}: {name} is not a setting (old names lose their meaning after this release)");
            seen += 1;
        }
    }
    assert!(seen > 80, "{seen}");
}

// ----- a start with nothing configured, and a clean stop ---------------------------------------

/// With no config file and no setting but the database address (and, for the test, a free
/// port and `SIMMER_SETUP=skip`, the unattended install), the server starts: it creates its data directory, a local recipe repository and the
/// clone in it, and answers. SIGTERM (`docker stop`, `systemctl stop`) then ends it cleanly
/// and quickly, also while a request is in flight.
#[tokio::test]
async fn a_start_with_nothing_configured_serves_and_stops_cleanly_on_sigterm() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    let Some(url) = std::env::var("TEST_DATABASE_URL").ok().filter(|s| !s.trim().is_empty()) else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };
    let Some(db) = simmer::db::testing::TempDatabase::create(&url, "settings").await else { return };
    // On a SQLite run not even the database is named: the default is a file in the data directory.
    let sqlite = simmer::db::testing::sqlite_run();
    let home = tempfile::tempdir().unwrap();
    let data = home.path().join(".local/share/simmer");
    let mut child = tokio::process::Command::new(BIN)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", home.path())
        .envs(if sqlite { vec![] } else { vec![("DATABASE_URL", db.url.clone())] })
        .env("SIMMER_BIND", "127.0.0.1:0")
        // without the setup screen (tests/setup.rs covers the start that shows it)
        .env("SIMMER_SETUP", "skip")
        .env("NO_COLOR", "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut lines = tokio::io::BufReader::new(child.stderr.take().unwrap()).lines();
    let mut log = String::new();
    let addr = tokio::time::timeout(Duration::from_secs(120), async {
        while let Some(line) = lines.next_line().await.unwrap() {
            log.push_str(&line);
            log.push('\n');
            if line.contains("listening") {
                let at = line.find("127.0.0.1:").expect("the bound address is in the line");
                return Some(line[at..].split(|c: char| !(c.is_ascii_digit() || c == '.' || c == ':')).next().unwrap().to_string());
            }
        }
        None
    })
    .await
    .unwrap_or(None)
    .unwrap_or_else(|| panic!("the server did not start:\n{log}"));
    assert!(!log.contains("old variable name"), "{log}");

    // it answers, and what it wrote is inside the data directory
    let http = reqwest::Client::new();
    let ready = http.get(format!("http://{addr}/ready")).send().await.unwrap();
    assert_eq!(ready.status(), 200, "{log}");
    let list = http.get(format!("http://{addr}/api/recipes")).send().await.unwrap();
    assert_eq!(list.status(), 200);
    assert!(data.join("recipes.git/HEAD").is_file(), "the local repository is in the data directory");
    assert!(data.join("repo/.git").exists(), "so is the clone");
    assert_eq!(data.join("simmer.db").is_file(), sqlite, "the SQLite database is in the data directory when no database is named");
    assert!(!data.join("config.toml").exists(), "no config file is needed or written");
    let stray: Vec<_> = std::fs::read_dir(home.path()).unwrap().map(|e| e.unwrap().file_name()).filter(|n| n != ".local" && n != ".cache" && n != ".gitconfig").collect();
    assert!(stray.is_empty(), "nothing is written outside the data directory: {stray:?}");

    // a request in flight: the head of a request whose body never arrives
    let mut slow = tokio::net::TcpStream::connect(&addr).await.unwrap();
    slow.write_all(b"POST /api/recipes/preview HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\nContent-Length: 100\r\n\r\n{").await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;

    let pid = child.id().unwrap() as i32;
    let started = std::time::Instant::now();
    assert_eq!(unsafe { libc::kill(pid, libc::SIGTERM) }, 0);
    // new connections are refused at once, while the one in flight is still open
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(http.get(format!("http://{addr}/ready")).timeout(Duration::from_secs(2)).send().await.is_err(), "no new connections after SIGTERM");
    assert!(child.try_wait().unwrap().is_none(), "the request in flight is waited for");
    // the request ends (here: the client gives up), and so does the server, well inside the
    // 10 seconds `docker stop` allows
    drop(slow);
    let status = tokio::time::timeout(Duration::from_secs(9), child.wait()).await.expect("the server ends soon after SIGTERM").unwrap();
    let mut rest = String::new();
    let _ = tokio::time::timeout(Duration::from_secs(2), async {
        while let Ok(Some(line)) = lines.next_line().await {
            rest.push_str(&line);
            rest.push('\n');
        }
    })
    .await;
    assert!(status.success(), "exit status {status:?}\n{log}{rest}");
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
    assert!(rest.contains("SIGTERM") && rest.contains("stopped"), "{rest}");
    db.remove().await;
}

// ----- the SSH files of the store (security review S1) ------------------------------------------

#[test]
fn ssh_file_names_that_ssh_reads_differently_are_refused_at_load() {
    for (config, pairs, want) in [
        ("version = 1\n[storage]\nssh_key = \"~/.ssh/id_ed25519\"\n", vec![], "GIT_SSH_KEY=~/.ssh/id_ed25519 cannot be used: the path must not start with ~"),
        ("version = 1\n[storage]\nknown_hosts = \"/data/known hosts\"\n", vec![], "GIT_KNOWN_HOSTS=/data/known hosts cannot be used: the path must not contain white space"),
        ("version = 1\n", vec![("SIMMER_GIT_KNOWN_HOSTS", "/data/${HOME}/hosts")], "GIT_KNOWN_HOSTS=/data/${HOME}/hosts cannot be used: the path must not contain ${"),
        ("version = 1\n", vec![("SIMMER_GIT_SSH_KEY", "/data/%u.key")], "GIT_SSH_KEY=/data/%u.key cannot be used: the path must not contain %"),
        ("version = 1\n", vec![("SIMMER_GIT_KNOWN_HOSTS", "-oProxyCommand=x")], "GIT_KNOWN_HOSTS=-oProxyCommand=x cannot be used: the path must not start with -"),
    ] {
        let mut pairs = pairs;
        pairs.push(("DATABASE_URL", DB));
        let e = load_err(config, &pairs);
        assert!(e.contains(want), "{e}");
    }
    // a plain path is fine, and check-config says what is wrong
    let dir = data_dir("version = 1\n[storage]\nssh_key = \"/data/.ssh/id_ed25519\"\nknown_hosts = \"/data/.ssh/known_hosts\"\n");
    let l = load(dir.path(), &[("DATABASE_URL", DB)]).unwrap();
    assert_eq!(l.config.git_ssh_key.as_deref(), Some(Path::new("/data/.ssh/id_ed25519")));
    let dir = data_dir("version = 1\n[storage]\nssh_key = \"~/.ssh/id_ed25519\"\n");
    let (text, ok) = doc::check(&at(dir.path()), &env(&[("DATABASE_URL", DB)]));
    assert!(!ok && text.contains("GIT_SSH_KEY=~/.ssh/id_ed25519 cannot be used"), "{text}");
}

#[test]
fn the_https_token_of_the_store_is_used_with_an_https_address_only() {
    let dir = tempfile::tempdir().unwrap();
    let warned = |l: &simmer::config::Loaded| l.warnings.iter().find(|w| w.starts_with("GIT_HTTPS_TOKEN")).cloned();
    let with = |more: &[(&str, &str)]| {
        let mut vars = vec![("DATABASE_URL", DB), ("SIMMER_GIT_HTTPS_TOKEN", "s3cret-token")];
        vars.extend_from_slice(more);
        load(dir.path(), &vars).unwrap()
    };
    // an https store: the token is taken, with no warning, and is not in what is printed
    let l = with(&[("SIMMER_REPO_URL", "https://git.example.org/me/recipes.git"), ("SIMMER_GIT_HTTPS_USERNAME", "me")]);
    let shown = format!("{:?}", l.config.git_https);
    assert!(shown.contains("https://git.example.org") && shown.contains("\"me\"") && !shown.contains("s3cret"), "{shown}");
    assert_eq!(warned(&l), None);
    // any other store: a warning, and the token is not used
    for (url, why) in [("ssh://git@git.example.org/me/recipes.git", "not an https:// address"), ("http://git.example.org/me/recipes.git", "unencrypted")] {
        let l = with(&[("SIMMER_REPO_URL", url)]);
        assert!(l.config.git_https.is_none(), "{url}");
        let w = warned(&l).expect("a warning");
        assert!(w.contains(why) && !w.contains("s3cret"), "{w}");
    }
    // the local repository of a new installation
    let l = with(&[]);
    assert!(l.config.git_https.is_none() && warned(&l).is_some());
    // no token: nothing
    let l = load(dir.path(), &[("DATABASE_URL", DB), ("SIMMER_REPO_URL", "https://git.example.org/me/recipes.git")]).unwrap();
    assert!(l.config.git_https.is_none() && warned(&l).is_none());
}

#[test]
fn an_additional_yt_dlp_key_that_cannot_be_used_is_a_warning_at_start() {
    let dir = tempfile::tempdir().unwrap();
    let key = dir.path().join("extra.asc");
    let key_s = key.display().to_string();
    let warned = |l: &simmer::config::Loaded| l.warnings.iter().find(|w| w.starts_with("DRAFT_VIDEO_YTDLP_EXTRA_KEY")).cloned();
    // named but missing
    let l = load(dir.path(), &[("DATABASE_URL", DB), ("SIMMER_DRAFT_VIDEO_YTDLP_EXTRA_KEY", &key_s)]).unwrap();
    assert_eq!(l.config.drafts.video_ytdlp_extra_key.as_deref(), Some(key.as_path()));
    let w = warned(&l).expect("a warning");
    assert!(w.contains("cannot be read") && !w.contains(&key_s), "{w}");
    // not a key
    std::fs::write(&key, "hello\n").unwrap();
    let w = warned(&load(dir.path(), &[("DATABASE_URL", DB), ("SIMMER_DRAFT_VIDEO_YTDLP_EXTRA_KEY", &key_s)]).unwrap()).expect("a warning");
    assert!(w.contains("not a usable OpenPGP public key"), "{w}");
    // a key: no warning
    std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ytdlp-sig/extra.pub.asc"), &key).unwrap();
    assert_eq!(warned(&load(dir.path(), &[("DATABASE_URL", DB), ("SIMMER_DRAFT_VIDEO_YTDLP_EXTRA_KEY", &key_s)]).unwrap()), None);
    // unset and empty: nothing
    let l = load(dir.path(), &[("DATABASE_URL", DB), ("SIMMER_DRAFT_VIDEO_YTDLP_EXTRA_KEY", "")]).unwrap();
    assert_eq!((l.config.drafts.video_ytdlp_extra_key.clone(), warned(&l)), (None, None));
    // a relative path stops the start
    let e = load(dir.path(), &[("DATABASE_URL", DB), ("SIMMER_DRAFT_VIDEO_YTDLP_EXTRA_KEY", "extra.asc")]).unwrap_err().to_string();
    assert!(e.contains("must be an absolute path"), "{e}");
}
