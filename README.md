<p align="center">
  <img src="design/assets/dacity-chain-badge.svg" width="96" height="96" alt="Dacity Chain Emblem" />
</p>

<h1 align="center">Dacity Chain</h1>

<p align="center">
  <strong>Quit your job. Sell your house. Move to Dacity.</strong><br/>
  Open-source Layer 1 EVM blockchain &amp; cross-chain settlement protocol — built from scratch in Rust with Snowman fast-finality consensus, priority mempool batching, SQLite WAL persistence, WebSocket subscriptions, Prometheus metrics, an embedded MetaMask DApp Workbench, and verified cross-chain ETH settlement.
</p>

<p align="center">
  <a href="https://github.com/DacityLabs/dacity-chain/actions/workflows/ci.yml"><img src="https://github.com/DacityLabs/dacity-chain/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
  <a href="https://github.com/DacityLabs/dacity-chain/actions/workflows/security.yml"><img src="https://github.com/DacityLabs/dacity-chain/actions/workflows/security.yml/badge.svg" alt="Security" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-F30F97.svg" alt="MIT License" /></a>
  <img src="https://img.shields.io/badge/rust-workspace%20(9%20crates)-orange.svg" alt="Rust" />
  <img src="https://img.shields.io/badge/consensus-Snowman%20Fast%20Finality-9EF052.svg" alt="Consensus" />
  <img src="https://img.shields.io/badge/vm-EVM%20(revm)-2DEEFF.svg" alt="EVM" />
  <img src="https://img.shields.io/badge/storage-SQLite%20WAL-A78BFA.svg" alt="SQLite WAL" />
</p>

---

## Features

- **Custom Layer 1 Node in Rust (`crates/dacity-node`)** — Modular 9-crate Rust workspace implementing secp256k1 transaction recovery (Legacy / EIP-155 / EIP-2930 / EIP-1559), priority mempool batching (`--block-interval-ms`), Snowman probabilistic fast-finality consensus with cross-node P2P network polling, standard Ethereum JSON-RPC 2.0, WebSocket (`GET /ws` `eth_subscribe`), and Prometheus (`GET /metrics`).
- **Embedded All-in-One MetaMask DApp Workbench (`crates/dacity-rpc`)** — Open `http://127.0.0.1:9650` directly in your browser (zero external CDN dependencies) for:
  - Live **Block Explorer** powered by WebSocket `eth_subscribe("newHeads")` with decoded bridge/AMM/staking event logs;
  - Interactive **Bridge (`ETH ⇄ wETH`)** with MetaMask network switching & live 1:1 Vault solvency;
  - Interactive **DEX Swap & LP (`DacityAMM`)** including 1-click native `DCTY → Real ETH` cashout;
  - Interactive **Validator Staking (`ValidatorStaking`)** & **Testnet Faucet**.
- **Persistent SQLite WAL Storage (`crates/dacity-storage`)** — Pass `--data-dir ./data/validator-0` so blocks, receipts, faucet credits, and EVM contract state survive node restarts with bit-identical block hashes; `dacity-relayer` persists scan cursors and processed bridge IDs via `--state-db`.
- **Full EVM Execution (`crates/dacity-evm`)** — Powered by `revm` with custom Chain ID (`999001`) and native gas token (`DCTY`).
- **Bidirectional Cross-Chain ETH Bridge & Ethereum Sepolia Support (`contracts/` + `crates/dacity-relayer`)** — `EthereumBridgeVault.sol`, `WrappedETH.sol`, `DacityBridge.sol`, `DacityAMM.sol`, `ValidatorStaking.sol`, and Sepolia-hardened Rust `dacity-relayer`.
- **Real secp256k1 TPS & Finality Benchmark (`crates/dacity-bench`)** — Measures real end-to-end TPS, block packing density, and p50/p95/p99 Snowman confirmation latency over HTTP JSON-RPC.

---

## Quick Start (Zero Cost — Runs Locally or on Ethereum Sepolia)

### 1. Build, Test & Benchmark

```bash
cargo test --workspace
cargo build --workspace

# Run real secp256k1 + revm + Snowman TPS & finality benchmark
cargo run --release --bin dacity-bench -- --txs 1000 --accounts 20 --block-interval-ms 50
```

| Benchmark Metric (`dacity-bench --release`, 1,000 signed EIP-155 txs, 20 senders) | Measured Result |
| --- | --- |
| Sustained End-to-End Throughput (HTTP JSON-RPC + `ecrecover` + `revm` + Snowman) | **2,293.4 TPS** |
| Total Confirmed & Finalized Transactions | **1,000 / 1,000 (100%)** |
| Batched Blocks Produced (`50ms` interval) | **5 blocks (avg 200.0 txs/block)** |
| Confirmation & Snowman Finality Latency | **p50: 212.9ms · p95: 353.0ms · p99: 386.2ms** |

