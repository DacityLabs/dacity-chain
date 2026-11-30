use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Path, Query, State,
    },
    http::{header, StatusCode},
    response::{Html, IntoResponse},
    routing::get,
    Json, Router,
};
use dacity_evm::{CallRequest, ChainEngine, LogFilter};
use dacity_primitives::{keccak256, Block, SignedTransaction, StoredLog, TransactionReceipt};
use futures_util::{SinkExt, StreamExt};
use revm::primitives::{Address, Bytes, B256, U256};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tokio::sync::mpsc;
use tower_http::cors::CorsLayer;
use tracing::{debug, info};

const EXPLORER_HTML: &str = include_str!("explorer.html");
const MAX_RPC_BATCH_SIZE: usize = 100;
const MAX_LOG_BLOCK_SPAN: u64 = 10_000;
const MAX_WS_SUBSCRIPTIONS: usize = 32;
const MAX_FAUCET_MINT_DCTY: u64 = 100_000;

fn to_json_val<T: Serialize>(v: T) -> Value {
    serde_json::to_value(v).unwrap_or(Value::Null)
}

#[derive(Debug, Deserialize)]
struct JsonRpcRequest {
    #[allow(dead_code)]
    jsonrpc: Option<String>,
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Debug, Serialize)]
struct JsonRpcResponse {
    jsonrpc: &'static str,
    id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<JsonRpcError>,
}

#[derive(Debug, Serialize)]
struct JsonRpcError {
    code: i64,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<Value>,
}

impl JsonRpcResponse {
    fn ok(id: Value, result: Value) -> Self {
        Self {
            jsonrpc: "2.0",
            id,
            result: Some(result),
            error: None,
        }
    }

    fn err(id: Value, code: i64, message: impl Into<String>) -> Self {
        Self {
            jsonrpc: "2.0",
            id,
            result: None,
            error: Some(JsonRpcError {
                code,
                message: message.into(),
                data: None,
            }),
        }
    }
}

/// Optional cross-chain contract metadata surfaced in the embedded Block Explorer UI.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeExplorerMetadata {
    pub eth_chain_id: Option<u64>,
    pub eth_rpc_url: Option<String>,
    pub eth_vault: Option<String>,
    pub dacity_bridge: Option<String>,
    pub dacity_weth: Option<String>,
    pub dacity_amm: Option<String>,
    pub validator_staking: Option<String>,
}

#[derive(Clone)]
pub struct RpcState {
    pub engine: ChainEngine,
    pub block_tx: Option<Arc<mpsc::UnboundedSender<Block>>>,
    pub bridge_meta: BridgeExplorerMetadata,
    pub mempool_mode: bool,
    pub faucet_enabled: bool,
    pub rpc_requests: Arc<AtomicU64>,
    pub ws_subscribers: Arc<AtomicU64>,
}

fn hex_u64(v: u64) -> String {
    format!("0x{v:x}")
}

fn hex_u128(v: u128) -> String {
    format!("0x{v:x}")
}

fn hex_u256(v: U256) -> String {
    format!("0x{v:x}")
}

fn hex_bytes(b: &[u8]) -> String {
    format!("0x{}", hex::encode(b))
}

fn hex_b256(h: B256) -> String {
    format!("0x{}", hex::encode(h.as_slice()))
}

fn hex_addr(a: Address) -> String {
    format!("0x{}", hex::encode(a.as_slice()))
}

fn parse_hex_bytes(s: &str) -> Result<Vec<u8>, String> {
    let trimmed = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let normalized = if trimmed.len() % 2 == 1 {
        format!("0{trimmed}")
    } else {
        trimmed.to_string()
    };
    hex::decode(normalized).map_err(|e| format!("invalid hex: {e}"))
}

fn parse_address(v: &Value) -> Result<Address, String> {
    let s = v.as_str().ok_or("expected hex address string")?;
    s.parse::<Address>()
        .map_err(|e| format!("invalid address: {e}"))
}

fn parse_b256(v: &Value) -> Result<B256, String> {
    let s = v.as_str().ok_or("expected 32-byte hex string")?;
    s.parse::<B256>().map_err(|e| format!("invalid b256: {e}"))
}

fn parse_u64_qty(v: &Value) -> Result<u64, String> {
    if let Some(n) = v.as_u64() {
        return Ok(n);
    }
    let s = v.as_str().ok_or("expected hex quantity")?;
    let trimmed = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    if trimmed.is_empty() {
        return Ok(0);
    }
    u64::from_str_radix(trimmed, 16).map_err(|e| format!("invalid u64 hex: {e}"))
}

fn parse_u128_qty(v: &Value) -> Result<u128, String> {
    if let Some(n) = v.as_u64() {
        return Ok(u128::from(n));
    }
    let s = v.as_str().ok_or("expected hex quantity")?;
    let trimmed = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    if trimmed.is_empty() {
        return Ok(0);
    }
    u128::from_str_radix(trimmed, 16).map_err(|e| format!("invalid u128 hex: {e}"))
}

fn parse_u256_qty(v: &Value) -> Result<U256, String> {
    if let Some(n) = v.as_u64() {
        return Ok(U256::from(n));
    }
    let s = v.as_str().ok_or("expected hex quantity")?;
    let bytes = parse_hex_bytes(s)?;
    if bytes.len() > 32 {
        return Err("u256 overflow".into());
    }
    Ok(U256::from_be_slice(&bytes))
}

fn parse_block_tag(v: Option<&Value>, latest: u64) -> Result<u64, String> {
    let Some(val) = v else { return Ok(latest) };
    if let Some(s) = val.as_str() {
        match s {
            "latest" | "pending" | "safe" | "finalized" => Ok(latest),
            "earliest" => Ok(0),
            _ => parse_u64_qty(val),
        }
    } else {
        parse_u64_qty(val)
    }
}

