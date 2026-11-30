<p align="center">
  <img src="design/assets/dacity-chain-badge.svg" width="96" height="96" alt="Dacity Chain Emblem" />
</p>

<h1 align="center">Dacity Chain</h1>

<p align="center">
  An open-source, modular Layer 1 EVM blockchain built from scratch in Rust with Snowman fast-finality consensus, SQLite WAL persistence, an embedded live Block Explorer, and native cross-chain ETH settlement (Ethereum Sepolia ready).
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-F30F97.svg" alt="MIT License" /></a>
  <img src="https://img.shields.io/badge/rust-workspace%20(8%20crates)-orange.svg" alt="Rust" />
  <img src="https://img.shields.io/badge/consensus-Snowman%20Fast%20Finality-9EF052.svg" alt="Consensus" />
  <img src="https://img.shields.io/badge/vm-EVM%20(revm)-2DEEFF.svg" alt="EVM" />
  <img src="https://img.shields.io/badge/storage-SQLite%20WAL-A78BFA.svg" alt="SQLite WAL" />
</p>

---

## Features

- **Custom Layer 1 Node in Rust (`crates/dacity-node`)** — Modular 8-crate Rust workspace implementing block production, secp256k1 transaction recovery (Legacy / EIP-155 / EIP-2930 / EIP-1559), Snowman probabilistic fast-finality consensus, P2P block gossip, and standard Ethereum JSON-RPC 2.0.
- **Persistent SQLite WAL Storage (`crates/dacity-storage`)** — Pass `--data-dir ./data/validator-0` so blocks, receipts, faucet credits, and EVM contract state survive node restarts with bit-identical block hashes; `dacity-relayer` persists scan cursors and processed bridge IDs via `--state-db`.
- **Embedded Live Block Explorer (`crates/dacity-rpc`)** — Open `http://127.0.0.1:9650` directly in your browser for live blocks, transactions, decoded bridge/AMM event logs, address inspection, 1-click **Add to MetaMask**, built-in **Testnet Faucet**, Snowman validator monitor, and live Sepolia bridge solvency tracking.
- **Full EVM Execution (`crates/dacity-evm`)** — Powered by `revm` so Solidity contracts, MetaMask, `ethers.js`, `viem`, and Foundry work out of the box with custom Chain ID (`999001`) and native gas token (`DCTY`).
- **Bidirectional Cross-Chain ETH Bridge & Ethereum Sepolia Support (`contracts/` + `crates/dacity-relayer`)**:
  - `EthereumBridgeVault.sol` — Locks/unlocks native ETH with threshold ECDSA validator quorum verification and replay protection.
  - `DacityBridge.sol` + `WrappedETH.sol` — 1:1 mint & burn of bridged `wETH` on Dacity Chain.
  - `DacityAMM.sol` — Permissionless constant-product `DCTY / wETH` DEX featuring atomic `swapNativeAndBridgeToETH()` to convert native `DCTY` directly into native `ETH` on Ethereum in a single transaction.
  - `ValidatorStaking.sol` — On-chain validator registration & stake accounting.
  - `dacity-relayer` — Sepolia-hardened Rust relayer with chunked `eth_getLogs`, dynamic gas pricing, `eth_estimateGas`, SQLite checkpoints, and on-chain idempotency checks.

---

## Quick Start (Zero Cost — Runs Locally or on Ethereum Sepolia)

### 1. Build & Run Rust Unit Tests

```bash
cargo test --workspace
cargo build --workspace
```

### 2. Run a Persistent Dacity Chain L1 Node + Embedded Block Explorer

```bash
cargo run --bin dacity-node -- \
  --chain-id 999001 \
  --data-dir ./.data/validator-0 \
  --rpc-addr 127.0.0.1:9650 \
  --p2p-addr 127.0.0.1:9651
```

- **Live Block Explorer UI**: open `http://127.0.0.1:9650`
- **Explorer REST API**: `GET /api/overview`, `/api/blocks`, `/api/txs`, `/api/tx/{hash}`, `/api/address/{addr}`
- **Ethereum JSON-RPC 2.0**: `POST http://127.0.0.1:9650`

### 3. Run the Full 9-Test Dual-Chain E2E Suite (Bridge + AMM + Explorer + SQLite Restart)

Spins up **3 live Rust L1 nodes** + **SQLite WAL persistence** + **Rust `dacity-relayer`**, deploys all 5 Solidity contracts, bridges `10 ETH -> 10 wETH`, executes 1-click `5,000 DCTY -> real ETH`, verifies P2P sync, 1:1 solvency, Block Explorer APIs, hard node kill/restart recovery, and relayer checkpoint persistence:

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
# Claim free Sepolia ETH, then deploy & run bridge:
npm run deploy:sepolia
npm run demo:sepolia
```

See [**Ethereum Sepolia Free Testnet Guide**](docs/SEPOLIA_TESTNET.md) for full instructions.

### 5. Multi-Validator Persistent Docker Testnet

```bash
docker compose -f docker/docker-compose.yml up --build
```

---

## Repository Layout

```text
.
├── Cargo.toml                  # Rust workspace manifest (8 crates)
├── .env.sepolia.example        # Template for $0 Ethereum Sepolia testnet bridge
├── crates/
│   ├── dacity-primitives/      # Block/header hashing, RLP tx decoding, secp256k1 ecrecover, genesis
│   ├── dacity-consensus/       # Snowman probabilistic fast-finality engine & quorum attestations
│   ├── dacity-storage/         # SQLite WAL persistence (ChainStore & RelayerStore)
│   ├── dacity-evm/             # revm execution engine, receipts, log indexing & deterministic replay
│   ├── dacity-p2p/             # Multi-validator P2P block gossip & Snowman poll server/client
│   ├── dacity-rpc/             # Ethereum JSON-RPC 2.0 + Embedded Live Block Explorer UI & REST APIs
│   ├── dacity-node/            # Validator, RPC & Explorer CLI binary
│   └── dacity-relayer/         # Sepolia-ready Rust cross-chain ETH <-> Dacity relayer
├── contracts/
│   ├── src/                    # EthereumBridgeVault, WrappedETH, DacityBridge, DacityAMM, ValidatorStaking
│   └── scripts/                # solc compiler, 9-test E2E suite, Sepolia check/deploy/demo scripts
├── docker/                     # Dockerfile, 3-validator persistent compose & Sepolia compose stack
└── docs/                       # ARCHITECTURE.md, CROSS_CHAIN_ETH.md & SEPOLIA_TESTNET.md
```

---

## Documentation

- [**Architecture**](docs/ARCHITECTURE.md) — Consensus, SQLite WAL persistence, EVM execution, P2P sync & Explorer design
- [**Cross-Chain ETH Settlement**](docs/CROSS_CHAIN_ETH.md) — Lock/Mint, Burn/Unlock & 1-click `DCTY -> ETH` flow
- [**Ethereum Sepolia Free Testnet**](docs/SEPOLIA_TESTNET.md) — `$0` deployment to Sepolia (`11155111`)

---

## License

Released under the [MIT License](LICENSE).
