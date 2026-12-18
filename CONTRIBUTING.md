# Contributing to Plainsight

Thank you for your interest in contributing to **Plainsight**!

## Project Principles

Before proposing changes, keep Plainsight's core design goals in mind:

- **Native, fast, portable, single-binary Rust** — no Electron, no telemetry, no ads, and no mandatory drivers or background services.
- **Safety first** — nothing is ever deleted, killed, or uninstalled without explicit user action and confirmation. Cleanup never follows symlinks/junctions and avoids files modified within the last 24 hours.
- **Cross-platform parity** — keep `src/sys/` platform backends (`windows` and `linux`) clean and avoid breaking headless builds (`--no-default-features --bin pmon`).

## Development Setup

Plainsight requires **Rust 1.89+** (Rust 2024 edition).

### Standard Rust toolchain

```bash
git clone https://github.com/NistorDev/plainsight.git
cd plainsight
cargo test --locked
```

### Nix / NixOS

```bash
nix develop
```

The dev shell provides `rustc`, `cargo`, `clippy`, `rustfmt`, `rust-analyzer`, and the Linux runtime libraries needed for the GUI.

## Checks Before Opening a Pull Request

CI runs these checks on Linux and Windows — please make sure they pass locally:

```bash
# Formatting (checked in CI)
cargo fmt --check

# Lints (warnings are denied in CI)
cargo clippy --all-targets --locked -- -D warnings

# Unit tests (GUI + CLI)
cargo test --locked

# Headless CLI build (zero GUI dependencies)
cargo check --no-default-features --bin pmon --locked
```

If you changed Nix packaging (`flake.nix`, `package.nix`, `default.nix`), also verify:

```bash
nix build --no-link .#default .#pmon
```

## Reporting Bugs & Requesting Features

- **Bugs:** Open an issue using the **Bug report** template (or click **Report an issue** directly inside Plainsight) and include your OS/distro, architecture, and Plainsight version.
- **Feature requests:** Open a **Feature request** issue describing the problem you want to solve.
- **Security vulnerabilities:** Please do **not** open a public issue — follow [SECURITY.md](SECURITY.md) and report via GitHub Security Advisories.

## Pull Requests

1. Fork the repository and create a focused branch from `main`.
2. Add or update unit tests for new parsing logic, heuristics, or bug fixes.
3. Keep changes small and well-scoped, matching the existing code style (`rustfmt.toml`).
4. Fill in the Pull Request template and note which platforms you tested on (Windows, Linux, NixOS).

By contributing, you agree that your contributions will be licensed under the **GNU General Public License v3.0 or later** (`GPL-3.0-or-later`), matching [LICENSE](LICENSE).
