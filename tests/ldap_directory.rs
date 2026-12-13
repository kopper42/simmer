//! The real LDAP client (`ldap::LdapDirectory`) against a small LDAP server in this file. The
//! server speaks just enough of the protocol for what the client sends (StartTLS or ldaps,
//! simple bind, search, unbind), with the certificate in tests/fixtures/ldap (a test CA, valid
//! for `localhost` and 127.0.0.1, never used anywhere else). It records every connection,
//! bind and search, and can be told to stop answering at one step or to close the connection
//! after the user search, so the tests can count handshakes and check that every failure is a
//! directory outage and never an allowed login.
//!
//! No database: the session epochs are in memory.

use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use simmer::auth::{new_session_from, AuthState, MemEpochStore, SessionCheck};
use simmer::config::Config;
use simmer::error::AppError;
use simmer::ldap::{AuthzPolicy, LdapDirectory, LdapMethod};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/ldap");
const SVC_DN: &str = "uid=simmer,ou=services,dc=example,dc=org";
const SVC_PW: &str = "service-password";
const USERS: &str = "ou=users,dc=example,dc=org";
const G: &str = "cn=recipes,ou=groups,dc=example,dc=org";
const A: &str = "cn=recipe-admins,ou=groups,dc=example,dc=org";

// ----- the test server ---------------------------------------------------------------------

/// What the server saw, per connection (the first field of each record is the connection).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Ev {
    Connect,
    StartTls,
    Bind { dn: String, ok: bool },
    /// a search, with the name the connection was bound as at the time
    Search { base: String, bound: Option<String> },
    Unbind,
}

/// Where the server stops answering (it keeps the connection open and reads until the
/// client goes away).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stall {
    Never,
    StartTls,
    ServiceBind,
    UserSearch,
    GroupSearch,
    UserBind,
}

#[derive(Debug, Clone)]
struct Behaviour {
    stall: Stall,
    /// close the connection right after answering a search of the users base
    close_after_user_search: bool,
}

struct Shared {
    events: Mutex<Vec<(usize, Ev)>>,
    behaviour: Mutex<Behaviour>,
    next_conn: AtomicUsize,
    acceptor: native_tls::TlsAcceptor,
    /// uid, dn, password
    users: Vec<(&'static str, String, &'static str)>,
    /// group dn, members (uids and/or dns)
    groups: Vec<(&'static str, Vec<String>)>,
}

struct LdapServer {
    port: u16,
    ldaps: bool,
    shared: Arc<Shared>,
}

impl LdapServer {
    fn start(ldaps: bool) -> Self {
        let cert = std::fs::read(format!("{FIXTURES}/server.pem")).unwrap();
        let key = std::fs::read(format!("{FIXTURES}/server.key")).unwrap();
        let identity = native_tls::Identity::from_pkcs8(&cert, &key).unwrap();
        let acceptor = native_tls::TlsAcceptor::new(identity).unwrap();
        let dn = |uid: &str| format!("uid={uid},{USERS}");
        let shared = Arc::new(Shared {
            events: Mutex::new(Vec::new()),
            behaviour: Mutex::new(Behaviour { stall: Stall::Never, close_after_user_search: false }),
            next_conn: AtomicUsize::new(0),
            acceptor,
            users: vec![("alex", dn("alex"), "alex-pw"), ("sam", dn("sam"), "sam-pw"), ("backup", dn("backup"), "backup-pw")],
            // sam by memberUid, alex by member DN; alex is the administrator
            groups: vec![(G, vec!["sam".into(), dn("alex")]), (A, vec!["alex".into()])],
        });
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let s = shared.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let s = s.clone();
                std::thread::spawn(move || {
                    let id = s.next_conn.fetch_add(1, Ordering::SeqCst);
                    let _ = handle(stream, id, ldaps, &s);
                });
            }
        });
        Self { port, ldaps, shared }
    }

    fn url(&self) -> String {
        format!("{}://localhost:{}", if self.ldaps { "ldaps" } else { "ldap" }, self.port)
    }

    fn set(&self, f: impl FnOnce(&mut Behaviour)) {
        f(&mut self.shared.behaviour.lock().unwrap());
    }

    fn events(&self) -> Vec<(usize, Ev)> {
        self.shared.events.lock().unwrap().clone()
    }

    fn clear(&self) {
        self.shared.events.lock().unwrap().clear();
    }

    fn connections(&self) -> usize {
        self.events().iter().filter(|(_, e)| *e == Ev::Connect).count()
    }

    fn binds(&self) -> Vec<(usize, String, bool)> {
        self.events().into_iter().filter_map(|(c, e)| if let Ev::Bind { dn, ok } = e { Some((c, dn, ok)) } else { None }).collect()
    }

    fn searches(&self) -> Vec<(usize, String, Option<String>)> {
        self.events().into_iter().filter_map(|(c, e)| if let Ev::Search { base, bound } = e { Some((c, base, bound)) } else { None }).collect()
    }
}

