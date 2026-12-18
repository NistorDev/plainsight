# Code Signing Policy

Free code signing provided by [SignPath.io](https://signpath.io), certificate by [SignPath Foundation](https://signpath.org).

## Scope

This policy applies to official Windows release binaries published on [GitHub Releases](https://github.com/NistorDev/plainsight/releases):

- `plainsight-windows-x64.exe` (Plainsight GUI application)
- `pmon-windows-x64.exe` (Plainsight headless terminal CLI)

All signed artifacts are built exclusively from the public source code in [NistorDev/plainsight](https://github.com/NistorDev/plainsight) under the **GNU General Public License v3.0 or later** (`GPL-3.0-or-later`).

## Build and Signing Process

- **Automated, reproducible CI builds only:** Official release binaries are compiled exclusively on GitHub-hosted `windows-latest` runners via [`.github/workflows/release.yml`](.github/workflows/release.yml) triggered by versioned git tags (`v*`). Binaries built on developer workstations are never submitted for signing.
- **No proprietary code:** All source code and dependencies are open source (with LGPL-2.1 PawnIO CPU modules properly attributed in `assets/pawnio/COPYING`).
- **Automated checks before signing:** Every release build validates the tag against `Cargo.toml` and `flake.nix` and runs `cargo test --release --locked` before producing artifacts.
- **Additional integrity checks:** Every release also publishes `SHA256SUMS.txt` and GitHub Build Provenance Attestations (`actions/attest-build-provenance`).

## Team Roles and Security Controls

- **Maintainer, Reviewer, and Approver:** [NistorDev](https://github.com/NistorDev)
- Multi-factor authentication (2FA) is enforced on both GitHub and SignPath accounts.
- Private signing keys are managed exclusively inside SignPath's Hardware Security Modules (HSMs) and are never accessible to maintainers.

## Privacy

Plainsight collects **no telemetry, analytics, or personal user data**. See [PRIVACY.md](PRIVACY.md) for full details on local storage and optional network requests.

## Verifying a Signed Binary (Windows)

1. Right-click `plainsight-windows-x64.exe` or `pmon-windows-x64.exe` and open **Properties**.
2. Open the **Digital Signatures** tab and confirm the signer is **SignPath Foundation**.
3. Optionally verify the SHA-256 checksum against `SHA256SUMS.txt` attached to the GitHub Release.
