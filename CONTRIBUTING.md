# Contributing to Dacity Chain

Thank you for your interest in contributing to **Dacity Chain** (`DacityLabs/dacity-chain`)!

## Development Prerequisites

- **Rust** (stable toolchain with `rustfmt` and `clippy`)
- **Node.js 22+** and `npm` (for Solidity contract compilation and E2E verification)
- **Docker** (optional, for multi-validator container builds)

## Quick Verification Before Opening a PR

Run the full local quality gate from the repository root:

```bash
make check
```

This runs:
1. `cargo fmt --all -- --check` — workspace formatting check
2. `cargo clippy --workspace --all-targets -- -D warnings` — zero-warning lint gate
3. `cargo test --workspace` — Rust unit and integration tests across all 9 crates
4. `npm run typecheck && npm run compile && npm audit --audit-level=high` in `contracts/`
5. Full 10-scenario cross-chain EVM + bridge + AMM + staking E2E suite

## Code & Security Guidelines

- **Zero secrets in git:** Never commit `.env*`, private keys, mnemonics, SQLite databases (`.data/`), or deployment artifacts containing sensitive endpoints.
- **Consensus & EVM determinism:** Any change affecting block hashing, state transition execution, or RLP decoding must preserve deterministic replay across nodes and include unit tests.
- **Smart contracts:** State-mutating external functions must preserve checks-effects-interactions, reentrancy protection, EIP-2 low-`s` signature validation, and strict 1:1 vault solvency invariants.
- **Documentation & comments:** Keep docstrings accurate and concise. Update `README.md` or `docs/` whenever CLI flags, RPC methods, or contract ABIs change.

## Pull Request Process

1. Fork the repository and create a focused feature or fix branch from `main`.
2. Keep commits atomic and descriptive (e.g., `fix(evm): verify peer tx signatures before replay`).
3. Ensure all CI and Security workflow checks pass green.
4. Fill out the PR template describing the motivation, changes, and verification steps.
