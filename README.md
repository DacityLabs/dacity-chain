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
  <a href="#vision">Vision</a> ·
  <a href="#architecture">Architecture</a> ·
  <a href="#quickstart">Quickstart</a> ·
  <a href="#benchmarks">Benchmarks</a> ·
  <a href="#roadmap">Roadmap</a> ·
  <a href="#contributing">Contributing</a>
</p>

---

## Vision

Modern digital life runs on rented land — closed platforms, reversible accounts, arbitrary rent-seeking, and fragile financial rails. **Dacity** is an open, borderless digital city designed to replace rented platforms with real ownership, transparent markets, and sovereign coordination.

**Dacity Chain is the base layer for everything built in Dacity.**

Rather than launching as an application on top of someone else's sequencer, Dacity starts from first principles with an independent, high-throughput Layer 1 EVM blockchain written in pure Rust:

- **Sovereign Base Layer (`DCTY`)** — Dedicated chain state (`Chain ID 999001`), native gas economics, deterministic replay from genesis, and zero reliance on centralized sequencers.
- **Sub-Second Fast Finality** — Snowman probabilistic consensus with multi-validator quorum attestations and live cross-node P2P preference polling.
- **Native EVM Compatibility** — Full bytecode execution via `revm`, standard Ethereum JSON-RPC 2.0, WebSocket subscriptions (`eth_subscribe`), and drop-in compatibility with MetaMask, Solidity, Foundry, Hardhat, ethers, and viem.
- **Everything-in-One Node Experience** — Every node ships with SQLite WAL persistence, Prometheus `/metrics`, and a zero-CDN embedded Block Explorer & Workbench UI for inspecting blocks, staking, swapping native liquidity, and testing contracts locally.
- **Modular Protocol Primitives** — On-chain validator staking (`ValidatorStaking`), native constant-product liquidity (`DacityAMM`), and optional external settlement rails (`EthereumBridgeVault` / `DacityBridge`) for bringing external capital into the Dacity economy.

---

## Architecture

Dacity Chain is organized as a modular 9-crate Rust workspace paired with hardened Solidity (`^0.8.24`) protocol contracts.

