//! Logged-in web sessions for tests that go through the gate (`routes::app`).
//!
//! The access token is for `/mcp` only, so a test that used to send it to the web API sends a
//! session cookie and its CSRF token instead. Included by path
//! (`#[path = "common/session.rs"] mod session;`) from tests that do not use the git fixture.
#![allow(dead_code)]

use std::sync::Arc;

use simmer::auth::{self, AuthState, Epochs, MemEpochStore};
use simmer::ldap::fake::FakeDirectory;
use simmer::ldap::AuthzPolicy;
use simmer::service::AppService;

/// The user most tests log in as.
pub const USER: &str = "tester";

/// A session cookie and the CSRF token that belongs to it.
#[derive(Debug, Clone)]
pub struct Login {
    pub cookie: String,
    pub csrf: String,
}

impl Login {
    fn issue(svc: &AppService, uid: &str, epochs: Epochs) -> Self {
        let secret = svc.cfg.session_secret.as_deref().expect("the test configuration has a session secret");
        let sess = auth::new_session_with(uid, epochs, false);
        Self { cookie: format!("{}={}", auth::SESSION_COOKIE, auth::encode(secret, &sess)), csrf: sess.csrf }
    }

    /// The two headers a logged-in request carries.
    pub fn headers(&self) -> Vec<(&'static str, String)> {
        vec![("cookie", self.cookie.clone()), (auth::CSRF_HEADER, self.csrf.clone())]
    }
}

/// A session of `uid` on a service with a database (the epochs come from its store).
pub async fn login(svc: &AppService, uid: &str) -> Login {
    let epochs = svc.auth.epochs.current(&uid.to_ascii_lowercase()).await.expect("session epochs");
    Login::issue(svc, uid, epochs)
}

const OFFLINE_GLOBAL_EPOCH: i64 = 7;

/// The service with sessions that need neither a database nor a directory (for tests whose
/// pool never connects). `admins` are administrators, everybody else an ordinary user.
pub fn offline_service(svc: &AppService, admins: &[&str]) -> AppService {
    let policy = AuthzPolicy { admin_users: admins.iter().map(|u| u.to_ascii_lowercase()).collect(), ..Default::default() };
    let mut svc = svc.clone();
    svc.auth = Arc::new(AuthState::with_parts(policy, 900, Arc::new(FakeDirectory::new()), Arc::new(MemEpochStore::new(OFFLINE_GLOBAL_EPOCH))));
    svc
}

/// A session of `uid` on a service from [`offline_service`].
pub fn offline_login(svc: &AppService, uid: &str) -> Login {
    Login::issue(svc, uid, Epochs { user: 0, global: OFFLINE_GLOBAL_EPOCH })
}

/// [`offline_service`] and a session of `uid` on it. `admin`: the user is an administrator.
pub fn offline(svc: &AppService, uid: &str, admin: bool) -> (AppService, Login) {
    let admins = [uid];
    let svc = offline_service(svc, if admin { &admins[..] } else { &[] });
    let login = offline_login(&svc, uid);
    (svc, login)
}
