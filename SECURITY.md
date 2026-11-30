# Security Policy

## Supported Versions

Security fixes are maintained on the latest `main` branch and the most recent tagged release (`v*.*.*`).

| Version | Supported |
| ------- | --------- |
| `main`  | Yes       |
| Latest `v*` release | Yes |

## Scope

We especially value responsible reports affecting:

- **L1 Consensus & Execution (`dacity-consensus`, `dacity-evm`, `dacity-primitives`)**: transaction signature verification, block replay determinism, DoS vectors, or state corruption.
- **Cross-Chain Bridge & Smart Contracts (`contracts/src/*`, `dacity-relayer`)**: signature malleability, replay protection, threshold validation, vault solvency, reentrancy, or LP share inflation.
- **RPC & P2P Interfaces (`dacity-rpc`, `dacity-p2p`, `dacity-node`)**: request/memory exhaustion, unauthorized faucet access, or peer message spoofing.

## Reporting a Vulnerability

**Please do not report security vulnerabilities via public GitHub issues.**

Instead, report vulnerabilities privately through GitHub's **Security Advisories** ("Report a vulnerability" under the repository's **Security** tab) or email `security@dacitylabs.org`.

Please include:
1. Affected crate(s) or contract(s) and commit hash.
2. Clear reproduction steps or a minimal proof-of-concept test.
3. Estimated security impact and any suggested remediation.

We aim to acknowledge reports within **48 hours** and coordinate a fix and disclosure timeline with you.

## Production Node Operator Checklist

When running `dacity-node` or `dacity-relayer` in production or public testnets:

- Always pass `--disable-faucet` (or `DACITY_DISABLE_FAUCET=true`) on public RPC nodes.
- Supply an explicit `--genesis-file` pinned by hash across all validators.
- Store validator and relayer private keys in a dedicated KMS/HSM or isolated secret manager — never pass production keys on shared shells or commit `.env` files.
- Bind `--p2p-addr` behind firewall rules or authenticated overlay networks where appropriate, and expose `/metrics` only to internal Prometheus scrapers.
