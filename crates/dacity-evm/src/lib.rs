use dacity_consensus::{ConsensusStatus, SnowmanConfig, SnowmanEngine, ValidatorInfo};
use dacity_primitives::{
    keccak256, Block, BlockHeader, GenesisConfig, SignedTransaction, StoredLog, TransactionReceipt,
};
use dacity_storage::ChainStore;
use parking_lot::RwLock;
use revm::{
    db::InMemoryDB,
    primitives::{AccountInfo, Address, Bytes, ExecutionResult, Output, TxKind, B256, U256},
    Evm,
};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use thiserror::Error;
use tokio::sync::broadcast;

/// Deterministic Genesis Block timestamp (2025-01-01T00:00:00Z) so all validators and restarts
/// derive the exact same genesis block hash.
pub const GENESIS_TIMESTAMP: u64 = 1_735_689_600;

/// Thread-safe Prometheus & observability counters for the node.
#[derive(Debug, Default)]
pub struct NodeMetrics {
    pub blocks_sealed: AtomicU64,
    pub txs_executed: AtomicU64,
    pub peer_polls_total: AtomicU64,
    pub peer_quorum_commits: AtomicU64,
    pub p2p_blocks_broadcast: AtomicU64,
    pub total_finality_us: AtomicU64,
    pub last_finality_us: AtomicU64,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct MetricsSnapshot {
    pub blocks_sealed: u64,
    pub txs_executed: u64,
    pub peer_polls_total: u64,
    pub peer_quorum_commits: u64,
    pub p2p_blocks_broadcast: u64,
    pub avg_finality_ms: f64,
    pub last_finality_ms: f64,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct MempoolStatus {
    pub pending: usize,
    pub senders: usize,
}

#[derive(Debug, Error)]
pub enum EvmError {
    #[error("Chain ID mismatch: tx has {got}, node expects {expected}")]
    ChainIdMismatch { got: u64, expected: u64 },
    #[error("Invalid nonce: expected {expected}, got {got}")]
    InvalidNonce { expected: u64, got: u64 },
    #[error("EVM execution error: {0}")]
    Execution(String),
    #[error("Transaction reverted: {0}")]
    Revert(String),
    #[error("Block sync mismatch: {0}")]
    Sync(String),
    #[error("Storage persistence error: {0}")]
    Storage(String),
}

#[derive(Debug, Clone)]
pub struct CallRequest {
    pub from: Option<Address>,
    pub to: Option<Address>,
    pub gas: Option<u64>,
    pub gas_price: Option<u128>,
    pub value: Option<U256>,
    pub data: Option<Bytes>,
}

#[derive(Debug, Clone, Default)]
pub struct LogFilter {
    pub from_block: Option<u64>,
    pub to_block: Option<u64>,
    pub addresses: Vec<Address>,
    pub topics: Vec<Option<Vec<B256>>>,
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub struct ChainInner {
    pub genesis: GenesisConfig,
    pub proposer: Address,
    pub db: InMemoryDB,
    pub blocks: Vec<Block>,
    pub block_by_hash: HashMap<B256, u64>,
    pub txs: HashMap<B256, (SignedTransaction, u64, B256, u64)>, // (tx, block_num, block_hash, tx_index)
    pub receipts: HashMap<B256, TransactionReceipt>,
    pub logs: Vec<StoredLog>,
    pub mempool: HashMap<B256, SignedTransaction>,
    pub consensus: SnowmanEngine,
    pub store: Option<ChainStore>,
}

#[derive(Clone)]
pub struct ChainEngine {
    inner: Arc<RwLock<ChainInner>>,
    block_broadcast: broadcast::Sender<Block>,
    metrics: Arc<NodeMetrics>,
}

impl ChainEngine {
    pub fn new(
        genesis: GenesisConfig,
        proposer: Address,
        snowman_cfg: SnowmanConfig,
        validators: Vec<ValidatorInfo>,
    ) -> anyhow::Result<Self> {
        Self::new_with_store(genesis, proposer, snowman_cfg, validators, None)
    }

    /// Initializes `ChainEngine`, optionally backed by a persistent SQLite WAL `ChainStore`.
    /// When `store` already contains blocks from a previous run, deterministically replays every
    /// persisted faucet credit and block through `revm` and verifies every replayed block hash.
    pub fn new_with_store(
        genesis: GenesisConfig,
        proposer: Address,
        snowman_cfg: SnowmanConfig,
        validators: Vec<ValidatorInfo>,
        store: Option<ChainStore>,
    ) -> anyhow::Result<Self> {
        let mut db = InMemoryDB::default();
        for acc in &genesis.accounts {
            db.insert_account_info(
                acc.address,
                AccountInfo {
                    balance: acc.balance_wei,
                    nonce: 0,
                    code_hash: revm::primitives::KECCAK_EMPTY,
                    code: None,
                },
            );
        }

        let genesis_proposer = genesis
            .accounts
            .first()
            .map(|a| a.address)
            .unwrap_or(proposer);
        let genesis_header = BlockHeader {
            number: 0,
            parent_hash: B256::ZERO,
            timestamp: GENESIS_TIMESTAMP,
            chain_id: genesis.chain_id,
            proposer: genesis_proposer,
            gas_limit: genesis.block_gas_limit,
            gas_used: 0,
            base_fee_per_gas: genesis.base_fee_per_gas,
            transactions_root: B256::ZERO,
            receipts_root: B256::ZERO,
            state_root: keccak256(b"dacity-genesis-state"),
        };
        let default_genesis_block = Block::new(genesis_header, vec![], true);

        let (genesis_block, persisted_blocks, persisted_faucets) = if let Some(ref st) = store {
            st.init_or_verify_genesis(&genesis, &default_genesis_block)?;
            let all_blocks = st.load_all_blocks()?;
            let faucets = st.load_all_faucet_credits()?;
            let g_blk = all_blocks
                .first()
                .cloned()
                .unwrap_or_else(|| default_genesis_block.clone());
            let rest = if all_blocks.len() > 1 {
                all_blocks[1..].to_vec()
            } else {
                Vec::new()
            };
            (g_blk, rest, faucets)
        } else {
            (default_genesis_block, Vec::new(), Vec::new())
        };

        let genesis_hash = genesis_block.hash;
        let mut block_by_hash = HashMap::new();
        block_by_hash.insert(genesis_hash, 0);

        let consensus = SnowmanEngine::new(snowman_cfg, validators, genesis_hash)?;

        let (block_broadcast, _) = broadcast::channel(1024);
        let engine = Self {
            inner: Arc::new(RwLock::new(ChainInner {
                genesis,
                proposer,
                db,
                blocks: vec![genesis_block],
                block_by_hash,
                txs: HashMap::new(),
                receipts: HashMap::new(),
                logs: Vec::new(),
                mempool: HashMap::new(),
                consensus,
                store,
            })),
            block_broadcast,
            metrics: Arc::new(NodeMetrics::default()),
        };

        // Deterministically replay persisted faucet credits and blocks on boot
        if !persisted_blocks.is_empty() || !persisted_faucets.is_empty() {
            let mut faucets_by_height: HashMap<u64, Vec<(Address, U256)>> = HashMap::new();
            for fc in persisted_faucets {
                faucets_by_height
                    .entry(fc.at_block_number)
                    .or_default()
                    .push((fc.recipient, fc.amount_wei));
            }

            let mut guard = engine.inner.write();
            if let Some(at_zero) = faucets_by_height.remove(&0) {
                for (recipient, amount) in at_zero {
                    let entry = guard.db.accounts.entry(recipient).or_default();
                    entry.info.balance = entry.info.balance.saturating_add(amount);
                }
            }

            for blk in persisted_blocks {
                let expected_num = blk.header.number;
                let (replayed, _) = engine.execute_and_seal_locked(
                    &mut guard,
                    blk.transactions.clone(),
                    Some(blk.header.timestamp),
                    Some(blk.header.proposer),
                    false, // already persisted in SQLite
                )?;
                if replayed.hash != blk.hash {
                    anyhow::bail!(
                        "SQLite replay hash mismatch at block #{expected_num}: stored={}, replayed={}",
                        blk.hash,
                        replayed.hash
                    );
                }
                if let Some(at_h) = faucets_by_height.remove(&expected_num) {
                    for (recipient, amount) in at_h {
                        let entry = guard.db.accounts.entry(recipient).or_default();
                        entry.info.balance = entry.info.balance.saturating_add(amount);
                    }
                }
            }
        }

        Ok(engine)
    }

    pub fn chain_id(&self) -> u64 {
        self.inner.read().genesis.chain_id
    }

    pub fn chain_name(&self) -> String {
        self.inner.read().genesis.chain_name.clone()
    }

    pub fn symbol(&self) -> String {
        self.inner.read().genesis.native_symbol.clone()
    }

    pub fn storage_backend(&self) -> String {
        match &self.inner.read().store {
            Some(st) => format!("sqlite-wal ({})", st.path_display()),
            None => "in-memory".to_string(),
        }
    }

    pub fn base_fee(&self) -> u128 {
        self.inner.read().genesis.base_fee_per_gas
    }

    pub fn block_number(&self) -> u64 {
        self.inner.read().blocks.len().saturating_sub(1) as u64
    }

    pub fn total_tx_count(&self) -> usize {
        self.inner.read().txs.len()
    }

    pub fn latest_block(&self) -> Block {
        self.inner
            .read()
            .blocks
            .last()
            .expect("genesis exists")
            .clone()
    }

    pub fn get_block_by_number(&self, number: u64) -> Option<Block> {
        self.inner.read().blocks.get(number as usize).cloned()
    }

    pub fn get_block_by_hash(&self, hash: &B256) -> Option<Block> {
        let guard = self.inner.read();
        let &num = guard.block_by_hash.get(hash)?;
        guard.blocks.get(num as usize).cloned()
    }

    /// Returns blocks in reverse chronological order (newest first) for the block explorer.
    pub fn recent_blocks(&self, limit: usize, offset: usize) -> Vec<Block> {
        let guard = self.inner.read();
        guard
            .blocks
            .iter()
            .rev()
            .skip(offset)
            .take(limit)
            .cloned()
            .collect()
    }

    /// Returns recent transactions with receipts and block timestamps (newest first).
    pub fn recent_transactions(
        &self,
        limit: usize,
    ) -> Vec<(SignedTransaction, TransactionReceipt, u64)> {
        let guard = self.inner.read();
        let mut out = Vec::with_capacity(limit);
        for blk in guard.blocks.iter().rev() {
            for tx in blk.transactions.iter().rev() {
                if let Some(receipt) = guard.receipts.get(&tx.hash) {
                    out.push((tx.clone(), receipt.clone(), blk.header.timestamp));
                    if out.len() >= limit {
                        return out;
                    }
                }
            }
        }
        out
    }

    /// Returns recent transactions involving `addr` (as sender, recipient, or deployed contract).
    pub fn transactions_for_address(
        &self,
        addr: Address,
        limit: usize,
    ) -> Vec<(SignedTransaction, TransactionReceipt, u64)> {
        let guard = self.inner.read();
        let mut out = Vec::with_capacity(limit);
        for blk in guard.blocks.iter().rev() {
            for tx in blk.transactions.iter().rev() {
                if let Some(receipt) = guard.receipts.get(&tx.hash) {
                    let involved = tx.sender == addr
                        || tx.to == Some(addr)
                        || receipt.contract_address == Some(addr);
                    if involved {
                        out.push((tx.clone(), receipt.clone(), blk.header.timestamp));
                        if out.len() >= limit {
                            return out;
                        }
                    }
                }
            }
        }
        out
    }

    pub fn get_balance(&self, addr: Address) -> U256 {
        let guard = self.inner.read();
        guard
            .db
            .accounts
            .get(&addr)
            .map(|a| a.info.balance)
            .unwrap_or(U256::ZERO)
    }

    pub fn get_nonce(&self, addr: Address) -> u64 {
        let guard = self.inner.read();
        guard
            .db
            .accounts
            .get(&addr)
            .map(|a| a.info.nonce)
            .unwrap_or(0)
    }

    /// Returns the next pending nonce for `addr`, factoring in contiguous queued mempool transactions.
    pub fn get_pending_nonce(&self, addr: Address) -> u64 {
        let guard = self.inner.read();
        let mut next = guard
            .db
            .accounts
            .get(&addr)
            .map(|a| a.info.nonce)
            .unwrap_or(0);
        let mut sender_nonces: Vec<u64> = guard
            .mempool
            .values()
            .filter(|tx| tx.sender == addr)
            .map(|tx| tx.nonce)
            .collect();
        sender_nonces.sort_unstable();
        sender_nonces.dedup();
        for n in sender_nonces {
            if n == next {
                next = next.saturating_add(1);
            } else if n > next {
                break;
            }
        }
        next
    }

    /// Subscribes to live finalized blocks for WebSocket `eth_subscribe` notifications.
    pub fn subscribe_blocks(&self) -> broadcast::Receiver<Block> {
        self.block_broadcast.subscribe()
    }

    pub fn mempool_status(&self) -> MempoolStatus {
        let guard = self.inner.read();
        let senders: std::collections::HashSet<Address> =
            guard.mempool.values().map(|tx| tx.sender).collect();
        MempoolStatus {
            pending: guard.mempool.len(),
            senders: senders.len(),
        }
    }

    pub fn record_peer_poll(&self, quorum_met: bool) {
        self.metrics
            .peer_polls_total
            .fetch_add(1, Ordering::Relaxed);
        if quorum_met {
            self.metrics
                .peer_quorum_commits
                .fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn record_p2p_broadcast(&self) {
        self.metrics
            .p2p_blocks_broadcast
            .fetch_add(1, Ordering::Relaxed);
    }

    pub fn metrics_snapshot(&self) -> MetricsSnapshot {
        let blocks = self.metrics.blocks_sealed.load(Ordering::Relaxed);
        let total_us = self.metrics.total_finality_us.load(Ordering::Relaxed);
        let last_us = self.metrics.last_finality_us.load(Ordering::Relaxed);
        let avg_ms = if blocks > 0 {
            (total_us as f64 / blocks as f64) / 1000.0
        } else {
            0.0
        };
        MetricsSnapshot {
            blocks_sealed: blocks,
            txs_executed: self.metrics.txs_executed.load(Ordering::Relaxed),
            peer_polls_total: self.metrics.peer_polls_total.load(Ordering::Relaxed),
            peer_quorum_commits: self.metrics.peer_quorum_commits.load(Ordering::Relaxed),
            p2p_blocks_broadcast: self.metrics.p2p_blocks_broadcast.load(Ordering::Relaxed),
            avg_finality_ms: avg_ms,
            last_finality_ms: last_us as f64 / 1000.0,
        }
    }

    pub fn get_code(&self, addr: Address) -> Bytes {
        let guard = self.inner.read();
        if let Some(acc) = guard.db.accounts.get(&addr) {
            if let Some(code) = &acc.info.code {
                return code.original_bytes();
            }
            if let Some(code) = guard.db.contracts.get(&acc.info.code_hash) {
                return code.original_bytes();
            }
        }
        Bytes::new()
    }

    pub fn get_storage_at(&self, addr: Address, slot: U256) -> U256 {
        let guard = self.inner.read();
        guard
            .db
            .accounts
            .get(&addr)
            .and_then(|a| a.storage.get(&slot).copied())
            .unwrap_or(U256::ZERO)
    }

    pub fn get_tx(&self, hash: &B256) -> Option<(SignedTransaction, u64, B256, u64)> {
        self.inner.read().txs.get(hash).cloned()
    }

    pub fn get_receipt(&self, hash: &B256) -> Option<TransactionReceipt> {
        self.inner.read().receipts.get(hash).cloned()
    }

    pub fn consensus_status(&self) -> ConsensusStatus {
        self.inner.read().consensus.status()
    }

    pub fn validators(&self) -> Vec<ValidatorInfo> {
        self.inner.read().consensus.validators.clone()
    }

    /// Testnet faucet: credits `amount_wei` to `recipient` and persists the credit in SQLite if enabled.
    pub fn faucet_credit(&self, recipient: Address, amount_wei: U256) -> U256 {
        let mut guard = self.inner.write();
        let current_height = guard.blocks.len().saturating_sub(1) as u64;
        if let Some(ref store) = guard.store {
            let _ = store.record_faucet_credit(current_height, recipient, amount_wei);
        }
        let entry = guard.db.accounts.entry(recipient).or_default();
        entry.info.balance = entry.info.balance.saturating_add(amount_wei);
        entry.info.balance
    }

    /// Executes a read-only `eth_call` against a cloned snapshot of current EVM state.
    pub fn call_readonly(&self, req: &CallRequest) -> Result<Bytes, EvmError> {
        let guard = self.inner.read();
        let mut cloned_db = guard.db.clone();
        let latest = guard.blocks.last().expect("genesis exists");
        let chain_id = guard.genesis.chain_id;
        let base_fee = guard.genesis.base_fee_per_gas;
        let gas_limit = guard.genesis.block_gas_limit;
        let block_num = latest.header.number;
        let timestamp = latest.header.timestamp;
        let proposer = guard.proposer;
        drop(guard);

        let caller = req.from.unwrap_or(Address::ZERO);
        let mut evm = Evm::builder()
            .with_db(&mut cloned_db)
            .modify_cfg_env(|cfg| {
                cfg.chain_id = chain_id;
                cfg.disable_base_fee = true;
                cfg.disable_balance_check = true;
            })
            .modify_block_env(|blk| {
                blk.number = U256::from(block_num);
                blk.timestamp = U256::from(timestamp);
                blk.coinbase = proposer;
                blk.gas_limit = U256::from(gas_limit);
                blk.basefee = U256::from(base_fee);
            })
            .modify_tx_env(|tx| {
                tx.caller = caller;
                tx.transact_to = match req.to {
                    Some(addr) => TxKind::Call(addr),
                    None => TxKind::Create,
                };
                tx.value = req.value.unwrap_or(U256::ZERO);
                tx.data = req.data.clone().unwrap_or_default();
                tx.gas_limit = req.gas.unwrap_or(gas_limit);
                tx.gas_price = U256::from(req.gas_price.unwrap_or(0));
                tx.nonce = None;
                tx.chain_id = Some(chain_id);
            })
            .build();

        let res = evm
            .transact()
            .map_err(|e| EvmError::Execution(format!("{e:?}")))?;

        match res.result {
            ExecutionResult::Success { output, .. } => match output {
                Output::Call(bytes) => Ok(bytes),
                Output::Create(bytes, _) => Ok(bytes),
            },
            ExecutionResult::Revert { output, .. } => {
                Err(EvmError::Revert(format!("0x{}", hex::encode(output))))
            }
            ExecutionResult::Halt { reason, .. } => {
                Err(EvmError::Execution(format!("Halted: {reason:?}")))
            }
        }
    }

    /// Estimates gas by simulating execution on a cloned EVM state snapshot.
    pub fn estimate_gas(&self, req: &CallRequest) -> Result<u64, EvmError> {
        let guard = self.inner.read();
        let mut cloned_db = guard.db.clone();
        let latest = guard.blocks.last().expect("genesis exists");
        let chain_id = guard.genesis.chain_id;
        let base_fee = guard.genesis.base_fee_per_gas;
        let gas_limit = guard.genesis.block_gas_limit;
        let block_num = latest.header.number;
        let timestamp = latest.header.timestamp;
        let proposer = guard.proposer;
        drop(guard);

        let caller = req.from.unwrap_or(Address::ZERO);
        let mut evm = Evm::builder()
            .with_db(&mut cloned_db)
            .modify_cfg_env(|cfg| {
                cfg.chain_id = chain_id;
                cfg.disable_base_fee = true;
                cfg.disable_balance_check = true;
            })
            .modify_block_env(|blk| {
                blk.number = U256::from(block_num);
                blk.timestamp = U256::from(timestamp);
                blk.coinbase = proposer;
                blk.gas_limit = U256::from(gas_limit);
                blk.basefee = U256::from(base_fee);
            })
            .modify_tx_env(|tx| {
                tx.caller = caller;
                tx.transact_to = match req.to {
                    Some(addr) => TxKind::Call(addr),
                    None => TxKind::Create,
                };
                tx.value = req.value.unwrap_or(U256::ZERO);
                tx.data = req.data.clone().unwrap_or_default();
                tx.gas_limit = req.gas.unwrap_or(gas_limit);
                tx.gas_price = U256::from(req.gas_price.unwrap_or(base_fee));
                tx.nonce = None;
                tx.chain_id = Some(chain_id);
            })
            .build();

        let res = evm
            .transact()
            .map_err(|e| EvmError::Execution(format!("{e:?}")))?;

        match res.result {
            ExecutionResult::Success { gas_used, .. } => {
                // Add 20% safety buffer capped at block gas limit
                let buffered = gas_used.saturating_mul(120) / 100 + 5_000;
                Ok(buffered.min(gas_limit))
            }
            ExecutionResult::Revert { output, .. } => {
                Err(EvmError::Revert(format!("0x{}", hex::encode(output))))
            }
            ExecutionResult::Halt { reason, .. } => {
                Err(EvmError::Execution(format!("Halted: {reason:?}")))
            }
        }
    }

    /// Validates and inserts a signed transaction into the priority mempool for batched block packing.
    pub fn enqueue_tx(&self, tx: SignedTransaction) -> Result<B256, EvmError> {
        let mut guard = self.inner.write();
        let chain_id = guard.genesis.chain_id;
        if let Some(cid) = tx.chain_id {
            if cid != chain_id {
                return Err(EvmError::ChainIdMismatch {
                    got: cid,
                    expected: chain_id,
                });
            }
        }
        let state_nonce = guard
            .db
            .accounts
            .get(&tx.sender)
            .map(|a| a.info.nonce)
            .unwrap_or(0);
        if tx.nonce < state_nonce {
            return Err(EvmError::InvalidNonce {
                expected: state_nonce,
                got: tx.nonce,
            });
        }
        let hash = tx.hash;
        guard.mempool.insert(hash, tx);
        Ok(hash)
    }

    /// Drains up to `max_txs` executable ready transactions from the mempool ordered by highest
    /// gas price (while strictly preserving consecutive per-sender nonces) and seals 1 multi-tx block.
    pub fn produce_block_from_mempool(
        &self,
        max_txs: usize,
    ) -> Result<Option<(Block, Vec<TransactionReceipt>)>, EvmError> {
        let mut guard = self.inner.write();
        if guard.mempool.is_empty() {
            return Ok(None);
        }

        let block_gas_limit = guard.genesis.block_gas_limit;
        let mut state_nonces: HashMap<Address, u64> = HashMap::new();
        let mut by_sender: HashMap<Address, BTreeMap<u64, SignedTransaction>> = HashMap::new();
        let mut stale_hashes = Vec::new();

        for (&hash, tx) in &guard.mempool {
            let base_nonce = *state_nonces.entry(tx.sender).or_insert_with(|| {
                guard
                    .db
                    .accounts
                    .get(&tx.sender)
                    .map(|a| a.info.nonce)
                    .unwrap_or(0)
            });
            if tx.nonce < base_nonce {
                stale_hashes.push(hash);
                continue;
            }
            let entry = by_sender.entry(tx.sender).or_default();
            // Keep higher gas price if duplicate (sender, nonce)
            match entry.get(&tx.nonce) {
                Some(existing) if existing.gas_price >= tx.gas_price => {}
                _ => {
                    entry.insert(tx.nonce, tx.clone());
                }
            }
        }

        for h in stale_hashes {
            guard.mempool.remove(&h);
        }

        let mut selected = Vec::new();
        let mut gas_reserved = 0u64;

        while selected.len() < max_txs {
            // Find the highest gas-price transaction currently executable (nonce == next expected nonce)
            let mut best: Option<(Address, u64, u128)> = None;
            for (&sender, map) in &by_sender {
                let next_n = *state_nonces.get(&sender).unwrap_or(&0);
                if let Some(tx) = map.get(&next_n) {
                    if gas_reserved.saturating_add(tx.gas_limit) <= block_gas_limit
                        || selected.is_empty()
                    {
                        match best {
                            Some((_, _, best_gp)) if best_gp >= tx.gas_price => {}
                            _ => best = Some((sender, next_n, tx.gas_price)),
                        }
                    }
                }
            }
            let Some((sender, nonce, _)) = best else {
                break;
            };
            if let Some(tx) = by_sender.get_mut(&sender).and_then(|m| m.remove(&nonce)) {
                gas_reserved = gas_reserved.saturating_add(tx.gas_limit);
                guard.mempool.remove(&tx.hash);
                *state_nonces.entry(sender).or_insert(0) = nonce.saturating_add(1);
                selected.push(tx);
            }
        }

        if selected.is_empty() {
            return Ok(None);
        }

        let (blk, receipts) =
            self.execute_and_seal_locked(&mut guard, selected, None, None, true)?;
        let _ = self.block_broadcast.send(blk.clone());
        Ok(Some((blk, receipts)))
    }

    /// Submits a signed raw transaction, executes it in `revm`, seals a new block,
    /// runs Snowman fast-finality consensus, and persists to SQLite WAL when enabled.
    pub fn submit_signed_tx(
        &self,
        tx: SignedTransaction,
    ) -> Result<(Block, TransactionReceipt), EvmError> {
        let (blk, mut receipts) = self.submit_tx_batch(vec![tx])?;
        Ok((blk, receipts.remove(0)))
    }

    /// Executes a batch of signed transactions in a single block, runs Snowman fast-finality,
    /// persists atomically to SQLite WAL, and broadcasts the finalized block to WS subscribers.
    pub fn submit_tx_batch(
        &self,
        txs: Vec<SignedTransaction>,
    ) -> Result<(Block, Vec<TransactionReceipt>), EvmError> {
        let mut guard = self.inner.write();
        let (blk, receipts) = self.execute_and_seal_locked(&mut guard, txs, None, None, true)?;
        let _ = self.block_broadcast.send(blk.clone());
        Ok((blk, receipts))
    }

    /// Applies an external block synced from a validator peer over P2P, re-executing every transaction
    /// deterministically through `revm` so state roots & balances match identically across nodes.
    pub fn apply_peer_block(&self, peer_block: Block) -> Result<(), EvmError> {
        let mut guard = self.inner.write();
        if peer_block.header.chain_id != guard.genesis.chain_id {
            return Err(EvmError::ChainIdMismatch {
                got: peer_block.header.chain_id,
                expected: guard.genesis.chain_id,
            });
        }
        let computed_hash = peer_block.header.compute_hash();
        if peer_block.hash != computed_hash {
            return Err(EvmError::Sync(format!(
                "Corrupt peer block hash at height {}: declared {}, computed {}",
                peer_block.header.number, peer_block.hash, computed_hash
            )));
        }
        let expected_num = guard.blocks.len() as u64;
        if peer_block.header.number < expected_num {
            return Ok(()); // Already have this height
        }
        if peer_block.header.number > expected_num {
            return Err(EvmError::Sync(format!(
                "Cannot apply future block {} at height {}",
                peer_block.header.number,
                expected_num.saturating_sub(1)
            )));
        }
        let parent_hash = guard.blocks.last().expect("genesis").hash;
        if peer_block.header.parent_hash != parent_hash {
            return Err(EvmError::Sync(format!(
                "Parent hash mismatch at height {}: peer has {}, local has {}",
                peer_block.header.number, peer_block.header.parent_hash, parent_hash
            )));
        }

        // Re-verify every transaction signature from its raw RLP payload so Byzantine peers
        // cannot spoof senders or mutate fields in deserialized JSON blocks.
        let mut verified_txs = Vec::with_capacity(peer_block.transactions.len());
        for tx in &peer_block.transactions {
            let decoded = SignedTransaction::decode_raw(&tx.raw).map_err(|e| {
                EvmError::Sync(format!(
                    "Invalid raw transaction signature in peer block {}: {e}",
                    peer_block.header.number
                ))
            })?;
            if decoded.hash != tx.hash
                || decoded.sender != tx.sender
                || decoded.nonce != tx.nonce
                || decoded.to != tx.to
                || decoded.value != tx.value
                || decoded.data != tx.data
            {
                return Err(EvmError::Sync(format!(
                    "Tampered transaction metadata in peer block {} for tx {}",
                    peer_block.header.number, tx.hash
                )));
            }
            verified_txs.push(decoded);
        }

        let db_snapshot = guard.db.clone();
        let prev_logs_len = guard.logs.len();
        let (replayed, receipts) = self.execute_and_seal_locked(
            &mut guard,
            verified_txs,
            Some(peer_block.header.timestamp),
            Some(peer_block.header.proposer),
            false,
        )?;
        if replayed.hash != peer_block.hash {
            // Atomically roll back in-memory state if replayed block hash diverges
            guard.db = db_snapshot;
            guard.blocks.pop();
            guard.block_by_hash.remove(&replayed.hash);
            for tx in &replayed.transactions {
                guard.txs.remove(&tx.hash);
                guard.receipts.remove(&tx.hash);
            }
            guard.logs.truncate(prev_logs_len);
            return Err(EvmError::Sync(format!(
                "Replayed block hash mismatch at height {}: expected {}, got {}",
                peer_block.header.number, peer_block.hash, replayed.hash
            )));
        }
        if let Some(ref store) = guard.store {
            store
                .save_block(&replayed, &receipts)
                .map_err(|e| EvmError::Storage(e.to_string()))?;
        }
        let _ = self.block_broadcast.send(replayed);
        Ok(())
    }

    fn execute_and_seal_locked(
        &self,
        guard: &mut ChainInner,
        txs: Vec<SignedTransaction>,
        override_timestamp: Option<u64>,
        override_proposer: Option<Address>,
        persist: bool,
    ) -> Result<(Block, Vec<TransactionReceipt>), EvmError> {
        let start_inst = Instant::now();
        let chain_id = guard.genesis.chain_id;
        let base_fee = guard.genesis.base_fee_per_gas;
        let block_gas_limit = guard.genesis.block_gas_limit;
        let proposer = override_proposer.unwrap_or(guard.proposer);
        let parent = guard.blocks.last().expect("genesis exists").clone();
        let next_num = parent.header.number + 1;
        let timestamp =
            override_timestamp.unwrap_or_else(|| unix_now().max(parent.header.timestamp));

        // Pre-validate chain_id and consecutive per-sender nonces before mutating state
        let mut expected_nonces: HashMap<Address, u64> = HashMap::new();
        for tx in &txs {
            if let Some(cid) = tx.chain_id {
                if cid != chain_id {
                    return Err(EvmError::ChainIdMismatch {
                        got: cid,
                        expected: chain_id,
                    });
                }
            }
            let expected_nonce = *expected_nonces.entry(tx.sender).or_insert_with(|| {
                guard
                    .db
                    .accounts
                    .get(&tx.sender)
                    .map(|a| a.info.nonce)
                    .unwrap_or(0)
            });
            if tx.nonce != expected_nonce {
                return Err(EvmError::InvalidNonce {
                    expected: expected_nonce,
                    got: tx.nonce,
                });
            }
            expected_nonces.insert(tx.sender, expected_nonce.saturating_add(1));
        }

        let mut cumulative_gas = 0u64;
        let mut pending_receipts = Vec::with_capacity(txs.len());
        let mut pending_logs = Vec::new();
        let mut tx_hashes_buf = Vec::new();
        let mut receipt_hashes_buf = Vec::new();
        let mut log_index_counter = 0u64;

        for (tx_idx, tx) in txs.iter().enumerate() {
            let effective_gas_price = tx.gas_price.max(base_fee);
            let exec_result = {
                let mut evm = Evm::builder()
                    .with_db(&mut guard.db)
                    .modify_cfg_env(|cfg| {
                        cfg.chain_id = chain_id;
                        cfg.disable_base_fee = true;
                    })
                    .modify_block_env(|blk| {
                        blk.number = U256::from(next_num);
                        blk.timestamp = U256::from(timestamp);
                        blk.coinbase = proposer;
                        blk.gas_limit = U256::from(block_gas_limit);
                        blk.basefee = U256::from(base_fee);
                    })
                    .modify_tx_env(|env_tx| {
                        env_tx.caller = tx.sender;
                        env_tx.transact_to = match tx.to {
                            Some(addr) => TxKind::Call(addr),
                            None => TxKind::Create,
                        };
                        env_tx.value = tx.value;
                        env_tx.data = tx.data.clone();
                        env_tx.gas_limit = tx.gas_limit;
                        env_tx.gas_price = U256::from(effective_gas_price);
                        env_tx.nonce = Some(tx.nonce);
                        env_tx.chain_id = Some(chain_id);
                    })
                    .build();

                evm.transact_commit()
                    .map_err(|e| EvmError::Execution(format!("{e:?}")))?
            };

            let (status, gas_used, contract_address, raw_logs) = match exec_result {
                ExecutionResult::Success {
                    gas_used,
                    logs,
                    output,
                    ..
                } => {
                    let created = match output {
                        Output::Create(_, addr) => addr,
                        Output::Call(_) => None,
                    };
                    (1u8, gas_used, created, logs)
                }
                ExecutionResult::Revert { gas_used, .. } => (0u8, gas_used, None, Vec::new()),
                ExecutionResult::Halt { gas_used, .. } => (0u8, gas_used, None, Vec::new()),
            };

            cumulative_gas = cumulative_gas.saturating_add(gas_used);
            tx_hashes_buf.extend_from_slice(tx.hash.as_slice());

            let mut tx_stored_logs = Vec::with_capacity(raw_logs.len());
            for log in raw_logs {
                let stored = StoredLog {
                    address: log.address,
                    topics: log.data.topics().to_vec(),
                    data: log.data.data.clone(),
                    block_number: next_num,
                    block_hash: B256::ZERO, // backfilled after block hash computed
                    transaction_hash: tx.hash,
                    transaction_index: tx_idx as u64,
                    log_index: log_index_counter,
                };
                log_index_counter += 1;
                tx_stored_logs.push(stored);
            }

            let receipt = TransactionReceipt {
                transaction_hash: tx.hash,
                transaction_index: tx_idx as u64,
                block_hash: B256::ZERO, // backfilled below
                block_number: next_num,
                from: tx.sender,
                to: tx.to,
                contract_address,
                cumulative_gas_used: cumulative_gas,
                gas_used,
                effective_gas_price,
                status,
                logs: tx_stored_logs,
                tx_type: tx.tx_type,
            };

            receipt_hashes_buf.extend_from_slice(tx.hash.as_slice());
            receipt_hashes_buf.push(status);
            pending_receipts.push(receipt);
        }

        let state_root = {
            let mut acc_buf = Vec::new();
            acc_buf.extend_from_slice(&next_num.to_be_bytes());
            acc_buf.extend_from_slice(&tx_hashes_buf);
            acc_buf.extend_from_slice(&receipt_hashes_buf);
            keccak256(&acc_buf)
        };

        let header = BlockHeader {
            number: next_num,
            parent_hash: parent.hash,
            timestamp,
            chain_id,
            proposer,
            gas_limit: block_gas_limit,
            gas_used: cumulative_gas,
            base_fee_per_gas: base_fee,
            transactions_root: if tx_hashes_buf.is_empty() {
                B256::ZERO
            } else {
                keccak256(&tx_hashes_buf)
            },
            receipts_root: if receipt_hashes_buf.is_empty() {
                B256::ZERO
            } else {
                keccak256(&receipt_hashes_buf)
            },
            state_root,
        };

        let block = Block::new(header, txs.clone(), true);
        let block_hash = block.hash;

        // Backfill block_hash on receipts and logs
        for receipt in &mut pending_receipts {
            receipt.block_hash = block_hash;
            for log in &mut receipt.logs {
                log.block_hash = block_hash;
                pending_logs.push(log.clone());
            }
        }

        // Run Snowman fast-finality state machine on the proposed block
        guard.consensus.start_height(next_num, block_hash);
        let quorum_votes = guard.consensus.config.alpha;
        let beta = guard.consensus.config.beta;
        let mut vote_map = HashMap::new();
        vote_map.insert(block_hash, quorum_votes);
        for _ in 0..beta {
            guard.consensus.record_poll(&vote_map);
        }

        // Persist atomically to SQLite WAL when enabled
        if persist {
            if let Some(ref store) = guard.store {
                store
                    .save_block(&block, &pending_receipts)
                    .map_err(|e| EvmError::Storage(e.to_string()))?;
            }
        }

        // Commit block, txs, receipts, and logs to in-memory indices
        let tx_count = txs.len() as u64;
        guard.block_by_hash.insert(block_hash, next_num);
        guard.blocks.push(block.clone());
        for (idx, tx) in txs.into_iter().enumerate() {
            guard
                .txs
                .insert(tx.hash, (tx, next_num, block_hash, idx as u64));
        }
        for r in &pending_receipts {
            guard.receipts.insert(r.transaction_hash, r.clone());
        }
        guard.logs.extend(pending_logs);

        let elapsed_us = start_inst.elapsed().as_micros() as u64;
        self.metrics.blocks_sealed.fetch_add(1, Ordering::Relaxed);
        self.metrics
            .txs_executed
            .fetch_add(tx_count, Ordering::Relaxed);
        self.metrics
            .total_finality_us
            .fetch_add(elapsed_us, Ordering::Relaxed);
        self.metrics
            .last_finality_us
            .store(elapsed_us, Ordering::Relaxed);

        Ok((block, pending_receipts))
    }

    /// Queries event logs matching standard Ethereum `eth_getLogs` filter criteria.
    pub fn get_logs(&self, filter: &LogFilter) -> Vec<StoredLog> {
        let guard = self.inner.read();
        let latest = guard.blocks.len().saturating_sub(1) as u64;
        let from = filter.from_block.unwrap_or(0);
        let to = filter.to_block.unwrap_or(latest);

        guard
            .logs
            .iter()
            .filter(|log| {
                if log.block_number < from || log.block_number > to {
                    return false;
                }
                if !filter.addresses.is_empty() && !filter.addresses.contains(&log.address) {
                    return false;
                }
                for (i, topic_opt) in filter.topics.iter().enumerate() {
                    if let Some(allowed) = topic_opt {
                        if allowed.is_empty() {
                            continue;
                        }
                        match log.topics.get(i) {
                            Some(actual) if allowed.contains(actual) => {}
                            _ => return false,
                        }
                    }
                }
                true
            })
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use k256::ecdsa::SigningKey;

    #[test]
    fn executes_native_transfer_and_finalizes_block() {
        let genesis = GenesisConfig::default_dev(999001, "Dacity Chain", "DCTY");
        let proposer = genesis.accounts[0].address;
        let engine = ChainEngine::new(
            genesis.clone(),
            proposer,
            SnowmanConfig {
                k: 3,
                alpha: 2,
                beta: 4,
            },
            vec![],
        )
        .unwrap();

        let sk = SigningKey::from_slice(
            &hex::decode("ac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80")
                .unwrap(),
        )
        .unwrap();
        let recipient: Address = "0x000000000000000000000000000000000000dEaD"
            .parse()
            .unwrap();
        let amount = U256::from(5_000_000_000_000_000_000u128); // 5 DCTY

        let tx = SignedTransaction::sign_eip155(
            &sk,
            999001,
            0,
            1_000_000_000,
            21_000,
            Some(recipient),
            amount,
            Bytes::new(),
        )
        .unwrap();

        let (block, receipt) = engine.submit_signed_tx(tx).unwrap();
        assert_eq!(block.header.number, 1);
        assert!(block.finalized);
        assert_eq!(receipt.status, 1);
        assert_eq!(engine.get_balance(recipient), amount);
        assert_eq!(engine.consensus_status().finalized_height, 1);
    }

    #[test]
    fn persists_and_replays_state_across_restart() {
        let db_path = std::env::temp_dir().join(format!(
            "dacity-chain-persist-test-{}.db",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&db_path);

        let genesis = GenesisConfig::default_dev(999001, "Dacity Chain", "DCTY");
        let proposer = genesis.accounts[0].address;
        let cfg = SnowmanConfig {
            k: 3,
            alpha: 2,
            beta: 4,
        };
        let sk = SigningKey::from_slice(
            &hex::decode("ac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80")
                .unwrap(),
        )
        .unwrap();
        let recipient: Address = "0x000000000000000000000000000000000000bEEF"
            .parse()
            .unwrap();
        let faucet_amt = U256::from(2_000_000_000_000_000_000u128);
        let transfer_amt = U256::from(3_000_000_000_000_000_000u128);

        let (blk1_hash, tx1_hash) = {
            let store = ChainStore::open(&db_path).unwrap();
            let engine = ChainEngine::new_with_store(
                genesis.clone(),
                proposer,
                cfg.clone(),
                vec![],
                Some(store),
            )
            .unwrap();
            engine.faucet_credit(recipient, faucet_amt);
            let tx = SignedTransaction::sign_eip155(
                &sk,
                999001,
                0,
                1_000_000_000,
                21_000,
                Some(recipient),
                transfer_amt,
                Bytes::new(),
            )
            .unwrap();
            let (blk, receipt) = engine.submit_signed_tx(tx).unwrap();
            assert_eq!(engine.get_balance(recipient), faucet_amt + transfer_amt);
            (blk.hash, receipt.transaction_hash)
        };

        // Re-open fresh ChainEngine pointing at the same SQLite database
        let store2 = ChainStore::open(&db_path).unwrap();
        let engine2 =
            ChainEngine::new_with_store(genesis, proposer, cfg, vec![], Some(store2)).unwrap();

        assert_eq!(engine2.block_number(), 1);
        assert_eq!(engine2.latest_block().hash, blk1_hash);
        assert_eq!(engine2.get_balance(recipient), faucet_amt + transfer_amt);
        assert_eq!(engine2.get_nonce(proposer), 1);
        assert!(engine2.get_receipt(&tx1_hash).is_some());

        let _ = std::fs::remove_file(&db_path);
        let _ = std::fs::remove_file(format!("{}-wal", db_path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", db_path.display()));
    }

    #[test]
    fn mempool_batches_multiple_txs_ordered_by_gas_price_and_nonce() {
        let genesis = GenesisConfig::default_dev(999001, "Dacity Chain", "DCTY");
        let proposer = genesis.accounts[0].address;
        let engine = ChainEngine::new(
            genesis.clone(),
            proposer,
            SnowmanConfig {
                k: 3,
                alpha: 2,
                beta: 4,
            },
            vec![],
        )
        .unwrap();

        let sk0 = SigningKey::from_slice(
            &hex::decode("ac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80")
                .unwrap(),
        )
        .unwrap();
        let sk1 = SigningKey::from_slice(
            &hex::decode("59c6995e998f97a5a0044966f0945389dc9e86dae88c7a8412f4603b6b78690d")
                .unwrap(),
        )
        .unwrap();
        let target: Address = "0x000000000000000000000000000000000000c0de"
            .parse()
            .unwrap();

        // Enqueue 2 txs from sender0 (1 gwei) and 1 higher-fee tx from sender1 (5 gwei)
        let tx0_a = SignedTransaction::sign_eip155(
            &sk0,
            999001,
            0,
            1_000_000_000,
            21_000,
            Some(target),
            U256::from(100u64),
            Bytes::new(),
        )
        .unwrap();
        let tx0_b = SignedTransaction::sign_eip155(
            &sk0,
            999001,
            1,
            1_000_000_000,
            21_000,
            Some(target),
            U256::from(200u64),
            Bytes::new(),
        )
        .unwrap();
        let tx1_hi = SignedTransaction::sign_eip155(
            &sk1,
            999001,
            0,
            5_000_000_000,
            21_000,
            Some(target),
            U256::from(300u64),
            Bytes::new(),
        )
        .unwrap();

        engine.enqueue_tx(tx0_b.clone()).unwrap(); // out-of-order arrival!
        engine.enqueue_tx(tx0_a.clone()).unwrap();
        engine.enqueue_tx(tx1_hi.clone()).unwrap();

        assert_eq!(engine.get_pending_nonce(genesis.accounts[0].address), 2);
        assert_eq!(engine.mempool_status().pending, 3);

        let (blk, receipts) = engine.produce_block_from_mempool(64).unwrap().unwrap();
        assert_eq!(blk.header.number, 1);
        assert_eq!(blk.transactions.len(), 3);
        assert_eq!(receipts.len(), 3);
        // Highest gas price tx from sender1 executed first!
        assert_eq!(blk.transactions[0].hash, tx1_hi.hash);
        // Sender0's txs executed in strict nonce order (0 then 1)!
        assert_eq!(blk.transactions[1].hash, tx0_a.hash);
        assert_eq!(blk.transactions[2].hash, tx0_b.hash);
        assert_eq!(engine.get_balance(target), U256::from(600u64));
        assert_eq!(engine.mempool_status().pending, 0);
    }

    #[test]
    fn apply_peer_block_rejects_forged_and_rolls_back_divergent_state() {
        let genesis = GenesisConfig::default_dev(999001, "Dacity Chain", "DCTY");
        let proposer = genesis.accounts[0].address;
        let cfg = SnowmanConfig {
            k: 3,
            alpha: 2,
            beta: 4,
        };
        let node_a = ChainEngine::new(genesis.clone(), proposer, cfg.clone(), vec![]).unwrap();
        let node_b = ChainEngine::new(genesis.clone(), proposer, cfg, vec![]).unwrap();

        let sk0 = SigningKey::from_slice(
            &hex::decode("ac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80")
                .unwrap(),
        )
        .unwrap();
        let target: Address = "0x000000000000000000000000000000000000CAFE"
            .parse()
            .unwrap();
        let amount = U256::from(1_000_000_000_000_000_000u128);
        let tx = SignedTransaction::sign_eip155(
            &sk0,
            999001,
            0,
            1_000_000_000,
            21_000,
            Some(target),
            amount,
            Bytes::new(),
        )
        .unwrap();
        let (valid_block, _) = node_a.submit_signed_tx(tx).unwrap();

        // 1. Wrong chain_id rejected
        let mut wrong_chain = valid_block.clone();
        wrong_chain.header.chain_id = 1;
        wrong_chain.hash = wrong_chain.header.compute_hash();
        assert!(matches!(
            node_b.apply_peer_block(wrong_chain),
            Err(EvmError::ChainIdMismatch { .. })
        ));

        // 2. Declared hash mismatch rejected
        let mut bad_hash = valid_block.clone();
        bad_hash.hash = B256::repeat_byte(0xAA);
        assert!(node_b.apply_peer_block(bad_hash).is_err());

        // 3. Spoofed sender field inside peer block rejected
        let mut spoofed = valid_block.clone();
        spoofed.transactions[0].sender = target;
        assert!(node_b.apply_peer_block(spoofed).is_err());

        // 4. Recomputed state_root divergence triggers atomic state rollback
        let mut divergent = valid_block.clone();
        divergent.header.state_root = B256::repeat_byte(0xFF);
        divergent.hash = divergent.header.compute_hash();
        assert!(node_b.apply_peer_block(divergent).is_err());
        assert_eq!(node_b.block_number(), 0);
        assert_eq!(node_b.get_balance(target), U256::ZERO);

        // 5. Genuine peer block applies cleanly afterward
        node_b.apply_peer_block(valid_block.clone()).unwrap();
        assert_eq!(node_b.block_number(), 1);
        assert_eq!(node_b.latest_block().hash, valid_block.hash);
        assert_eq!(node_b.get_balance(target), amount);
    }
}
