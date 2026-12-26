//! Simmer: a Cooklang recipe index and API.
//!
//! The `.cook` files in a Forgejo Git repository are canonical; Postgres is only the
//! parsed index used for search and the JSON API. See README.md.

pub mod access;
pub mod app_help;
pub mod accounts;
pub mod ai_timing;
pub mod assets;
pub mod auth;
pub mod backup;
pub mod blocking;
pub mod config;
pub mod cooklang;
pub mod db;
pub mod density;
pub mod draft;
pub mod error;
pub mod export_lane;
pub mod features;
pub mod fixed_window;
pub mod git;
pub mod healthcheck;
pub mod identity;
pub mod imagegen;
pub mod import_formats;
pub mod images;
pub mod ldap;
pub mod listen;
pub mod llm;
pub mod logbuf;
pub mod mcp;
pub mod mcp_token;
pub mod metadata_edit;
pub mod models;
pub mod oidc;
pub mod overload;
pub mod picture_metadata;
pub mod providers;
pub mod recipe_lint;
pub mod recipe_note;
pub mod routes;
pub mod scale;
pub mod security_headers;
pub mod server;
pub mod service;
pub mod setup;
pub mod shopping;
pub mod shopping_sync;
pub mod taxonomy;
pub mod user_state;
pub mod ytdlp;
