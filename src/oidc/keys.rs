//! The provider's signing keys: reading a JWKS entry by entry, and choosing the one key that
//! may check a token.
//!
//! The crate's `JwkSet` is not used: it fails as a whole on one entry it does not know, and
//! its `find(kid)` takes the first key with the `kid`. Providers publish encryption keys and
//! other algorithms beside their signing keys, so each entry is read on its own, and what
//! cannot be read or is not a public signing key Simmer supports is skipped.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use jsonwebtoken::{Algorithm, DecodingKey};
use serde_json::{Map, Value};

/// The algorithms Simmer checks signatures with. The settings loader accepts exactly these.
pub const SUPPORTED_ALGS: &[&str] = &["RS256", "RS384", "RS512", "PS256", "PS384", "PS512", "ES256", "ES384", "EdDSA"];

/// The smallest RSA modulus accepted (RFC 7518, section 3.3).
const MIN_RSA_BITS: usize = 2048;

/// The type of a key, with its curve.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyKind {
    Rsa,
    P256,
    P384,
    Ed25519,
}

impl KeyKind {
    /// The key type an algorithm needs.
    pub fn for_alg(alg: Algorithm) -> Option<KeyKind> {
        use Algorithm::*;
        match alg {
            RS256 | RS384 | RS512 | PS256 | PS384 | PS512 => Some(KeyKind::Rsa),
            ES256 => Some(KeyKind::P256),
            ES384 => Some(KeyKind::P384),
            EdDSA => Some(KeyKind::Ed25519),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            KeyKind::Rsa => "RSA",
            KeyKind::P256 => "EC P-256",
            KeyKind::P384 => "EC P-384",
            KeyKind::Ed25519 => "OKP Ed25519",
        }
    }
}

/// An algorithm name from [`SUPPORTED_ALGS`]; `None` for anything else, `none` and `HS*`
/// included.
pub fn supported_alg(name: &str) -> Option<Algorithm> {
    if !SUPPORTED_ALGS.contains(&name) {
        return None;
    }
    name.parse().ok()
}

/// One usable public key of the set.
#[derive(Clone)]
pub struct Key {
    pub kid: Option<String>,
    /// The entry's `alg`, when it has one.
    pub alg: Option<String>,
    pub kind: KeyKind,
    pub decoding: DecodingKey,
}

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Key").field("kid", &self.kid).field("alg", &self.alg).field("kind", &self.kind).finish()
    }
}

impl Key {
    /// Whether this key may check a token signed with `alg`. `use` and `key_ops` were
    /// checked when the entry was read.
    pub fn fits(&self, alg: Algorithm, name: &str) -> bool {
        KeyKind::for_alg(alg) == Some(self.kind) && self.alg.as_deref().is_none_or(|a| a == name)
    }
}

/// A key set as read: the usable keys, and how many entries were skipped.
#[derive(Debug, Clone, Default)]
pub struct KeySet {
    pub keys: Vec<Key>,
    pub skipped: usize,
}

/// Read the `keys` array of a JWKS document. `Err` only when there is no such array.
pub fn parse_set(doc: &Map<String, Value>) -> Result<KeySet, String> {
    let Some(Value::Array(entries)) = doc.get("keys") else {
        return Err("the key set has no \"keys\" array".into());
    };
    let mut set = KeySet::default();
    for e in entries {
        match e.as_object().and_then(parse_key) {
            Some(k) => set.keys.push(k),
            None => set.skipped += 1,
        }
    }
    Ok(set)
}

fn b64(v: Option<&Value>) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(v?.as_str()?).ok()
}

/// One entry, or `None` when it is not a public signing key Simmer can use.
fn parse_key(e: &Map<String, Value>) -> Option<Key> {
    let opt_str = |name: &str| -> Option<Option<String>> {
        match e.get(name) {
            None => Some(None),
            Some(Value::String(s)) => Some(Some(s.clone())),
            Some(_) => None,
        }
    };
    let kid = opt_str("kid")?;
    let alg = opt_str("alg")?;
    if opt_str("use")?.is_some_and(|u| u != "sig") {
        return None;
    }
    match e.get("key_ops") {
        None => {}
        Some(Value::Array(ops)) if ops.iter().any(|o| o == "verify") => {}
        Some(_) => return None,
    }
    // A key with an algorithm Simmer does not check (an encryption algorithm, HS256) is not
    // a signing key for it, whatever its type.
    if let Some(a) = &alg
        && supported_alg(a).is_none()
    {
        return None;
    }
    let (kind, decoding) = match e.get("kty")?.as_str()? {
        "RSA" => {
            let n = b64(e.get("n"))?;
            let ex = b64(e.get("e"))?;
            let bits = n.iter().position(|b| *b != 0).map_or(0, |i| (n.len() - i) * 8 - n[i].leading_zeros() as usize);
            if bits < MIN_RSA_BITS || ex.is_empty() || ex.len() > 8 {
                return None;
            }
            (KeyKind::Rsa, DecodingKey::from_rsa_raw_components(&n, &ex))
        }
        "EC" => {
            let (kind, len) = match e.get("crv")?.as_str()? {
                "P-256" => (KeyKind::P256, 32),
                "P-384" => (KeyKind::P384, 48),
                _ => return None,
            };
            let x = b64(e.get("x"))?;
            let y = b64(e.get("y"))?;
            if x.len() != len || y.len() != len {
                return None;
            }
            let mut point = Vec::with_capacity(1 + 2 * len);
            point.push(0x04);
            point.extend_from_slice(&x);
            point.extend_from_slice(&y);
            (kind, DecodingKey::from_ec_der(&point))
        }
        "OKP" => {
            if e.get("crv")?.as_str()? != "Ed25519" {
                return None;
            }
            // The crate's verifier slices the first 32 bytes and would panic on fewer.
            let x = b64(e.get("x"))?;
            if x.len() != 32 {
                return None;
            }
            (KeyKind::Ed25519, DecodingKey::from_ed_der(&x))
        }
        // "oct" (a shared secret) never: Simmer does not check HMAC signatures.
        _ => return None,
    };
    if let Some(a) = alg.as_deref().and_then(supported_alg)
        && KeyKind::for_alg(a) != Some(kind)
    {
        return None;
    }
    Some(Key { kid, alg, kind, decoding })
}

