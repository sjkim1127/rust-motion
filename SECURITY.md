# Security Policy

## Supported versions

Security fixes are made on the latest minor release (currently 1.3.x) and released as a patch
version. Older releases are not patched; upgrade to the latest release.

## Reporting a vulnerability

Do not open a public issue for a vulnerability.

Report it privately through GitHub: on the repository's **Security** tab, choose
**Report a vulnerability**. Include the affected version or commit, the input or steps that
trigger the problem, and its impact. You will get an acknowledgement within 48 hours, and we
will agree on a disclosure date with you once a fix is ready.

## Scope and threat model

[docs/architecture/security.md](docs/architecture/security.md) describes which inputs Rust Motion treats as untrusted
(Rhai scripts, file paths, remote assets and project files), how they are guarded, and how
dependency advisories are handled. `cargo audit` and `cargo deny` run in CI
(`.github/workflows/security.yml`).
