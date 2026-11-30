<p align="center">
  <img src="design/assets/dacity-chain-badge.svg" width="96" height="96" alt="Dacity Chain" />
</p>

<h1 align="center">Dacity Chain</h1>

<p align="center">
  <strong>Quit your job. Sell your house. Move to Dacity.</strong><br/>
  The foundational Layer 1 EVM blockchain built from scratch in Rust — powering an open digital city and sovereign on-chain economy.
</p>

<p align="center">
  <a href="https://github.com/DacityLabs/dacity-chain/actions/workflows/ci.yml"><img src="https://github.com/DacityLabs/dacity-chain/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
  <a href="https://github.com/DacityLabs/dacity-chain/actions/workflows/security.yml"><img src="https://github.com/DacityLabs/dacity-chain/actions/workflows/security.yml/badge.svg" alt="Security" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-F30F97.svg" alt="MIT License" /></a>
  <img src="https://img.shields.io/badge/rust-stable%20(9%20crates)-orange.svg" alt="Rust Workspace" />
  <img src="https://img.shields.io/badge/vm-EVM%20(revm)-2DEEFF.svg" alt="EVM Compatible" />
  <a href="https://github.com/DacityLabs/dacity-chain/issues?q=is%3Aissue+is%3Aopen+label%3A%22good+first+issue%22"><img src="https://img.shields.io/badge/PRs-welcome-9EF052.svg" alt="PRs Welcome" /></a>
</p>

<p align="center">
  <a href="#what-is-dacity">What is Dacity?</a> ·
  <a href="#design-goals">Design Goals</a> ·
  <a href="#architecture">Architecture</a> ·
  <a href="#getting-started">Getting Started</a> ·
  <a href="#benchmarks">Benchmarks</a> ·
  <a href="#roadmap--open-issues">Roadmap</a> ·
  <a href="#contributing">Contributing</a>
</p>

---

## What is Dacity?

> *"Quit your job. Sell your house. Move to Dacity."*

Modern digital life runs on rented land — accounts that platforms can revoke overnight, creator and builder economies taxed by opaque gatekeepers, and identities trapped inside closed databases.

**Dacity** is an open, borderless digital city and parallel on-chain economy built for people who want permanent ownership over their identity, work, property, native markets, and collective governance.

**Dacity Chain is the foundation for all of it.** Every resident identity (`.dacity`), digital property deed, native market, community district, and city treasury decision settles on this independent, high-throughput Layer 1 EVM blockchain.

---

## Design Goals

Dacity Chain is engineered from first principles in Rust so the city owns its entire stack down to consensus and execution:

- **Sovereign Base Layer (`DCTY`)** — Independent Layer 1 state (`Chain ID 999001`), native gas currency, deterministic genesis-to-tip replay, and zero reliance on centralized sequencers or third-party platforms.
- **Sub-Second Fast Finality** — Snowman probabilistic consensus with stake-weighted validator sets, cryptographic quorum certificates, and live cross-node P2P preference polling.
- **Drop-In EVM Compatibility** — Full EVM bytecode execution powered by `revm`, Ethereum JSON-RPC 2.0, and WebSocket subscriptions (`eth_subscribe`), compatible out of the box with MetaMask, Solidity, Foundry, Hardhat, ethers, and viem.
- **Self-Hosted, Zero-Dependency Node UX** — Every `dacity-node` ships with atomic SQLite WAL persistence, Prometheus `/metrics`, health probes, and a zero-CDN embedded Block Explorer & Workbench UI right on port `9650`.
- **Auditable & Production-Hardened** — Byzantine peer transaction signature re-verification with atomic state rollback, RPC anti-DoS guardrails, `--disable-faucet` / `--genesis-file` operator flags, non-root Docker builds, and automated RustSec / npm / Gitleaks CI enforcement.

---

## Architecture

Dacity Chain is structured as a modular Rust workspace paired with hardened Solidity (`^0.8.24`) base protocol contracts.

