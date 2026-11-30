use anyhow::{anyhow, Context, Result};
use dacity_primitives::{Block, GenesisConfig, TransactionReceipt};
use parking_lot::Mutex;
use revm::primitives::{Address, B256, U256};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FaucetCredit {
    pub at_block_number: u64,
    pub recipient: Address,
    pub amount_wei: U256,
}

/// Persistent SQLite (WAL mode) ledger storage for Dacity Chain nodes.
///
/// Stores genesis configuration, finalized blocks, indexed transactions/receipts,
/// and deterministic faucet credits so a restarted validator replays state with
/// bit-identical block hashes and EVM storage.
#[derive(Clone)]
pub struct ChainStore {
    conn: Arc<Mutex<Connection>>,
    path_display: String,
}

impl ChainStore {
    /// Opens or creates a persistent SQLite WAL database at `db_path`.
    pub fn open(db_path: impl AsRef<Path>) -> Result<Self> {
        let path: PathBuf = db_path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).with_context(|| {
                    format!("failed to create storage dir {}", parent.display())
                })?;
            }
        }
        let conn = Connection::open(&path)
            .with_context(|| format!("failed to open SQLite store at {}", path.display()))?;
        let store = Self {
            conn: Arc::new(Mutex::new(conn)),
            path_display: path.display().to_string(),
        };
        store.init_schema()?;
        Ok(store)
    }

    /// Opens an ephemeral in-memory SQLite database (useful for tests).
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        let store = Self {
            conn: Arc::new(Mutex::new(conn)),
            path_display: "memory".to_string(),
        };
        store.init_schema()?;
        Ok(store)
    }

    pub fn path_display(&self) -> &str {
        &self.path_display
    }

    fn init_schema(&self) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute_batch(
            r#"
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA foreign_keys = ON;

            CREATE TABLE IF NOT EXISTS meta (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS blocks (
                number INTEGER PRIMARY KEY,
                hash TEXT NOT NULL UNIQUE,
                parent_hash TEXT NOT NULL,
                timestamp INTEGER NOT NULL,
                proposer TEXT NOT NULL,
                gas_used INTEGER NOT NULL,
                tx_count INTEGER NOT NULL,
                finalized INTEGER NOT NULL,
                block_json TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS transactions (
                hash TEXT PRIMARY KEY,
                block_number INTEGER NOT NULL,
                tx_index INTEGER NOT NULL,
                sender TEXT NOT NULL,
                recipient TEXT,
                contract_address TEXT,
                value_wei TEXT NOT NULL,
                status INTEGER NOT NULL,
                gas_used INTEGER NOT NULL,
                receipt_json TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_tx_block ON transactions(block_number DESC, tx_index ASC);
            CREATE INDEX IF NOT EXISTS idx_tx_sender ON transactions(sender);
            CREATE INDEX IF NOT EXISTS idx_tx_recipient ON transactions(recipient);

            CREATE TABLE IF NOT EXISTS faucet_credits (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                at_block_number INTEGER NOT NULL,
                recipient TEXT NOT NULL,
                amount_wei TEXT NOT NULL,
                created_at INTEGER NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_faucet_block ON faucet_credits(at_block_number ASC, id ASC);
            "#,
        )?;
        Ok(())
    }

    /// Ensures the database is initialized for `genesis` (verifying `chain_id` on subsequent boots).
    pub fn init_or_verify_genesis(
        &self,
        genesis: &GenesisConfig,
        genesis_block: &Block,
    ) -> Result<()> {
        let conn = self.conn.lock();
        let existing: Option<String> = conn
            .query_row("SELECT value FROM meta WHERE key = 'chain_id'", [], |row| {
                row.get(0)
            })
            .optional()?;

        match existing {
            Some(stored_cid) => {
                let parsed: u64 = stored_cid
                    .parse()
                    .map_err(|e| anyhow!("corrupt stored chain_id '{stored_cid}': {e}"))?;
                if parsed != genesis.chain_id {
                    return Err(anyhow!(
                        "SQLite store at {} belongs to chain_id={parsed}, cannot open with chain_id={}",
                        self.path_display,
                        genesis.chain_id
                    ));
                }
            }
            None => {
                let genesis_json = serde_json::to_string(genesis)?;
                let blk_json = serde_json::to_string(genesis_block)?;
                let tx = conn.unchecked_transaction()?;
                tx.execute(
                    "INSERT INTO meta (key, value) VALUES ('schema_version', '1')",
                    [],
                )?;
                tx.execute(
                    "INSERT INTO meta (key, value) VALUES ('chain_id', ?1)",
                    params![genesis.chain_id.to_string()],
                )?;
                tx.execute(
                    "INSERT INTO meta (key, value) VALUES ('genesis_json', ?1)",
                    params![genesis_json],
                )?;
                tx.execute(
                    "INSERT OR REPLACE INTO blocks
                     (number, hash, parent_hash, timestamp, proposer, gas_used, tx_count, finalized, block_json)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                    params![
                        genesis_block.header.number as i64,
                        format!("0x{}", hex::encode(genesis_block.hash.as_slice())),
                        format!("0x{}", hex::encode(genesis_block.header.parent_hash.as_slice())),
                        genesis_block.header.timestamp as i64,
                        format!("0x{}", hex::encode(genesis_block.header.proposer.as_slice())),
                        genesis_block.header.gas_used as i64,
                        0i64,
                        if genesis_block.finalized { 1i64 } else { 0i64 },
                        blk_json,
                    ],
                )?;
                tx.commit()?;
            }
        }
        Ok(())
    }

    /// Atomically persists a sealed block and all of its transaction receipts.
    pub fn save_block(&self, block: &Block, receipts: &[TransactionReceipt]) -> Result<()> {
        let block_json = serde_json::to_string(block)?;
        let conn = self.conn.lock();
        let tx = conn.unchecked_transaction()?;

        tx.execute(
            "INSERT OR REPLACE INTO blocks
             (number, hash, parent_hash, timestamp, proposer, gas_used, tx_count, finalized, block_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                block.header.number as i64,
                format!("0x{}", hex::encode(block.hash.as_slice())),
                format!("0x{}", hex::encode(block.header.parent_hash.as_slice())),
                block.header.timestamp as i64,
                format!("0x{}", hex::encode(block.header.proposer.as_slice())),
                block.header.gas_used as i64,
                block.transactions.len() as i64,
                if block.finalized { 1i64 } else { 0i64 },
                block_json,
            ],
        )?;

        for (idx, receipt) in receipts.iter().enumerate() {
            let value_wei = block
                .transactions
                .get(idx)
                .map(|t| t.value.to_string())
                .unwrap_or_else(|| "0".to_string());
            let receipt_json = serde_json::to_string(receipt)?;
            tx.execute(
                "INSERT OR REPLACE INTO transactions
                 (hash, block_number, tx_index, sender, recipient, contract_address, value_wei, status, gas_used, receipt_json)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    format!("0x{}", hex::encode(receipt.transaction_hash.as_slice())),
                    receipt.block_number as i64,
                    receipt.transaction_index as i64,
                    format!("0x{}", hex::encode(receipt.from.as_slice())),
                    receipt.to.map(|a| format!("0x{}", hex::encode(a.as_slice()))),
                    receipt.contract_address.map(|a| format!("0x{}", hex::encode(a.as_slice()))),
                    value_wei,
                    receipt.status as i64,
                    receipt.gas_used as i64,
                    receipt_json,
                ],
            )?;
        }

        tx.commit()?;
        Ok(())
    }

    /// Persists a devnet faucet mint bound to the current block height so restarts replay identically.
    pub fn record_faucet_credit(
        &self,
        at_block_number: u64,
        recipient: Address,
        amount_wei: U256,
    ) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO faucet_credits (at_block_number, recipient, amount_wei, created_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                at_block_number as i64,
                format!("0x{}", hex::encode(recipient.as_slice())),
                amount_wei.to_string(),
                unix_now(),
            ],
        )?;
        Ok(())
    }

    /// Loads all persisted blocks ordered by ascending block number (0..=N).
    pub fn load_all_blocks(&self) -> Result<Vec<Block>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare("SELECT block_json FROM blocks ORDER BY number ASC")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for item in rows {
            let json_str = item?;
            let block: Block = serde_json::from_str(&json_str)?;
            out.push(block);
        }
        Ok(out)
    }

    /// Loads all persisted faucet credits ordered by `(at_block_number ASC, id ASC)`.
    pub fn load_all_faucet_credits(&self) -> Result<Vec<FaucetCredit>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT at_block_number, recipient, amount_wei
             FROM faucet_credits
             ORDER BY at_block_number ASC, id ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;

        let mut out = Vec::new();
        for item in rows {
            let (at_blk, rec_str, amt_str) = item?;
            let recipient: Address = rec_str
                .parse()
                .map_err(|e| anyhow!("invalid faucet recipient '{rec_str}': {e}"))?;
            let amount_wei = U256::from_str_radix(&amt_str, 10)
                .map_err(|e| anyhow!("invalid faucet amount '{amt_str}': {e}"))?;
            out.push(FaucetCredit {
                at_block_number: at_blk as u64,
                recipient,
                amount_wei,
            });
        }
        Ok(out)
    }

    pub fn block_count(&self) -> Result<u64> {
        let conn = self.conn.lock();
        let count: i64 = conn.query_row("SELECT COUNT(*) FROM blocks", [], |r| r.get(0))?;
        Ok(count as u64)
    }
}

