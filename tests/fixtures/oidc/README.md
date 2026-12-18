# OIDC test keys

Test keys with no other use: they sign the tokens of the mock OIDC provider in
`tests/common/oidc.rs` and of the unit tests in `src/oidc/`. They were made once with `openssl`
and protect nothing; never use them anywhere else.

| File | Key |
|---|---|
| `rsa-a.pem`, `rsa-b.pem` | RSA 2048, PKCS#1 (`openssl genrsa -traditional`) |
| `ec-p256.pem` | EC P-256, PKCS#8 (`openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256`) |
| `ec-p384.pem` | EC P-384, PKCS#8 |
| `ed25519.pem` | Ed25519, PKCS#8 (`openssl genpkey -algorithm ed25519`) |