```mermaid
flowchart TB
    Client["Residents, Wallets & DApps (MetaMask, Foundry, viem, ethers)"]
    RPC["dacity-rpc (JSON-RPC 2.0, /ws, /metrics, Embedded Workbench)"]
    EVM["dacity-evm (revm Execution Engine + Priority Mempool)"]
    Consensus["dacity-consensus (Snowman Fast-Finality + Quorum Certificates)"]
    P2P["dacity-p2p (Validator Block Gossip + Snowman Polling)"]
    Storage["dacity-storage (Atomic SQLite WAL Ledger)"]
    Primitives["dacity-primitives (RLP, secp256k1 ecrecover, Block Hashing, Genesis)"]

    Client --> RPC
    RPC --> EVM
    EVM --> Consensus
    EVM --> Storage
    EVM --> Primitives
    P2P <--> EVM
    P2P <--> Consensus
```

### Workspace Crates

| Crate | Role |
| --- | --- |
| [`dacity-primitives`](crates/dacity-primitives) | Block & header hashing, RLP transaction decoding (Legacy, EIP-155, EIP-2930, EIP-1559), `k256` secp256k1 signing & recovery, genesis config |
| [`dacity-consensus`](crates/dacity-consensus) | Snowman fast-finality state machine (`k`, `alpha`, `beta`), stake-weighted validator sets, and 2/3 quorum attestations |
| [`dacity-storage`](crates/dacity-storage) | Atomic SQLite WAL persistence (`ChainStore`) with genesis `chain_id` verification and crash-safe deterministic replay |
| [`dacity-evm`](crates/dacity-evm) | `revm` execution engine, gas-price/nonce priority mempool, cryptographic peer-block verification with atomic rollback, event log index |
| [`dacity-p2p`](crates/dacity-p2p) | Multi-validator block gossip, catch-up sync, and live Snowman `/p2p/poll` consensus rounds |
| [`dacity-rpc`](crates/dacity-rpc) | Ethereum JSON-RPC 2.0, WebSocket (`GET /ws`), Prometheus (`GET /metrics`), REST explorer APIs, and embedded Workbench UI |
| [`dacity-node`](crates/dacity-node) | L1 validator & RPC node CLI (`--data-dir`, `--genesis-file`, `--disable-faucet`, `--block-interval-ms`, graceful `SIGINT`/`SIGTERM` shutdown) |
| [`dacity-bench`](crates/dacity-bench) | Real end-to-end secp256k1 + `revm` + Snowman throughput & finality latency benchmark harness |
| [`dacity-relayer`](crates/dacity-relayer) | Optional quorum-attested external settlement relayer module with persistent SQLite checkpoints |

### Core Protocol Contracts

| Contract | Role |
| --- | --- |
| [`ValidatorStaking.sol`](contracts/src/ValidatorStaking.sol) | On-chain validator registration, `DCTY` stake bonding, and exit mechanics with reentrancy protection |
| [`DacityAMM.sol`](contracts/src/DacityAMM.sol) | Native constant-product liquidity pool with `MINIMUM_LIQUIDITY` inflation protection and atomic swap routing |

*(Optional external ETH settlement vault/bridge contracts also live in [`contracts/src/`](contracts/src) for networks that wish to enable external capital rails.)*

---

## Getting Started

### Prerequisites

- **Rust** (stable toolchain with `rustfmt` and `clippy`)
- **Node.js 22+** and `npm` *(optional — for compiling Solidity contracts and running the full E2E suite)*
- **Docker** *(optional — for running a multi-validator local cluster)*

### 1. Build & Run a Local Dacity Chain Node

```bash
git clone https://github.com/DacityLabs/dacity-chain.git
cd dacity-chain

cargo run --release --bin dacity-node -- \
  --chain-id 999001 \
  --data-dir ./.data/validator-0 \
  --block-interval-ms 250 \
  --rpc-addr 127.0.0.1:9650 \
  --p2p-addr 127.0.0.1:9651
```

