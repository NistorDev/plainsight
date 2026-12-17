# Security Policy

## Security Model

Plainsight is designed to run with ordinary user privileges by default:

- **No telemetry, no ads, no mandatory drivers or services.**
- **Opt-in privileges only:** System cleanup, disk SMART reads, and Windows optional helpers (CPU temperatures via PawnIO 2.2.0 and per-program ETW traffic) run only when you explicitly request them.
- **Verified downloads:**
  - The optional PawnIO 2.2.0 installer on Windows is downloaded over HTTPS and verified against a hardcoded SHA-256 digest before execution.
  - Self-updates from GitHub Releases use HTTPS-only `curl`, verify both byte size and SHA-256 digest, probe the binary with `--versiune`, and roll back automatically on any error.
- **Safe deletion:** Cleanup skips files modified in the last 24 hours, skips open files, does not follow symlinks or junctions, defaults to the Recycle Bin / Trash, and never overwrites existing files during recovery.

## Reporting a Vulnerability

If you discover a security vulnerability in Plainsight or `pmon` (for example in privilege elevation, file cleanup, signature verification, or the updater), please report it privately instead of opening a public issue:

- **Preferred:** [GitHub Security Advisories](https://github.com/NistorDev/plainsight/security/advisories/new)

Please include:
- A clear description of the issue and potential impact
- Steps to reproduce (OS version, architecture, Plainsight version)
- Any suggested fix, if you have one

I aim to acknowledge reports within a few days and publish a fix in the next release.