```mermaid
flowchart TB
    Client["Wallets / DApps / SDKs (MetaMask, viem, ethers)"]
    RPC["dacity-rpc (JSON-RPC 2.0, /ws, /metrics, Embedded Workbench)"]
    EVM["dacity-evm (revm Execution Engine + Priority Mempool)"]
    Consensus["dacity-consensus (Snowman Fast-Finality + Quorum Attestations)"]
    P2P["dacity-p2p (Block Gossip + Peer Snowman Polling)"]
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

| Crate | Description |
| --- | --- |
| [`dacity-primitives`](crates/dacity-primitives) | Block & header hashing, RLP transaction decoding (Legacy, EIP-155, EIP-2930, EIP-1559), `k256` secp256k1 signing & `ecrecover`, genesis specification |
| [`dacity-consensus`](crates/dacity-consensus) | Snowman fast-finality state machine (`k`, `alpha`, `beta`), stake-weighted validator sets, and cryptographic quorum certificates |
| [`dacity-storage`](crates/dacity-storage) | Atomic SQLite WAL persistence (`ChainStore` & `RelayerStore`) with genesis `chain_id` verification and deterministic crash recovery |
| [`dacity-evm`](crates/dacity-evm) | `revm` state transition engine, gas-price/nonce priority mempool, peer block cryptographic re-verification with atomic state rollback, event log indexing |
| [`dacity-p2p`](crates/dacity-p2p) | Multi-validator block gossip, catch-up sync, and live cross-node Snowman `/p2p/poll` rounds |
| [`dacity-rpc`](crates/dacity-rpc) | Standard Ethereum JSON-RPC 2.0, WebSocket (`GET /ws` `eth_subscribe`), Prometheus (`GET /metrics`), REST explorer APIs, and zero-CDN embedded Workbench UI |
| [`dacity-node`](crates/dacity-node) | Production L1 validator & RPC node CLI (`--data-dir`, `--genesis-file`, `--disable-faucet`, `--block-interval-ms`, graceful `SIGINT`/`SIGTERM` shutdown) |
| [`dacity-bench`](crates/dacity-bench) | Real end-to-end secp256k1 + `revm` + Snowman TPS & finality latency benchmark harness |
| [`dacity-relayer`](crates/dacity-relayer) | Optional quorum-attested external settlement relayer with persistent SQLite checkpoints and bounded log scanning |

### Protocol Smart Contracts

| Contract | Purpose |
| --- | --- |
| [`ValidatorStaking.sol`](contracts/src/ValidatorStaking.sol) | On-chain validator registration, `DCTY` stake bonding, and exit mechanics with reentrancy protection |
| [`DacityAMM.sol`](contracts/src/DacityAMM.sol) | Native `DCTY` constant-product liquidity pool with `MINIMUM_LIQUIDITY` lock and atomic settlement hooks |
| [`EthereumBridgeVault.sol`](contracts/src/EthereumBridgeVault.sol) / [`DacityBridge.sol`](contracts/src/DacityBridge.sol) / [`WrappedETH.sol`](contracts/src/WrappedETH.sol) | Optional 2-of-3 quorum external ETH settlement rail with EIP-2 low-`s` verification, replay protection, and strict 1:1 solvency |

---

## Quickstart

### Prerequisites

- **Rust** (stable toolchain with `rustfmt` and `clippy`)
- **Node.js 22+** and `npm` *(optional — required for compiling Solidity contracts and running the E2E suite)*
- **Docker** *(optional — for multi-validator containerized testnets)*

### 1. Run a Local Dacity Chain Node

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

Once running, the node exposes:

| Endpoint | Interface |
| --- | --- |
| `http://127.0.0.1:9650` | Embedded Block Explorer & DApp Workbench UI (zero external CDNs) |
| `POST http://127.0.0.1:9650` | Ethereum JSON-RPC 2.0 (MetaMask, Foundry, ethers, viem) |
| `ws://127.0.0.1:9650/ws` | WebSocket subscriptions (`eth_subscribe`: `newHeads`, `logs`) |
| `GET http://127.0.0.1:9650/metrics` | Prometheus metrics scrape endpoint |
| `GET http://127.0.0.1:9650/health` | JSON health probe (`chainId`, `blockNumber`, `storage`) |

> **Production / Public RPC Operators:** Always pass `--disable-faucet` (or `DACITY_DISABLE_FAUCET=true`) and pin a shared `--genesis-file` across all validators. See [SECURITY.md](SECURITY.md) for the full operator checklist.

### 2. Run a 3-Validator Local Cluster (Docker Compose)

```bash
docker compose -f docker/docker-compose.yml up --build
```

Spins up three persistent validators (`validator-0`, `validator-1`, `validator-2`) running as a non-root container user with health checks, P2P block gossip, and Snowman peer polling enabled.

### 3. Run the Full Quality Gate & E2E Test Suite

```bash
make check
```

`make check` executes the exact verification suite enforced in CI:
1. `cargo fmt --all -- --check`
2. `cargo clippy --workspace --all-targets -- -D warnings`
3. `cargo test --workspace`
4. `contracts/`: TypeScript strict typecheck, Solidity `0.8.24` compilation, and `npm audit --audit-level=high`
5. Full 10-scenario multi-node E2E suite (P2P sync, EVM contracts, AMM, staking, settlement solvency, Explorer APIs, hard kill/restart SQLite WAL recovery, WebSocket `newHeads`, Prometheus `/metrics`)

---

## Benchmarks

Reproduce real end-to-end throughput and finality measurements (signed EIP-155 transactions over HTTP JSON-RPC → secp256k1 `ecrecover` → `revm` execution → Snowman finality):

```bash
make bench
# Equivalent to:
# cargo run --release --bin dacity-bench -- --txs 1000 --accounts 20 --block-interval-ms 50
```