fn parse_call_request(v: &Value) -> Result<CallRequest, String> {
    let from = match v.get("from").filter(|x| !x.is_null()) {
        Some(f) => Some(parse_address(f)?),
        None => None,
    };
    let to = match v.get("to").filter(|x| !x.is_null()) {
        Some(t) => Some(parse_address(t)?),
        None => None,
    };
    let gas = match v.get("gas").filter(|x| !x.is_null()) {
        Some(g) => Some(parse_u64_qty(g)?),
        None => None,
    };
    let gas_price = match v
        .get("gasPrice")
        .or_else(|| v.get("maxFeePerGas"))
        .filter(|x| !x.is_null())
    {
        Some(gp) => Some(parse_u128_qty(gp)?),
        None => None,
    };
    let value = match v.get("value").filter(|x| !x.is_null()) {
        Some(val) => Some(parse_u256_qty(val)?),
        None => None,
    };
    let data = match v
        .get("data")
        .or_else(|| v.get("input"))
        .filter(|x| !x.is_null())
    {
        Some(d) => {
            let s = d.as_str().ok_or("data must be hex string")?;
            Some(Bytes::from(parse_hex_bytes(s)?))
        }
        None => None,
    };
    Ok(CallRequest {
        from,
        to,
        gas,
        gas_price,
        value,
        data,
    })
}

fn format_log(l: &StoredLog) -> Value {
    json!({
        "address": hex_addr(l.address),
        "topics": l.topics.iter().map(|t| hex_b256(*t)).collect::<Vec<_>>(),
        "data": hex_bytes(&l.data),
        "blockNumber": hex_u64(l.block_number),
        "blockHash": hex_b256(l.block_hash),
        "transactionHash": hex_b256(l.transaction_hash),
        "transactionIndex": hex_u64(l.transaction_index),
        "logIndex": hex_u64(l.log_index),
        "removed": false
    })
}

fn format_tx(tx: &SignedTransaction, block_num: u64, block_hash: B256, tx_index: u64) -> Value {
    json!({
        "hash": hex_b256(tx.hash),
        "nonce": hex_u64(tx.nonce),
        "blockHash": hex_b256(block_hash),
        "blockNumber": hex_u64(block_num),
        "transactionIndex": hex_u64(tx_index),
        "from": hex_addr(tx.sender),
        "to": tx.to.map(hex_addr),
        "value": hex_u256(tx.value),
        "gasPrice": hex_u128(tx.gas_price),
        "maxFeePerGas": hex_u128(tx.gas_price),
        "maxPriorityFeePerGas": hex_u128(tx.max_priority_fee_per_gas),
        "gas": hex_u64(tx.gas_limit),
        "input": hex_bytes(&tx.data),
        "v": hex_u64(tx.v),
        "r": hex_u256(tx.r),
        "s": hex_u256(tx.s),
        "type": hex_u64(u64::from(tx.tx_type)),
        "chainId": tx.chain_id.map(hex_u64)
    })
}

fn format_receipt(r: &TransactionReceipt) -> Value {
    json!({
        "transactionHash": hex_b256(r.transaction_hash),
        "transactionIndex": hex_u64(r.transaction_index),
        "blockHash": hex_b256(r.block_hash),
        "blockNumber": hex_u64(r.block_number),
        "from": hex_addr(r.from),
        "to": r.to.map(hex_addr),
        "contractAddress": r.contract_address.map(hex_addr),
        "cumulativeGasUsed": hex_u64(r.cumulative_gas_used),
        "gasUsed": hex_u64(r.gas_used),
        "effectiveGasPrice": hex_u128(r.effective_gas_price),
        "logs": r.logs.iter().map(format_log).collect::<Vec<_>>(),
        "logsBloom": format!("0x{}", "0".repeat(512)),
        "status": hex_u64(u64::from(r.status)),
        "type": hex_u64(u64::from(r.tx_type))
    })
}

fn format_block(b: &Block, full_txs: bool) -> Value {
    let txs_val: Vec<Value> = if full_txs {
        b.transactions
            .iter()
            .enumerate()
            .map(|(i, tx)| format_tx(tx, b.header.number, b.hash, i as u64))
            .collect()
    } else {
        b.transactions
            .iter()
            .map(|tx| json!(hex_b256(tx.hash)))
            .collect()
    };

    json!({
        "number": hex_u64(b.header.number),
        "hash": hex_b256(b.hash),
        "parentHash": hex_b256(b.header.parent_hash),
        "nonce": "0x0000000000000000",
        "sha3Uncles": hex_b256(B256::ZERO),
        "logsBloom": format!("0x{}", "0".repeat(512)),
        "transactionsRoot": hex_b256(b.header.transactions_root),
        "stateRoot": hex_b256(b.header.state_root),
        "receiptsRoot": hex_b256(b.header.receipts_root),
        "miner": hex_addr(b.header.proposer),
        "difficulty": "0x0",
        "totalDifficulty": "0x0",
        "extraData": "0x",
        "size": "0x400",
        "gasLimit": hex_u64(b.header.gas_limit),
        "gasUsed": hex_u64(b.header.gas_used),
        "timestamp": hex_u64(b.header.timestamp),
        "baseFeePerGas": hex_u128(b.header.base_fee_per_gas),
        "transactions": txs_val,
        "uncles": []
    })
}

