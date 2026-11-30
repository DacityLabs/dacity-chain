use anyhow::{anyhow, Result};
use clap::Parser;
use dacity_primitives::{keccak256, sign_eth_message_32, SignedTransaction};
use dacity_storage::RelayerStore;
use k256::ecdsa::SigningKey;
use revm::primitives::{Address, Bytes, B256, U256};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::PathBuf;
use tracing::{error, info, warn};

#[derive(Parser, Debug)]
#[command(
    name = "dacity-relayer",
    about = "Autonomous Cross-Chain Quorum Relayer for Ethereum (Sepolia / Mainnet / Local) <-> Dacity Chain"
)]
struct Args {
    /// Ethereum RPC URL (default: free public Ethereum Sepolia RPC)
    #[arg(
        long,
        env = "ETH_RPC_URL",
        default_value = "https://ethereum-sepolia-rpc.publicnode.com"
    )]
    eth_rpc: String,

    /// Ethereum Chain ID (11155111 for Sepolia, 31337 for local simulation)
    #[arg(long, env = "ETH_CHAIN_ID", default_value_t = 11155111)]
    eth_chain_id: u64,

    /// Deployed EthereumBridgeVault contract address
    #[arg(long, env = "ETH_VAULT_ADDR")]
    eth_vault: String,

    /// Dacity Chain RPC URL
    #[arg(long, env = "DACITY_RPC_URL", default_value = "http://127.0.0.1:9650")]
    dacity_rpc: String,

    /// Dacity Chain ID
    #[arg(long, env = "DACITY_CHAIN_ID", default_value_t = 999001)]
    dacity_chain_id: u64,

    /// Deployed DacityBridge contract address
    #[arg(long, env = "DACITY_BRIDGE_ADDR")]
    dacity_bridge: String,

    /// Comma-separated validator private keys (hex, without 0x) used to sign threshold proofs
    #[arg(long, env = "VALIDATOR_KEYS")]
    validator_keys: String,

    /// Relayer gas-payer private key (hex, without 0x)
    #[arg(long, env = "RELAYER_KEY")]
    relayer_key: String,

    /// Optional SQLite WAL database path for persistent scan cursors & processed event deduplication
    #[arg(long, env = "RELAYER_STATE_DB")]
    state_db: Option<PathBuf>,

    /// Starting Ethereum block number when no SQLite cursor exists (e.g. deployment block on Sepolia)
    #[arg(long, env = "ETH_START_BLOCK")]
    eth_start_block: Option<u64>,

    /// Starting Dacity Chain block number when no SQLite cursor exists
    #[arg(long, env = "DACITY_START_BLOCK", default_value_t = 0)]
    dacity_start_block: u64,

    /// Maximum block span per `eth_getLogs` call (keeps free Sepolia RPCs within rate/range limits)
    #[arg(long, env = "MAX_LOG_RANGE", default_value_t = 2000)]
    max_log_range: u64,

    /// Confirmations to wait on Ethereum before relaying deposits (use >= 2 on Sepolia, 0 on local)
    #[arg(long, env = "ETH_CONFIRMATIONS", default_value_t = 0)]
    eth_confirmations: u64,

    /// Minimum gas price floor in gwei for dynamic fee calculation
    #[arg(long, env = "MIN_GAS_PRICE_GWEI", default_value_t = 1)]
    min_gas_price_gwei: u64,

    /// Maximum gas price cap in gwei (protects testnet/mainnet gas balance from sudden fee spikes)
    #[arg(long, env = "MAX_GAS_PRICE_GWEI", default_value_t = 100)]
    max_gas_price_gwei: u64,

    /// Polling interval in milliseconds
    #[arg(long, env = "POLL_MS", default_value_t = 1500)]
    poll_ms: u64,

    /// Verify RPC connectivity, chain IDs, gas prices, and relayer balances, then exit
    #[arg(long, default_value_t = false)]
    check_only: bool,
}

fn decode_hex_bytes(s: &str) -> Result<Vec<u8>> {
    let trimmed = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    Ok(hex::decode(trimmed)?)
}

fn parse_hex_u64(val: &Value) -> Result<u64> {
    let s = val
        .as_str()
        .ok_or_else(|| anyhow!("expected hex string, got {val}"))?;
    let trimmed = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    if trimmed.is_empty() {
        return Ok(0);
    }
    Ok(u64::from_str_radix(trimmed, 16)?)
}

