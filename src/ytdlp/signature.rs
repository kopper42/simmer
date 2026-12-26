//! The OpenPGP signature of a yt-dlp release's checksum file.
//!
//! yt-dlp signs `SHA2-256SUMS` of every release with its release key and publishes the detached
//! signature beside it as `SHA2-256SUMS.sig` (yt-dlp's README, "Release Files"). An update takes
//! the program's checksum from that file only after the signature over its exact bytes verifies
//! with a key Simmer trusts: the release key compiled in below, or the additional key an
//! administrator names in `drafts.video_ytdlp_extra_key` (for a change of key at yt-dlp before
//! the next Simmer release). There is no fallback to the checksum alone: a missing signature, one
//! that does not verify, or a named key file that cannot be used refuses the update.
//!
//! Every refusal is a fixed sentence ([`Refusal`]); the text of an underlying error goes to the
//! log only.

use std::path::Path;

use pgp::composed::{Deserializable, DetachedSignature, SignedPublicKey};
use pgp::crypto::hash::HashAlgorithm;
use pgp::packet::SignatureType;
use pgp::types::KeyDetails;

/// yt-dlp's release key: `public.key` of the yt-dlp repository
/// (<https://github.com/yt-dlp/yt-dlp/blob/master/public.key>, the key its README names for
/// checking `SHA2-256SUMS.sig`), unchanged. RSA 4096, created 2023-02-26, user ID "Simon Sawicki
/// (yt-dlp signing key)", fingerprint [`BUILTIN_FINGERPRINT`].
pub const BUILTIN_KEY: &str = include_str!("yt-dlp-release-key.asc");
/// The fingerprint of [`BUILTIN_KEY`] (`AC0C BBE6 848D 6A87 3464  AF4E 57CF 6593 3B5A 7581`).
pub const BUILTIN_FINGERPRINT: &str = "AC0CBBE6848D6A873464AF4E57CF65933B5A7581";
/// The release file with the signature of the checksum file.
pub const SIG_ASSET: &str = "SHA2-256SUMS.sig";
/// Largest signature file read (yt-dlp's is under 1 KiB).
pub const SIG_MAX: usize = 64 * 1024;
/// Largest key file read (yt-dlp's is under 2 KiB).
pub const KEY_FILE_MAX: u64 = 1024 * 1024;

/// Why an update was refused. The text is what Settings shows: fixed, no path, no error text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The release has no signature file, or it could not be downloaded.
    Missing,
    /// The signature file holds no OpenPGP signature that can be read.
    Unreadable,
    /// No signature in it verifies over the checksum file with a trusted key.
    NotVerified,
    /// The key compiled into Simmer cannot be read (never in a released build: a test proves it).
    BuiltinKey,
    /// The file of `drafts.video_ytdlp_extra_key` cannot be read.
    ExtraKeyUnreadable,
    /// That file holds no usable OpenPGP public key.
    ExtraKeyInvalid,
}

