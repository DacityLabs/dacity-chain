use clap::Parser;
use dacity_consensus::{SnowmanConfig, ValidatorInfo};
use dacity_evm::ChainEngine;
use dacity_p2p::{serve_p2p, P2pState};
use dacity_primitives::GenesisConfig;
use dacity_rpc::{serve_rpc, BridgeExplorerMetadata, RpcState};
use dacity_storage::ChainStore;
use revm::primitives::Address;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use tokio::sync::mpsc;
use tracing::{info, warn};

#[derive(Parser, Debug)]
#[command(
    name = "dacity-node",
    about = "Dacity Chain Layer 1 Validator, EVM RPC Node, WebSocket & Embedded Block Explorer"
)]
struct Args {
    /// Numeric EIP-155 Chain ID (default: 999001 for Dacity Chain)
    #[arg(long, env = "DACITY_CHAIN_ID", default_value_t = 999001)]
    chain_id: u64,

    /// Human-readable chain name
    #[arg(long, env = "DACITY_CHAIN_NAME", default_value = "Dacity Chain")]
    chain_name: String,

    /// Native gas token symbol
    #[arg(long, env = "DACITY_SYMBOL", default_value = "DCTY")]
    symbol: String,

    /// Validator node identifier
    #[arg(long, env = "DACITY_VALIDATOR_ID", default_value = "validator-0")]
    validator_id: String,

    /// Block proposer / coinbase address
    #[arg(
        long,
        env = "DACITY_PROPOSER",
        default_value = "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266"
    )]
    proposer: String,

    /// Optional persistent storage directory (stores SQLite WAL database at <data-dir>/chain.db)
    #[arg(long, env = "DACITY_DATA_DIR")]
    data_dir: Option<PathBuf>,

    /// Optional custom JSON genesis file (overrides built-in devnet genesis for production networks)
    #[arg(long, env = "DACITY_GENESIS_FILE")]
    genesis_file: Option<PathBuf>,

    /// Disable the `dacity_faucet` RPC method (recommended for public/production networks)
    #[arg(long, env = "DACITY_DISABLE_FAUCET", default_value_t = false)]
    disable_faucet: bool,

    /// Block production interval in milliseconds (0 = instant single-tx sealing, >0 = priority mempool batching)
    #[arg(long, env = "DACITY_BLOCK_INTERVAL_MS", default_value_t = 0)]
    block_interval_ms: u64,

    /// Maximum transactions packed per block when mempool batching is enabled
    #[arg(long, env = "DACITY_MAX_TXS_PER_BLOCK", default_value_t = 512)]
    max_txs_per_block: usize,

    /// JSON-RPC, WebSocket (/ws), Metrics (/metrics) & Explorer bind address
    #[arg(long, env = "DACITY_RPC_ADDR", default_value = "127.0.0.1:9650")]
    rpc_addr: SocketAddr,

    /// P2P gossip & Snowman poll bind address
    #[arg(long, env = "DACITY_P2P_ADDR", default_value = "127.0.0.1:9651")]
    p2p_addr: SocketAddr,

    /// Comma-separated peer P2P URLs (e.g. http://127.0.0.1:9653)
    #[arg(long, env = "DACITY_PEERS", default_value = "")]
    peers: String,

    /// Snowman consensus sample size k
    #[arg(long, default_value_t = 3)]
    snowman_k: usize,

    /// Snowman consensus quorum threshold alpha
    #[arg(long, default_value_t = 2)]
    snowman_alpha: usize,

    /// Snowman consensus consecutive confidence threshold beta
    #[arg(long, default_value_t = 4)]
    snowman_beta: u32,

    /// Optional JSON deployment manifest (e.g. contracts/deployments/sepolia.json) to display in Explorer
    #[arg(long, env = "DACITY_DEPLOYMENT_MANIFEST")]
    deployment_manifest: Option<PathBuf>,

    /// Optional external Ethereum chain ID surfaced in Explorer (default: 11155111 Sepolia)
    #[arg(long, env = "ETH_CHAIN_ID")]
    eth_chain_id: Option<u64>,

    /// Optional external Ethereum RPC URL surfaced in Explorer
    #[arg(long, env = "SEPOLIA_RPC_URL")]
    eth_rpc_url: Option<String>,

    /// Optional EthereumBridgeVault contract address surfaced in Explorer
    #[arg(long, env = "ETH_VAULT_ADDR")]
    eth_vault: Option<String>,

    /// Optional DacityBridge contract address surfaced in Explorer
    #[arg(long, env = "DACITY_BRIDGE_ADDR")]
    dacity_bridge: Option<String>,

    /// Optional WrappedETH contract address surfaced in Explorer
    #[arg(long, env = "DACITY_WETH_ADDR")]
    dacity_weth: Option<String>,

    /// Optional DacityAMM contract address surfaced in Explorer
    #[arg(long, env = "DACITY_AMM_ADDR")]
    dacity_amm: Option<String>,

    /// Optional ValidatorStaking contract address surfaced in Explorer
    #[arg(long, env = "DACITY_STAKING_ADDR")]
    validator_staking: Option<String>,
}