fn parse_hex_u128(val: &Value) -> Result<u128> {
    let s = val
        .as_str()
        .ok_or_else(|| anyhow!("expected hex string, got {val}"))?;
    let trimmed = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    if trimmed.is_empty() {
        return Ok(0);
    }
    Ok(u128::from_str_radix(trimmed, 16)?)
}

fn signing_key_address(sk: &SigningKey) -> Address {
    let vk = sk.verifying_key();
    let encoded = vk.to_encoded_point(false);
    let hash = keccak256(&encoded.as_bytes()[1..]);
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
            return Err(anyhow!("RPC {method} on {url} failed: {err}"));
        }
    }
    Ok(resp.get("result").cloned().unwrap_or(Value::Null))
}

fn abi_encode_u256(val: U256) -> [u8; 32] {
    val.to_be_bytes::<32>()
}

fn abi_encode_address(addr: Address) -> [u8; 32] {
    let mut out = [0u8; 32];
    out[12..32].copy_from_slice(addr.as_slice());
    out
}

/// Computes `keccak256(abi.encodePacked(domain, id, recipient, amount, srcChainId, dstChainId))`
fn compute_bridge_digest(
    domain: &[u8],
    event_id: B256,
    recipient: Address,
    amount: U256,
    src_chain_id: u64,
    dst_chain_id: u64,
) -> B256 {
    let mut buf = Vec::with_capacity(domain.len() + 32 + 20 + 32 + 32 + 32);
    buf.extend_from_slice(domain);
    buf.extend_from_slice(event_id.as_slice());
    buf.extend_from_slice(recipient.as_slice());
    buf.extend_from_slice(&abi_encode_u256(amount));
    buf.extend_from_slice(&abi_encode_u256(U256::from(src_chain_id)));
    buf.extend_from_slice(&abi_encode_u256(U256::from(dst_chain_id)));
    keccak256(&buf)
}

/// Encodes `(bytes32, address, uint256, uint256, bytes[])` Solidity ABI calldata
/// preceded by the 4-byte function selector.
fn encode_bridge_calldata(
    func_sig: &str,
    event_id: B256,
    recipient: Address,
    amount: U256,
    src_chain_id: u64,
    signatures: &[[u8; 65]],
) -> Bytes {
    let sig_hash = keccak256(func_sig.as_bytes());
    let selector = &sig_hash.as_slice()[..4];
    let mut out = Vec::new();
    out.extend_from_slice(selector);

    // Static head (5 words = 160 bytes)
    out.extend_from_slice(event_id.as_slice());
    out.extend_from_slice(&abi_encode_address(recipient));
    out.extend_from_slice(&abi_encode_u256(amount));
    out.extend_from_slice(&abi_encode_u256(U256::from(src_chain_id)));
    // Offset to dynamic bytes[] array = 5 * 32 = 160 (0xa0)
    out.extend_from_slice(&abi_encode_u256(U256::from(160u64)));

    // Dynamic array length
    out.extend_from_slice(&abi_encode_u256(U256::from(signatures.len() as u64)));

    // Relative offsets for each bytes element (from start of elements section, after length word)
    let head_bytes = signatures.len() * 32;
    let mut current_offset = head_bytes;
    for _ in signatures {
        out.extend_from_slice(&abi_encode_u256(U256::from(current_offset as u64)));
        // Each 65-byte signature encodes as: 32-byte length + 96-byte padded data = 128 bytes
        current_offset += 128;
    }

    // Dynamic bytes payloads
    for sig in signatures {
        out.extend_from_slice(&abi_encode_u256(U256::from(65u64)));
        out.extend_from_slice(sig);
        out.extend_from_slice(&[0u8; 31]); // Pad 65 bytes to 96 bytes (3 * 32)
    }

    Bytes::from(out)
}

/// Checks via free `eth_call` whether `processedDeposits(bytes32)` or `processedWithdrawals(bytes32)` is already true.
async fn is_already_processed_onchain(
    client: &reqwest::Client,
    rpc_url: &str,
    contract: Address,
    getter_sig: &str,
    event_id: B256,
) -> bool {
    let sig_hash = keccak256(getter_sig.as_bytes());
    let mut data = Vec::with_capacity(36);
    data.extend_from_slice(&sig_hash.as_slice()[..4]);
    data.extend_from_slice(event_id.as_slice());

    let res = rpc_call(
        client,
        rpc_url,
        "eth_call",
        json!([
            {
                "to": format!("0x{}", hex::encode(contract.as_slice())),
                "data": format!("0x{}", hex::encode(&data))
            },
            "latest"
        ]),
    )
    .await;

    if let Ok(val) = res {
        if let Some(hex_str) = val.as_str() {
            if let Ok(bytes) = decode_hex_bytes(hex_str) {
                return bytes.last().copied().unwrap_or(0) == 1;
            }
        }
    }
    false
}