impl Refusal {
    pub fn message(self) -> &'static str {
        match self {
            Refusal::Missing => "the release has no signature of its checksum file (SHA2-256SUMS.sig), or it could not be downloaded; without it the update is refused",
            Refusal::Unreadable => "the signature of the release's checksum file (SHA2-256SUMS.sig) is not an OpenPGP signature that can be read; the update is refused",
            Refusal::NotVerified => "the signature of the release's checksum file does not verify with yt-dlp's release key or the additional key; the update is refused",
            Refusal::BuiltinKey => "yt-dlp's release key built into Simmer cannot be read; the update is refused",
            Refusal::ExtraKeyUnreadable => "the additional release key (drafts.video_ytdlp_extra_key) cannot be read; fix or remove the setting. The update is refused",
            Refusal::ExtraKeyInvalid => {
                "the additional release key (drafts.video_ytdlp_extra_key) is not a usable OpenPGP public key (not a key, or revoked); fix or remove the setting. The update is refused"
            }
        }
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

/// The hash algorithms a signature may use: none of the broken ones (MD5, SHA-1, RIPEMD-160).
fn strong_hash(h: Option<HashAlgorithm>) -> bool {
    matches!(h, Some(HashAlgorithm::Sha256 | HashAlgorithm::Sha384 | HashAlgorithm::Sha512 | HashAlgorithm::Sha3_256 | HashAlgorithm::Sha3_512))
}

/// One OpenPGP public key (armored or binary), with its self-signatures checked; `None` when the
/// bytes are no such key, a self-signature does not verify, or the key is revoked.
pub fn parse_key(bytes: &[u8]) -> Option<SignedPublicKey> {
    let key = match SignedPublicKey::from_reader_single(bytes) {
        Ok((k, _)) => k,
        Err(e) => {
            tracing::debug!(error = %e, "not an OpenPGP public key");
            return None;
        }
    };
    if let Err(e) = key.verify_bindings() {
        tracing::warn!(error = %e, "an OpenPGP key whose self-signatures do not verify is not used");
        return None;
    }
    if !key.details.revocation_signatures.is_empty() {
        tracing::warn!(fingerprint = %format!("{:X}", key.fingerprint()), "a revoked OpenPGP key is not used");
        return None;
    }
    Some(key)
}

/// The fingerprint of a key, as 40 (v4) or 64 (v6) upper-case hex digits.
pub fn fingerprint(key: &SignedPublicKey) -> String {
    format!("{:X}", key.fingerprint())
}

/// Read the key file of `drafts.video_ytdlp_extra_key`.
pub fn read_key_file(path: &Path) -> Result<SignedPublicKey, Refusal> {
    use std::io::Read as _;
    let mut bytes = Vec::new();
    let read = std::fs::File::open(path).and_then(|f| f.take(KEY_FILE_MAX + 1).read_to_end(&mut bytes));
    if let Err(e) = read {
        tracing::warn!(path = %path.display(), error = %e, "yt-dlp: the additional release key cannot be read");
        return Err(Refusal::ExtraKeyUnreadable);
    }
    if bytes.len() as u64 > KEY_FILE_MAX {
        tracing::warn!(path = %path.display(), "yt-dlp: the additional release key file is larger than {KEY_FILE_MAX} bytes");
        return Err(Refusal::ExtraKeyInvalid);
    }
    parse_key(&bytes).ok_or(Refusal::ExtraKeyInvalid)
}

/// What is wrong with the key file `path` names, for a warning at start; `None` when it is a
/// usable key.
pub fn key_file_problem(path: &Path) -> Option<&'static str> {
    read_key_file(path).err().map(Refusal::message)
}

/// The keys an update trusts, in order: the built-in one, then the additional one.
fn trusted_keys(builtin: &str, extra: Option<&Path>) -> Result<Vec<SignedPublicKey>, Refusal> {
    let mut keys = vec![parse_key(builtin.as_bytes()).ok_or(Refusal::BuiltinKey)?];
    if let Some(p) = extra {
        keys.push(read_key_file(p)?);
    }
    Ok(keys)
}

/// Does `sig` verify over `data` with `key`: its primary key, or a subkey bound to it for
/// signing and not revoked?
fn verifies(sig: &DetachedSignature, key: &SignedPublicKey, data: &[u8]) -> bool {
    if sig.verify(&key.primary_key, data).is_ok() {
        return true;
    }
    key.public_subkeys.iter().any(|sub| {
        let bound_for_signing = sub.signatures.iter().any(|s| s.typ() == Some(SignatureType::SubkeyBinding) && s.key_flags().sign());
        let revoked = sub.signatures.iter().any(|s| s.typ() == Some(SignatureType::SubkeyRevocation));
        bound_for_signing && !revoked && sig.verify(&sub.key, data).is_ok()
    })
}

