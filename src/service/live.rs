//! Live settings: how the running server takes a settings change without a restart.
//!
//! [`Live`] holds the current [`AppService`]: the settings (`cfg`) together with everything
//! built from them (the AI clients, the LDAP directory and its authorization policy). The
//! HTTP layer asks [`Live::current`] once at the start of a request and works with that
//! snapshot to the end, so a request in flight keeps the settings it started with, and the
//! gate and the handler of one request never see two different settings.
//!
//! A change ([`Live::apply`]) builds the next snapshot from the one before and swaps it in:
//!
//! * shared and kept: the database pool, the repository and its lock, the sync state, the
//!   login rate limit, the video cache, the MCP token store, the session epochs, the yt-dlp
//!   copies and a running yt-dlp update;
//! * rebuilt only when their own settings changed: the text-model client (not for
//!   `ai.draft_reasoning`, which each draft reads from the settings, so the one inference
//!   slot stays the same), the picture-model
//!   client, the login state (directory, policy, method, local accounts on or off; its
//!   cache of authorization decisions starts empty, so every open session is checked again
//!   with the new settings on its next request), and the OIDC validator of `/mcp` (when
//!   `[mcp.oidc]` changed: its key cache and its memory of the tokens it has seen start
//!   empty, so the first token after the change fetches the provider's keys again, and every
//!   token is logged once more; the 10-second wait of the Test button is kept, one per
//!   server), and the shopping destination (when `[shopping.destination]` changed: its HTTP
//!   client is made again on first use).
//!
//! What a change can touch is decided by the caller (`crate::setup::settings`): settings that
//! need a restart never reach this module, the snapshot keeps the values the process started
//! with for them.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use crate::auth::AuthState;
use crate::config::Config;
use crate::features::Feature;
use crate::ldap::{AuthzPolicy, Directory, LdapDirectory, LdapMethod};
use crate::llm::LlmClient;
use crate::service::AppService;

/// Makes the directory of some settings. The default is the real LDAP client; tests put a
/// fake in its place.
pub type DirectoryFactory = Arc<dyn Fn(&Config) -> Arc<dyn Directory> + Send + Sync>;

/// How this process loads its settings, kept so that the settings API can load them again
/// the same way, and the settings it started with, to tell what needs a restart.
#[derive(Debug, Clone)]
pub struct Boot {
    pub opts: crate::config::load::Options,
    pub env: std::collections::HashMap<String, String>,
    /// The settings as they were resolved when the process started serving.
    pub resolved: crate::config::load::Resolved,
}

struct Inner {
    current: RwLock<AppService>,
    boot: Option<Arc<Boot>>,
    /// One settings change at a time (read the file, validate, write, swap).
    changing: tokio::sync::Mutex<()>,
    directory: RwLock<Option<DirectoryFactory>>,
    /// Counts the swaps; 0 for the settings the process started with.
    generation: AtomicU64,
}

/// The holder of the current settings and the clients built from them (module docs).
#[derive(Clone)]
pub struct Live {
    inner: Arc<Inner>,
}

impl Live {
    /// A holder for a service built in code (tests): it has no settings source, so the
    /// settings API answers that it is unavailable.
    pub fn new(svc: AppService) -> Self {
        Self::build(svc, None)
    }

    /// The holder of a serving process.
    pub fn with_boot(svc: AppService, boot: Boot) -> Self {
        Self::build(svc, Some(Arc::new(boot)))
    }

    fn build(svc: AppService, boot: Option<Arc<Boot>>) -> Self {
        Self { inner: Arc::new(Inner { current: RwLock::new(svc), boot, changing: tokio::sync::Mutex::new(()), directory: RwLock::new(None), generation: AtomicU64::new(0) }) }
    }

    /// How the process loads its settings (`None` for a holder made with [`Live::new`]).
    pub fn boot(&self) -> Option<Arc<Boot>> {
        self.inner.boot.clone()
    }