### 2. Run a Persistent Dacity Chain L1 Node + All-in-One Workbench

```bash
cargo run --bin dacity-node -- \
  --chain-id 999001 \
  --data-dir ./.data/validator-0 \
  --rpc-addr 127.0.0.1:9650 \
  --p2p-addr 127.0.0.1:9651
```

Add `--block-interval-ms 250` to enable priority-mempool multi-tx block packing.

- **All-in-One Workbench UI**: `http://127.0.0.1:9650`
- **Ethereum JSON-RPC 2.0**: `POST http://127.0.0.1:9650`
- **WebSocket Subscriptions**: `ws://127.0.0.1:9650/ws` (`eth_subscribe`: `newHeads`, `logs`)
- **Prometheus Metrics**: `GET http://127.0.0.1:9650/metrics`

### 3. Run the Full 10-Test Dual-Chain E2E Suite

Spins up **3 live Rust L1 nodes** + **SQLite WAL persistence** + **Rust `dacity-relayer`**, deploys all 5 Solidity contracts, bridges `10 ETH -> 10 wETH`, executes 1-click `5,000 DCTY -> real ETH`, and verifies P2P sync, 1:1 solvency, Explorer APIs, hard node kill/restart recovery, relayer checkpoint persistence, WebSocket `eth_subscribe`, and Prometheus `/metrics`:

```bash
cd contracts
npm install
npm run compile
npm run test:e2e
```

### 4. Connect to Real Ethereum Sepolia Free Testnet (`Chain ID 11155111`)

```bash
cd contracts
npm run check:sepolia                  # Verify live Sepolia RPC & gas estimate
npm run check:sepolia -- --init-wallet # Generate local .env.sepolia
# Claim free Sepolia ETH, then deploy, demo & export Etherscan verify JSON:
npm run deploy:sepolia
npm run demo:sepolia
npm run export:verify
```

See [**Ethereum Sepolia Free Testnet Guide**](docs/SEPOLIA_TESTNET.md) for step-by-step instructions.

### 5. Multi-Validator Persistent Docker Testnet

```bash
docker compose -f docker/docker-compose.yml up --build
```

---

## Repository Layout

```text
.
├── Cargo.toml                  # Rust workspace manifest (9 crates)
├── .env.sepolia.example        # Template for $0 Ethereum Sepolia testnet bridge
├── crates/
│   ├── dacity-primitives/      # Block/header hashing, RLP tx decoding, secp256k1 ecrecover, genesis
│   ├── dacity-consensus/       # Snowman probabilistic fast-finality engine & quorum attestations
│   ├── dacity-storage/         # SQLite WAL persistence (ChainStore & RelayerStore)
│   ├── dacity-evm/             # revm execution engine, priority mempool, receipts & replay
│   ├── dacity-p2p/             # Multi-validator P2P block gossip & Snowman network polling
│   ├── dacity-rpc/             # JSON-RPC 2.0, WebSocket /ws, Prometheus /metrics & DApp Workbench
│   ├── dacity-node/            # Validator, Mempool Producer, RPC & Workbench CLI binary
│   ├── dacity-relayer/         # Sepolia-ready Rust cross-chain ETH <-> Dacity relayer
│   └── dacity-bench/           # Real secp256k1 + revm + Snowman TPS & finality benchmark
├── contracts/
│   ├── src/                    # EthereumBridgeVault, WrappedETH, DacityBridge, DacityAMM, ValidatorStaking
│   └── scripts/                # solc compiler, 10-test E2E suite, Sepolia check/deploy/demo/verify scripts
├── docker/                     # Dockerfile, 3-validator persistent compose & Sepolia compose stack
└── docs/                       # ARCHITECTURE.md, CROSS_CHAIN_ETH.md & SEPOLIA_TESTNET.md
```

---

## Documentation & Governance

- [**Architecture**](docs/ARCHITECTURE.md) — Consensus, Priority Mempool, SQLite WAL, WebSocket, Prometheus & Workbench design
- [**Cross-Chain ETH Settlement**](docs/CROSS_CHAIN_ETH.md) — Lock/Mint, Burn/Unlock & 1-click `DCTY -> ETH` flow
- [**Ethereum Sepolia Free Testnet**](docs/SEPOLIA_TESTNET.md) — `$0` deployment to Sepolia (`11155111`)
- [**Contributing Guide**](CONTRIBUTING.md) — Local quality gate (`make check`), coding standards & PR checklist
- [**Security Policy**](SECURITY.md) — Vulnerability disclosure & production node hardening (`--disable-faucet`, `--genesis-file`)

---

## License

Released under the [MIT License](LICENSE).
