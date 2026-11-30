# Dacity Chain — Architecture

Dacity Chain is a modular Layer 1 EVM blockchain written from scratch in Rust, combining Snowman probabilistic fast-finality consensus, full EVM execution (`revm`), persistent SQLite WAL storage, peer-to-peer block gossip, standard Ethereum JSON-RPC 2.0, an embedded live Block Explorer, and native bidirectional cross-chain settlement to ETH (Ethereum Sepolia / Mainnet / Local).

---

## Workspace Crates (`crates/`)

```mermaid
flowchart TD
    NODE["dacity-node\n(Validator CLI + Mempool Producer)"]
    RPC["dacity-rpc\n(JSON-RPC 2.0 + WS /ws + /metrics + Workbench)"]
    P2P["dacity-p2p\n(Block Gossip & Snowman Network Poll)"]
    EVM["dacity-evm\n(revm + Priority Mempool + Replay)"]
    STOR["dacity-storage\n(SQLite WAL ChainStore & RelayerStore)"]
    CONS["dacity-consensus\n(Snowman Fast-Finality)"]
    PRIM["dacity-primitives\n(RLP, secp256k1, Blocks, Genesis)"]
    REL["dacity-relayer\n(Sepolia / ETH Quorum Relayer)"]
    BENCH["dacity-bench\n(Real secp256k1 TPS & Finality Bench)"]

    NODE --> RPC & P2P & EVM & STOR
    RPC --> EVM
    P2P --> EVM
    EVM --> CONS & PRIM & STOR
    CONS --> PRIM
    REL --> PRIM & STOR
    BENCH --> RPC & EVM
```

### 1. `dacity-primitives`
- Decodes Legacy, EIP-155, EIP-2930, and EIP-1559 raw signed RLP transactions and recovers the exact 20-byte sender via `k256` secp256k1 `ecrecover`.
- Implements Keccak-256 block hashing, EIP-191 threshold attestation signing, and deterministic devnet genesis pre-funding.

### 2. `dacity-consensus` (Snowman Fast-Finality)
- Implements linear-chain probabilistic fast-finality parameterized by `(k, alpha, beta)`:
  - `k`: random peer sample size per poll round
  - `alpha`: quorum threshold (`k/2 < alpha <= k`) required to increment preference confidence
  - `beta`: consecutive quorum polls required for irreversible block finalization
- Includes secp256k1 stake-weighted quorum certificate verification (`>= 2/3` validator stake).

### 3. `dacity-storage` (SQLite WAL Persistence)
- Zero-dependency embedded SQLite (`rusqlite` bundled) running in **WAL (Write-Ahead Logging)** mode.
- **`ChainStore` (`<data-dir>/chain.db`)**: Atomically persists genesis metadata, finalized blocks, indexed transaction receipts, and height-ordered faucet credits so restarted validators deterministically replay every block through `revm` with bit-identical block hashes and EVM storage.
- **`RelayerStore` (`--state-db`)**: Persists last scanned block cursors for Ethereum and Dacity Chain plus processed `depositId` / `withdrawalId` sets for idempotent crash recovery.

### 4. `dacity-evm` (EVM Execution & Priority Mempool)
- Embeds `revm` to execute standard Solidity smart contracts (`CREATE`, `CALL`, `STATICCALL`, gas metering, event logs, revert handling).
- Includes a priority **transaction mempool** ordering multi-sender transactions by highest `gas_price` while strictly preserving contiguous per-sender nonces (`eth_getTransactionCount(..., "pending")`), packing up to `--max-txs-per-block` transactions into a single finalized block when `--block-interval-ms > 0`.
- Maintains deterministic blocks, transaction receipts, indexed event logs (`eth_getLogs`), atomic finality latency metrics, and live block broadcast channels.

### 5. `dacity-p2p` (Block Gossip & Cross-Node Snowman Network Polling)
- Validator gossip & real network Snowman preference polling (`/p2p/status`, `/p2p/blocks/{n}`, `/p2p/poll`, `/p2p/gossip/block`) broadcasting newly sealed blocks, collecting remote peer Snowman votes, and recording network poll/quorum telemetry.

### 6. `dacity-rpc` (JSON-RPC 2.0, WebSocket, Prometheus & All-in-One Workbench)
- Full Ethereum JSON-RPC 2.0 (`POST /`, single & batch requests) + `dacity_consensusStatus`, `dacity_validators`, `dacity_mempoolStatus`, `dacity_faucet`.
- **WebSocket Subscriptions (`GET /ws`)**: Standard `eth_subscribe("newHeads")` and `eth_subscribe("logs", filter)` + `eth_unsubscribe` streaming real-time finality notifications.
- **Prometheus Metrics (`GET /metrics`)**: Exposes block height, Snowman finalized height, mempool depth, P2P polls, RPC request counters, active WebSocket subscribers, and block finality latency.
- **Embedded DApp Workbench (`GET /`)**: Zero-CDN dark-mode web UI combining live Block Explorer, MetaMask Bridge (`ETH ⇄ wETH`), DEX Swap & LP (`DacityAMM`), Validator Staking (`ValidatorStaking`), and Testnet Faucet.

### 7. `dacity-relayer`
- Production-ready Rust cross-chain daemon watching `Locked` events on `EthereumBridgeVault` (Ethereum Sepolia / Mainnet / Local) and `WithdrawalInitiated` events on `DacityBridge`, with bounded chunked `eth_getLogs`, confirmation depth, dynamic gas pricing, `eth_estimateGas`, pending nonces, SQLite cursor checkpoints, on-chain idempotency pre-checks, and `--check-only` verification.

### 8. `dacity-bench`
- Standalone Rust benchmark binary firing real signed secp256k1 EIP-155 transactions concurrently from multiple wallets over HTTP JSON-RPC to measure real sustained **TPS**, blocks/txs packing density, and **p50 / p95 / p99 Snowman confirmation latency**.