/// Persistent SQLite checkpoint & replay-protection store for `dacity-relayer`.
///
/// Tracks the last scanned block height on both Ethereum (e.g. Sepolia) and Dacity Chain,
/// plus every processed `depositId` and `withdrawalId`, enabling safe crash recovery without
/// re-scanning from block 0 or submitting duplicate cross-chain transactions.
#[derive(Clone)]
pub struct RelayerStore {
    conn: Arc<Mutex<Connection>>,
    path_display: String,
}

impl RelayerStore {
    pub fn open(db_path: impl AsRef<Path>) -> Result<Self> {
        let path: PathBuf = db_path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).with_context(|| {
                    format!("failed to create relayer dir {}", parent.display())
                })?;
            }
        }
        let conn = Connection::open(&path)
            .with_context(|| format!("failed to open relayer SQLite DB at {}", path.display()))?;
        let store = Self {
            conn: Arc::new(Mutex::new(conn)),
            path_display: path.display().to_string(),
        };
        store.init_schema()?;
        Ok(store)
    }

    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        let store = Self {
            conn: Arc::new(Mutex::new(conn)),
            path_display: "memory".to_string(),
        };
        store.init_schema()?;
        Ok(store)
    }

    pub fn path_display(&self) -> &str {
        &self.path_display
    }

    fn init_schema(&self) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute_batch(
            r#"
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;

            CREATE TABLE IF NOT EXISTS relayer_cursors (
                chain_key TEXT PRIMARY KEY,
                last_block INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS relayer_events (
                direction TEXT NOT NULL,
                event_id TEXT NOT NULL,
                tx_hash TEXT NOT NULL,
                created_at INTEGER NOT NULL,
                PRIMARY KEY (direction, event_id)
            );
            "#,
        )?;
        Ok(())
    }

    pub fn get_cursor(&self, chain_key: &str) -> Result<Option<u64>> {
        let conn = self.conn.lock();
        let val: Option<i64> = conn
            .query_row(
                "SELECT last_block FROM relayer_cursors WHERE chain_key = ?1",
                params![chain_key],
                |r| r.get(0),
            )
            .optional()?;
        Ok(val.map(|v| v as u64))
    }

    pub fn set_cursor(&self, chain_key: &str, last_block: u64) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO relayer_cursors (chain_key, last_block, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(chain_key) DO UPDATE SET last_block = excluded.last_block, updated_at = excluded.updated_at",
            params![chain_key, last_block as i64, unix_now()],
        )?;
        Ok(())
    }

    pub fn load_processed_ids(&self, direction: &str) -> Result<HashSet<B256>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare("SELECT event_id FROM relayer_events WHERE direction = ?1")?;
        let rows = stmt.query_map(params![direction], |r| r.get::<_, String>(0))?;
        let mut set = HashSet::new();
        for row in rows {
            let hex_id = row?;
            if let Ok(parsed) = hex_id.parse::<B256>() {
                set.insert(parsed);
            }
        }
        Ok(set)
    }

    pub fn mark_processed(&self, direction: &str, event_id: B256, tx_hash: &str) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute(
            "INSERT OR IGNORE INTO relayer_events (direction, event_id, tx_hash, created_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                direction,
                format!("0x{}", hex::encode(event_id.as_slice())),
                tx_hash,
                unix_now(),
            ],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dacity_primitives::{keccak256, BlockHeader};

    #[test]
    fn persists_and_reloads_blocks_and_faucet_credits() {
        let store = ChainStore::open_in_memory().unwrap();
        let genesis = GenesisConfig::default_dev(999001, "Dacity Chain", "DCTY");
        let proposer = genesis.accounts[0].address;
        let g_hdr = BlockHeader {
            number: 0,
            parent_hash: B256::ZERO,
            timestamp: 1_735_689_600,
            chain_id: 999001,
            proposer,
            gas_limit: genesis.block_gas_limit,
            gas_used: 0,
            base_fee_per_gas: genesis.base_fee_per_gas,
            transactions_root: B256::ZERO,
            receipts_root: B256::ZERO,
            state_root: keccak256(b"dacity-genesis-state"),
        };
        let g_blk = Block::new(g_hdr, vec![], true);
        store.init_or_verify_genesis(&genesis, &g_blk).unwrap();

        let recipient: Address = "0x000000000000000000000000000000000000dEaD"
            .parse()
            .unwrap();
        store
            .record_faucet_credit(0, recipient, U256::from(1000u64))
            .unwrap();

        let b1 = Block::new(
            BlockHeader {
                number: 1,
                parent_hash: g_blk.hash,
                timestamp: 1_735_689_605,
                chain_id: 999001,
                proposer,
                gas_limit: genesis.block_gas_limit,
                gas_used: 21_000,
                base_fee_per_gas: genesis.base_fee_per_gas,
                transactions_root: B256::ZERO,
                receipts_root: B256::ZERO,
                state_root: keccak256(b"block-1"),
            },
            vec![],
            true,
        );
        store.save_block(&b1, &[]).unwrap();

        let loaded = store.load_all_blocks().unwrap();
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].hash, g_blk.hash);
        assert_eq!(loaded[1].hash, b1.hash);

        let credits = store.load_all_faucet_credits().unwrap();
        assert_eq!(credits.len(), 1);
        assert_eq!(credits[0].recipient, recipient);
        assert_eq!(credits[0].amount_wei, U256::from(1000u64));
    }

    #[test]
    fn relayer_store_tracks_cursors_and_processed_ids() {
        let store = RelayerStore::open_in_memory().unwrap();
        assert_eq!(store.get_cursor("sepolia").unwrap(), None);
        store.set_cursor("sepolia", 12_242_213).unwrap();
        assert_eq!(store.get_cursor("sepolia").unwrap(), Some(12_242_213));

        let id = keccak256(b"deposit-1");
        store.mark_processed("deposit", id, "0xabc123").unwrap();
        let set = store.load_processed_ids("deposit").unwrap();
        assert!(set.contains(&id));
    }
}