fn log(s: &Shared, id: usize, ev: Ev) {
    s.events.lock().unwrap().push((id, ev));
}

/// Read until the client closes the connection, answering nothing.
fn hold(s: &mut impl Read) {
    let mut buf = [0u8; 1024];
    while matches!(s.read(&mut buf), Ok(n) if n > 0) {}
}

fn handle(mut tcp: TcpStream, id: usize, ldaps: bool, s: &Shared) -> io::Result<()> {
    let _ = tcp.set_nodelay(true);
    log(s, id, Ev::Connect);
    let stall = s.behaviour.lock().unwrap().stall;
    if ldaps {
        if stall == Stall::StartTls {
            hold(&mut tcp);
            return Ok(());
        }
        let tls = s.acceptor.accept(tcp).map_err(|e| io::Error::other(e.to_string()))?;
        return serve(tls, id, s);
    }
    let Some((msgid, tag, _)) = read_message(&mut tcp)? else { return Ok(()) };
    if tag != 0x77 {
        return Ok(()); // the client always starts with StartTLS
    }
    if stall == Stall::StartTls {
        hold(&mut tcp);
        return Ok(());
    }
    let name = tlv(0x8a, b"1.3.6.1.4.1.1466.20037");
    tcp.write_all(&message(&msgid, 0x78, &[result_body(0), name].concat()))?;
    log(s, id, Ev::StartTls);
    let tls = s.acceptor.accept(tcp).map_err(|e| io::Error::other(e.to_string()))?;
    serve(tls, id, s)
}

fn serve(mut c: impl Read + Write, id: usize, s: &Shared) -> io::Result<()> {
    let mut bound: Option<String> = None;
    loop {
        let Some((msgid, tag, body)) = read_message(&mut c)? else { return Ok(()) };
        let b = s.behaviour.lock().unwrap().clone();
        match tag {
            // bind request: version, name, [0] simple password
            0x60 => {
                let parts = tlvs(&body);
                let dn = String::from_utf8_lossy(parts[1].1).into_owned();
                let password = String::from_utf8_lossy(parts[2].1).into_owned();
                let service = dn == SVC_DN;
                if (service && b.stall == Stall::ServiceBind) || (!service && b.stall == Stall::UserBind) {
                    hold(&mut c);
                    return Ok(());
                }
                let ok = !password.is_empty()
                    && if service { password == SVC_PW } else { s.users.iter().any(|(_, d, p)| d.eq_ignore_ascii_case(&dn) && *p == password) };
                bound = ok.then(|| dn.clone());
                log(s, id, Ev::Bind { dn, ok });
                c.write_all(&message(&msgid, 0x61, &result_body(if ok { 0 } else { 49 })))?;
            }
            // search request: base, scope, deref, size, time, typesOnly, filter, attributes
            0x63 => {
                let parts = tlvs(&body);
                let base = String::from_utf8_lossy(parts[0].1).into_owned();
                let users = base.eq_ignore_ascii_case(USERS);
                if (users && b.stall == Stall::UserSearch) || (!users && b.stall == Stall::GroupSearch) {
                    hold(&mut c);
                    return Ok(());
                }
                log(s, id, Ev::Search { base: base.clone(), bound: bound.clone() });
                if bound.as_deref() != Some(SVC_DN) {
                    // only the service account may search
                    c.write_all(&message(&msgid, 0x65, &result_body(50)))?;
                    continue;
                }
                let mut eq = Vec::new();
                equalities(parts[6].0, parts[6].1, &mut eq);
                let has = |attr: &str, v: &str| eq.iter().any(|(a, x)| a == attr && x.eq_ignore_ascii_case(v));
                if users {
                    for (uid, dn, _) in &s.users {
                        if has("uid", uid) {
                            let attrs = tlv(0x30, &tlv(0x30, &[tlv(0x04, b"uid"), tlv(0x31, &tlv(0x04, uid.as_bytes()))].concat()));
                            c.write_all(&message(&msgid, 0x64, &[tlv(0x04, dn.as_bytes()), attrs].concat()))?;
                        }
                    }
                    c.write_all(&message(&msgid, 0x65, &result_body(0)))?;
                    if b.close_after_user_search {
                        return Ok(());
                    }
                } else {
                    match s.groups.iter().find(|(g, _)| g.eq_ignore_ascii_case(&base)) {
                        None => c.write_all(&message(&msgid, 0x65, &result_body(32)))?,
                        Some((g, members)) => {
                            let member = members.iter().any(|m| has("memberuid", m) || has("member", m) || has("uniquemember", m));
                            if member {
                                c.write_all(&message(&msgid, 0x64, &[tlv(0x04, g.as_bytes()), tlv(0x30, b"")].concat()))?;
                            }
                            c.write_all(&message(&msgid, 0x65, &result_body(0)))?;
                        }
                    }
                }
            }
            0x42 => {
                log(s, id, Ev::Unbind);
                return Ok(());
            }
            _ => return Ok(()),
        }
    }
}

