//! Test keys and token signing for the tests of `src/oidc/` and for the mock provider of
//! `tests/common/oidc.rs`. Only in test builds (`cfg(test)` or the `testing` feature).
//!
//! The keys are the fixed files of `tests/fixtures/oidc/` (test keys with no other use), so
//! no test generates an RSA key.

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use jsonwebtoken::{Algorithm, EncodingKey};
use serde_json::{json, Value};

/// One of the fixture keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TestKey {
    RsaA,
    RsaB,
    Ec256,
    Ec384,
    Ed25519,
}

impl TestKey {
    pub const ALL: [TestKey; 5] = [TestKey::RsaA, TestKey::RsaB, TestKey::Ec256, TestKey::Ec384, TestKey::Ed25519];

    fn pem(self) -> &'static str {
        match self {
            TestKey::RsaA => include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/oidc/rsa-a.pem")),
            TestKey::RsaB => include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/oidc/rsa-b.pem")),
            TestKey::Ec256 => include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/oidc/ec-p256.pem")),
            TestKey::Ec384 => include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/oidc/ec-p384.pem")),
            TestKey::Ed25519 => include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/oidc/ed25519.pem")),
        }
    }

    /// The `kid` the key is published with: its file name.
    pub fn kid(self) -> &'static str {
        match self {
            TestKey::RsaA => "rsa-a",
            TestKey::RsaB => "rsa-b",
            TestKey::Ec256 => "ec-p256",
            TestKey::Ec384 => "ec-p384",
            TestKey::Ed25519 => "ed25519",
        }
    }

    /// The algorithm the key signs with by default.
    pub fn alg(self) -> Algorithm {
        match self {
            TestKey::RsaA | TestKey::RsaB => Algorithm::RS256,
            TestKey::Ec256 => Algorithm::ES256,
            TestKey::Ec384 => Algorithm::ES384,
            TestKey::Ed25519 => Algorithm::EdDSA,
        }
    }

    pub fn encoding_key(self) -> EncodingKey {
        let der: String = self.pem().lines().filter(|l| !l.starts_with("-----")).collect();
        let der = STANDARD.decode(der).expect("fixture key is PEM");
        match self {
            TestKey::RsaA | TestKey::RsaB => EncodingKey::from_rsa_der(&der),
            TestKey::Ec256 | TestKey::Ec384 => EncodingKey::from_ec_der(&der),
            TestKey::Ed25519 => EncodingKey::from_ed_der(&der),
        }
    }

    /// The public key as a JWKS entry: `kty` and its parameters, `kid`, `use: sig` and `alg`.
    pub fn jwk(self) -> Value {
        let jwk = jsonwebtoken::jwk::Jwk::from_encoding_key(&self.encoding_key(), self.alg()).expect("public part of a fixture key");
        let mut v = serde_json::to_value(jwk).unwrap();
        v["kid"] = json!(self.kid());
        v["use"] = json!("sig");
        v
    }
}

/// A JSON value as one part of a JWT.
pub fn part(v: &Value) -> String {
    URL_SAFE_NO_PAD.encode(serde_json::to_vec(v).unwrap())
}

/// A token with exactly this header and these claims, signed by `key` with `alg`. The header
/// is not looked at, so it can say anything (another `alg`, a `jku`, ...).
pub fn sign(header: &Value, claims: &Value, key: TestKey, alg: Algorithm) -> String {
    let message = format!("{}.{}", part(header), part(claims));
    let sig = jsonwebtoken::crypto::sign(message.as_bytes(), &key.encoding_key(), alg).expect("signing with a fixture key");
    format!("{message}.{sig}")
}

/// The usual header of a key: `alg`, `typ: at+jwt` and `kid`.
pub fn header(key: TestKey) -> Value {
    json!({"alg": alg_name(key.alg()), "typ": "at+jwt", "kid": key.kid()})
}

pub fn alg_name(a: Algorithm) -> &'static str {
    match a {
        Algorithm::HS256 => "HS256",
        Algorithm::HS384 => "HS384",
        Algorithm::HS512 => "HS512",
        Algorithm::ES256 => "ES256",
        Algorithm::ES384 => "ES384",
        Algorithm::RS256 => "RS256",
        Algorithm::RS384 => "RS384",
        Algorithm::RS512 => "RS512",
        Algorithm::PS256 => "PS256",
        Algorithm::PS384 => "PS384",
        Algorithm::PS512 => "PS512",
        Algorithm::EdDSA => "EdDSA",
        _ => "?",
    }
}

/// The value that removes a field in [`merge`] (a JSON `null` is kept: `"groups": null` is
/// something a provider really sends).
pub const ABSENT: &str = "<absent>";

/// `base` with the fields of `over` put in; a field whose value is [`ABSENT`] is removed.
pub fn merge(base: &Value, over: &Value) -> Value {
    let mut out = base.as_object().cloned().unwrap_or_default();
    if let Some(o) = over.as_object() {
        for (k, v) in o {
            if v == ABSENT {
                out.remove(k);
            } else {
                out.insert(k.clone(), v.clone());
            }
        }
    }
    Value::Object(out)
}

/// Seconds since 1970.
pub fn now() -> u64 {
    jsonwebtoken::get_current_timestamp()
}
