# Cross-Chain Settlement to ETH (`Dacity Chain <-> Ethereum`)

This document explains how Dacity Chain enables bidirectional transfers with Ethereum (Sepolia or Mainnet) and one-click conversion from native `DCTY` into native `ETH` without requiring centralized custodians.

---

## Architecture Overview

```mermaid
sequenceDiagram
    participant User
    participant EthVault as EthereumBridgeVault (ETH Chain)
    participant Relayer as dacity-relayer (Threshold Quorum)
    participant Bridge as DacityBridge + wETH (Dacity Chain)
    participant AMM as DacityAMM (DCTY / wETH)

    Note over User,Bridge: Flow 1 — Bridge ETH into Dacity Chain (1:1 Lock & Mint)
    User->>EthVault: lock(recipient, dacityChainId) { value: 10 ETH }
    EthVault-->>Relayer: emit Locked(depositId, recipient, 10 ETH)
    Relayer->>Bridge: mintFromEthereum(depositId, recipient, 10 ETH, signatures[])
    Bridge-->>User: Mint 10 wETH (1:1 backed)

    Note over User,EthVault: Flow 2 — Convert Native DCTY directly into Real ETH (1 Atomic Tx)
    User->>AMM: swapNativeAndBridgeToETH(minEthOut, ethRecipient) { value: 5,000 DCTY }
    AMM->>Bridge: withdrawToEthereum(ethRecipient, ethOut, ethChainId)
    Bridge-->>Relayer: Burn wETH & emit WithdrawalInitiated(withdrawalId, ethRecipient, ethOut)
    Relayer->>EthVault: unlock(withdrawalId, ethRecipient, ethOut, signatures[])
    EthVault-->>User: Transfer real native ETH on Ethereum!
```

---

## Security Properties

1. **1:1 Full Reserve Backing for Bridged `wETH`:** `WrappedETH` can **only** be minted by `DacityBridge` after verifying `>= threshold` distinct validator signatures over a domain-separated digest (`"DACITY_BRIDGE_DEPOSIT_V1"`, `depositId`, `recipient`, `amount`, `srcChainId`, `block.chainid`).
2. **Replay & Cross-Chain Confusion Protection:** Both `EthereumBridgeVault` and `DacityBridge` bind `srcChainId` and `block.chainid` into every signed digest and store `processedDeposits[id]` / `processedWithdrawals[id]`, rejecting any duplicate submission with `AlreadyProcessed()`.
3. **Zero-Capital Testnet Launch (`$0` Cost):**
   - Deploy `EthereumBridgeVault.sol` onto **Ethereum Sepolia** (free testnet ETH) and `DacityBridge` + `DacityAMM` onto your Dacity Chain node.
   - Run `dacity-relayer` pointing at both RPC endpoints.
   - Anyone can bridge free Sepolia ETH into Dacity Chain, provide permissionless `DCTY/wETH` liquidity, and swap native `DCTY` back into real Sepolia ETH in one transaction.
4. **Mainnet Liquidity Model (Zero Pre-Funding Required from Maintainers):**
   - Bridged `wETH` withdrawals are always 100% funded by the locked ETH inside `EthereumBridgeVault`.
   - Native `DCTY <-> wETH` liquidity is supplied permissionlessly by community LPs earning the `0.30%` AMM swap fee.