/// The equality assertions of a filter (attribute in lowercase, value), wherever they are.
fn equalities(tag: u8, body: &[u8], out: &mut Vec<(String, String)>) {
    match tag {
        0xa0..=0xa2 => {
            for (t, b) in tlvs(body) {
                equalities(t, b, out);
            }
        }
        0xa3 => {
            let kv = tlvs(body);
            out.push((String::from_utf8_lossy(kv[0].1).to_ascii_lowercase(), String::from_utf8_lossy(kv[1].1).into_owned()));
        }
        _ => {}
    }
}

fn result_body(code: u8) -> Vec<u8> {
    [tlv(0x0a, &[code]), tlv(0x04, b""), tlv(0x04, b"")].concat()
}

fn message(msgid: &[u8], op: u8, body: &[u8]) -> Vec<u8> {
    tlv(0x30, &[tlv(0x02, msgid), tlv(op, body)].concat())
}

fn tlv(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    let n = body.len();
    if n < 0x80 {
        out.push(n as u8);
    } else {
        let bytes: Vec<u8> = n.to_be_bytes().into_iter().skip_while(|b| *b == 0).collect();
        out.push(0x80 | bytes.len() as u8);
        out.extend(bytes);
    }
    out.extend_from_slice(body);
    out
}

fn tlvs(mut b: &[u8]) -> Vec<(u8, &[u8])> {
    let mut out = Vec::new();
    while !b.is_empty() {
        let (len, hl) = length(&b[1..]);
        let start = 1 + hl;
        out.push((b[0], &b[start..start + len]));
        b = &b[start + len..];
    }
    out
}

fn length(b: &[u8]) -> (usize, usize) {
    if b[0] < 0x80 {
        return (b[0] as usize, 1);
    }
    let n = (b[0] & 0x7f) as usize;
    (b[1..=n].iter().fold(0usize, |l, x| (l << 8) | *x as usize), 1 + n)
}

/// One LDAP message: (message id bytes, protocol op tag, op body). `None` at the end.
fn read_message(r: &mut impl Read) -> io::Result<Option<(Vec<u8>, u8, Vec<u8>)>> {
    let mut head = [0u8; 2];
    match r.read_exact(&mut head) {
        Ok(()) => {}
        Err(e) if matches!(e.kind(), io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset) => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = if head[1] < 0x80 {
        head[1] as usize
    } else {
        let mut l = vec![0u8; (head[1] & 0x7f) as usize];
        r.read_exact(&mut l)?;
        l.iter().fold(0usize, |a, x| (a << 8) | *x as usize)
    };
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)?;
    let parts = tlvs(&body);
    Ok(Some((parts[0].1.to_vec(), parts[1].0, parts[1].1.to_vec())))
}

// ----- the client --------------------------------------------------------------------------

fn config(server: &LdapServer) -> Config {
    let mut c = Config::for_tests("postgres://unused");
    c.ldap_url = server.url();
    c.ldap_bind_dn = SVC_DN.into();
    c.ldap_bind_password = Some(SVC_PW.into());
    c.ldap_tls_ca = Some(format!("{FIXTURES}/ca.pem").into());
    c.ldap_user_base = USERS.into();
    c
}

fn both_groups() -> AuthzPolicy {
    AuthzPolicy { allowed_group: Some(G.into()), admin_group: Some(A.into()), ..Default::default() }
}