struct ContractTxRequest<'a> {
    rpc_url: &'a str,
    chain_id: u64,
    relayer_sk: &'a SigningKey,
    to: Address,
    calldata: Bytes,
    min_gas_gwei: u64,
    max_gas_gwei: u64,
}

/// Signs and submits a contract transaction with dynamic gas pricing, gas estimation, and pending nonce.
async fn send_contract_tx(client: &reqwest::Client, req: ContractTxRequest<'_>) -> Result<String> {
    let ContractTxRequest {
        rpc_url,
        chain_id,
        relayer_sk,
        to,
        calldata,
        min_gas_gwei,
        max_gas_gwei,
    } = req;
    let sender = signing_key_address(relayer_sk);
    let sender_hex = format!("0x{}", hex::encode(sender.as_slice()));
    let to_hex = format!("0x{}", hex::encode(to.as_slice()));
    let data_hex = format!("0x{}", hex::encode(&calldata));

    // Fetch pending nonce for rapid sequential relays on Ethereum Sepolia & Dacity Chain
    let nonce_val = rpc_call(
        client,
        rpc_url,
        "eth_getTransactionCount",
        json!([sender_hex, "pending"]),
    )
    .await?;
    let nonce = parse_hex_u64(&nonce_val)?;

    // Fetch dynamic gas price with 1.25x safety buffer, clamped between floor and cap
    let min_wei = u128::from(min_gas_gwei) * 1_000_000_000u128;
    let max_wei = u128::from(max_gas_gwei) * 1_000_000_000u128;
    let raw_gas_price = match rpc_call(client, rpc_url, "eth_gasPrice", json!([])).await {
        Ok(v) => parse_hex_u128(&v).unwrap_or(min_wei),
        Err(_) => min_wei,
    };
    let buffered_price = raw_gas_price.saturating_mul(125) / 100;
    let gas_price = buffered_price.max(min_wei).min(max_wei);

    // Estimate gas with 25% buffer (fallback 500_000)
    let gas_limit = match rpc_call(
        client,
        rpc_url,
        "eth_estimateGas",
        json!([{
            "from": sender_hex,
            "to": to_hex,
            "data": data_hex
        }]),
    )
    .await
    {
        Ok(v) => {
            let est = parse_hex_u64(&v).unwrap_or(400_000);
            (est.saturating_mul(125) / 100 + 25_000).clamp(100_000, 1_500_000)
        }
        Err(_) => 500_000,
    };

    let tx = SignedTransaction::sign_eip155(
        relayer_sk,
        chain_id,
        nonce,
        gas_price,
        gas_limit,
        Some(to),
        U256::ZERO,
        calldata,
    )?;

    let raw_hex = format!("0x{}", hex::encode(&tx.raw));
    let tx_hash = rpc_call(client, rpc_url, "eth_sendRawTransaction", json!([raw_hex])).await?;
    Ok(tx_hash.as_str().unwrap_or_default().to_string())
}

