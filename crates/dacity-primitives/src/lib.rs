use alloy_rlp::{Buf, Decodable, Encodable, Header};
use k256::ecdsa::{RecoveryId, Signature, SigningKey, VerifyingKey};
use revm::primitives::{Address, Bytes, B256, U256};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tiny_keccak::{Hasher, Keccak};

pub use revm::primitives;

#[derive(Debug, Error)]
pub enum PrimitiveError {
    #[error("RLP decoding error: {0}")]
    Rlp(String),
    #[error("Invalid transaction envelope or signature: {0}")]
    InvalidTx(String),
    #[error("ECDSA recovery failed: {0}")]
    Recovery(String),
    #[error("Invalid hex string: {0}")]
    Hex(String),
}

/// Computes Keccak-256 hash.
pub fn keccak256(data: &[u8]) -> B256 {
    let mut hasher = Keccak::v256();
    let mut output = [0u8; 32];
    hasher.update(data);
    hasher.finalize(&mut output);
    B256::from(output)
}

/// Computes the 20-byte Ethereum-style address from a secp256k1 verifying key.
pub fn address_from_verifying_key(vk: &VerifyingKey) -> Address {
    let uncompressed = vk.to_encoded_point(false);
    let bytes = uncompressed.as_bytes();
    let hash = keccak256(&bytes[1..]);
    Address::from_slice(&hash.as_slice()[12..32])
}

/// Computes the 20-byte address from a secp256k1 signing key.
pub fn address_from_signing_key(sk: &SigningKey) -> Address {
    address_from_verifying_key(sk.verifying_key())
}

/// Signs a 32-byte digest with secp256k1 and returns `(r, s, recovery_id_0_or_1)`.
pub fn sign_digest(
    sk: &SigningKey,
    digest: &B256,
) -> Result<([u8; 32], [u8; 32], u8), PrimitiveError> {
    let (sig, rec_id) = sk
        .sign_prehash_recoverable(digest.as_slice())
        .map_err(|e| PrimitiveError::InvalidTx(e.to_string()))?;
    let bytes = sig.to_bytes();
    let mut r = [0u8; 32];
    let mut s = [0u8; 32];
    r.copy_from_slice(&bytes[..32]);
    s.copy_from_slice(&bytes[32..64]);
    Ok((r, s, rec_id.to_byte() & 1))
}

/// Signs a raw 32-byte digest using EIP-191 Ethereum Signed Message prefix (`"\x19Ethereum Signed Message:\n32" || digest`),
/// returning the 65-byte `(r || s || v)` signature with `v ∈ {27, 28}` directly verifiable by Solidity `ecrecover`.
pub fn sign_eth_message_32(
    sk: &SigningKey,
    message_hash: &B256,
) -> Result<[u8; 65], PrimitiveError> {
    let mut prefixed = Vec::with_capacity(28 + 32);
    prefixed.extend_from_slice(b"\x19Ethereum Signed Message:\n32");
    prefixed.extend_from_slice(message_hash.as_slice());
    let eth_hash = keccak256(&prefixed);
    let (r, s, rec) = sign_digest(sk, &eth_hash)?;
    let mut out = [0u8; 65];
    out[..32].copy_from_slice(&r);
    out[32..64].copy_from_slice(&s);
    out[64] = 27 + rec;
    Ok(out)
}