| Metric (`dacity-bench --release`, 1,000 signed txs, 20 senders) | Measured Result |
| --- | --- |
| Sustained End-to-End Throughput | **2,293.4 TPS** |
| Confirmed & Finalized Transactions | **1,000 / 1,000 (100%)** |
| Batched Blocks (`50ms` interval) | **5 blocks (200.0 txs/block avg)** |
| Finality Latency (`p50` / `p95` / `p99`) | **212.9 ms / 353.0 ms / 386.2 ms** |

---

## Roadmap

Dacity Chain is being built transparently in public. Core protocol milestones are tracked in [GitHub Issues](https://github.com/DacityLabs/dacity-chain/issues):

### Phase 1 — Foundational L1 Core *(Shipped)*
- [x] 9-crate Rust L1 workspace with `revm` EVM execution & secp256k1 RLP decoding
- [x] Snowman fast-finality consensus engine + multi-node P2P gossip & preference polling
- [x] Priority mempool batching & atomic SQLite WAL crash-safe ledger persistence
- [x] JSON-RPC 2.0, WebSocket `eth_subscribe`, Prometheus `/metrics`, and embedded Workbench UI
- [x] Hardened protocol contracts, full CI/Security pipelines (`cargo-audit`, `npm audit`, Gitleaks), and non-root Docker builds

### Phase 2 — Protocol Depth & Decentralization *(Open for Contributors)*
- [ ] Real Ethereum Merkle Patricia Trie (`stateRoot`, `transactionsRoot`, `receiptsRoot`) and `eth_getProof`
- [ ] Dynamic EIP-1559 `baseFeePerGas` adjustment, fee burn, and `eth_feeHistory` RPC
- [ ] Native `libp2p` P2P networking with Kademlia peer discovery and authenticated gossipsub
- [ ] Execution tracing (`debug_traceTransaction` / `debug_traceCall`) for developer tooling & indexers
- [ ] Formal validator slashing, delegation rewards, and epoch-based validator set rotation

### Phase 3 — The Dacity Digital City Layer *(Upcoming)*
- [ ] On-chain Dacity Resident Identity & Namespace (`DacityID` / `.dacity` registry)
- [ ] Sovereign Treasury & District Governance contracts built natively on Dacity Chain
- [ ] Public incentivized multi-validator testnet & community genesis ceremony
- [ ] TypeScript / Rust developer SDKs and turnkey Foundry / viem starter templates

---

## Contributing

We welcome Rust systems engineers, consensus & cryptography researchers, Solidity protocol authors, and developer-tooling builders.

1. Browse open [**Good First Issues**](https://github.com/DacityLabs/dacity-chain/issues?q=is%3Aissue+is%3Aopen+label%3A%22good+first+issue%22) or [**Help Wanted**](https://github.com/DacityLabs/dacity-chain/issues?q=is%3Aissue+is%3Aopen+label%3A%22help+wanted%22) tickets.
2. Read the [**Contributing Guide**](CONTRIBUTING.md) for local setup, coding standards, and commit guidelines.
3. Run `make check` locally before opening a pull request.

---

## Documentation

- [**Architecture Deep Dive**](docs/ARCHITECTURE.md) — Consensus, mempool, SQLite WAL storage, RPC, WebSocket & telemetry
- [**External ETH Settlement Protocol**](docs/CROSS_CHAIN_ETH.md) — Optional lock/mint and burn/unlock settlement design
- [**Ethereum Sepolia Testnet Guide**](docs/SEPOLIA_TESTNET.md) — Connecting an optional settlement vault on Sepolia (`11155111`)
- [**Security Policy**](SECURITY.md) — Threat scope, vulnerability reporting, and production node hardening

---

## Security

Every pull request and push to `main` is verified by automated security checks:
- **RustSec Advisory Audit** (`cargo audit`) & **npm Vulnerability Audit** (`npm audit --audit-level=high`)
- **Full-History Secret Scanning** (`gitleaks`)
- **Byzantine Peer Protection** — cryptographic re-verification of raw RLP signatures on P2P blocks with atomic state rollback on hash divergence
- **RPC Hardening** — request body limits, batch caps, bounded log queries, WebSocket subscription limits, and `--disable-faucet`

To report a security vulnerability privately, please follow [SECURITY.md](SECURITY.md).

---

## License

Released under the [MIT License](LICENSE).