/// What [`select`] found.
#[derive(Debug)]
pub enum Selection<'a> {
    One(&'a Key),
    None,
    /// More than one key fits: the token is refused rather than checked with the first.
    Many,
}

/// The key for a token: the keys with the token's `kid` (when it has one), whose `alg` is
/// the header's or absent, and whose type and curve fit the algorithm. `use` and `key_ops`
/// were checked when the set was read.
pub fn select<'a>(set: &'a KeySet, alg: Algorithm, name: &str, kid: Option<&str>) -> Selection<'a> {
    let mut found = set.keys.iter().filter(|k| kid.is_none_or(|want| k.kid.as_deref() == Some(want)) && k.fits(alg, name));
    match (found.next(), found.next()) {
        (Some(k), None) => Selection::One(k),
        (None, _) => Selection::None,
        (Some(_), Some(_)) => Selection::Many,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rsa_entry(kid: &str) -> Value {
        // a 2048-bit modulus: 256 bytes, the top bit set
        let mut n = vec![0xC5u8; 256];
        n[255] = 0x01;
        json!({"kty": "RSA", "kid": kid, "n": URL_SAFE_NO_PAD.encode(&n), "e": "AQAB"})
    }

    fn set(entries: Value) -> KeySet {
        parse_set(json!({ "keys": entries }).as_object().unwrap()).unwrap()
    }

    #[test]
    fn entries_that_are_not_usable_signing_keys_are_skipped() {
        let mut enc = rsa_entry("enc");
        enc["use"] = json!("enc");
        let mut oaep = rsa_entry("oaep");
        oaep["alg"] = json!("RSA-OAEP");
        let mut wrap = rsa_entry("wrap");
        wrap["key_ops"] = json!(["wrapKey"]);
        let mut verify = rsa_entry("verify");
        verify["key_ops"] = json!(["verify"]);
        let small = json!({"kty": "RSA", "kid": "small", "n": URL_SAFE_NO_PAD.encode([0xC5u8; 128]), "e": "AQAB"});
        let s = set(json!([
            rsa_entry("ok"),
            enc,
            oaep,
            wrap,
            verify,
            small,
            {"kty": "oct", "kid": "secret", "k": "c2VjcmV0"},
            {"kty": "OKP", "crv": "X25519", "x": URL_SAFE_NO_PAD.encode([1u8; 32])},
            {"kty": "OKP", "crv": "Ed25519", "kid": "short", "x": URL_SAFE_NO_PAD.encode([1u8; 16])},
            {"kty": "EC", "crv": "P-521", "x": "AA", "y": "AA"},
            {"kty": "XYZ", "kid": "unknown type"},
            {"kty": "RSA", "kid": 7, "n": "AQAB", "e": "AQAB"},
            "not an object",
        ]));
        let kids: Vec<_> = s.keys.iter().map(|k| k.kid.clone().unwrap()).collect();
        assert_eq!(kids, ["ok", "verify"]);
        assert_eq!(s.skipped, 11);
    }

    #[test]
    fn a_set_without_a_keys_array_is_an_error() {
        assert!(parse_set(json!({"issuer": "x"}).as_object().unwrap()).is_err());
        assert!(parse_set(json!({"keys": {}}).as_object().unwrap()).is_err());
        assert!(set(json!([])).keys.is_empty());
    }

    #[test]
    fn a_key_whose_alg_does_not_fit_its_type_is_skipped() {
        let mut k = rsa_entry("rsa-as-ec");
        k["alg"] = json!("ES256");
        assert!(set(json!([k])).keys.is_empty());
    }

    #[test]
    fn selection_wants_exactly_one_key() {
        let mut rs384 = rsa_entry("b");
        rs384["alg"] = json!("RS384");
        let s = set(json!([rsa_entry("a"), rs384, rsa_entry("a")]));
        assert!(matches!(select(&s, Algorithm::RS256, "RS256", Some("a")), Selection::Many), "two keys with one kid");
        assert!(matches!(select(&s, Algorithm::RS256, "RS256", Some("b")), Selection::None), "alg of the key differs");
        assert!(matches!(select(&s, Algorithm::RS384, "RS384", Some("b")), Selection::One(_)));
        assert!(matches!(select(&s, Algorithm::ES256, "ES256", Some("a")), Selection::None), "key type differs");
        assert!(matches!(select(&s, Algorithm::RS256, "RS256", Some("c")), Selection::None), "unknown kid");
        assert!(matches!(select(&s, Algorithm::RS256, "RS256", None), Selection::Many), "no kid, three RSA keys");
        let one = set(json!([rsa_entry("a")]));
        assert!(matches!(select(&one, Algorithm::PS256, "PS256", None), Selection::One(_)), "no kid, one key");
    }

    #[test]
    fn only_the_supported_algorithms_are_known() {
        for a in SUPPORTED_ALGS {
            assert!(supported_alg(a).is_some(), "{a}");
        }
        for a in ["none", "HS256", "HS384", "HS512", "ES512", "rs256", ""] {
            assert!(supported_alg(a).is_none(), "{a}");
        }
    }
}
