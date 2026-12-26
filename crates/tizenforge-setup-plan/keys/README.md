# TizenForge setup plan keys

`tizenforge-developer.der` is the SPKI DER public key of the TizenForge public developer author key. The signing key pair is `../loader/nix/sign/certificates/author.p12` with the password `developer`.

- Key ID: `sha256:cff31d190078fd8d6dbb234f1def81673fbd77fdbc2fc8590b774d648d628d11`
- SPKI SHA-256: `cff31d190078fd8d6dbb234f1def81673fbd77fdbc2fc8590b774d648d628d11`
- Certificate SHA-256 fingerprint: `57:A4:8D:46:86:B3:1A:8C:87:CE:94:A8:7A:F6:D8:DA:01:3F:C1:6B:20:B2:AA:26:53:0F:23:E0:1E:6E:72:CD`
- Certificate subject: `CN=developer`
- Certificate serial: `02`

The crate embeds these bytes with `include_bytes!` and trusts this key ID by default. The signature algorithm is RSA PKCS#1 v1.5 with SHA-512 over the domain prefix `tizenforge-setup-plan-v1\n` and the canonical payload bytes. See `docs/setup-plan.md` in the repository root for the rotation process.