fn state_with(dir: LdapDirectory, policy: AuthzPolicy) -> AuthState {
    AuthState::with_parts(policy, 900, Arc::new(dir), Arc::new(MemEpochStore::new(1)))
}

/// Logins of a user in the allowed group who is not an administrator: the case with the most
/// directory work (the user search, the user's bind, both group checks).
#[tokio::test]
#[ignore = "measurement; run with --ignored --nocapture"]
async fn measure_login() {
    let server = LdapServer::start(false);
    let st = state_with(LdapDirectory::from_config(&config(&server)), both_groups());
    st.login("sam", "sam-pw").await.unwrap(); // warm up
    server.clear();
    let n = 50;
    let t = Instant::now();
    for _ in 0..n {
        let out = st.login("sam", "sam-pw").await.unwrap();
        assert!(!out.admin);
    }
    let per = t.elapsed() / n;
    let conns = server.connections() as f64 / n as f64;
    let binds = server.binds().len() as f64 / n as f64;
    println!("MEASURE ldap login (sam, both groups): {per:?} per login, {conns} connections, {binds} binds per login");

    // the same steps without a scope: one connection per step, as before the connection reuse
    let dir = LdapDirectory::from_config(&config(&server));
    server.clear();
    let t = Instant::now();
    for _ in 0..n {
        let user = simmer::ldap::authenticate(&dir, "sam", "sam-pw").await.unwrap();
        assert!(simmer::ldap::authorize(&both_groups(), &dir, &user).await.unwrap().allowed);
    }
    let per = t.elapsed() / n;
    let conns = server.connections() as f64 / n as f64;
    println!("MEASURE ldap login steps without a scope: {per:?} per login, {conns} connections per login");
}

fn state(server: &LdapServer, policy: AuthzPolicy) -> AuthState {
    state_with(LdapDirectory::from_config(&config(server)), policy)
}

/// The connections that bound as the service account, and the ones that bound as someone else.
fn connection_kinds(server: &LdapServer) -> (Vec<usize>, Vec<usize>) {
    let binds = server.binds();
    let service: Vec<usize> = binds.iter().filter(|(_, dn, _)| dn == SVC_DN).map(|(c, _, _)| *c).collect();
    let user: Vec<usize> = binds.iter().filter(|(_, dn, _)| dn != SVC_DN).map(|(c, _, _)| *c).collect();
    (service, user)
}

/// Every search was made by the service account on a service connection, no connection was
/// bound as both, and every connection was closed with an unbind.
fn assert_separate_connections(server: &LdapServer) {
    let (service, user) = connection_kinds(server);
    for c in &user {
        assert!(!service.contains(c), "connection {c} was bound as the service account and as a user: {:?}", server.events());
    }
    for (c, base, bound) in server.searches() {
        assert!(service.contains(&c) && bound.as_deref() == Some(SVC_DN), "search of {base} on connection {c} bound as {bound:?}");
    }
}

fn unbinds(server: &LdapServer) -> usize {
    server.events().iter().filter(|(_, e)| *e == Ev::Unbind).count()
}

/// The ldap3 driver closes the socket after the unbind is sent; give the server's thread a
/// moment to read it.
async fn settle() {
    tokio::time::sleep(Duration::from_millis(100)).await;
}