fn dispatch(state: &RpcState, req: JsonRpcRequest) -> JsonRpcResponse {
    let id = req.id.unwrap_or(Value::Null);
    let params = req.params.as_array().cloned().unwrap_or_default();
    let engine = &state.engine;
    debug!("RPC {}", req.method);

    match req.method.as_str() {
        "eth_chainId" => JsonRpcResponse::ok(id, json!(hex_u64(engine.chain_id()))),
        "net_version" => JsonRpcResponse::ok(id, json!(engine.chain_id().to_string())),
        "web3_clientVersion" => JsonRpcResponse::ok(id, json!("dacity-node/0.1.0/rust")),
        "eth_blockNumber" => JsonRpcResponse::ok(id, json!(hex_u64(engine.block_number()))),
        "eth_gasPrice" => JsonRpcResponse::ok(id, json!(hex_u128(engine.base_fee()))),
        "eth_maxPriorityFeePerGas" => JsonRpcResponse::ok(id, json!(hex_u128(1_000_000_000))),
        "eth_feeHistory" => {
            let latest = engine.block_number();
            let bf = hex_u128(engine.base_fee());
            JsonRpcResponse::ok(
                id,
                json!({
                    "oldestBlock": hex_u64(latest),
                    "baseFeePerGas": [bf.clone(), bf],
                    "gasUsedRatio": [0.1],
                    "reward": [["0x3b9aca00"]]
                }),
            )
        }
        "eth_getBalance" => match params
            .first()
            .ok_or("missing address".to_string())
            .and_then(parse_address)
        {
            Ok(addr) => JsonRpcResponse::ok(id, json!(hex_u256(engine.get_balance(addr)))),
            Err(e) => JsonRpcResponse::err(id, -32602, e),
        },
        "eth_getTransactionCount" => {
            match params
                .first()
                .ok_or("missing address".to_string())
                .and_then(parse_address)
            {
                Ok(addr) => {
                    let is_pending = params
                        .get(1)
                        .and_then(|v| v.as_str())
                        .map(|s| s.eq_ignore_ascii_case("pending"))
                        .unwrap_or(false);
                    let nonce = if is_pending {
                        engine.get_pending_nonce(addr)
                    } else {
                        engine.get_nonce(addr)
                    };
                    JsonRpcResponse::ok(id, json!(hex_u64(nonce)))
                }
                Err(e) => JsonRpcResponse::err(id, -32602, e),
            }
        }
        "eth_getCode" => match params
            .first()
            .ok_or("missing address".to_string())
            .and_then(parse_address)
        {
            Ok(addr) => JsonRpcResponse::ok(id, json!(hex_bytes(&engine.get_code(addr)))),
            Err(e) => JsonRpcResponse::err(id, -32602, e),
        },
        "eth_getStorageAt" => {
            let addr = params
                .first()
                .ok_or("missing address".to_string())
                .and_then(parse_address);
            let slot = params
                .get(1)
                .ok_or("missing slot".to_string())
                .and_then(parse_u256_qty);
            match (addr, slot) {
                (Ok(a), Ok(s)) => {
                    let val = engine.get_storage_at(a, s);
                    JsonRpcResponse::ok(id, json!(format!("0x{:064x}", val)))
                }
                (Err(e), _) | (_, Err(e)) => JsonRpcResponse::err(id, -32602, e),
            }
        }
        "eth_call" => match params
            .first()
            .ok_or("missing call object".to_string())
            .and_then(parse_call_request)
        {
            Ok(call_req) => match engine.call_readonly(&call_req) {
                Ok(out) => JsonRpcResponse::ok(id, json!(hex_bytes(&out))),
                Err(e) => JsonRpcResponse::err(id, -32000, e.to_string()),
            },
            Err(e) => JsonRpcResponse::err(id, -32602, e),
        },
        "eth_estimateGas" => {
            match params
                .first()
                .ok_or("missing call object".to_string())
                .and_then(parse_call_request)
            {
                Ok(call_req) => match engine.estimate_gas(&call_req) {
                    Ok(g) => JsonRpcResponse::ok(id, json!(hex_u64(g))),
                    Err(e) => JsonRpcResponse::err(id, -32000, e.to_string()),
                },
                Err(e) => JsonRpcResponse::err(id, -32602, e),
            }
        }
        "eth_sendRawTransaction" => {
            let raw_hex = match params.first().and_then(|v| v.as_str()) {
                Some(s) => s,
                None => return JsonRpcResponse::err(id, -32602, "missing raw transaction hex"),
            };
            let raw_bytes = match parse_hex_bytes(raw_hex) {
                Ok(b) => b,
                Err(e) => return JsonRpcResponse::err(id, -32602, e),
            };
            let tx = match SignedTransaction::decode_raw(&raw_bytes) {
                Ok(t) => t,
                Err(e) => return JsonRpcResponse::err(id, -32000, e.to_string()),
            };
            let tx_hash = tx.hash;
            if state.mempool_mode {
                match engine.enqueue_tx(tx) {
                    Ok(h) => JsonRpcResponse::ok(id, json!(hex_b256(h))),
                    Err(e) => JsonRpcResponse::err(id, -32000, e.to_string()),
                }
            } else {
                match engine.submit_signed_tx(tx) {
                    Ok((block, _receipt)) => {
                        if let Some(sender) = &state.block_tx {
                            let _ = sender.send(block);
                        }
                        JsonRpcResponse::ok(id, json!(hex_b256(tx_hash)))
                    }
                    Err(e) => JsonRpcResponse::err(id, -32000, e.to_string()),
                }
            }
        }
        "eth_getTransactionByHash" => {
            match params
                .first()
                .ok_or("missing hash".to_string())
                .and_then(parse_b256)
            {
                Ok(hash) => match engine.get_tx(&hash) {
                    Some((tx, num, bhash, idx)) => {
                        JsonRpcResponse::ok(id, format_tx(&tx, num, bhash, idx))
                    }
                    None => JsonRpcResponse::ok(id, Value::Null),
                },
                Err(e) => JsonRpcResponse::err(id, -32602, e),
            }
        }
        "eth_getTransactionReceipt" => {
            match params
                .first()
                .ok_or("missing hash".to_string())
                .and_then(parse_b256)
            {
                Ok(hash) => match engine.get_receipt(&hash) {
                    Some(r) => JsonRpcResponse::ok(id, format_receipt(&r)),
                    None => JsonRpcResponse::ok(id, Value::Null),
                },
                Err(e) => JsonRpcResponse::err(id, -32602, e),
            }
        }
        "eth_getBlockByNumber" => {
            let latest = engine.block_number();
            let full = params.get(1).and_then(|v| v.as_bool()).unwrap_or(false);
            match parse_block_tag(params.first(), latest) {
                Ok(num) => match engine.get_block_by_number(num) {
                    Some(b) => JsonRpcResponse::ok(id, format_block(&b, full)),
                    None => JsonRpcResponse::ok(id, Value::Null),
                },
                Err(e) => JsonRpcResponse::err(id, -32602, e),
            }
        }
        "eth_getBlockByHash" => {
            let full = params.get(1).and_then(|v| v.as_bool()).unwrap_or(false);
            match params
                .first()
                .ok_or("missing hash".to_string())
                .and_then(parse_b256)
            {
                Ok(h) => match engine.get_block_by_hash(&h) {
                    Some(b) => JsonRpcResponse::ok(id, format_block(&b, full)),
                    None => JsonRpcResponse::ok(id, Value::Null),
                },
                Err(e) => JsonRpcResponse::err(id, -32602, e),
            }
        }
        "eth_getLogs" => {
            let latest = engine.block_number();
            let filter_obj = params.first().cloned().unwrap_or(json!({}));
            let from_block = match parse_block_tag(filter_obj.get("fromBlock"), 0) {
                Ok(n) => Some(n),
                Err(e) => return JsonRpcResponse::err(id, -32602, e),
            };
            let to_block = match parse_block_tag(filter_obj.get("toBlock"), latest) {
                Ok(n) => Some(n),
                Err(e) => return JsonRpcResponse::err(id, -32602, e),
            };
            let mut addresses = Vec::new();
            if let Some(addr_val) = filter_obj.get("address").filter(|v| !v.is_null()) {
                if let Some(arr) = addr_val.as_array() {
                    for a in arr {
                        if let Ok(parsed) = parse_address(a) {
                            addresses.push(parsed);
                        }
                    }
                } else if let Ok(parsed) = parse_address(addr_val) {
                    addresses.push(parsed);
                }
            }
            let mut topics = Vec::new();
            if let Some(arr) = filter_obj.get("topics").and_then(|v| v.as_array()) {
                for t in arr {
                    if t.is_null() {
                        topics.push(None);
                    } else if let Some(sub) = t.as_array() {
                        let parsed: Vec<B256> =
                            sub.iter().filter_map(|x| parse_b256(x).ok()).collect();
                        topics.push(Some(parsed));
                    } else if let Ok(single) = parse_b256(t) {
                        topics.push(Some(vec![single]));
                    } else {
                        topics.push(None);
                    }
                }
            }
            if let (Some(f), Some(t)) = (from_block, to_block) {
                if t.saturating_sub(f) > MAX_LOG_BLOCK_SPAN {
                    return JsonRpcResponse::err(
                        id,
                        -32602,
                        format!(
                            "Log block range exceeds maximum span of {MAX_LOG_BLOCK_SPAN} blocks"
                        ),
                    );
                }
            }
            let logs = engine.get_logs(&LogFilter {
                from_block,
                to_block,
                addresses,
                topics,
            });
            JsonRpcResponse::ok(id, json!(logs.iter().map(format_log).collect::<Vec<_>>()))
        }
        "dacity_consensusStatus" => JsonRpcResponse::ok(id, to_json_val(engine.consensus_status())),
        "dacity_validators" => JsonRpcResponse::ok(id, to_json_val(engine.validators())),
        "dacity_mempoolStatus" => JsonRpcResponse::ok(id, to_json_val(engine.mempool_status())),
        "dacity_faucet" => {
            if !state.faucet_enabled {
                return JsonRpcResponse::err(
                    id,
                    -32601,
                    "dacity_faucet is disabled on this node (--disable-faucet)",
                );
            }
            let addr = params
                .first()
                .ok_or("missing address".to_string())
                .and_then(parse_address);
            let amt = params.get(1).map(parse_u256_qty).unwrap_or_else(|| {
                Ok(U256::from(100u64) * U256::from(1_000_000_000_000_000_000u128))
            });
            let max_wei =
                U256::from(MAX_FAUCET_MINT_DCTY) * U256::from(1_000_000_000_000_000_000u128);
            match (addr, amt) {
                (Ok(_), Ok(amount)) if amount > max_wei => JsonRpcResponse::err(
                    id,
                    -32602,
                    format!(
                        "Faucet request exceeds single-call cap of {MAX_FAUCET_MINT_DCTY} DCTY"
                    ),
                ),
                (Ok(a), Ok(amount)) => {
                    let new_bal = engine.faucet_credit(a, amount);
                    JsonRpcResponse::ok(
                        id,
                        json!({ "address": hex_addr(a), "balance": hex_u256(new_bal) }),
                    )
                }
                (Err(e), _) | (_, Err(e)) => JsonRpcResponse::err(id, -32602, e),
            }
        }
        other => JsonRpcResponse::err(id, -32601, format!("Method not found: {other}")),
    }
}