fn load_bridge_metadata(args: &Args) -> BridgeExplorerMetadata {
    let mut meta = BridgeExplorerMetadata {
        eth_chain_id: Some(11155111),
        eth_rpc_url: Some("https://ethereum-sepolia-rpc.publicnode.com".to_string()),
        ..Default::default()
    };

    if let Some(ref path) = args.deployment_manifest {
        if let Ok(raw) = std::fs::read_to_string(path) {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
                if let Some(cid) = val.get("ethChainId").and_then(|v| v.as_u64()) {
                    meta.eth_chain_id = Some(cid);
                }
                if let Some(s) = val.get("ethRpcUrl").and_then(|v| v.as_str()) {
                    meta.eth_rpc_url = Some(s.to_string());
                }
                if let Some(s) = val.get("ethVault").and_then(|v| v.as_str()) {
                    meta.eth_vault = Some(s.to_string());
                }
                if let Some(s) = val.get("dacityBridge").and_then(|v| v.as_str()) {
                    meta.dacity_bridge = Some(s.to_string());
                }
                if let Some(s) = val.get("dacityWeth").and_then(|v| v.as_str()) {
                    meta.dacity_weth = Some(s.to_string());
                }
                if let Some(s) = val.get("dacityAmm").and_then(|v| v.as_str()) {
                    meta.dacity_amm = Some(s.to_string());
                }
                if let Some(s) = val.get("validatorStaking").and_then(|v| v.as_str()) {
                    meta.validator_staking = Some(s.to_string());
                }
            }
        }
    }

    if let Some(cid) = args.eth_chain_id {
        meta.eth_chain_id = Some(cid);
    }
    if let Some(ref s) = args.eth_rpc_url {
        meta.eth_rpc_url = Some(s.clone());
    }
    if let Some(ref s) = args.eth_vault {
        meta.eth_vault = Some(s.clone());
    }
    if let Some(ref s) = args.dacity_bridge {
        meta.dacity_bridge = Some(s.clone());
    }
    if let Some(ref s) = args.dacity_weth {
        meta.dacity_weth = Some(s.clone());
    }
    if let Some(ref s) = args.dacity_amm {
        meta.dacity_amm = Some(s.clone());
    }
    if let Some(ref s) = args.validator_staking {
        meta.validator_staking = Some(s.clone());
    }
    meta
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let args = Args::parse();
    let proposer: Address = args.proposer.parse()?;
    let peers: Vec<String> = args
        .peers
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    let genesis = match &args.genesis_file {
        Some(path) => {
            let raw = std::fs::read_to_string(path)?;
            serde_json::from_str::<GenesisConfig>(&raw)?
        }
        None => {
            GenesisConfig::default_dev(args.chain_id, args.chain_name.clone(), args.symbol.clone())
        }
    };

    let validators = vec![
        ValidatorInfo {
            id: "validator-0".into(),
            address: "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266".parse()?,
            stake: 100,
            p2p_url: Some(format!("http://{}", args.p2p_addr)),
        },
        ValidatorInfo {
            id: "validator-1".into(),
            address: "0x70997970C51812dc3A010C7d01b50e0d17dc79C8".parse()?,
            stake: 100,
            p2p_url: peers.first().cloned(),
        },
        ValidatorInfo {
            id: "validator-2".into(),
            address: "0x3C44CdDdB6a900fa2b585dd299e03d12FA4293BC".parse()?,
            stake: 100,
            p2p_url: peers.get(1).cloned(),
        },
    ];

    let snowman_cfg = SnowmanConfig {
        k: args.snowman_k,
        alpha: args.snowman_alpha,
        beta: args.snowman_beta,
    };

    let store = match &args.data_dir {
        Some(dir) => {
            let db_path = dir.join("chain.db");
            Some(ChainStore::open(&db_path)?)
        }
        None => None,
    };

    let engine = ChainEngine::new_with_store(genesis, proposer, snowman_cfg, validators, store)?;
    let (block_tx, mut block_rx) = mpsc::unbounded_channel();
    let block_tx = Arc::new(block_tx);
    let mempool_mode = args.block_interval_ms > 0;

    let p2p_state = P2pState::new(args.validator_id.clone(), engine.clone(), peers.clone());
    let rpc_state = RpcState {
        engine: engine.clone(),
        block_tx: Some(block_tx.clone()),
        bridge_meta: load_bridge_metadata(&args),
        mempool_mode,
        faucet_enabled: !args.disable_faucet,
        rpc_requests: Arc::new(AtomicU64::new(0)),
        ws_subscribers: Arc::new(AtomicU64::new(0)),
    };

    info!(
        "Starting {} (chainId={}, symbol={}, validator={}, height={}, storage={}, faucet={}, mempool_mode={} ({}ms), rpc=http://{}, p2p={}, peers={:?})",
        args.chain_name,
        engine.chain_id(),
        engine.symbol(),
        args.validator_id,
        engine.block_number(),
        engine.storage_backend(),
        !args.disable_faucet,
        mempool_mode,
        args.block_interval_ms,
        args.rpc_addr,
        args.p2p_addr,
        peers
    );

    // Priority mempool batch block producer when --block-interval-ms > 0
    if mempool_mode {
        let producer_engine = engine.clone();
        let producer_tx = block_tx.clone();
        let interval_ms = args.block_interval_ms;
        let max_txs = args.max_txs_per_block;
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(std::time::Duration::from_millis(interval_ms));
            loop {
                ticker.tick().await;
                match producer_engine.produce_block_from_mempool(max_txs) {
                    Ok(Some((block, _receipts))) => {
                        let _ = producer_tx.send(block);
                    }
                    Ok(None) => {}
                    Err(e) => warn!("Mempool block producer error: {e}"),
                }
            }
        });
    }

    // Block broadcast + Snowman P2P preference polling worker
    let p2p_broadcaster = p2p_state.clone();
    tokio::spawn(async move {
        while let Some(block) = block_rx.recv().await {
            p2p_broadcaster.broadcast_block(block).await;
        }
    });

    // Periodic peer catch-up sync loop
    let p2p_syncer = p2p_state.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_millis(500));
        loop {
            interval.tick().await;
            p2p_syncer.sync_once().await;
        }
    });

    let rpc_handle = tokio::spawn(serve_rpc(args.rpc_addr, rpc_state));
    let p2p_handle = tokio::spawn(serve_p2p(args.p2p_addr, p2p_state));

    tokio::select! {
        res = rpc_handle => { res??; }
        res = p2p_handle => { res??; }
        _ = shutdown_signal() => {
            info!("Shutdown signal received — flushing state and stopping dacity-node cleanly");
        }
    }

    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
}