/// Check the detached signature `sig` (binary or armored, one or more signatures) over the exact
/// bytes of `sums` against the built-in key `builtin` (armored) and the key file `extra`. The
/// fingerprint of the key that verified it, or why the update is refused. A named `extra` file
/// that cannot be used refuses the update even when the built-in key would verify: a setting
/// that does not do what it says is never ignored.
pub fn verify_sums(sums: &[u8], sig: &[u8], builtin: &str, extra: Option<&Path>) -> Result<String, Refusal> {
    let keys = trusted_keys(builtin, extra)?;
    let sigs: Vec<DetachedSignature> = match DetachedSignature::from_reader_many(sig) {
        Ok((it, _)) => it.filter_map(|s| s.map_err(|e| tracing::debug!(error = %e, "an unreadable signature packet is skipped")).ok()).collect(),
        Err(e) => {
            tracing::warn!(error = %e, "yt-dlp: the signature file cannot be read");
            return Err(Refusal::Unreadable);
        }
    };
    if sigs.is_empty() {
        return Err(Refusal::Unreadable);
    }
    for s in &sigs {
        if !strong_hash(s.signature.hash_alg()) {
            tracing::warn!(hash = ?s.signature.hash_alg(), "yt-dlp: a signature with a weak or unknown hash is not used");
            continue;
        }
        if let Some(k) = keys.iter().find(|k| verifies(s, k, sums)) {
            return Ok(fingerprint(k));
        }
    }
    tracing::warn!(signatures = sigs.len(), "yt-dlp: no signature of the checksum file verifies with a trusted key");
    Err(Refusal::NotVerified)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pgp::composed::SignedSecretKey;
    use pgp::types::Password;

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ytdlp-sig").join(name)).unwrap()
    }

    fn text(name: &str) -> String {
        String::from_utf8(fixture(name)).unwrap()
    }

    /// A signature made here by rPGP (the gpg-made fixtures cover the other implementation).
    fn sign(secret: &str, data: &[u8], hash: HashAlgorithm) -> Vec<u8> {
        let (key, _) = SignedSecretKey::from_armor_single(secret.as_bytes()).unwrap();
        let sig = DetachedSignature::sign_binary_data(&mut rand::rng(), &key.primary_key, &Password::empty(), hash, data).unwrap();
        pgp::ser::Serialize::to_bytes(&sig).unwrap()
    }

    #[test]
    fn the_built_in_key_is_yt_dlps_release_key() {
        let key = parse_key(BUILTIN_KEY.as_bytes()).expect("the built-in key parses and its self-signatures verify");
        assert_eq!(fingerprint(&key), BUILTIN_FINGERPRINT);
    }

    #[test]
    fn a_real_release_verifies_with_the_built_in_key() {
        // SHA2-256SUMS and SHA2-256SUMS.sig of yt-dlp 2026.12.12, as published
        let sums = fixture("real-2026.12.12/SHA2-256SUMS");
        let sig = fixture("real-2026.12.12/SHA2-256SUMS.sig");
        assert_eq!(verify_sums(&sums, &sig, BUILTIN_KEY, None), Ok(BUILTIN_FINGERPRINT.to_string()));
        // one byte changed: refused
        let mut changed = sums.clone();
        changed[0] = if changed[0] == b'0' { b'1' } else { b'0' };
        assert_eq!(verify_sums(&changed, &sig, BUILTIN_KEY, None), Err(Refusal::NotVerified));
    }

    #[test]
    fn signatures_made_by_gpg_verify_with_the_key_in_the_built_in_slot_or_the_extra_key() {
        let dir = tempfile::tempdir().unwrap();
        let extra = dir.path().join("extra.asc");
        std::fs::write(&extra, fixture("extra.pub.asc")).unwrap();
        let sums = fixture("sums.txt");
        let release = text("release.pub.asc");
        let release_fp = fingerprint(&parse_key(release.as_bytes()).unwrap());
        let extra_fp = fingerprint(&parse_key(&fixture("extra.pub.asc")).unwrap());
        // binary and armored signatures by the key in the built-in slot
        assert_eq!(verify_sums(&sums, &fixture("sums.txt.release.sig"), &release, None).as_deref(), Ok(release_fp.as_str()));
        assert_eq!(verify_sums(&sums, &fixture("sums.txt.release.asc"), &release, None).as_deref(), Ok(release_fp.as_str()));
        assert_eq!(verify_sums(&sums, &fixture("sums.txt.release.sig"), &release, Some(&extra)).as_deref(), Ok(release_fp.as_str()));
        // the extra key (Ed25519): only when the file is named
        assert_eq!(verify_sums(&sums, &fixture("sums.txt.extra.sig"), &release, None), Err(Refusal::NotVerified));
        assert_eq!(verify_sums(&sums, &fixture("sums.txt.extra.sig"), &release, Some(&extra)).as_deref(), Ok(extra_fp.as_str()));
        // a key nobody trusts
        assert_eq!(verify_sums(&sums, &fixture("sums.txt.other.sig"), &release, Some(&extra)), Err(Refusal::NotVerified));
    }

    #[test]
    fn signatures_made_by_rpgp_verify_too_and_a_weak_hash_is_refused() {
        let sums = fixture("sums.txt");
        let release = text("release.pub.asc");
        let good = sign(&text("release.sec.asc"), &sums, HashAlgorithm::Sha512);
        assert!(verify_sums(&sums, &good, &release, None).is_ok());
        let sha1 = sign(&text("release.sec.asc"), &sums, HashAlgorithm::Sha1);
        assert_eq!(verify_sums(&sums, &sha1, &release, None), Err(Refusal::NotVerified));
        // several signatures in one file: one good one is enough
        let other = sign(&text("other.sec.asc"), &sums, HashAlgorithm::Sha256);
        let both = [other.clone(), good.clone()].concat();
        assert!(verify_sums(&sums, &both, &release, None).is_ok());
        assert_eq!(verify_sums(&sums, &other, &release, None), Err(Refusal::NotVerified));
    }

    #[test]
    fn tampered_sums_truncated_or_garbage_signatures_are_refused() {
        let sums = fixture("sums.txt");
        let release = text("release.pub.asc");
        let sig = fixture("sums.txt.release.sig");
        let mut tampered = sums.clone();
        tampered.extend_from_slice(b"0000000000000000000000000000000000000000000000000000000000000000  evil\n");
        assert_eq!(verify_sums(&tampered, &sig, &release, None), Err(Refusal::NotVerified));
        for cut in [1, 10, sig.len() / 2, sig.len() - 1] {
            let r = verify_sums(&sums, &sig[..cut], &release, None);
            assert!(matches!(r, Err(Refusal::Unreadable | Refusal::NotVerified)), "cut at {cut}: {r:?}");
        }
        for garbage in [&b""[..], b"not a signature", b"-----BEGIN PGP SIGNATURE-----\n\nAAAA\n-----END PGP SIGNATURE-----\n", &[0xff; 300]] {
            let r = verify_sums(&sums, garbage, &release, None);
            assert!(matches!(r, Err(Refusal::Unreadable | Refusal::NotVerified)), "{garbage:?}: {r:?}");
        }
        // a public key where the signature belongs
        assert!(verify_sums(&sums, &fixture("release.pub.asc"), &release, None).is_err());
    }

    #[test]
    fn an_extra_key_file_that_cannot_be_used_refuses_even_a_good_signature() {
        let dir = tempfile::tempdir().unwrap();
        let sums = fixture("sums.txt");
        let release = text("release.pub.asc");
        let sig = fixture("sums.txt.release.sig");
        let missing = dir.path().join("missing.asc");
        assert_eq!(verify_sums(&sums, &sig, &release, Some(&missing)), Err(Refusal::ExtraKeyUnreadable));
        assert_eq!(key_file_problem(&missing), Some(Refusal::ExtraKeyUnreadable.message()));
        let garbage = dir.path().join("garbage.asc");
        std::fs::write(&garbage, "-----BEGIN PGP PUBLIC KEY BLOCK-----\n\nnot base64\n-----END PGP PUBLIC KEY BLOCK-----\n").unwrap();
        assert_eq!(verify_sums(&sums, &sig, &release, Some(&garbage)), Err(Refusal::ExtraKeyInvalid));
        assert_eq!(key_file_problem(&garbage), Some(Refusal::ExtraKeyInvalid.message()));
        // a signature where the key belongs
        let not_key = dir.path().join("sig.asc");
        std::fs::write(&not_key, fixture("sums.txt.release.asc")).unwrap();
        assert_eq!(key_file_problem(&not_key), Some(Refusal::ExtraKeyInvalid.message()));
        // a directory
        assert_eq!(key_file_problem(dir.path()), Some(Refusal::ExtraKeyUnreadable.message()));
        // a good file
        let good = dir.path().join("extra.asc");
        std::fs::write(&good, fixture("extra.pub.asc")).unwrap();
        assert_eq!(key_file_problem(&good), None);
        // and a built-in key that is no key
        assert_eq!(verify_sums(&sums, &sig, "nothing", None), Err(Refusal::BuiltinKey));
    }

    #[test]
    fn refusals_name_no_path() {
        for r in [Refusal::Missing, Refusal::Unreadable, Refusal::NotVerified, Refusal::BuiltinKey, Refusal::ExtraKeyUnreadable, Refusal::ExtraKeyInvalid] {
            assert!(!r.message().contains('/'), "{}", r.message());
            assert!(r.message().contains("refused"), "{}", r.message());
        }
    }
}
