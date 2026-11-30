use clap::Parser;
use dacity_consensus::{SnowmanConfig, ValidatorInfo};
use dacity_evm::ChainEngine;
use dacity_p2p::{serve_p2p, P2pState};
use dacity_primitives::GenesisConfig;
use dacity_rpc::{serve_rpc, RpcState};
use revm::primitives::Address;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::sync::mpsc;
use tracing::info;

#[derive(Parser, Debug)]
#[command(name = "dacity-node", about = "Dacity Chain Layer 1 Validator & EVM RPC Node")]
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

    /// JSON-RPC bind address
    #[arg(long, env = "DACITY_RPC_ADDR", default_value = "127.0.0.1:9650")]
    rpc_addr: SocketAddr,

    /// P2P gossip bind address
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

    let genesis = GenesisConfig::default_dev(args.chain_id, args.chain_name.clone(), args.symbol.clone());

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

    let engine = ChainEngine::new(genesis, proposer, snowman_cfg, validators)?;
    let (block_tx, mut block_rx) = mpsc::unbounded_channel();

    let p2p_state = P2pState::new(args.validator_id.clone(), engine.clone(), peers.clone());
    let rpc_state = RpcState {
        engine: engine.clone(),
        block_tx: Some(Arc::new(block_tx)),
    };

    info!(
        "Starting {} (chainId={}, symbol={}, validator={}, rpc={}, p2p={}, peers={:?})",
        args.chain_name, args.chain_id, args.symbol, args.validator_id, args.rpc_addr, args.p2p_addr, peers
    );

    // Block broadcast worker: gossips newly sealed blocks to peer validators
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
    }

    Ok(())
}
