# Ethereum Sepolia Free Testnet Guide (`$0` Budget)

Connect your self-hosted **Dacity Chain (`999001`)** node directly to **Ethereum Sepolia (`11155111`)** at zero cost using free public Sepolia RPCs and free testnet ETH.

---

## Live Verified Ethereum Sepolia Deployment (2026-11-30)

| Component / Proof | Network | Address / Transaction |
| --- | --- | --- |
| **EthereumBridgeVault (2-of-3 Quorum)** | Ethereum Sepolia (`11155111`) | [`0x40A295c63A6e911eE09CcA3ca7ABc3757ec8B213`](https://sepolia.etherscan.io/address/0x40A295c63A6e911eE09CcA3ca7ABc3757ec8B213) |
| **Live Deposit Proof (`0.01 Sepolia ETH → 0.01 wETH`)** | Ethereum Sepolia (`11155111`) | [`0xb37c8c09...ad91832`](https://sepolia.etherscan.io/tx/0xb37c8c091c5cab4167bcb37bab8531a343f766191fff851052aeeb1ffad91832) |
| **Live 1-Click Cashout Proof (`10 DCTY → 0.000453305446940074 Sepolia ETH`)** | Ethereum Sepolia (`11155111`) | [`0xc08f3751...be9b72c`](https://sepolia.etherscan.io/tx/0xc08f3751f7e973e5a775908ace61dddbc7003a255957b02da70126538be9b72c) |
| **Verified 1:1 Solvency** | Sepolia ↔ Dacity Chain | Vault `0.009546694553059926 ETH` == Dacity `0.009546694553059926 wETH` |

---

## 1. Verify Live Sepolia RPC & Generate Local Wallet

```bash
cd contracts
npm install
npm run compile

# Check live Ethereum Sepolia connectivity & live gas estimate
npm run check:sepolia

# Generate a fresh local .env.sepolia (gitignored) with deployer & 2-of-3 validator keys
npm run check:sepolia -- --init-wallet
```

Claim free Sepolia ETH (`~0.05 Sepolia ETH` is enough for dozens of deployments and bridge tests) to the printed address:
- Google Cloud Web3 Sepolia Faucet: https://cloud.google.com/application/web3/faucet/ethereum/sepolia
- Sepolia PoW Faucet (no account required): https://sepolia-faucet.pk910.de

---

## 2. Start Persistent Dacity Chain Node + Embedded Block Explorer

```bash
cargo run --bin dacity-node -- \
  --chain-id 999001 \
  --data-dir ./.data/validator-0 \
  --rpc-addr 127.0.0.1:9650 \
  --p2p-addr 127.0.0.1:9651
```

Open **`http://127.0.0.1:9650`** in your browser to inspect live blocks, transactions, decoded bridge events, SQLite WAL persistence status, Snowman validator set, and the built-in Testnet Faucet.

---

## 3. Deploy Bridge & AMM Contracts to Ethereum Sepolia + Dacity Chain

```bash
cd contracts
npm run deploy:sepolia
```

This script:
1. Hard-verifies `chainId === 11155111` (prevents accidental Mainnet transactions).
2. Deploys `EthereumBridgeVault.sol` onto real Ethereum Sepolia and prints its Sepolia Etherscan link.
3. Deploys `DacityBridge.sol` (+ `WrappedETH.sol`), `DacityAMM.sol`, and `ValidatorStaking.sol` onto your Dacity Chain node.
4. Saves all addresses and `ethStartBlock` to `contracts/deployments/sepolia.json`.

Restart `dacity-node` with `--deployment-manifest contracts/deployments/sepolia.json` so the Embedded Block Explorer displays live Sepolia Vault ETH vs Dacity `wETH` solvency metrics!

---

## 4. Run the Sepolia-Hardened Rust Relayer

`dacity-relayer` is specifically engineered for public Ethereum Sepolia RPCs:
- **Chunked `eth_getLogs` scanning** (`--max-log-range 2000`) respects free public RPC span limits.
- **SQLite WAL checkpoints** (`--state-db`) persist scan cursors and processed `depositId`/`withdrawalId` records across restarts.
- **Dynamic gas pricing & estimation** (`eth_gasPrice × 1.25`, clamped by `--min-gas-price-gwei` / `--max-gas-price-gwei`, plus `eth_estimateGas`).
- **On-chain idempotency pre-check** verifies `processedDeposits`/`processedWithdrawals` before submitting any transaction.

```bash
# Pre-flight check against live Sepolia RPC
cargo run --bin dacity-relayer -- \
  --eth-rpc "https://ethereum-sepolia-rpc.publicnode.com" \
  --eth-chain-id 11155111 \
  --eth-vault "<ETH_VAULT_ADDR>" \
  --dacity-bridge "<DACITY_BRIDGE_ADDR>" \
  --validator-keys "$VALIDATOR_KEYS" \
  --relayer-key "$RELAYER_KEY" \
  --check-only

# Start continuous bidirectional relayer
cargo run --bin dacity-relayer -- \
  --eth-rpc "https://ethereum-sepolia-rpc.publicnode.com" \
  --eth-chain-id 11155111 \
  --eth-vault "<ETH_VAULT_ADDR>" \
  --eth-start-block <START_BLOCK> \
  --eth-confirmations 2 \
  --dacity-rpc "http://127.0.0.1:9650" \
  --dacity-chain-id 999001 \
  --dacity-bridge "<DACITY_BRIDGE_ADDR>" \
  --state-db "./.data/sepolia-relayer.db" \
  --validator-keys "$VALIDATOR_KEYS" \
  --relayer-key "$RELAYER_KEY"
```

---

## 5. Run End-to-End Live Sepolia Bridge & One-Click `DCTY -> Sepolia ETH` Swap

```bash
cd contracts
npm run demo:sepolia

# Export Standard-JSON-Input for 1-click Etherscan Sepolia contract verification
npm run export:verify
```

Or run the entire persistent node + workbench + Sepolia relayer stack with Docker:

```bash
docker compose -f docker/docker-compose.sepolia.yml up --build
```
