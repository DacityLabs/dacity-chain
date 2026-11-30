use anyhow::{anyhow, Result};
use clap::Parser;
use dacity_consensus::SnowmanConfig;
use dacity_evm::ChainEngine;
use dacity_primitives::{keccak256, GenesisConfig, SignedTransaction};
use dacity_rpc::{build_rpc_router, BridgeExplorerMetadata, RpcState};
use k256::ecdsa::SigningKey;
use rand::rngs::OsRng;
use rand::RngCore;
use revm::primitives::{Address, Bytes, U256};
use serde_json::{json, Value};
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Parser, Debug)]
#[command(
    name = "dacity-bench",
    about = "Dacity Chain Real secp256k1 + revm + Snowman TPS & Finality Benchmark"
)]
struct Args {
    /// Target external RPC URL (if omitted, spins up an embedded batched-mempool Dacity node)
    #[arg(long)]
    rpc: Option<String>,

    /// Chain ID
    #[arg(long, default_value_t = 999001)]
    chain_id: u64,

    /// Total signed EIP-155 transactions to submit & confirm
    #[arg(long, default_value_t = 400)]
    txs: usize,

    /// Number of parallel funded sender wallets
    #[arg(long, default_value_t = 10)]
    accounts: usize,

    /// Embedded node mempool batching interval in ms
    #[arg(long, default_value_t = 25)]
    block_interval_ms: u64,

    /// Embedded node max transactions per block
    #[arg(long, default_value_t = 256)]
    max_txs_per_block: usize,
}

fn sk_address(sk: &SigningKey) -> Address {
    let vk = sk.verifying_key();
    let pt = vk.to_sec1_point(false);
    let hash = keccak256(&pt.as_bytes()[1..]);
    Address::from_slice(&hash.as_slice()[12..])
}

