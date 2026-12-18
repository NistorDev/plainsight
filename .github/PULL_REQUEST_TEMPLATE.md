## Summary

<!-- Briefly describe what this pull request changes and why. -->

## Related Issue

<!-- Link any related issue, e.g. Fixes #123 -->

## Platforms Tested

- [ ] Windows (x64)
- [ ] Linux (standard distro)
- [ ] NixOS (`nix build` / `nix develop`)

## Checklist

- [ ] `cargo fmt --check` passes
- [ ] `cargo clippy --all-targets --locked -- -D warnings` passes
- [ ] `cargo test --locked` passes
- [ ] `cargo check --no-default-features --bin pmon --locked` passes
- [ ] Destructive/privileged actions (if any) require explicit user confirmation and validate inputs