#[tokio::test]
async fn a_login_takes_one_service_connection_and_one_user_bind() {
    let server = LdapServer::start(false);
    let st = state(&server, both_groups());

    // in the allowed group, not an administrator: the user search and both group checks
    let out = st.login("sam", "sam-pw").await.unwrap();
    assert_eq!((out.uid.as_str(), out.admin), ("sam", false));
    settle().await;
    assert_eq!(server.connections(), 2, "{:?}", server.events());
    let (service, user) = connection_kinds(&server);
    assert_eq!((service.len(), user.len()), (1, 1), "one bind each: {:?}", server.binds());
    assert!(server.binds().iter().all(|(_, _, ok)| *ok));
    let bases: Vec<String> = server.searches().into_iter().map(|(_, b, _)| b).collect();
    assert_eq!(bases, [USERS, A, G], "the user, then the admin group, then the allowed group");
    assert_separate_connections(&server);
    assert_eq!(unbinds(&server), 2, "both connections are closed: {:?}", server.events());

    // the administrator: the allowed group is not asked
    server.clear();
    let out = st.login("alex", "alex-pw").await.unwrap();
    assert!(out.admin);
    settle().await;
    assert_eq!(server.connections(), 2);
    assert_eq!(server.searches().into_iter().map(|(_, b, _)| b).collect::<Vec<_>>(), [USERS, A]);
    assert_separate_connections(&server);

    // found, right password, in neither group
    server.clear();
    assert!(matches!(st.login("backup", "backup-pw").await, Err(AppError::Forbidden(_))));
    assert_eq!(server.connections(), 2);
    assert_separate_connections(&server);

    // a wrong password: refused before any group is asked
    server.clear();
    assert!(matches!(st.login("sam", "wrong").await, Err(AppError::Unauthorized(_))));
    assert_eq!(server.connections(), 2);
    assert_eq!(server.searches().len(), 1);
    assert_eq!(server.binds().iter().map(|(_, dn, ok)| (dn.as_str(), *ok)).collect::<Vec<_>>(), [(SVC_DN, true), ("uid=sam,ou=users,dc=example,dc=org", false)]);
    assert_separate_connections(&server);

    // nobody of that name: the same answer, and no bind as a user
    server.clear();
    assert!(matches!(st.login("ghost", "pw").await, Err(AppError::Unauthorized(_))));
    assert_eq!((server.connections(), connection_kinds(&server).1.len()), (1, 0));
    settle().await;
    assert_eq!(unbinds(&server), 1);
}

#[tokio::test]
async fn two_logins_never_share_a_connection() {
    let server = LdapServer::start(false);
    let st = state(&server, both_groups());
    let (a, b) = tokio::join!(st.login("sam", "sam-pw"), st.login("alex", "alex-pw"));
    assert!(!a.unwrap().admin && b.unwrap().admin);
    assert_eq!(server.connections(), 4, "{:?}", server.events());
    let (service, user) = connection_kinds(&server);
    assert_eq!((service.len(), user.len()), (2, 2));
    assert_separate_connections(&server);
    // each service connection searched for exactly one user
    for c in service {
        assert_eq!(server.searches().iter().filter(|(x, b, _)| *x == c && b == USERS).count(), 1);
    }
    // and nothing is kept after a login: the next one connects again
    server.clear();
    st.login("sam", "sam-pw").await.unwrap();
    assert_eq!(server.connections(), 2);
}

#[tokio::test]
async fn the_membership_recheck_uses_one_connection() {
    let server = LdapServer::start(false);
    let st = state_with(LdapDirectory::from_config(&config(&server)), both_groups()).with_clock({
        let t = Arc::new(AtomicUsize::new(1_000));
        move || t.fetch_add(1_000, Ordering::SeqCst) as u64
    });
    let out = st.login("sam", "sam-pw").await.unwrap();
    let sess = new_session_from(&out);
    server.clear();
    // the clock has moved past the re-check interval
    assert_eq!(st.validate(&sess).await, SessionCheck::Valid { admin: false });
    settle().await;
    assert_eq!(server.connections(), 1, "{:?}", server.events());
    assert_eq!(server.searches().into_iter().map(|(_, b, _)| b).collect::<Vec<_>>(), [USERS, A, G]);
    assert_separate_connections(&server);
    assert_eq!(unbinds(&server), 1);
}

/// A directory that stops answering at any step: the login fails as the directory being
/// unreachable (never as a wrong password, never allowed), within the limit of one step.
#[tokio::test]
async fn a_directory_that_does_not_answer_is_unreachable_not_a_wrong_password() {
    for ldaps in [false, true] {
        let server = LdapServer::start(ldaps);
        for stall in [Stall::StartTls, Stall::ServiceBind, Stall::UserSearch, Stall::UserBind, Stall::GroupSearch] {
            server.set(|b| b.stall = stall);
            let st = state_with(LdapDirectory::from_config(&config(&server)).with_timeout(Duration::from_millis(300)), both_groups());
            let t = Instant::now();
            let r = st.login("sam", "sam-pw").await;
            let took = t.elapsed();
            assert!(matches!(&r, Err(AppError::Internal(m)) if m.starts_with("cannot")), "ldaps={ldaps} {stall:?}: {r:?}");
            assert!(took < Duration::from_secs(3), "ldaps={ldaps} {stall:?} took {took:?}");
        }
        // a re-check that cannot be made is "unavailable" (and the grace of a recent answer applies, src/auth.rs)
        server.set(|b| b.stall = Stall::Never);
        let st = state_with(LdapDirectory::from_config(&config(&server)).with_timeout(Duration::from_millis(300)), both_groups()).with_clock({
            let t = Arc::new(AtomicUsize::new(1_000));
            move || t.fetch_add(10_000, Ordering::SeqCst) as u64
        });
        let sess = new_session_from(&st.login("sam", "sam-pw").await.unwrap());
        server.set(|b| b.stall = Stall::GroupSearch);
        assert!(matches!(st.validate(&sess).await, SessionCheck::Unavailable(_)), "ldaps={ldaps}");
    }
}