async fn handle_rpc(State(state): State<RpcState>, Json(payload): Json<Value>) -> Json<Value> {
    state.rpc_requests.fetch_add(1, Ordering::Relaxed);
    if let Some(batch) = payload.as_array() {
        if batch.len() > MAX_RPC_BATCH_SIZE {
            return Json(to_json_val(JsonRpcResponse::err(
                Value::Null,
                -32600,
                format!(
                    "Batch size {} exceeds maximum of {MAX_RPC_BATCH_SIZE}",
                    batch.len()
                ),
            )));
        }
        let mut responses = Vec::with_capacity(batch.len());
        for item in batch {
            match serde_json::from_value::<JsonRpcRequest>(item.clone()) {
                Ok(req) => responses.push(to_json_val(dispatch(&state, req))),
                Err(e) => responses.push(to_json_val(JsonRpcResponse::err(
                    Value::Null,
                    -32700,
                    format!("Invalid request: {e}"),
                ))),
            }
        }
        Json(Value::Array(responses))
    } else {
        match serde_json::from_value::<JsonRpcRequest>(payload) {
            Ok(req) => Json(to_json_val(dispatch(&state, req))),
            Err(e) => Json(to_json_val(JsonRpcResponse::err(
                Value::Null,
                -32700,
                format!("Parse error: {e}"),
            ))),
        }
    }
}