    /// The snapshot to serve one request with.
    pub fn current(&self) -> AppService {
        self.inner.current.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The settings of the current snapshot.
    pub fn cfg(&self) -> Arc<Config> {
        self.inner.current.read().unwrap_or_else(|e| e.into_inner()).cfg.clone()
    }

    /// How many times the settings were swapped.
    pub fn generation(&self) -> u64 {
        self.inner.generation.load(Ordering::SeqCst)
    }

    /// Hold this across a whole settings change, so two changes cannot interleave.
    pub async fn lock_changes(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.inner.changing.lock().await
    }

    /// Use this directory factory for the snapshots made from now on (tests).
    pub fn set_directory_factory(&self, f: DirectoryFactory) {
        *self.inner.directory.write().unwrap_or_else(|e| e.into_inner()) = Some(f);
    }

    /// The directory of some settings, as the next snapshot would get it.
    pub fn directory_for(&self, cfg: &Config) -> Arc<dyn Directory> {
        match self.inner.directory.read().unwrap_or_else(|e| e.into_inner()).as_ref() {
            Some(f) => f(cfg),
            None => Arc::new(LdapDirectory::from_config(cfg)),
        }
    }

    /// Make `cfg` the settings of every request that starts from now on. Requests in flight
    /// finish with the snapshot they have.
    pub fn apply(&self, cfg: Config) -> AppService {
        let factory = self.inner.directory.read().unwrap_or_else(|e| e.into_inner()).clone();
        let mut current = self.inner.current.write().unwrap_or_else(|e| e.into_inner());
        let next = current.with_settings(cfg, factory.as_ref());
        *current = next.clone();
        self.inner.generation.fetch_add(1, Ordering::SeqCst);
        next
    }
}

/// What the text-model client is built from.
fn llm_inputs(c: &Config) -> impl PartialEq + '_ {
    (c.ai.enabled, &c.llm_base_url, &c.llm_base_url_fallback, &c.llm_model, &c.llm_vision_model, &c.llm_api_key, c.llm_timeout_secs, &c.llm_limits)
}

/// What the picture-model client is built from: its settings and the key it uses, which can be
/// the text endpoint's ([`Config::picture_gen`]), so a change of the text key or address
/// rebuilds it too.
fn imagegen_inputs(c: &Config) -> impl PartialEq {
    (c.ai.on(Feature::PictureGen), c.picture_gen())
}

/// What the directory client is built from.
fn directory_inputs(c: &Config) -> impl PartialEq + '_ {
    (&c.ldap_url, &c.ldap_bind_dn, &c.ldap_bind_password, &c.ldap_tls_ca, &c.ldap_user_base, &c.ldap_user_filter)
}

/// What the rest of the login state is built from.
fn login_inputs(c: &Config) -> impl PartialEq + '_ {
    let s = &c.security;
    (&c.ldap_name_pattern, c.auth_local_enabled, &s.ldap_allowed_group, &s.ldap_allowed_users, &s.ldap_admin_group, &s.admin_users, s.authz_recheck_secs)
}

impl AppService {
    /// The same service with other settings: what stays shared and what is rebuilt is in the
    /// module docs of [`crate::service::live`].
    pub fn with_settings(&self, cfg: Config, directory: Option<&DirectoryFactory>) -> AppService {
        let old = &*self.cfg;
        let mut next = self.clone();
        if llm_inputs(old) != llm_inputs(&cfg) {
            next.llm = Arc::new(LlmClient::new(&cfg));
            // what another model said, or did not know, about shopping aisles is not kept
            next.shopping_suggestions = Arc::default();
        }
        if imagegen_inputs(old) != imagegen_inputs(&cfg) {
            next.imagegen = Arc::new(crate::imagegen::ImageGenClient::for_config(&cfg));
        }
        let directory_changed = directory_inputs(old) != directory_inputs(&cfg);
        if old.shopping_destination != cfg.shopping_destination {
            // a new destination for the new settings; requests in flight keep the old one
            next.shopping_dest = Arc::default();
        }
        if self.oidc.settings() != &cfg.mcp_oidc {
            next.oidc = Arc::new(self.oidc.rebuilt(cfg.mcp_oidc.clone()));
        }
        if directory_changed || login_inputs(old) != login_inputs(&cfg) {
            let dir: Arc<dyn Directory> = match (directory_changed, directory) {
                (false, _) => self.auth.directory.clone(),
                (true, Some(f)) => f(&cfg),
                (true, None) => Arc::new(LdapDirectory::from_config(&cfg)),
            };
            let mut auth = AuthState::with_parts(AuthzPolicy::from_config(&cfg), cfg.security.authz_recheck_secs, dir, self.auth.epochs.clone());
            auth.local = cfg.auth_local_enabled.then(|| self.pool.clone());
            auth.ldap = LdapMethod::from_config(&cfg);
            next.auth = Arc::new(auth);
        }
        next.cfg = Arc::new(cfg);
        next
    }
}
