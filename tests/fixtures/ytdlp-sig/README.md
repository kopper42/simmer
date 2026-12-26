# Fixtures of the yt-dlp release signature check

Test material for `src/ytdlp/signature.rs` and `tests/ytdlp_updates.rs`. Nothing here is trusted
by a real server.

- `release.*.asc`, `extra.*.asc`, `other.*.asc`: three throwaway OpenPGP key pairs made with gpg
  for the tests only (RSA 3072 in the place of yt-dlp's release key, Ed25519 as the additional
  key, RSA 2048 as a key nobody trusts). The secret keys have no passphrase and sign test data
  only.
- `sums.txt` and its detached signatures by gpg (`.release.sig`, `.release.asc` armored,
  `.extra.sig`, `.other.sig`): signatures made by another implementation than the one that checks
  them.
- `real-2026.12.12/`: `SHA2-256SUMS` and `SHA2-256SUMS.sig` of yt-dlp release 2026.12.12 as
  published, which verify with the release key built into Simmer.
