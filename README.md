<p align="center">
  <img src="design/assets/dacity-chain-badge.svg" width="96" height="96" alt="Dacity Chain Emblem" />
</p>

<h1 align="center">Dacity Chain</h1>

<p align="center">
  An open-source, modular Layer 1 EVM blockchain built from scratch in Rust with Snowman fast-finality consensus and native cross-chain ETH settlement.
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-F30F97.svg" alt="MIT License" /></a>
  <img src="https://img.shields.io/badge/rust-workspace%20(7%20crates)-orange.svg" alt="Rust" />
  <img src="https://img.shields.io/badge/consensus-Snowman%20Fast%20Finality-9EF052.svg" alt="Consensus" />
  <img src="https://img.shields.io/badge/vm-EVM%20(revm)-2DEEFF.svg" alt="EVM" />
</p>

---

## Features

- **Custom Layer 1 Node in Rust (`crates/dacity-node`)** — Modular 7-crate Rust workspace implementing block production, secp256k1 transaction recovery (Legacy / EIP-155 / EIP-2930 / EIP-1559), Snowman probabilistic fast-finality consensus, P2P block gossip, and standard Ethereum JSON-RPC 2.0.
- **Full EVM Execution (`crates/dacity-evm`)** — Powered by `revm` so Solidity contracts, MetaMask, `ethers.js`, `viem`, and Foundry work out of the box with custom Chain ID (`999001`) and native gas token (`DCTY`).
- **Bidirectional Cross-Chain ETH Bridge & One-Click Swap (`contracts/` + `crates/dacity-relayer`)**:
  - `EthereumBridgeVault.sol` — Locks/unlocks native ETH with threshold ECDSA validator quorum verification and replay protection.
  - `DacityBridge.sol` + `WrappedETH.sol` — 1:1 mint & burn of bridged `wETH` on Dacity Chain.
  - `DacityAMM.sol` — Permissionless constant-product `DCTY / wETH` DEX featuring atomic `swapNativeAndBridgeToETH()` to convert native `DCTY` directly into native `ETH` on Ethereum in a single transaction.
  - `ValidatorStaking.sol` — On-chain validator registration & stake accounting.
  - `dacity-relayer` — Autonomous Rust relayer watching both chains, signing threshold proofs, and broadcasting cross-chain settlement transactions.

---

## Quick Start (Zero Cost — Runs Locally)

### 1. Build & Run Rust Unit Tests

```bash
cargo test --workspace
cargo build --workspace
```

### 2. Run a Single Dacity Chain L1 Node

```bash
cargo run --bin dacity-node -- \
  --chain-id 999001 \
  --rpc-addr 127.0.0.1:9650 \
  --p2p-addr 127.0.0.1:9651
```

Connect MetaMask or query JSON-RPC immediately:

```bash
curl -s http://127.0.0.1:9650 -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"dacity_consensusStatus","params":[]}'
```

### 3. Run the Full Dual-Chain Cross-Chain ETH End-to-End Suite

Spins up **3 live Rust L1 nodes** (Simulated Ethereum + 2 P2P-synced Dacity Chain validators) + **Rust `dacity-relayer`**, compiles & deploys all 5 Solidity contracts, bridges `10 ETH → 10 wETH`, seeds the AMM, executes a 1-click `5,000 DCTY → real ETH` conversion, and verifies P2P state sync across validators:

```bash
cd contracts
npm install
npm run compile
npm run test:e2e
```

### 4. Multi-Validator Docker Testnet

```bash
docker compose -f docker/docker-compose.yml up --build
```

---

## Repository Layout

```text
.
├── Cargo.toml                  # Rust workspace manifest
├── crates/
│   ├── dacity-primitives/      # Block/header hashing, RLP tx decoding, secp256k1 ecrecover, genesis
│   ├── dacity-consensus/       # Snowman probabilistic fast-finality engine & quorum attestations
│   ├── dacity-evm/             # revm execution engine, receipts, log indexing & state sync
│   ├── dacity-p2p/             # Multi-validator P2P block gossip & Snowman poll server/client
│   ├── dacity-rpc/             # Axum Ethereum JSON-RPC 2.0 server + dacity_* methods
│   ├── dacity-node/            # Validator & RPC CLI binary
│   └── dacity-relayer/         # Autonomous Rust cross-chain ETH <-> Dacity relayer
├── contracts/
│   ├── src/                    # EthereumBridgeVault, WrappedETH, DacityBridge, DacityAMM, ValidatorStaking
│   └── scripts/                # solc compiler & live dual-chain E2E verification suite
├── docker/                     # Multi-stage Dockerfile & 3-validator docker-compose testnet
└── docs/                       # ARCHITECTURE.md & CROSS_CHAIN_ETH.md
```

---

## Documentation

- [**Architecture**](docs/ARCHITECTURE.md) — Consensus, EVM execution, P2P sync & JSON-RPC design
- [**Cross-Chain ETH Settlement**](docs/CROSS_CHAIN_ETH.md) — Lock/Mint, Burn/Unlock & 1-click `DCTY -> ETH` flow

---

## License

Released under the [MIT License](LICENSE).
