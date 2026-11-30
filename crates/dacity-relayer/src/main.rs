use clap::Parser;
use dacity_primitives::{
    address_from_signing_key, keccak256, sign_eth_message_32, SignedTransaction,
};
use k256::ecdsa::SigningKey;
use revm::primitives::{Address, Bytes, B256, U256};
use serde_json::{json, Value};
use std::collections::HashSet;
use tracing::{error, info, warn};

/// Cross-chain relayer bridging native ETH <-> Dacity Chain wETH via threshold validator attestations.
///
/// Watches:
/// 1. `Locked(bytes32 indexed depositId, address indexed sender, address indexed recipient, uint256 amount, uint256 dstChainId)`
///    on `EthereumBridgeVault` -> signs quorum proof -> calls `DacityBridge.mintFromEthereum(...)`
/// 2. `WithdrawalInitiated(bytes32 indexed withdrawalId, address indexed sender, address indexed recipient, uint256 amount, uint256 dstChainId)`
///    on `DacityBridge` -> signs quorum proof -> calls `EthereumBridgeVault.unlock(...)`
#[derive(Parser, Debug)]
#[command(name = "dacity-relayer", about = "Dacity Chain <-> Ethereum Cross-Chain Relayer")]
struct Args {
    #[arg(long, env = "ETH_RPC_URL", default_value = "http://127.0.0.1:8545")]
    eth_rpc: String,

    #[arg(long, env = "ETH_CHAIN_ID", default_value_t = 31337)]
    eth_chain_id: u64,

    #[arg(long, env = "ETH_VAULT_ADDRESS")]
    eth_vault: String,

    #[arg(long, env = "DACITY_RPC_URL", default_value = "http://127.0.0.1:9650")]
    dacity_rpc: String,

    #[arg(long, env = "DACITY_CHAIN_ID", default_value_t = 999001)]
    dacity_chain_id: u64,

    #[arg(long, env = "DACITY_BRIDGE_ADDRESS")]
    dacity_bridge: String,

    /// Comma-separated validator private keys (hex) used to assemble threshold quorum proofs.
    #[arg(
        long,
        env = "VALIDATOR_KEYS",
        default_value = "ac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80,59c6995e998f97a5a0044966f0945389dc9e86dae88c7a8412f4603b6b78690d"
    )]
    validator_keys: String,

    /// Relayer transaction submitter private key (hex)
    #[arg(
        long,
        env = "RELAYER_KEY",
        default_value = "59c6995e998f97a5a0044966f0945389dc9e86dae88c7a8412f4603b6b78690d"
    )]
    relayer_key: String,

    /// Poll interval in milliseconds
    #[arg(long, default_value_t = 300)]
    poll_ms: u64,
}

async fn rpc_call(client: &reqwest::Client, url: &str, method: &str, params: Value) -> anyhow::Result<Value> {
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": method,
        "params": params
    });
    let resp: Value = client.post(url).json(&body).send().await?.json().await?;
    if let Some(err) = resp.get("error") {
        anyhow::bail!("RPC error ({method}): {err}");
    }
    Ok(resp.get("result").cloned().unwrap_or(Value::Null))
}

fn decode_hex_bytes(s: &str) -> anyhow::Result<Vec<u8>> {
    let clean = s.strip_prefix("0x").unwrap_or(s);
    Ok(hex::decode(clean)?)
}

fn abi_encode_u256(v: U256) -> [u8; 32] {
    v.to_be_bytes::<32>()
}

fn abi_encode_address(a: Address) -> [u8; 32] {
    let mut out = [0u8; 32];
    out[12..32].copy_from_slice(a.as_slice());
    out
}