/// Fetches logs across `[start_block, safe_head]` in bounded chunks of `max_range` blocks,
/// compatible with free public Ethereum Sepolia RPC providers.
async fn fetch_logs_chunked(
    client: &reqwest::Client,
    rpc_url: &str,
    contract: Address,
    topic0: &str,
    start_block: u64,
    safe_head: u64,
    max_range: u64,
) -> Result<(Vec<Value>, u64)> {
    if start_block > safe_head {
        return Ok((Vec::new(), start_block));
    }

    let step = max_range.max(1);
    let mut cursor = start_block;
    let mut collected = Vec::new();
    let addr_hex = format!("0x{}", hex::encode(contract.as_slice()));

    // Bound work per poll tick to 10 chunks so long catch-ups make steady persisted progress
    for _ in 0..10 {
        if cursor > safe_head {
            break;
        }
        let chunk_end = cursor.saturating_add(step - 1).min(safe_head);
        let filter = json!([{
            "fromBlock": format!("0x{cursor:x}"),
            "toBlock": format!("0x{chunk_end:x}"),
            "address": addr_hex,
            "topics": [topic0]
        }]);
        let res = rpc_call(client, rpc_url, "eth_getLogs", filter).await?;
        if let Value::Array(logs) = res {
            collected.extend(logs);
        }
        cursor = chunk_end.saturating_add(1);
    }

    Ok((collected, cursor))
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let args = Args::parse();
    let eth_vault: Address = args.eth_vault.parse()?;
    let dacity_bridge: Address = args.dacity_bridge.parse()?;

    let relayer_sk = SigningKey::from_slice(&decode_hex_bytes(&args.relayer_key)?)?;
    let relayer_addr = signing_key_address(&relayer_sk);
    let validator_sks: Vec<SigningKey> = args
        .validator_keys
        .split(',')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|h| -> Result<SigningKey> { Ok(SigningKey::from_slice(&decode_hex_bytes(h)?)?) })
        .collect::<Result<Vec<_>>>()?;

    let store = match &args.state_db {
        Some(path) => RelayerStore::open(path)?,
        None => RelayerStore::open_in_memory()?,
    };

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()?;

    // Connectivity pre-flight check (critical for Sepolia validation)
    if args.check_only {
        let eth_cid =
            parse_hex_u64(&rpc_call(&client, &args.eth_rpc, "eth_chainId", json!([])).await?)?;
        let eth_head =
            parse_hex_u64(&rpc_call(&client, &args.eth_rpc, "eth_blockNumber", json!([])).await?)?;
        let eth_gas =
            parse_hex_u128(&rpc_call(&client, &args.eth_rpc, "eth_gasPrice", json!([])).await?)?;
        let eth_bal = rpc_call(
            &client,
            &args.eth_rpc,
            "eth_getBalance",
            json!([
                format!("0x{}", hex::encode(relayer_addr.as_slice())),
                "latest"
            ]),
        )
        .await?;

        info!(
            "[CHECK OK] Ethereum RPC={} | chainId={} (expected {}) | head=#{} | gasPrice={} wei | relayer={} bal={}",
            args.eth_rpc, eth_cid, args.eth_chain_id, eth_head, eth_gas, relayer_addr, eth_bal
        );
        if eth_cid != args.eth_chain_id {
            return Err(anyhow!(
                "Ethereum chainId mismatch: RPC returned {eth_cid}, expected {}",
                args.eth_chain_id
            ));
        }
        return Ok(());
    }

    let locked_topic = format!(
        "0x{}",
        hex::encode(keccak256(b"Locked(bytes32,address,address,uint256,uint256)").as_slice())
    );
    let withdrawal_topic = format!(
        "0x{}",
        hex::encode(
            keccak256(b"WithdrawalInitiated(bytes32,address,address,uint256,uint256)").as_slice()
        )
    );

    let eth_cursor_key = format!("eth_{}", args.eth_chain_id);
    let dacity_cursor_key = format!("dacity_{}", args.dacity_chain_id);

    let mut eth_next_block = match store.get_cursor(&eth_cursor_key)? {
        Some(saved) => saved,
        None => match args.eth_start_block {
            Some(explicit) => explicit,
            None => {
                // Default to current head on live public networks (e.g. Sepolia) or 0 on fresh local chains
                match rpc_call(&client, &args.eth_rpc, "eth_blockNumber", json!([])).await {
                    Ok(v) => {
                        let head = parse_hex_u64(&v).unwrap_or(0);
                        if head > args.max_log_range {
                            head.saturating_sub(50)
                        } else {
                            0
                        }
                    }
                    Err(_) => 0,
                }
            }
        },
    };
    let mut dacity_next_block = store
        .get_cursor(&dacity_cursor_key)?
        .unwrap_or(args.dacity_start_block);

    let mut processed_deposits: HashSet<B256> = store.load_processed_ids("deposit")?;
    let mut processed_withdrawals: HashSet<B256> = store.load_processed_ids("withdrawal")?;

    info!(
        "Dacity Relayer started | relayer={} | ETH={} (chainId={}, vault={}, start=#{}, conf={}) <-> Dacity={} (chainId={}, bridge={}, start=#{}) | state_db={} | validators={}",
        relayer_addr,
        args.eth_rpc,
        args.eth_chain_id,
        eth_vault,
        eth_next_block,
        args.eth_confirmations,
        args.dacity_rpc,
        args.dacity_chain_id,
        dacity_bridge,
        dacity_next_block,
        store.path_display(),
        validator_sks.len()
    );

    let mut ticker = tokio::time::interval(std::time::Duration::from_millis(args.poll_ms));

    loop {
        ticker.tick().await;

        // 1. Poll Ethereum Vault `Locked` events in bounded chunks -> Mint wETH on Dacity Chain
        if let Ok(head_val) = rpc_call(&client, &args.eth_rpc, "eth_blockNumber", json!([])).await {
            if let Ok(eth_head) = parse_hex_u64(&head_val) {
                let safe_eth_head = eth_head.saturating_sub(args.eth_confirmations);
                match fetch_logs_chunked(
                    &client,
                    &args.eth_rpc,
                    eth_vault,
                    &locked_topic,
                    eth_next_block,
                    safe_eth_head,
                    args.max_log_range,
                )
                .await
                {
                    Ok((logs, next_cursor)) => {
                        let mut all_ok = true;
                        for log in logs {
                            let topics = log.get("topics").and_then(|v| v.as_array());
                            let data_hex = log.get("data").and_then(|v| v.as_str()).unwrap_or("0x");
                            let Some(topics) = topics else { continue };
                            if topics.len() < 4 {
                                continue;
                            }
                            let Ok(deposit_id) = topics[1].as_str().unwrap_or("").parse::<B256>()
                            else {
                                continue;
                            };
                            if processed_deposits.contains(&deposit_id) {
                                continue;
                            }
                            if is_already_processed_onchain(
                                &client,
                                &args.dacity_rpc,
                                dacity_bridge,
                                "processedDeposits(bytes32)",
                                deposit_id,
                            )
                            .await
                            {
                                processed_deposits.insert(deposit_id);
                                let _ =
                                    store.mark_processed("deposit", deposit_id, "onchain-existing");
                                continue;
                            }

                            let Ok(rec_topic) = topics[3].as_str().unwrap_or("").parse::<B256>()
                            else {
                                continue;
                            };
                            let recipient = Address::from_slice(&rec_topic.as_slice()[12..32]);
                            let Ok(data) = decode_hex_bytes(data_hex) else {
                                continue;
                            };
                            if data.len() < 64 {
                                continue;
                            }
                            let amount = U256::from_be_slice(&data[0..32]);
                            let dst_chain_id = U256::from_be_slice(&data[32..64]).to::<u64>();
                            if dst_chain_id != args.dacity_chain_id {
                                continue;
                            }

                            let digest = compute_bridge_digest(
                                b"DACITY_BRIDGE_DEPOSIT_V1",
                                deposit_id,
                                recipient,
                                amount,
                                args.eth_chain_id,
                                args.dacity_chain_id,
                            );
                            let sigs: Vec<[u8; 65]> = validator_sks
                                .iter()
                                .filter_map(|sk| sign_eth_message_32(sk, &digest).ok())
                                .collect();

                            let calldata = encode_bridge_calldata(
                                "mintFromEthereum(bytes32,address,uint256,uint256,bytes[])",
                                deposit_id,
                                recipient,
                                amount,
                                args.eth_chain_id,
                                &sigs,
                            );

                            match send_contract_tx(
                                &client,
                                ContractTxRequest {
                                    rpc_url: &args.dacity_rpc,
                                    chain_id: args.dacity_chain_id,
                                    relayer_sk: &relayer_sk,
                                    to: dacity_bridge,
                                    calldata,
                                    min_gas_gwei: args.min_gas_price_gwei,
                                    max_gas_gwei: args.max_gas_price_gwei,
                                },
                            )
                            .await
                            {
                                Ok(tx_hash) => {
                                    processed_deposits.insert(deposit_id);
                                    let _ = store.mark_processed("deposit", deposit_id, &tx_hash);
                                    info!(
                                        "Relayed DEPOSIT {deposit_id} ({amount} wei -> {recipient}) to Dacity Chain | tx={tx_hash}"
                                    );
                                }
                                Err(e) => {
                                    all_ok = false;
                                    warn!("Failed relaying deposit {deposit_id}: {e}");
                                }
                            }
                        }
                        if all_ok && next_cursor > eth_next_block {
                            eth_next_block = next_cursor;
                            let _ = store.set_cursor(&eth_cursor_key, eth_next_block);
                        }
                    }
                    Err(e) => {
                        warn!("ETH log scan error (will retry): {e}");
                    }
                }
            }
        }

        // 2. Poll Dacity Bridge `WithdrawalInitiated` events -> Unlock real ETH on Ethereum Vault
        if let Ok(head_val) =
            rpc_call(&client, &args.dacity_rpc, "eth_blockNumber", json!([])).await
        {
            if let Ok(dacity_head) = parse_hex_u64(&head_val) {
                match fetch_logs_chunked(
                    &client,
                    &args.dacity_rpc,
                    dacity_bridge,
                    &withdrawal_topic,
                    dacity_next_block,
                    dacity_head,
                    args.max_log_range,
                )
                .await
                {
                    Ok((logs, next_cursor)) => {
                        let mut all_ok = true;
                        for log in logs {
                            let topics = log.get("topics").and_then(|v| v.as_array());
                            let data_hex = log.get("data").and_then(|v| v.as_str()).unwrap_or("0x");
                            let Some(topics) = topics else { continue };
                            if topics.len() < 4 {
                                continue;
                            }
                            let Ok(withdrawal_id) =
                                topics[1].as_str().unwrap_or("").parse::<B256>()
                            else {
                                continue;
                            };
                            if processed_withdrawals.contains(&withdrawal_id) {
                                continue;
                            }
                            if is_already_processed_onchain(
                                &client,
                                &args.eth_rpc,
                                eth_vault,
                                "processedWithdrawals(bytes32)",
                                withdrawal_id,
                            )
                            .await
                            {
                                processed_withdrawals.insert(withdrawal_id);
                                let _ = store.mark_processed(
                                    "withdrawal",
                                    withdrawal_id,
                                    "onchain-existing",
                                );
                                continue;
                            }

                            let Ok(rec_topic) = topics[3].as_str().unwrap_or("").parse::<B256>()
                            else {
                                continue;
                            };
                            let recipient = Address::from_slice(&rec_topic.as_slice()[12..32]);
                            let Ok(data) = decode_hex_bytes(data_hex) else {
                                continue;
                            };
                            if data.len() < 64 {
                                continue;
                            }
                            let amount = U256::from_be_slice(&data[0..32]);
                            let dst_chain_id = U256::from_be_slice(&data[32..64]).to::<u64>();
                            if dst_chain_id != args.eth_chain_id {
                                continue;
                            }

                            let digest = compute_bridge_digest(
                                b"DACITY_BRIDGE_WITHDRAW_V1",
                                withdrawal_id,
                                recipient,
                                amount,
                                args.dacity_chain_id,
                                args.eth_chain_id,
                            );
                            let sigs: Vec<[u8; 65]> = validator_sks
                                .iter()
                                .filter_map(|sk| sign_eth_message_32(sk, &digest).ok())
                                .collect();

                            let calldata = encode_bridge_calldata(
                                "unlock(bytes32,address,uint256,uint256,bytes[])",
                                withdrawal_id,
                                recipient,
                                amount,
                                args.dacity_chain_id,
                                &sigs,
                            );

                            match send_contract_tx(
                                &client,
                                ContractTxRequest {
                                    rpc_url: &args.eth_rpc,
                                    chain_id: args.eth_chain_id,
                                    relayer_sk: &relayer_sk,
                                    to: eth_vault,
                                    calldata,
                                    min_gas_gwei: args.min_gas_price_gwei,
                                    max_gas_gwei: args.max_gas_price_gwei,
                                },
                            )
                            .await
                            {
                                Ok(tx_hash) => {
                                    processed_withdrawals.insert(withdrawal_id);
                                    let _ =
                                        store.mark_processed("withdrawal", withdrawal_id, &tx_hash);
                                    info!(
                                        "Relayed WITHDRAWAL {withdrawal_id} ({amount} wei -> {recipient}) to Ethereum Vault | tx={tx_hash}"
                                    );
                                }
                                Err(e) => {
                                    all_ok = false;
                                    error!("Failed relaying withdrawal {withdrawal_id}: {e}");
                                }
                            }
                        }
                        if all_ok && next_cursor > dacity_next_block {
                            dacity_next_block = next_cursor;
                            let _ = store.set_cursor(&dacity_cursor_key, dacity_next_block);
                        }
                    }
                    Err(e) => {
                        warn!("Dacity log scan error (will retry): {e}");
                    }
                }
            }
        }
    }
}