#[derive(Debug, Deserialize)]
struct PaginationQuery {
    limit: Option<usize>,
    offset: Option<usize>,
}

fn known_event_name(topic0: Option<&B256>) -> Option<&'static str> {
    let t0 = topic0?;
    let known: &[(&str, &str)] = &[
        ("Locked(bytes32,address,address,uint256,uint256)", "Locked"),
        ("Unlocked(bytes32,address,uint256,uint256)", "Unlocked"),
        (
            "MintedFromEthereum(bytes32,address,uint256,uint256)",
            "MintedFromEthereum",
        ),
        (
            "WithdrawalInitiated(bytes32,address,address,uint256,uint256)",
            "WithdrawalInitiated",
        ),
        ("Transfer(address,address,uint256)", "Transfer"),
        ("Approval(address,address,uint256)", "Approval"),
        (
            "LiquidityAdded(address,uint256,uint256,uint256)",
            "LiquidityAdded",
        ),
        (
            "LiquidityRemoved(address,uint256,uint256,uint256)",
            "LiquidityRemoved",
        ),
        ("Swapped(address,bool,uint256,uint256)", "Swapped"),
        (
            "SwappedAndBridgedToETH(address,address,uint256,uint256,bytes32)",
            "SwappedAndBridgedToETH",
        ),
        (
            "ValidatorRegistered(address,string,uint256)",
            "ValidatorRegistered",
        ),
        ("StakeIncreased(address,uint256,uint256)", "StakeIncreased"),
        ("ValidatorExited(address,uint256)", "ValidatorExited"),
    ];
    for (sig, name) in known {
        if keccak256(sig.as_bytes()) == *t0 {
            return Some(name);
        }
    }
    None
}

async fn handle_explorer_html() -> Html<&'static str> {
    Html(EXPLORER_HTML)
}

async fn handle_health(State(state): State<RpcState>) -> Json<Value> {
    Json(json!({
        "status": "ok",
        "chainId": state.engine.chain_id(),
        "blockNumber": state.engine.block_number(),
        "storage": state.engine.storage_backend()
    }))
}

async fn handle_api_overview(State(state): State<RpcState>) -> Json<Value> {
    let engine = &state.engine;
    Json(json!({
        "chainName": engine.chain_name(),
        "chainId": engine.chain_id(),
        "symbol": engine.symbol(),
        "blockNumber": engine.block_number(),
        "totalTransactions": engine.total_tx_count(),
        "baseFeePerGas": engine.base_fee(),
        "storageBackend": engine.storage_backend(),
        "mempoolMode": state.mempool_mode,
        "mempool": engine.mempool_status(),
        "metrics": engine.metrics_snapshot(),
        "wsSubscribers": state.ws_subscribers.load(Ordering::Relaxed),
        "consensus": engine.consensus_status(),
        "validators": engine.validators(),
        "bridge": state.bridge_meta
    }))
}

async fn handle_api_blocks(
    State(state): State<RpcState>,
    Query(q): Query<PaginationQuery>,
) -> Json<Value> {
    let limit = q.limit.unwrap_or(20).min(100);
    let offset = q.offset.unwrap_or(0);
    let blocks = state.engine.recent_blocks(limit, offset);
    let list: Vec<Value> = blocks
        .into_iter()
        .map(|b| {
            json!({
                "number": b.header.number,
                "hash": hex_b256(b.hash),
                "parentHash": hex_b256(b.header.parent_hash),
                "proposer": hex_addr(b.header.proposer),
                "timestamp": b.header.timestamp,
                "gasUsed": b.header.gas_used,
                "gasLimit": b.header.gas_limit,
                "txCount": b.transactions.len(),
                "finalized": b.finalized
            })
        })
        .collect();
    Json(Value::Array(list))
}

async fn handle_api_block_detail(
    State(state): State<RpcState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    let block = if let Ok(num) = id.parse::<u64>() {
        state.engine.get_block_by_number(num)
    } else if let Ok(hash) = id.parse::<B256>() {
        state.engine.get_block_by_hash(&hash)
    } else {
        None
    }
    .ok_or(StatusCode::NOT_FOUND)?;

    let txs: Vec<Value> = block
        .transactions
        .iter()
        .map(|tx| {
            let receipt = state.engine.get_receipt(&tx.hash);
            json!({
                "hash": hex_b256(tx.hash),
                "from": hex_addr(tx.sender),
                "to": tx.to.map(hex_addr),
                "contractAddress": receipt.as_ref().and_then(|r| r.contract_address.map(hex_addr)),
                "valueWei": tx.value.to_string(),
                "gasUsed": receipt.as_ref().map(|r| r.gas_used).unwrap_or(0),
                "status": receipt.as_ref().map(|r| r.status).unwrap_or(1)
            })
        })
        .collect();

    Ok(Json(json!({
        "number": block.header.number,
        "hash": hex_b256(block.hash),
        "parentHash": hex_b256(block.header.parent_hash),
        "stateRoot": hex_b256(block.header.state_root),
        "proposer": hex_addr(block.header.proposer),
        "timestamp": block.header.timestamp,
        "gasUsed": block.header.gas_used,
        "gasLimit": block.header.gas_limit,
        "finalized": block.finalized,
        "transactions": txs
    })))
}