/// Computes Solidity `abi.encodePacked(...)` message hash matching:
/// `keccak256(abi.encodePacked(domainTag, id, recipient, amount, srcChainId, dstChainId))`
fn compute_bridge_digest(
    domain_tag: &[u8],
    event_id: B256,
    recipient: Address,
    amount: U256,
    src_chain_id: u64,
    dst_chain_id: u64,
) -> B256 {
    let mut buf = Vec::with_capacity(domain_tag.len() + 32 + 20 + 32 + 32 + 32);
    buf.extend_from_slice(domain_tag);
    buf.extend_from_slice(event_id.as_slice());
    buf.extend_from_slice(recipient.as_slice());
    buf.extend_from_slice(&amount.to_be_bytes::<32>());
    buf.extend_from_slice(&U256::from(src_chain_id).to_be_bytes::<32>());
    buf.extend_from_slice(&U256::from(dst_chain_id).to_be_bytes::<32>());
    keccak256(&buf)
}

/// ABI-encodes `(bytes32 id, address recipient, uint256 amount, uint256 srcChainId, bytes[] signatures)`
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
    // Each 65-byte signature occupies: 32 (len) + 96 (padded data) = 128 bytes
    for i in 0..signatures.len() {
        let offset = head_bytes + i * 128;
        out.extend_from_slice(&abi_encode_u256(U256::from(offset as u64)));
    }
    for sig in signatures {
        out.extend_from_slice(&abi_encode_u256(U256::from(65u64)));
        out.extend_from_slice(sig);
        out.extend_from_slice(&[0u8; 31]); // right-pad 65 -> 96 bytes
    }

    Bytes::from(out)
}