/// Recovers the signer address from a 32-byte prehash digest and `(r, s, recovery_id_0_or_1)`.
pub fn recover_address_from_prehash(
    digest: &B256,
    r: &[u8; 32],
    s: &[u8; 32],
    y_parity: u8,
) -> Result<Address, PrimitiveError> {
    let mut sig_bytes = [0u8; 64];
    sig_bytes[..32].copy_from_slice(r);
    sig_bytes[32..64].copy_from_slice(s);
    let sig =
        Signature::from_slice(&sig_bytes).map_err(|e| PrimitiveError::Recovery(e.to_string()))?;
    let rec_id =
        RecoveryId::try_from(y_parity & 1).map_err(|e| PrimitiveError::Recovery(e.to_string()))?;
    let vk = VerifyingKey::recover_from_prehash(digest.as_slice(), &sig, rec_id)
        .map_err(|e| PrimitiveError::Recovery(e.to_string()))?;
    Ok(address_from_verifying_key(&vk))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignedTransaction {
    pub hash: B256,
    pub tx_type: u8,
    pub chain_id: Option<u64>,
    pub nonce: u64,
    pub gas_price: u128,
    pub max_priority_fee_per_gas: u128,
    pub gas_limit: u64,
    pub to: Option<Address>,
    pub value: U256,
    pub data: Bytes,
    pub sender: Address,
    pub r: U256,
    pub s: U256,
    pub v: u64,
    pub raw: Bytes,
}

fn decode_u64(buf: &mut &[u8]) -> Result<u64, PrimitiveError> {
    u64::decode(buf).map_err(|e| PrimitiveError::Rlp(e.to_string()))
}

fn decode_u128(buf: &mut &[u8]) -> Result<u128, PrimitiveError> {
    u128::decode(buf).map_err(|e| PrimitiveError::Rlp(e.to_string()))
}

fn decode_byte_string(buf: &mut &[u8]) -> Result<Vec<u8>, PrimitiveError> {
    let hdr = Header::decode(buf).map_err(|e| PrimitiveError::Rlp(e.to_string()))?;
    if hdr.list {
        return Err(PrimitiveError::Rlp(
            "expected byte string, found list".into(),
        ));
    }
    if buf.len() < hdr.payload_length {
        return Err(PrimitiveError::Rlp("unexpected EOF in byte string".into()));
    }
    let out = buf[..hdr.payload_length].to_vec();
    buf.advance(hdr.payload_length);
    Ok(out)
}

fn decode_u256(buf: &mut &[u8]) -> Result<U256, PrimitiveError> {
    let bytes = decode_byte_string(buf)?;
    if bytes.len() > 32 {
        return Err(PrimitiveError::Rlp("U256 exceeds 32 bytes".into()));
    }
    Ok(U256::from_be_slice(&bytes))
}

fn decode_opt_address(buf: &mut &[u8]) -> Result<Option<Address>, PrimitiveError> {
    let bytes = decode_byte_string(buf)?;
    if bytes.is_empty() {
        Ok(None)
    } else if bytes.len() == 20 {
        Ok(Some(Address::from_slice(&bytes)))
    } else {
        Err(PrimitiveError::Rlp(format!(
            "Invalid address length: {}",
            bytes.len()
        )))
    }
}

fn decode_bytes(buf: &mut &[u8]) -> Result<Bytes, PrimitiveError> {
    let v = decode_byte_string(buf)?;
    Ok(Bytes::from(v))
}

fn skip_rlp_item(buf: &mut &[u8]) -> Result<Vec<u8>, PrimitiveError> {
    let start = *buf;
    let hdr = Header::decode(buf).map_err(|e| PrimitiveError::Rlp(e.to_string()))?;
    if buf.len() < hdr.payload_length {
        return Err(PrimitiveError::Rlp("Unexpected EOF skipping item".into()));
    }
    let total = (start.len() - buf.len()) + hdr.payload_length;
    buf.advance(hdr.payload_length);
    Ok(start[..total].to_vec())
}

fn encode_opt_addr(to: Option<Address>, out: &mut Vec<u8>) {
    match to {
        Some(addr) => addr.as_slice().encode(out),
        None => [][..].encode(out),
    }
}

fn encode_u256_rlp(val: U256, out: &mut Vec<u8>) {
    if val.is_zero() {
        [][..].encode(out);
    } else {
        let be = val.to_be_bytes::<32>();
        let first_nz = be.iter().position(|&b| b != 0).unwrap_or(32);
        be[first_nz..].encode(out);
    }
}

impl SignedTransaction {
    /// Decodes a raw Ethereum transaction (Legacy, EIP-155, EIP-2930, or EIP-1559)
    /// and cryptographically recovers the sender address via secp256k1 ecrecover.
    pub fn decode_raw(raw_bytes: &[u8]) -> Result<Self, PrimitiveError> {
        if raw_bytes.is_empty() {
            return Err(PrimitiveError::InvalidTx("Empty raw transaction".into()));
        }
        let hash = keccak256(raw_bytes);
        let first = raw_bytes[0];

        if first == 0x02 {
            // EIP-1559
            let mut slice = &raw_bytes[1..];
            let hdr = Header::decode(&mut slice).map_err(|e| PrimitiveError::Rlp(e.to_string()))?;
            if !hdr.list {
                return Err(PrimitiveError::Rlp(
                    "EIP-1559 payload must be an RLP list".into(),
                ));
            }
            let chain_id = decode_u64(&mut slice)?;
            let nonce = decode_u64(&mut slice)?;
            let max_priority_fee_per_gas = decode_u128(&mut slice)?;
            let max_fee_per_gas = decode_u128(&mut slice)?;
            let gas_limit = decode_u64(&mut slice)?;
            let to = decode_opt_address(&mut slice)?;
            let value = decode_u256(&mut slice)?;
            let data = decode_bytes(&mut slice)?;
            let access_list_raw = skip_rlp_item(&mut slice)?;
            let y_parity = decode_u64(&mut slice)?;
            let r = decode_u256(&mut slice)?;
            let s = decode_u256(&mut slice)?;

            // Reconstruct unsigned payload: 0x02 || rlp([chain_id, nonce, max_prio, max_fee, gas_limit, to, value, data, access_list])
            let mut inner = Vec::new();
            chain_id.encode(&mut inner);
            nonce.encode(&mut inner);
            max_priority_fee_per_gas.encode(&mut inner);
            max_fee_per_gas.encode(&mut inner);
            gas_limit.encode(&mut inner);
            encode_opt_addr(to, &mut inner);
            encode_u256_rlp(value, &mut inner);
            data.as_ref().encode(&mut inner);
            inner.extend_from_slice(&access_list_raw);

            let mut signing_payload = vec![0x02];
            Header {
                list: true,
                payload_length: inner.len(),
            }
            .encode(&mut signing_payload);
            signing_payload.extend_from_slice(&inner);

            let sighash = keccak256(&signing_payload);
            let sender = recover_address_from_prehash(
                &sighash,
                &r.to_be_bytes::<32>(),
                &s.to_be_bytes::<32>(),
                (y_parity & 1) as u8,
            )?;

            Ok(Self {
                hash,
                tx_type: 2,
                chain_id: Some(chain_id),
                nonce,
                gas_price: max_fee_per_gas,
                max_priority_fee_per_gas,
                gas_limit,
                to,
                value,
                data,
                sender,
                r,
                s,
                v: y_parity,
                raw: Bytes::copy_from_slice(raw_bytes),
            })
        } else if first == 0x01 {
            // EIP-2930
            let mut slice = &raw_bytes[1..];
            let hdr = Header::decode(&mut slice).map_err(|e| PrimitiveError::Rlp(e.to_string()))?;
            if !hdr.list {
                return Err(PrimitiveError::Rlp(
                    "EIP-2930 payload must be an RLP list".into(),
                ));
            }
            let chain_id = decode_u64(&mut slice)?;
            let nonce = decode_u64(&mut slice)?;
            let gas_price = decode_u128(&mut slice)?;
            let gas_limit = decode_u64(&mut slice)?;
            let to = decode_opt_address(&mut slice)?;
            let value = decode_u256(&mut slice)?;
            let data = decode_bytes(&mut slice)?;
            let access_list_raw = skip_rlp_item(&mut slice)?;
            let y_parity = decode_u64(&mut slice)?;
            let r = decode_u256(&mut slice)?;
            let s = decode_u256(&mut slice)?;

            let mut inner = Vec::new();
            chain_id.encode(&mut inner);
            nonce.encode(&mut inner);
            gas_price.encode(&mut inner);
            gas_limit.encode(&mut inner);
            encode_opt_addr(to, &mut inner);
            encode_u256_rlp(value, &mut inner);
            data.as_ref().encode(&mut inner);
            inner.extend_from_slice(&access_list_raw);

            let mut signing_payload = vec![0x01];
            Header {
                list: true,
                payload_length: inner.len(),
            }
            .encode(&mut signing_payload);
            signing_payload.extend_from_slice(&inner);

            let sighash = keccak256(&signing_payload);
            let sender = recover_address_from_prehash(
                &sighash,
                &r.to_be_bytes::<32>(),
                &s.to_be_bytes::<32>(),
                (y_parity & 1) as u8,
            )?;

            Ok(Self {
                hash,
                tx_type: 1,
                chain_id: Some(chain_id),
                nonce,
                gas_price,
                max_priority_fee_per_gas: gas_price,
                gas_limit,
                to,
                value,
                data,
                sender,
                r,
                s,
                v: y_parity,
                raw: Bytes::copy_from_slice(raw_bytes),
            })
        } else if first >= 0xc0 {
            // Legacy / EIP-155
            let mut slice = raw_bytes;
            let hdr = Header::decode(&mut slice).map_err(|e| PrimitiveError::Rlp(e.to_string()))?;
            if !hdr.list {
                return Err(PrimitiveError::Rlp("Legacy tx must be an RLP list".into()));
            }
            let nonce = decode_u64(&mut slice)?;
            let gas_price = decode_u128(&mut slice)?;
            let gas_limit = decode_u64(&mut slice)?;
            let to = decode_opt_address(&mut slice)?;
            let value = decode_u256(&mut slice)?;
            let data = decode_bytes(&mut slice)?;
            let v = decode_u64(&mut slice)?;
            let r = decode_u256(&mut slice)?;
            let s = decode_u256(&mut slice)?;

            let (chain_id, y_parity) = if v == 27 || v == 28 {
                (None, (v - 27) as u8)
            } else if v >= 35 {
                let cid = (v - 35) / 2;
                let yp = ((v - 35) % 2) as u8;
                (Some(cid), yp)
            } else {
                return Err(PrimitiveError::InvalidTx(format!(
                    "Unsupported legacy v={v}"
                )));
            };

            let mut inner = Vec::new();
            nonce.encode(&mut inner);
            gas_price.encode(&mut inner);
            gas_limit.encode(&mut inner);
            encode_opt_addr(to, &mut inner);
            encode_u256_rlp(value, &mut inner);
            data.as_ref().encode(&mut inner);
            if let Some(cid) = chain_id {
                cid.encode(&mut inner);
                0u8.encode(&mut inner);
                0u8.encode(&mut inner);
            }

            let mut signing_payload = Vec::new();
            Header {
                list: true,
                payload_length: inner.len(),
            }
            .encode(&mut signing_payload);
            signing_payload.extend_from_slice(&inner);

            let sighash = keccak256(&signing_payload);
            let sender = recover_address_from_prehash(
                &sighash,
                &r.to_be_bytes::<32>(),
                &s.to_be_bytes::<32>(),
                y_parity,
            )?;

            Ok(Self {
                hash,
                tx_type: 0,
                chain_id,
                nonce,
                gas_price,
                max_priority_fee_per_gas: gas_price,
                gas_limit,
                to,
                value,
                data,
                sender,
                r,
                s,
                v,
                raw: Bytes::copy_from_slice(raw_bytes),
            })
        } else {
            Err(PrimitiveError::InvalidTx(format!(
                "Unsupported tx envelope type: 0x{first:02x}"
            )))
        }
    }

    /// Signs and RLP-encodes an EIP-155 legacy transaction using a secp256k1 `SigningKey`.
    #[allow(clippy::too_many_arguments)]
    pub fn sign_eip155(
        sk: &SigningKey,
        chain_id: u64,
        nonce: u64,
        gas_price: u128,
        gas_limit: u64,
        to: Option<Address>,
        value: U256,
        data: Bytes,
    ) -> Result<Self, PrimitiveError> {
        let mut inner = Vec::new();
        nonce.encode(&mut inner);
        gas_price.encode(&mut inner);
        gas_limit.encode(&mut inner);
        encode_opt_addr(to, &mut inner);
        encode_u256_rlp(value, &mut inner);
        data.as_ref().encode(&mut inner);
        chain_id.encode(&mut inner);
        0u8.encode(&mut inner);
        0u8.encode(&mut inner);

        let mut signing_payload = Vec::new();
        Header {
            list: true,
            payload_length: inner.len(),
        }
        .encode(&mut signing_payload);
        signing_payload.extend_from_slice(&inner);

        let sighash = keccak256(&signing_payload);
        let (r_bytes, s_bytes, y_parity) = sign_digest(sk, &sighash)?;
        let v = chain_id * 2 + 35 + u64::from(y_parity);
        let r_u256 = U256::from_be_bytes(r_bytes);
        let s_u256 = U256::from_be_bytes(s_bytes);

        let mut signed_inner = Vec::new();
        nonce.encode(&mut signed_inner);
        gas_price.encode(&mut signed_inner);
        gas_limit.encode(&mut signed_inner);
        encode_opt_addr(to, &mut signed_inner);
        encode_u256_rlp(value, &mut signed_inner);
        data.as_ref().encode(&mut signed_inner);
        v.encode(&mut signed_inner);
        encode_u256_rlp(r_u256, &mut signed_inner);
        encode_u256_rlp(s_u256, &mut signed_inner);

        let mut raw = Vec::new();
        Header {
            list: true,
            payload_length: signed_inner.len(),
        }
        .encode(&mut raw);
        raw.extend_from_slice(&signed_inner);

        Self::decode_raw(&raw)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredLog {
    pub address: Address,
    pub topics: Vec<B256>,
    pub data: Bytes,
    pub block_number: u64,
    pub block_hash: B256,
    pub transaction_hash: B256,
    pub transaction_index: u64,
    pub log_index: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransactionReceipt {
    pub transaction_hash: B256,
    pub transaction_index: u64,
    pub block_hash: B256,
    pub block_number: u64,
    pub from: Address,
    pub to: Option<Address>,
    pub contract_address: Option<Address>,
    pub cumulative_gas_used: u64,
    pub gas_used: u64,
    pub effective_gas_price: u128,
    pub status: u8,
    pub logs: Vec<StoredLog>,
    pub tx_type: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlockHeader {
    pub number: u64,
    pub parent_hash: B256,
    pub timestamp: u64,
    pub chain_id: u64,
    pub proposer: Address,
    pub gas_limit: u64,
    pub gas_used: u64,
    pub base_fee_per_gas: u128,
    pub transactions_root: B256,
    pub receipts_root: B256,
    pub state_root: B256,
}

impl BlockHeader {
    pub fn compute_hash(&self) -> B256 {
        let encoded = serde_json::to_vec(self).unwrap_or_default();
        keccak256(&encoded)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Block {
    pub hash: B256,
    pub header: BlockHeader,
    pub transactions: Vec<SignedTransaction>,
    pub finalized: bool,
}

impl Block {
    pub fn new(header: BlockHeader, transactions: Vec<SignedTransaction>, finalized: bool) -> Self {
        let hash = header.compute_hash();
        Self {
            hash,
            header,
            transactions,
            finalized,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GenesisAccount {
    pub address: Address,
    pub balance_wei: U256,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GenesisConfig {
    pub chain_id: u64,
    pub chain_name: String,
    pub native_symbol: String,
    pub block_gas_limit: u64,
    pub base_fee_per_gas: u128,
    pub accounts: Vec<GenesisAccount>,
}

impl GenesisConfig {
    /// Deterministic development genesis with 5 prefunded test accounts (100,000 native coins each).
    /// Private keys match the standard local test accounts #0..#4 for frictionless wallet/Foundry/ethers testing.
    pub fn default_dev(
        chain_id: u64,
        chain_name: impl Into<String>,
        native_symbol: impl Into<String>,
    ) -> Self {
        let prefunded_addrs = [
            "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266", // Account #0 (Deployer / Validator 0)
            "0x70997970C51812dc3A010C7d01b50e0d17dc79C8", // Account #1 (Validator 1 / Relayer)
            "0x3C44CdDdB6a900fa2b585dd299e03d12FA4293BC", // Account #2 (Validator 2)
            "0x90F79bf6EB2c4f870365E785982E1f101E93b906", // Account #3 (LP / Market Maker)
            "0x15d34AAf54267DB7D7c367839AAf71A00a2C6A65", // Account #4 (End User)
        ];
        let hundred_k = U256::from(100_000u64) * U256::from(1_000_000_000_000_000_000u128);
        let accounts = prefunded_addrs
            .iter()
            .map(|a| GenesisAccount {
                address: a.parse().expect("valid genesis address"),
                balance_wei: hundred_k,
            })
            .collect();

        Self {
            chain_id,
            chain_name: chain_name.into(),
            native_symbol: native_symbol.into(),
            block_gas_limit: 30_000_000,
            base_fee_per_gas: 1_000_000_000, // 1 gwei
            accounts,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_eip155_sign_and_recover() {
        // Well-known test key #0
        let sk_bytes =
            hex::decode("ac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80")
                .unwrap();
        let sk = SigningKey::from_slice(&sk_bytes).unwrap();
        let expected_sender: Address = "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266"
            .parse()
            .unwrap();
        assert_eq!(address_from_signing_key(&sk), expected_sender);

        let to: Address = "0x70997970C51812dc3A010C7d01b50e0d17dc79C8"
            .parse()
            .unwrap();
        let tx = SignedTransaction::sign_eip155(
            &sk,
            999001,
            0,
            1_000_000_000,
            21_000,
            Some(to),
            U256::from(1_000_000_000_000_000_000u128),
            Bytes::new(),
        )
        .unwrap();

        assert_eq!(tx.sender, expected_sender);
        assert_eq!(tx.chain_id, Some(999001));
        assert_eq!(tx.to, Some(to));
        assert_eq!(tx.nonce, 0);

        let decoded = SignedTransaction::decode_raw(&tx.raw).unwrap();
        assert_eq!(decoded.sender, expected_sender);
        assert_eq!(decoded.hash, tx.hash);
    }
}