async fn handle_api_txs(
    State(state): State<RpcState>,
    Query(q): Query<PaginationQuery>,
) -> Json<Value> {
    let limit = q.limit.unwrap_or(20).min(100);
    let rows = state.engine.recent_transactions(limit);
    let list: Vec<Value> = rows
        .into_iter()
        .map(|(tx, receipt, ts)| {
            json!({
                "hash": hex_b256(tx.hash),
                "blockNumber": receipt.block_number,
                "timestamp": ts,
                "from": hex_addr(tx.sender),
                "to": tx.to.map(hex_addr),
                "contractAddress": receipt.contract_address.map(hex_addr),
                "valueWei": tx.value.to_string(),
                "gasUsed": receipt.gas_used,
                "status": receipt.status,
                "logsCount": receipt.logs.len()
            })
        })
        .collect();
    Json(Value::Array(list))
}

async fn handle_api_tx_detail(
    State(state): State<RpcState>,
    Path(hash_str): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    let hash: B256 = hash_str.parse().map_err(|_| StatusCode::BAD_REQUEST)?;
    let (tx, block_num, block_hash, tx_index) =
        state.engine.get_tx(&hash).ok_or(StatusCode::NOT_FOUND)?;
    let receipt = state
        .engine
        .get_receipt(&hash)
        .ok_or(StatusCode::NOT_FOUND)?;

    let logs: Vec<Value> = receipt
        .logs
        .iter()
        .map(|l| {
            json!({
                "address": hex_addr(l.address),
                "eventName": known_event_name(l.topics.first()),
                "topics": l.topics.iter().map(|t| hex_b256(*t)).collect::<Vec<_>>(),
                "data": hex_bytes(&l.data),
                "logIndex": l.log_index
            })
        })
        .collect();

    Ok(Json(json!({
        "hash": hex_b256(tx.hash),
        "blockNumber": block_num,
        "blockHash": hex_b256(block_hash),
        "transactionIndex": tx_index,
        "from": hex_addr(tx.sender),
        "to": tx.to.map(hex_addr),
        "contractAddress": receipt.contract_address.map(hex_addr),
        "valueWei": tx.value.to_string(),
        "nonce": tx.nonce,
        "txType": tx.tx_type,
        "gasLimit": tx.gas_limit,
        "gasUsed": receipt.gas_used,
        "effectiveGasPrice": receipt.effective_gas_price,
        "status": receipt.status,
        "input": hex_bytes(&tx.data),
        "logs": logs
    })))
}

async fn handle_api_address(
    State(state): State<RpcState>,
    Path(addr_str): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    let addr: Address = addr_str.parse().map_err(|_| StatusCode::BAD_REQUEST)?;
    let bal = state.engine.get_balance(addr);
    let nonce = state.engine.get_nonce(addr);
    let code = state.engine.get_code(addr);
    let recent = state.engine.transactions_for_address(addr, 25);

    let recent_json: Vec<Value> = recent
        .into_iter()
        .map(|(tx, r, ts)| {
            json!({
                "hash": hex_b256(tx.hash),
                "blockNumber": r.block_number,
                "timestamp": ts,
                "from": hex_addr(tx.sender),
                "to": tx.to.map(hex_addr),
                "contractAddress": r.contract_address.map(hex_addr),
                "valueWei": tx.value.to_string(),
                "status": r.status
            })
        })
        .collect();

    Ok(Json(json!({
        "address": hex_addr(addr),
        "balanceWei": bal.to_string(),
        "nonce": nonce,
        "isContract": !code.is_empty(),
        "codeSize": code.len(),
        "recentTransactions": recent_json
    })))
}