#### Local Node Endpoints

| Endpoint | Purpose |
| --- | --- |
| `http://127.0.0.1:9650` | Embedded Block Explorer & Node Workbench UI |
| `POST http://127.0.0.1:9650` | Ethereum JSON-RPC 2.0 |
| `ws://127.0.0.1:9650/ws` | WebSocket subscriptions (`eth_subscribe`: `newHeads`, `logs`) |
| `GET http://127.0.0.1:9650/metrics` | Prometheus metrics endpoint |
| `GET http://127.0.0.1:9650/health` | JSON node health check |

#### Connect Any Ethereum Wallet or Tooling

| Parameter | Local Devnet Value |
| --- | --- |
| Network Name | `Dacity Chain` |
| Chain ID | `999001` (`0xf3e59`) |
| Currency Symbol | `DCTY` |
| HTTP RPC URL | `http://127.0.0.1:9650` |
| WebSocket URL | `ws://127.0.0.1:9650/ws` |

> **Public / Production Operators:** Always pass `--disable-faucet` (or `DACITY_DISABLE_FAUCET=true`) and pin an explicit `--genesis-file` shared across validators. See [SECURITY.md](SECURITY.md) for the operator checklist.

### 2. Run a 3-Validator Local Cluster (Docker Compose)

```bash
docker compose -f docker/docker-compose.yml up --build
```

Launches three persistent validators (`validator-0`, `validator-1`, `validator-2`) inside hardened non-root containers with P2P gossip, Snowman peer polling, and `/health` checks enabled.

### 3. Run the Full Quality Gate

```bash
make check
```

Runs the complete CI verification suite locally:
1. `cargo fmt --all -- --check` — formatting check
2. `cargo clippy --workspace --all-targets -- -D warnings` — zero-warning static analysis across all 9 crates
3. `cargo test --workspace` — unit tests covering consensus, EVM execution, Byzantine peer-block rollback, RPC hardening, and SQLite WAL persistence
4. `contracts/`: TypeScript strict typecheck, Solidity `0.8.24` compilation, and `npm audit --audit-level=high`
5. 10-scenario multi-node E2E verification suite (P2P sync, smart contracts, AMM, staking, Explorer APIs, crash/restart SQLite recovery, WebSocket `newHeads`, and Prometheus `/metrics`)

---

## Benchmarks

Reproduce real end-to-end throughput and finality latency (real secp256k1 EIP-155 signing → HTTP JSON-RPC → `ecrecover` → `revm` → Snowman finality):

```bash
make bench
# cargo run --release --bin dacity-bench -- --txs 1000 --accounts 20 --block-interval-ms 50
```

| Metric (`dacity-bench --release`, 1,000 signed txs, 20 senders) | Measured Result |
| --- | --- |
| Sustained End-to-End Throughput | **2,293.4 TPS** |
| Confirmed & Finalized Transactions | **1,000 / 1,000 (100%)** |
| Batched Blocks (`50ms` interval) | **5 blocks (200.0 txs/block avg)** |
| Finality Latency (`p50` / `p95` / `p99`) | **212.9 ms / 353.0 ms / 386.2 ms** |

---

## Roadmap & Open Issues

Dacity Chain is built openly in public. Every active milestone is tracked as an open issue ready for community proposals and PRs:

### Phase 1 — Foundational L1 Core *(Shipped)*
- [x] 9-crate Rust L1 workspace (`revm`, RLP/secp256k1, Snowman consensus, P2P gossip & peer polling)
- [x] Priority mempool batching & crash-safe SQLite WAL persistence
- [x] JSON-RPC 2.0, WebSocket `eth_subscribe`, Prometheus `/metrics`, and zero-CDN embedded Workbench UI
- [x] Hardened protocol contracts, non-root Docker builds, and full CI / RustSec / npm / Gitleaks pipelines

