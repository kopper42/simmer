//! The access token of `/mcp`: where it comes from and how it is replaced without a restart.
//!
//! Two sources, in this order:
//!
//! 1. **Configured**: `mcp.token_file` or `SIMMER_MCP_TOKEN`. The token is then fixed: the
//!    server never writes it, and the "Connect an AI assistant" dialog offers no button.
//! 2. **Generated**: the file `<data directory>/secrets/mcp-token` (mode 600, in a directory
//!    of mode 700), written by [`McpTokenStore::generate`] when an administrator presses
//!    "Generate a token" or "Replace token". It is read once at start.
//!
//! The gate of `/mcp` asks [`McpTokenStore::matches`] on every request, so a replaced token
//! stops working with the next request. Whether `/mcp` answers at all is `mcp.mode`
//! (src/features.rs); a token does not change the mode.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, RwLock};

use base64::Engine;

use crate::config::Config;
use crate::error::{AppError, AppResult};

/// Bytes read from the system's random source for a generated token (256 bits).
const TOKEN_BYTES: usize = 32;

/// The file of a generated token, below the data directory.
pub fn token_path(data_dir: &Path) -> PathBuf {
    data_dir.join("secrets").join("mcp-token")
}

/// The live token of `/mcp` (module docs).
pub struct McpTokenStore {
    /// The token comes from the settings and cannot be replaced here.
    fixed: bool,
    path: PathBuf,
    live: RwLock<Option<String>>,
    /// One generation at a time, so the file and the live value cannot end up different.
    writing: Mutex<()>,
}

impl std::fmt::Debug for McpTokenStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // never the token itself
        f.debug_struct("McpTokenStore").field("fixed", &self.fixed).field("path", &self.path).field("set", &self.is_set()).finish()
    }
}

impl McpTokenStore {
    /// The configured token when there is one, otherwise the generated one from the data
    /// directory (none when the file does not exist). A file that cannot be read is logged
    /// and counts as no token: `/mcp` then lets nobody in until one is generated.
    pub fn open(cfg: &Config) -> Self {
        let path = token_path(&cfg.data_dir);
        let (fixed, token) = match cfg.mcp_token.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
            Some(t) => (true, Some(t.to_string())),
            None => (false, read_token(&path)),
        };
        Self { fixed, path, live: RwLock::new(token), writing: Mutex::new(()) }
    }

    /// The token is set in the config file or the environment, so it cannot be replaced here.
    pub fn is_fixed(&self) -> bool {
        self.fixed
    }

    pub fn is_set(&self) -> bool {
        self.live.read().unwrap_or_else(|e| e.into_inner()).is_some()
    }

    /// The token, for the administrator's dialog.
    pub fn current(&self) -> Option<String> {
        self.live.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Is `presented` the token? Compared in constant time; false when no token exists.
    pub fn matches(&self, presented: &str) -> bool {
        match self.live.read().unwrap_or_else(|e| e.into_inner()).as_deref() {
            Some(token) => crate::auth::ct_eq(token.as_bytes(), presented.as_bytes()),
            None => false,
        }
    }

    /// Make a new random token, write it to the token file and make it the live one. The
    /// token before it stops working at once. With `replace: false` an existing token is
    /// kept and the call is refused (409), so two administrators pressing "Generate" at the
    /// same moment do not each invalidate what the other just copied. A configured token is
    /// never replaced (409).
    pub fn generate(&self, replace: bool) -> AppResult<String> {
        if self.fixed {
            return Err(AppError::Conflict(
                "the MCP token is set in the server's settings (mcp.token_file or SIMMER_MCP_TOKEN) and cannot be replaced here; change the setting and restart, or remove it to manage the token here".into(),
            ));
        }
        let _one = self.writing.lock().unwrap_or_else(|e| e.into_inner());
        if !replace && self.is_set() {
            return Err(AppError::Conflict("this server has an MCP token already; replace it to get a new one".into()));
        }
        let token = random_token()?;
        write_token(&self.path, &token).map_err(|e| AppError::Internal(format!("cannot write the MCP token file {}: {e}", self.path.display())))?;
        *self.live.write().unwrap_or_else(|e| e.into_inner()) = Some(token.clone());
        tracing::info!(file = %self.path.display(), replaced = replace, "a new MCP token was generated");
        Ok(token)
    }
}

/// 32 bytes from the system's random source as URL-safe text (43 characters, no padding).
fn random_token() -> AppResult<String> {
    let mut bytes = [0u8; TOKEN_BYTES];
    getrandom::fill(&mut bytes).map_err(|e| AppError::Internal(format!("the system's random source failed: {e}")))?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}

fn read_token(path: &Path) -> Option<String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Some(text.trim().to_string()).filter(|t| !t.is_empty()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            tracing::warn!(file = %path.display(), error = %e, "cannot read the MCP token file; /mcp lets nobody in until a token is generated");
            None
        }
    }
}

/// Write the token so that no other user of the machine can read it and a reader never sees
/// half of it: a new file of mode 600 next to the target, then a rename over it.
fn write_token(path: &Path, token: &str) -> std::io::Result<()> {
    let dir = path.parent().ok_or_else(|| std::io::Error::other("the token file has no directory"))?;
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)?;
    let tmp = dir.join(format!(".mcp-token.{}.tmp", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let written = (|| {
        let mut f = options.open(&tmp)?;
        f.write_all(token.as_bytes())?;
        f.write_all(b"\n")?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}