async fn handle_metrics(State(state): State<RpcState>) -> impl IntoResponse {
    let engine = &state.engine;
    let cs = engine.consensus_status();
    let m = engine.metrics_snapshot();
    let mp = engine.mempool_status();
    let latest = engine.latest_block();
    let rpc_reqs = state.rpc_requests.load(Ordering::Relaxed);
    let ws_subs = state.ws_subscribers.load(Ordering::Relaxed);

    let body = format!(
        "# HELP dacity_block_height Latest block height.\n\
         # TYPE dacity_block_height gauge\n\
         dacity_block_height {}\n\
         # HELP dacity_snowman_finalized_height Highest Snowman finalized block height.\n\
         # TYPE dacity_snowman_finalized_height gauge\n\
         dacity_snowman_finalized_height {}\n\
         # HELP dacity_total_transactions Total committed transactions.\n\
         # TYPE dacity_total_transactions counter\n\
         dacity_total_transactions {}\n\
         # HELP dacity_mempool_pending Pending transactions in mempool.\n\
         # TYPE dacity_mempool_pending gauge\n\
         dacity_mempool_pending {}\n\
         # HELP dacity_p2p_peer_polls_total Total Snowman cross-node P2P poll rounds.\n\
         # TYPE dacity_p2p_peer_polls_total counter\n\
         dacity_p2p_peer_polls_total {}\n\
         # HELP dacity_p2p_quorum_commits_total Snowman P2P polls achieving quorum.\n\
         # TYPE dacity_p2p_quorum_commits_total counter\n\
         dacity_p2p_quorum_commits_total {}\n\
         # HELP dacity_p2p_blocks_broadcast_total Total blocks broadcast over P2P.\n\
         # TYPE dacity_p2p_blocks_broadcast_total counter\n\
         dacity_p2p_blocks_broadcast_total {}\n\
         # HELP dacity_rpc_requests_total Total JSON-RPC requests handled.\n\
         # TYPE dacity_rpc_requests_total counter\n\
         dacity_rpc_requests_total {}\n\
         # HELP dacity_ws_subscribers_active Active WebSocket connections.\n\
         # TYPE dacity_ws_subscribers_active gauge\n\
         dacity_ws_subscribers_active {}\n\
         # HELP dacity_last_block_tx_count Transaction count in latest block.\n\
         # TYPE dacity_last_block_tx_count gauge\n\
         dacity_last_block_tx_count {}\n\
         # HELP dacity_last_block_gas_used Gas used in latest block.\n\
         # TYPE dacity_last_block_gas_used gauge\n\
         dacity_last_block_gas_used {}\n\
         # HELP dacity_avg_finality_ms Average block execution and Snowman finality latency in milliseconds.\n\
         # TYPE dacity_avg_finality_ms gauge\n\
         dacity_avg_finality_ms {:.4}\n\
         # HELP dacity_last_finality_ms Most recent block finality latency in milliseconds.\n\
         # TYPE dacity_last_finality_ms gauge\n\
         dacity_last_finality_ms {:.4}\n",
        latest.header.number,
        cs.finalized_height,
        engine.total_tx_count(),
        mp.pending,
        m.peer_polls_total,
        m.peer_quorum_commits,
        m.p2p_blocks_broadcast,
        rpc_reqs,
        ws_subs,
        latest.transactions.len(),
        latest.header.gas_used,
        m.avg_finality_ms,
        m.last_finality_ms,
    );

    (
        [(
            header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        body,
    )
}

#[derive(Debug, Clone)]
enum WsSubscription {
    NewHeads,
    Logs {
        addresses: Vec<Address>,
        topic0: Option<B256>,
    },
}

async fn handle_ws(ws: WebSocketUpgrade, State(state): State<RpcState>) -> impl IntoResponse {
    ws.on_upgrade(move |socket| run_ws_session(socket, state))
}

async fn run_ws_session(socket: WebSocket, state: RpcState) {
    state.ws_subscribers.fetch_add(1, Ordering::Relaxed);
    let (mut ws_tx, mut ws_rx) = socket.split();
    let mut block_rx = state.engine.subscribe_blocks();
    let mut subs: HashMap<String, WsSubscription> = HashMap::new();
    let mut next_sub_id: u64 = 1;

    loop {
        tokio::select! {
            incoming = ws_rx.next() => {
                let Some(Ok(msg)) = incoming else { break; };
                match msg {
                    Message::Text(text) => {
                        state.rpc_requests.fetch_add(1, Ordering::Relaxed);
                        let resp_val = match serde_json::from_str::<JsonRpcRequest>(&text) {
                            Ok(req) => {
                                let id = req.id.clone().unwrap_or(Value::Null);
                                let params = req.params.as_array().cloned().unwrap_or_default();
                                match req.method.as_str() {
                                    "eth_subscribe" => {
                                        if subs.len() >= MAX_WS_SUBSCRIPTIONS {
                                            to_json_val(JsonRpcResponse::err(
                                                id,
                                                -32000,
                                                format!("Maximum {MAX_WS_SUBSCRIPTIONS} subscriptions per connection reached"),
                                            ))
                                        } else {
                                            let kind = params.first().and_then(|v| v.as_str()).unwrap_or("");
                                            let sub_id = format!("0x{next_sub_id:x}");
                                            next_sub_id += 1;
                                            match kind {
                                                "newHeads" => {
                                                    subs.insert(sub_id.clone(), WsSubscription::NewHeads);
                                                    to_json_val(JsonRpcResponse::ok(id, json!(sub_id)))
                                                }
                                                "logs" => {
                                                    let mut addresses = Vec::new();
                                                    let mut topic0 = None;
                                                    if let Some(f) = params.get(1).and_then(|v| v.as_object()) {
                                                        if let Some(a) = f.get("address") {
                                                            if let Ok(addr) = parse_address(a) {
                                                                addresses.push(addr);
                                                            } else if let Some(arr) = a.as_array() {
                                                                for item in arr {
                                                                    if let Ok(addr) = parse_address(item) {
                                                                        addresses.push(addr);
                                                                    }
                                                                }
                                                            }
                                                        }
                                                        if let Some(t0) = f.get("topics").and_then(|v| v.as_array()).and_then(|a| a.first()) {
                                                            topic0 = parse_b256(t0).ok();
                                                        }
                                                    }
                                                    subs.insert(sub_id.clone(), WsSubscription::Logs { addresses, topic0 });
                                                    to_json_val(JsonRpcResponse::ok(id, json!(sub_id)))
                                                }
                                                other => to_json_val(JsonRpcResponse::err(
                                                    id,
                                                    -32602,
                                                    format!("Unsupported subscription type: {other}"),
                                                )),
                                            }
                                        }
                                    }
                                    "eth_unsubscribe" => {
                                        let sub_id = params.first().and_then(|v| v.as_str()).unwrap_or("");
                                        let removed = subs.remove(sub_id).is_some();
                                        to_json_val(JsonRpcResponse::ok(id, json!(removed)))
                                    }
                                    _ => to_json_val(dispatch(&state, req)),
                                }
                            }
                            Err(e) => to_json_val(JsonRpcResponse::err(
                                Value::Null,
                                -32700,
                                format!("Invalid JSON-RPC payload: {e}"),
                            )),
                        };
                        if ws_tx.send(Message::Text(resp_val.to_string().into())).await.is_err() {
                            break;
                        }
                    }
                    Message::Close(_) => break,
                    Message::Ping(p) => {
                        let _ = ws_tx.send(Message::Pong(p)).await;
                    }
                    _ => {}
                }
            }
            blk_res = block_rx.recv() => {
                let Ok(block) = blk_res else { continue; };
                for (sub_id, kind) in &subs {
                    match kind {
                        WsSubscription::NewHeads => {
                            let head = json!({
                                "number": hex_u64(block.header.number),
                                "hash": hex_b256(block.hash),
                                "parentHash": hex_b256(block.header.parent_hash),
                                "timestamp": hex_u64(block.header.timestamp),
                                "gasLimit": hex_u64(block.header.gas_limit),
                                "gasUsed": hex_u64(block.header.gas_used),
                                "baseFeePerGas": hex_u128(block.header.base_fee_per_gas),
                                "miner": hex_addr(block.header.proposer),
                                "stateRoot": hex_b256(block.header.state_root),
                                "transactionsRoot": hex_b256(block.header.transactions_root),
                                "receiptsRoot": hex_b256(block.header.receipts_root),
                                "txCount": block.transactions.len()
                            });
                            let notif = json!({
                                "jsonrpc": "2.0",
                                "method": "eth_subscription",
                                "params": { "subscription": sub_id, "result": head }
                            });
                            if ws_tx.send(Message::Text(notif.to_string().into())).await.is_err() {
                                break;
                            }
                        }
                        WsSubscription::Logs { addresses, topic0 } => {
                            let logs = state.engine.get_logs(&LogFilter {
                                from_block: Some(block.header.number),
                                to_block: Some(block.header.number),
                                addresses: addresses.clone(),
                                topics: match topic0 {
                                    Some(t) => vec![Some(vec![*t])],
                                    None => vec![],
                                },
                            });
                            for log in logs {
                                let notif = json!({
                                    "jsonrpc": "2.0",
                                    "method": "eth_subscription",
                                    "params": { "subscription": sub_id, "result": format_log(&log) }
                                });
                                if ws_tx.send(Message::Text(notif.to_string().into())).await.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    state.ws_subscribers.fetch_sub(1, Ordering::Relaxed);
}

pub fn build_rpc_router(state: RpcState) -> Router {
    Router::new()
        .route("/", get(handle_explorer_html).post(handle_rpc))
        .route("/explorer", get(handle_explorer_html))
        .route("/ws", get(handle_ws))
        .route("/metrics", get(handle_metrics))
        .route("/health", get(handle_health))
        .route("/api/overview", get(handle_api_overview))
        .route("/api/blocks", get(handle_api_blocks))
        .route("/api/blocks/{id}", get(handle_api_block_detail))
        .route("/api/txs", get(handle_api_txs))
        .route("/api/tx/{hash}", get(handle_api_tx_detail))
        .route("/api/address/{addr}", get(handle_api_address))
        .layer(axum::extract::DefaultBodyLimit::max(4 * 1024 * 1024))
        .layer(CorsLayer::permissive())
        .with_state(state)
}

pub async fn serve_rpc(addr: SocketAddr, state: RpcState) -> anyhow::Result<()> {
    let listener = tokio::net::TcpListener::bind(addr).await?;
    info!("Dacity JSON-RPC 2.0, WebSocket (/ws), Metrics (/metrics) & Explorer listening on http://{addr}");
    axum::serve(listener, build_rpc_router(state)).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use dacity_consensus::SnowmanConfig;
    use dacity_primitives::GenesisConfig;

    fn test_state(faucet_enabled: bool) -> RpcState {
        let genesis = GenesisConfig::default_dev(999001, "Dacity Chain", "DCTY");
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
        )
        .unwrap();
        RpcState {
            engine,
            block_tx: None,
            bridge_meta: BridgeExplorerMetadata::default(),
            mempool_mode: false,
            faucet_enabled,
            rpc_requests: Arc::new(AtomicU64::new(0)),
            ws_subscribers: Arc::new(AtomicU64::new(0)),
        }
    }

    #[test]
    fn faucet_disabled_rejects_requests() {
        let state = test_state(false);
        let resp = dispatch(
            &state,
            JsonRpcRequest {
                jsonrpc: Some("2.0".into()),
                id: Some(json!(1)),
                method: "dacity_faucet".into(),
                params: json!(["0x000000000000000000000000000000000000dEaD"]),
            },
        );
        let err = resp.error.expect("faucet must fail when disabled");
        assert_eq!(err.code, -32601);
    }

    #[test]
    fn faucet_enforces_single_call_cap() {
        let state = test_state(true);
        let over_cap =
            U256::from(MAX_FAUCET_MINT_DCTY + 1) * U256::from(1_000_000_000_000_000_000u128);
        let resp = dispatch(
            &state,
            JsonRpcRequest {
                jsonrpc: Some("2.0".into()),
                id: Some(json!(2)),
                method: "dacity_faucet".into(),
                params: json!([
                    "0x000000000000000000000000000000000000dEaD",
                    format!("0x{over_cap:x}")
                ]),
            },
        );
        let err = resp
            .error
            .expect("faucet must reject above single-call cap");
        assert_eq!(err.code, -32602);
    }

    #[test]
    fn eth_get_logs_rejects_excessive_block_span() {
        let state = test_state(true);
        let resp = dispatch(
            &state,
            JsonRpcRequest {
                jsonrpc: Some("2.0".into()),
                id: Some(json!(3)),
                method: "eth_getLogs".into(),
                params: json!([{
                    "fromBlock": "0x0",
                    "toBlock": format!("0x{:x}", MAX_LOG_BLOCK_SPAN + 5)
                }]),
            },
        );
        let err = resp
            .error
            .expect("eth_getLogs must reject span > MAX_LOG_BLOCK_SPAN");
        assert_eq!(err.code, -32602);
    }

    #[tokio::test]
    async fn rpc_batch_enforces_maximum_size() {
        let state = test_state(true);
        let oversized: Vec<Value> = (0..=MAX_RPC_BATCH_SIZE)
            .map(|i| json!({ "jsonrpc": "2.0", "id": i, "method": "eth_chainId", "params": [] }))
            .collect();
        let Json(resp) = handle_rpc(State(state), Json(Value::Array(oversized))).await;
        assert_eq!(resp["error"]["code"], json!(-32600));
    }
}