/// The directory closes the service connection after the user search: the group checks that
/// would have used it fail, and the login fails closed.
#[tokio::test]
async fn a_connection_dropped_before_the_group_check_fails_the_login() {
    let server = LdapServer::start(false);
    server.set(|b| b.close_after_user_search = true);
    let st = state(&server, both_groups());
    let r = st.login("sam", "sam-pw").await;
    assert!(matches!(&r, Err(AppError::Internal(m)) if m == "cannot check Simmer access right now"), "{r:?}");
    let r = st.login("alex", "alex-pw").await;
    assert!(matches!(&r, Err(AppError::Internal(_))), "{r:?}");
    // without groups nothing else is asked after the search, and the login goes through
    let st = state(&server, AuthzPolicy::default());
    assert_eq!(st.login("sam", "sam-pw").await.unwrap().uid, "sam");
}

#[tokio::test]
async fn ldaps_needs_no_starttls() {
    let server = LdapServer::start(true);
    let st = state(&server, both_groups());
    assert!(st.login("alex", "alex-pw").await.unwrap().admin);
    assert_eq!(server.connections(), 2);
    assert!(!server.events().iter().any(|(_, e)| *e == Ev::StartTls));
    assert_separate_connections(&server);
}

#[tokio::test]
async fn the_simple_method_binds_once_and_searches_nothing() {
    let server = LdapServer::start(false);
    let mut cfg = config(&server);
    cfg.ldap_bind_password = None;
    cfg.ldap_name_pattern = "uid={name},ou=users,dc=example,dc=org".into();
    let method = LdapMethod::from_config(&cfg);
    assert_eq!(method.name(), "simple");
    let st = state_with(LdapDirectory::from_config(&cfg), both_groups()).with_ldap(method);
    let out = st.login("Sam", "sam-pw").await.unwrap();
    assert_eq!((out.uid.as_str(), out.admin), ("sam", false));
    assert_eq!(server.connections(), 1);
    assert_eq!(server.binds().iter().map(|(_, dn, ok)| (dn.as_str(), *ok)).collect::<Vec<_>>(), [("uid=Sam,ou=users,dc=example,dc=org", true)], "the name as typed");
    assert!(server.searches().is_empty());
    assert!(matches!(st.login("sam", "wrong").await, Err(AppError::Unauthorized(_))));
}

/// The CA file is read when the directory is made from the settings, not at each connection.
/// One that cannot be used does not stop the directory from being made: every login fails as
/// the directory being unreachable.
#[tokio::test]
async fn the_ca_is_read_once_and_a_bad_one_fails_every_login() {
    let server = LdapServer::start(false);
    let tmp = tempfile::tempdir().unwrap();
    let ca = tmp.path().join("ca.pem");
    std::fs::copy(format!("{FIXTURES}/ca.pem"), &ca).unwrap();
    let mut cfg = config(&server);
    cfg.ldap_tls_ca = Some(ca.clone());
    let st = state_with(LdapDirectory::from_config(&cfg), both_groups());
    std::fs::remove_file(&ca).unwrap();
    assert_eq!(st.login("sam", "sam-pw").await.unwrap().uid, "sam", "the CA was read when the settings were loaded");

    // missing, not a certificate, or not the CA of the server's certificate (the system's)
    std::fs::write(tmp.path().join("junk.pem"), "not a certificate").unwrap();
    for ca in [Some(tmp.path().join("missing.pem")), Some(tmp.path().join("junk.pem")), None] {
        cfg.ldap_tls_ca = ca.clone();
        server.clear();
        let st = state_with(LdapDirectory::from_config(&cfg), both_groups());
        let r = st.login("sam", "sam-pw").await;
        assert!(matches!(&r, Err(AppError::Internal(m)) if m == "cannot reach the login directory right now"), "{ca:?}: {r:?}");
        assert!(server.binds().is_empty(), "{ca:?}: nothing was sent");
    }
}