### Phase 2 — Protocol Depth & Decentralization *(Open — Pick a Ticket)*
- [ ] Ethereum Merkle Patricia Trie (`stateRoot`, `transactionsRoot`, `receiptsRoot`) & `eth_getProof` — [#15](https://github.com/DacityLabs/dacity-chain/issues/15)
- [ ] Dynamic EIP-1559 `baseFeePerGas`, base-fee burn & `eth_feeHistory` — [#17](https://github.com/DacityLabs/dacity-chain/issues/17)
- [ ] Validator slashing conditions, epoch rotation & delegation rewards — [#16](https://github.com/DacityLabs/dacity-chain/issues/16)
- [ ] `libp2p` networking with Kademlia peer discovery & Gossipsub — [#19](https://github.com/DacityLabs/dacity-chain/issues/19)
- [ ] `eth_maxPriorityFeePerGas`, `eth_syncing` & `debug_traceTransaction` *(Good First Issue)* — [#18](https://github.com/DacityLabs/dacity-chain/issues/18)
- [ ] Foundry, Hardhat & `viem` starter template *(Good First Issue)* — [#20](https://github.com/DacityLabs/dacity-chain/issues/20)
- [ ] Grafana dashboard & Prometheus alert rules for `dacity-node` *(Good First Issue)* — [#22](https://github.com/DacityLabs/dacity-chain/issues/22)

### Phase 3 — The Dacity Digital City Layer *(Open for Design & Builders)*
- [ ] **DacityID** — On-chain Resident Identity & `.dacity` Namespace Registry — [#21](https://github.com/DacityLabs/dacity-chain/issues/21)
- [ ] **Dacity City Treasury & District Governance (`DIP-001`)** — [#23](https://github.com/DacityLabs/dacity-chain/issues/23)
- [ ] **Composable Digital Property & District Registry Standard** — [#24](https://github.com/DacityLabs/dacity-chain/issues/24)
- [ ] Public incentivized multi-validator testnet & community genesis ceremony

---

## Contributing

We welcome Rust systems engineers, consensus and cryptography researchers, Solidity protocol authors, and developer-tooling builders who want to help build the foundation of Dacity.

1. Start with open [**Good First Issues**](https://github.com/DacityLabs/dacity-chain/issues?q=is%3Aissue+is%3Aopen+label%3A%22good+first+issue%22) or browse the full [**Issues & Roadmap**](https://github.com/DacityLabs/dacity-chain/issues).
2. Read [**CONTRIBUTING.md**](CONTRIBUTING.md) for development setup, code standards, and PR conventions.
3. Verify your branch locally with `make check` before opening a pull request.

---

## Documentation

- [**Architecture Deep Dive**](docs/ARCHITECTURE.md) — Consensus, priority mempool, SQLite WAL persistence, RPC, WebSocket & telemetry
- [**Contributing Guide**](CONTRIBUTING.md) — Local workflow, quality gates, and PR checklist
- [**Security Policy**](SECURITY.md) — Vulnerability disclosure, audit scope, and production operator checklist
- *Optional modules:* [External ETH Settlement Protocol](docs/CROSS_CHAIN_ETH.md) · [Sepolia Testnet Guide](docs/SEPOLIA_TESTNET.md)

---

## Security

Every commit and pull request is gated by automated security pipelines:
- **Dependency Audits:** `cargo audit` (RustSec Advisory DB) and `npm audit --audit-level=high`
- **Secret Scanning:** Full-history `gitleaks` scanning on every push and weekly schedule
- **Consensus & EVM Guards:** Cryptographic re-verification of raw RLP signatures on P2P blocks with atomic state rollback on divergence
- **Contract Safety:** EIP-2 low-`s` ECDSA validation, reentrancy guards, zero-address checks, and `MINIMUM_LIQUIDITY` LP lock

To report a security issue privately, please follow [SECURITY.md](SECURITY.md).

---

## License

Released under the [MIT License](LICENSE).
