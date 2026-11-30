## Summary

<!-- Describe what this PR changes and why. -->

## Type of Change

- [ ] Bug fix (non-breaking change fixing an issue)
- [ ] New feature (non-breaking change adding functionality)
- [ ] Security hardening
- [ ] Breaking change (protocol, RPC, or contract ABI change)
- [ ] Documentation / CI / tooling

## Verification Checklist

- [ ] `cargo fmt --all -- --check` passes
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` passes
- [ ] `cargo test --workspace` passes
- [ ] `contracts/` typecheck, compile, and `npm audit` pass (if contracts/scripts modified)
- [ ] Added or updated unit / E2E tests covering the change
- [ ] Verified no secrets, private keys, or `.data/` files are included