async fn send_contract_tx(
    client: &reqwest::Client,
    rpc_url: &str,
    chain_id: u64,
    relayer_sk: &SigningKey,
    to: Address,
    calldata: Bytes,
) -> anyhow::Result<String> {
    let sender = address_from_signing_key(relayer_sk);
    let nonce_hex = rpc_call(
        client,
        rpc_url,
        "eth_getTransactionCount",
        json!([format!("0x{}", hex::encode(sender.as_slice())), "latest"]),
    )
    .await?;
    let nonce_str = nonce_hex.as_str().unwrap_or("0x0").strip_prefix("0x").unwrap_or("0");
    let nonce = u64::from_str_radix(nonce_str, 16)?;

    let tx = SignedTransaction::sign_eip155(
        relayer_sk,
        chain_id,
        nonce,
        1_000_000_000,
        500_000,
        Some(to),
        U256::ZERO,
        calldata,
    )?;

    let raw_hex = format!("0x{}", hex::encode(&tx.raw));
    let tx_hash = rpc_call(client, rpc_url, "eth_sendRawTransaction", json!([raw_hex])).await?;
    Ok(tx_hash.as_str().unwrap_or_default().to_string())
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
    let eth_vault: Address = args.eth_vault.parse()?;
    let dacity_bridge: Address = args.dacity_bridge.parse()?;

    let relayer_sk = SigningKey::from_slice(&decode_hex_bytes(&args.relayer_key)?)?;
    let validator_sks: Vec<SigningKey> = args
        .validator_keys
        .split(',')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|h| -> anyhow::Result<SigningKey> {
            Ok(SigningKey::from_slice(&decode_hex_bytes(h)?)?)
        })
        .collect::<anyhow::Result<Vec<_>>>()?;

    let locked_topic = format!(
        "0x{}",
        hex::encode(
            keccak256(b"Locked(bytes32,address,address,uint256,uint256)").as_slice()
        )
    );
    let withdrawal_topic = format!(
        "0x{}",
        hex::encode(
            keccak256(b"WithdrawalInitiated(bytes32,address,address,uint256,uint256)").as_slice()
        )
    );

    let client = reqwest::Client::new();
    let mut processed_deposits: HashSet<B256> = HashSet::new();
    let mut processed_withdrawals: HashSet<B256> = HashSet::new();

    info!(
        "Dacity Relayer started | ETH={} (vault={}) <-> Dacity={} (bridge={}) | validators={}",
        args.eth_rpc,
        eth_vault,
        args.dacity_rpc,
        dacity_bridge,
        validator_sks.len()
    );

    let mut ticker = tokio::time::interval(std::time::Duration::from_millis(args.poll_ms));

    loop {
        ticker.tick().await;

        // 1. Poll Ethereum Vault `Locked` events -> Mint wETH on Dacity Chain
        let eth_filter = json!([{
            "fromBlock": "0x0",
            "toBlock": "latest",
            "address": format!("0x{}", hex::encode(eth_vault.as_slice())),
            "topics": [locked_topic]
        }]);
        if let Ok(Value::Array(logs)) = rpc_call(&client, &args.eth_rpc, "eth_getLogs", eth_filter).await {
            for log in logs {
                let topics = log.get("topics").and_then(|v| v.as_array());
                let data_hex = log.get("data").and_then(|v| v.as_str()).unwrap_or("0x");
                let Some(topics) = topics else { continue };
                if topics.len() < 4 {
                    continue;
                }
                let Ok(deposit_id) = topics[1].as_str().unwrap_or("").parse::<B256>() else {
                    continue;
                };
                if processed_deposits.contains(&deposit_id) {
                    continue;
                }
                let Ok(rec_topic) = topics[3].as_str().unwrap_or("").parse::<B256>() else {
                    continue;
                };
                let recipient = Address::from_slice(&rec_topic.as_slice()[12..32]);
                let Ok(data) = decode_hex_bytes(data_hex) else { continue };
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
                    &args.dacity_rpc,
                    args.dacity_chain_id,
                    &relayer_sk,
                    dacity_bridge,
                    calldata,
                )
                .await
                {
                    Ok(tx_hash) => {
                        processed_deposits.insert(deposit_id);
                        info!(
                            "Relayed DEPOSIT {deposit_id} ({amount} wei -> {recipient}) to Dacity Chain | tx={tx_hash}"
                        );
                    }
                    Err(e) => {
                        warn!("Failed relaying deposit {deposit_id}: {e}");
                    }
                }
            }
        }

        // 2. Poll Dacity Bridge `WithdrawalInitiated` events -> Unlock real ETH on Ethereum Vault
        let dacity_filter = json!([{
            "fromBlock": "0x0",
            "toBlock": "latest",
            "address": format!("0x{}", hex::encode(dacity_bridge.as_slice())),
            "topics": [withdrawal_topic]
        }]);
        if let Ok(Value::Array(logs)) = rpc_call(&client, &args.dacity_rpc, "eth_getLogs", dacity_filter).await {
            for log in logs {
                let topics = log.get("topics").and_then(|v| v.as_array());
                let data_hex = log.get("data").and_then(|v| v.as_str()).unwrap_or("0x");
                let Some(topics) = topics else { continue };
                if topics.len() < 4 {
                    continue;
                }
                let Ok(withdrawal_id) = topics[1].as_str().unwrap_or("").parse::<B256>() else {
                    continue;
                };
                if processed_withdrawals.contains(&withdrawal_id) {
                    continue;
                }
                let Ok(rec_topic) = topics[3].as_str().unwrap_or("").parse::<B256>() else {
                    continue;
                };
                let recipient = Address::from_slice(&rec_topic.as_slice()[12..32]);
                let Ok(data) = decode_hex_bytes(data_hex) else { continue };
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
                    &args.eth_rpc,
                    args.eth_chain_id,
                    &relayer_sk,
                    eth_vault,
                    calldata,
                )
                .await
                {
                    Ok(tx_hash) => {
                        processed_withdrawals.insert(withdrawal_id);
                        info!(
                            "Relayed WITHDRAWAL {withdrawal_id} ({amount} wei -> {recipient}) to Ethereum Vault | tx={tx_hash}"
                        );
                    }
                    Err(e) => {
                        error!("Failed relaying withdrawal {withdrawal_id}: {e}");
                    }
                }
            }
        }
    }
}
