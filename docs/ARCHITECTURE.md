# Dacity Chain — Architecture

Dacity Chain is a modular Layer 1 EVM blockchain written from scratch in Rust, combining probabilistic fast-finality consensus, high-throughput EVM execution, peer-to-peer block gossip, standard Ethereum JSON-RPC 2.0, and native bidirectional cross-chain settlement to ETH.

---

## Workspace Crates (`crates/`)

```mermaid
flowchart TD
    NODE["dacity-node\n(Validator CLI Binary)"]
    RPC["dacity-rpc\n(Axum JSON-RPC 2.0)"]
    P2P["dacity-p2p\n(Block Gossip & Snowman Poll)"]
    EVM["dacity-evm\n(revm Execution & StateDB)"]
    CONS["dacity-consensus\n(Snowman Fast-Finality)"]
    PRIM["dacity-primitives\n(RLP, secp256k1, Blocks, Genesis)"]
    REL["dacity-relayer\n(Cross-Chain Quorum Relayer)"]

    NODE --> RPC & P2P & EVM
    RPC --> EVM
    P2P --> EVM
    EVM --> CONS & PRIM
    CONS --> PRIM
    REL --> PRIM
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

### 3. `dacity-evm`
- Embeds `revm` to execute standard Solidity smart contracts (`CREATE`, `CALL`, `STATICCALL`, gas metering, event logs, revert handling).
- Maintains deterministic blocks, transaction receipts, and indexed event logs (`eth_getLogs`) with support for deterministic P2P block replay across validator replicas.

### 4. `dacity-p2p`
- Lightweight validator gossip & Snowman poll HTTP/TCP layer (`/p2p/status`, `/p2p/blocks/{n}`, `/p2p/poll`, `/p2p/gossip/block`) synchronizing state across multi-node clusters.

### 5. `dacity-rpc`
- Full Ethereum JSON-RPC 2.0 compatibility (single & batch requests) so MetaMask, `ethers.js`, `viem`, and Foundry work natively, plus `dacity_consensusStatus`, `dacity_validators`, and `dacity_faucet`.

### 6. `dacity-relayer`
- Standalone Rust cross-chain daemon watching `Locked` events on the external ETH Vault and `WithdrawalInitiated` events on `DacityBridge`, assembling threshold ECDSA validator quorum proofs, and submitting signed EIP-155 settlement transactions automatically.
