# Contributing to `obsidian-mcp`

Thank you for helping make `obsidian-mcp` faster, safer, and more useful!

## Prerequisites

- **Rust**: `1.89+` (Edition 2024) with `rustfmt` and `clippy`
- **Security auditing**: `cargo-audit` (`cargo install cargo-audit` or `brew install cargo-audit`)

## Repository Invariants

1. **Pure safe Rust**: `#![forbid(unsafe_code)]` is enforced across the crate and integration tests.
2. **Sandbox integrity**: `clippy.toml` disallows direct `std::fs::*` and `std::process::Command::new` calls in library code; all vault access must go through `VaultJail` (`src/security/vault_jail.rs`) and `PathGate` (`src/security/path_gate.rs`).
3. **Zero CVEs / clean `cargo audit`**: Avoid dependencies with unmaintained or vulnerable advisories (e.g., no C++ ONNX runtime, no `chrono`, keep `cap-std >= 4.0.3`, `blake3 >= 1.8.7`, `serde_json >= 1.0.157`).
4. **End-to-end tests**: Every new feature or bug fix must include unit tests and E2E integration tests in `tests/`.

## Development Workflow

```bash
# Format check
cargo fmt --all -- --check

# Strict linting (must pass with 0 warnings)
cargo clippy --all-targets -- -D warnings

# Run all unit and end-to-end integration tests
cargo test --release

# Check dependency advisories
cargo audit
```

## Submitting Pull Requests

1. Branch from `main` with a focused change.
2. Ensure all four checks above (`fmt`, `clippy`, `test --release`, `audit`) pass cleanly.
3. Document any new CLI flags or MCP tool parameters in `README.md` and `manifest.json` where applicable.

## License

Contributions are dual-licensed under **MIT OR Apache-2.0** (see [LICENSE-MIT](LICENSE-MIT) and [LICENSE-APACHE](LICENSE-APACHE)).