async fn rpc_call(
    client: &reqwest::Client,
    url: &str,
    method: &str,
    params: Value,
) -> Result<Value> {
    let resp = client
        .post(url)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": method,
            "params": params
        }))
        .send()
        .await?
        .json::<Value>()
        .await?;
    if let Some(err) = resp.get("error") {
        if !err.is_null() {
            return Err(anyhow!("RPC {method} error: {err}"));
        }
    }
    Ok(resp.get("result").cloned().unwrap_or(Value::Null))
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    let mut embedded_engine: Option<ChainEngine> = None;

    let rpc_url = if let Some(url) = args.rpc.clone() {
        url
    } else {
        let genesis = GenesisConfig::default_dev(args.chain_id, "Dacity Chain Bench", "DCTY");
        let proposer = genesis.accounts[0].address;
        let engine = ChainEngine::new(
            genesis,
            proposer,
            SnowmanConfig {
                k: 3,
                alpha: 2,
                beta: 4,
            },
            vec![],
        )?;
        embedded_engine = Some(engine.clone());

        let producer = engine.clone();
        let interval = args.block_interval_ms.max(5);
        let max_txs = args.max_txs_per_block;
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_millis(interval));
            loop {
                ticker.tick().await;
                let _ = producer.produce_block_from_mempool(max_txs);
            }
        });

        let state = RpcState {
            engine,
            block_tx: None,
            bridge_meta: BridgeExplorerMetadata::default(),
            mempool_mode: true,
            faucet_enabled: true,
            rpc_requests: Arc::new(AtomicU64::new(0)),
            ws_subscribers: Arc::new(AtomicU64::new(0)),
        };

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let local_addr = listener.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(listener, build_rpc_router(state)).await;
        });
        format!("http://{local_addr}")
    };

    let client = reqwest::Client::builder()
        .pool_max_idle_per_host(64)
        .build()?;

    let num_accounts = args.accounts.max(1);
    let recipient: Address = "0x000000000000000000000000000000000000bEEF".parse()?;

    println!("=== Dacity Chain L1 Benchmark ===");
    println!("  RPC Endpoint:  {rpc_url}");
    println!("  Transactions:  {}", args.txs);
    println!("  Senders:       {num_accounts} parallel secp256k1 wallets");
    if embedded_engine.is_some() {
        println!(
            "  Mode:          Embedded batched mempool (interval={}ms, max_txs/block={})",
            args.block_interval_ms, args.max_txs_per_block
        );
    }

    // 1. Create & fund sender wallets via dacity_faucet
    let mut wallets: Vec<(SigningKey, Address)> = Vec::with_capacity(num_accounts);
    for _ in 0..num_accounts {
        let sk = loop {
            let mut key_bytes = [0u8; 32];
            OsRng.fill_bytes(&mut key_bytes);
            if let Ok(key) = SigningKey::from_slice(&key_bytes) {
                break key;
            }
        };
        let addr = sk_address(&sk);
        let _ = rpc_call(
            &client,
            &rpc_url,
            "dacity_faucet",
            json!([
                format!("0x{}", hex::encode(addr.as_slice())),
                "0x56bc75e2d63100000" // 100 DCTY
            ]),
        )
        .await?;
        wallets.push((sk, addr));
    }

    // 2. Pre-sign all EIP-155 transactions so we benchmark node ingestion + ecrecover + revm + Snowman
    let mut per_sender_txs: Vec<Vec<String>> = vec![Vec::new(); num_accounts];
    let mut nonces = vec![0u64; num_accounts];
    for i in 0..args.txs {
        let idx = i % num_accounts;
        let nonce = nonces[idx];
        nonces[idx] += 1;
        let gas_price = 1_000_000_000u128 + ((i % 5) as u128) * 100_000_000u128;
        let signed = SignedTransaction::sign_eip155(
            &wallets[idx].0,
            args.chain_id,
            nonce,
            gas_price,
            21_000,
            Some(recipient),
            U256::from(1_000_000_000_000u64),
            Bytes::new(),
        )?;
        per_sender_txs[idx].push(format!("0x{}", hex::encode(&signed.raw)));
    }

    let start_height_hex = rpc_call(&client, &rpc_url, "eth_blockNumber", json!([])).await?;
    let start_height = u64::from_str_radix(
        start_height_hex
            .as_str()
            .unwrap_or("0x0")
            .trim_start_matches("0x"),
        16,
    )?;

    // 3. Submit concurrently across all senders and track submission timestamp per tx
    let bench_start = Instant::now();
    let mut handles = Vec::with_capacity(num_accounts);
    for sender_batch in per_sender_txs {
        let cli = client.clone();
        let url = rpc_url.clone();
        handles.push(tokio::spawn(async move {
            let mut submitted: Vec<(String, Instant)> = Vec::with_capacity(sender_batch.len());
            for raw in sender_batch {
                let t0 = Instant::now();
                let hash_val = rpc_call(&cli, &url, "eth_sendRawTransaction", json!([raw])).await?;
                let hash = hash_val.as_str().unwrap_or_default().to_string();
                submitted.push((hash, t0));
            }
            Ok::<_, anyhow::Error>(submitted)
        }));
    }

    let mut pending: Vec<(String, Instant)> = Vec::with_capacity(args.txs);
    for h in handles {
        pending.extend(h.await??);
    }
    let submit_elapsed = bench_start.elapsed();

    // 4. Wait for every transaction receipt to be finalized on-chain
    let mut confirm_latencies_ms: Vec<f64> = Vec::with_capacity(args.txs);
    let mut remaining = pending;
    while !remaining.is_empty() {
        let mut next_remaining = Vec::new();
        for (tx_hash, sent_at) in remaining {
            let receipt = rpc_call(
                &client,
                &rpc_url,
                "eth_getTransactionReceipt",
                json!([tx_hash]),
            )
            .await?;
            if receipt.is_null() {
                next_remaining.push((tx_hash, sent_at));
            } else {
                let status = receipt
                    .get("status")
                    .and_then(|v| v.as_str())
                    .unwrap_or("0x0");
                if status != "0x1" {
                    return Err(anyhow!("Benchmark tx {tx_hash} reverted (status={status})"));
                }
                confirm_latencies_ms.push(sent_at.elapsed().as_secs_f64() * 1000.0);
            }
        }
        remaining = next_remaining;
        if !remaining.is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    let total_elapsed = bench_start.elapsed();
    let end_height_hex = rpc_call(&client, &rpc_url, "eth_blockNumber", json!([])).await?;
    let end_height = u64::from_str_radix(
        end_height_hex
            .as_str()
            .unwrap_or("0x0")
            .trim_start_matches("0x"),
        16,
    )?;
    let blocks_produced = end_height.saturating_sub(start_height).max(1);

    confirm_latencies_ms.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let pct = |p: f64| -> f64 {
        let idx = ((confirm_latencies_ms.len() as f64 - 1.0) * p).round() as usize;
        confirm_latencies_ms[idx.min(confirm_latencies_ms.len() - 1)]
    };

    let tps = args.txs as f64 / total_elapsed.as_secs_f64();
    let avg_txs_per_block = args.txs as f64 / blocks_produced as f64;

    println!("\n=== Benchmark Results (100% Confirmed & Snowman Finalized) ===");
    println!(
        "  Confirmed Txs:      {}/{}",
        confirm_latencies_ms.len(),
        args.txs
    );
    println!(
        "  Submit Time:        {:.2} ms",
        submit_elapsed.as_secs_f64() * 1000.0
    );
    println!(
        "  Total E2E Time:     {:.2} ms",
        total_elapsed.as_secs_f64() * 1000.0
    );
    println!("  Sustained TPS:      {:.1} tx/s", tps);
    println!(
        "  Blocks Produced:    {} (avg {:.1} txs/block)",
        blocks_produced, avg_txs_per_block
    );
    println!(
        "  Finality Latency:   p50={:.2}ms | p95={:.2}ms | p99={:.2}ms",
        pct(0.50),
        pct(0.95),
        pct(0.99)
    );
    println!("  Finalized Height:   #{end_height}");

    Ok(())
}
