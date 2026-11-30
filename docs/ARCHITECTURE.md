# Dacity Chain — Architecture

Dacity Chain is a modular Layer 1 EVM blockchain written from scratch in Rust, combining Snowman probabilistic fast-finality consensus, full EVM execution (`revm`), persistent SQLite WAL storage, peer-to-peer block gossip, standard Ethereum JSON-RPC 2.0, an embedded live Block Explorer, and native bidirectional cross-chain settlement to ETH (Ethereum Sepolia / Mainnet / Local).

---

## Workspace Crates (`crates/`)

```mermaid
flowchart TD
    NODE["dacity-node\n(Validator CLI Binary)"]
    RPC["dacity-rpc\n(JSON-RPC 2.0 + Embedded Explorer)"]
    P2P["dacity-p2p\n(Block Gossip & Snowman Poll)"]
    EVM["dacity-evm\n(revm Execution & Deterministic Replay)"]
    STOR["dacity-storage\n(SQLite WAL ChainStore & RelayerStore)"]
    CONS["dacity-consensus\n(Snowman Fast-Finality)"]
    PRIM["dacity-primitives\n(RLP, secp256k1, Blocks, Genesis)"]
    REL["dacity-relayer\n(Sepolia / ETH Quorum Relayer)"]

    NODE --> RPC & P2P & EVM & STOR
    RPC --> EVM
    P2P --> EVM
    EVM --> CONS & PRIM & STOR
    CONS --> PRIM
    REL --> PRIM & STOR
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

### 4. `dacity-evm`
- Embeds `revm` to execute standard Solidity smart contracts (`CREATE`, `CALL`, `STATICCALL`, gas metering, event logs, revert handling).
- Maintains deterministic blocks, transaction receipts, and indexed event logs (`eth_getLogs`) with deterministic P2P block replay and SQLite boot recovery.

### 5. `dacity-p2p`
- Lightweight validator gossip & Snowman poll HTTP/TCP layer (`/p2p/status`, `/p2p/blocks/{n}`, `/p2p/poll`, `/p2p/gossip/block`) synchronizing state across multi-node clusters.

### 6. `dacity-rpc` (JSON-RPC 2.0 + Embedded Live Block Explorer)
- Full Ethereum JSON-RPC 2.0 compatibility (`POST /`, single & batch requests) so MetaMask, `ethers.js`, `viem`, and Foundry work natively, plus `dacity_consensusStatus`, `dacity_validators`, and `dacity_faucet`.
- Embedded real-time **Block Explorer UI** (`GET /` & `GET /explorer`) and REST APIs (`/health`, `/api/overview`, `/api/blocks`, `/api/blocks/{id}`, `/api/txs`, `/api/tx/{hash}`, `/api/address/{addr}`) with automatic bridge/AMM/staking event decoding, universal search, 1-click MetaMask network registration, built-in Testnet Faucet, and live Sepolia bridge solvency display.

### 7. `dacity-relayer`
- Production-ready Rust cross-chain daemon watching `Locked` events on `EthereumBridgeVault` (Ethereum Sepolia / Mainnet / Local) and `WithdrawalInitiated` events on `DacityBridge`.
- Supports bounded chunked `eth_getLogs` scanning (`--max-log-range`), confirmation depth (`--eth-confirmations`), dynamic gas pricing (`eth_gasPrice × 1.25` clamped by floor/cap), `eth_estimateGas`, pending nonces, SQLite cursor checkpoints, on-chain idempotency pre-checks, and `--check-only` connectivity verification.
