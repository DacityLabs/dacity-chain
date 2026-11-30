use dacity_primitives::{
    address_from_signing_key, keccak256, recover_address_from_prehash, sign_digest,
};
use k256::ecdsa::SigningKey;
use rand::seq::SliceRandom;
use revm::primitives::{Address, B256};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ConsensusError {
    #[error("Invalid consensus parameters: {0}")]
    InvalidConfig(String),
    #[error("Quorum threshold not reached: got {got}, required {required}")]
    QuorumNotMet { got: u64, required: u64 },
    #[error("Unknown validator: {0}")]
    UnknownValidator(Address),
    #[error("Signature verification failed: {0}")]
    BadSignature(String),
}

/// Parameters governing Snowman probabilistic fast-finality consensus.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnowmanConfig {
    /// Sample size `k`: number of peer validators queried per poll round.
    pub k: usize,
    /// Quorum threshold `alpha`: minimum votes in a sample to accept a poll round (`k/2 < alpha <= k`).
    pub alpha: usize,
    /// Confidence threshold `beta`: consecutive successful polls required to irreversibly finalize a block.
    pub beta: u32,
}

impl Default for SnowmanConfig {
    fn default() -> Self {
        Self {
            k: 5,
            alpha: 4,
            beta: 8,
        }
    }
}

impl SnowmanConfig {
    pub fn validate(&self) -> Result<(), ConsensusError> {
        if self.k == 0 || self.alpha == 0 || self.alpha > self.k || self.beta == 0 {
            return Err(ConsensusError::InvalidConfig(format!(
                "require 0 < alpha <= k and beta > 0 (got k={}, alpha={}, beta={})",
                self.k, self.alpha, self.beta
            )));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValidatorInfo {
    pub id: String,
    pub address: Address,
    pub stake: u64,
    pub p2p_url: Option<String>,
}

/// Cryptographic validator attestation signed with secp256k1 over `(chain_id, height, block_hash)`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlockAttestation {
    pub chain_id: u64,
    pub height: u64,
    pub block_hash: B256,
    pub validator: Address,
    pub r: [u8; 32],
    pub s: [u8; 32],
    pub y_parity: u8,
}

impl BlockAttestation {
    pub fn digest(chain_id: u64, height: u64, block_hash: B256) -> B256 {
        let mut buf = Vec::with_capacity(8 + 8 + 32 + 16);
        buf.extend_from_slice(b"DACITY_SNOWMAN_V1");
        buf.extend_from_slice(&chain_id.to_be_bytes());
        buf.extend_from_slice(&height.to_be_bytes());
        buf.extend_from_slice(block_hash.as_slice());
        keccak256(&buf)
    }

    pub fn sign(
        sk: &SigningKey,
        chain_id: u64,
        height: u64,
        block_hash: B256,
    ) -> Result<Self, ConsensusError> {
        let digest = Self::digest(chain_id, height, block_hash);
        let (r, s, y_parity) =
            sign_digest(sk, &digest).map_err(|e| ConsensusError::BadSignature(e.to_string()))?;
        Ok(Self {
            chain_id,
            height,
            block_hash,
            validator: address_from_signing_key(sk),
            r,
            s,
            y_parity,
        })
    }

    pub fn verify(&self) -> Result<(), ConsensusError> {
        let digest = Self::digest(self.chain_id, self.height, self.block_hash);
        let recovered = recover_address_from_prehash(&digest, &self.r, &self.s, self.y_parity)
            .map_err(|e| ConsensusError::BadSignature(e.to_string()))?;
        if recovered != self.validator {
            return Err(ConsensusError::BadSignature(format!(
                "recovered {recovered} != claimed {}",
                self.validator
            )));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PollOutcome {
    /// No candidate met quorum `alpha` in this sample; streak reset.
    NoQuorum,
    /// Candidate reached `alpha`; confidence updated but not yet finalized.
    Progressed {
        preferred: B256,
        consecutive: u32,
        target_beta: u32,
    },
    /// Candidate reached `beta` consecutive quorum polls — irreversibly finalized!
    Finalized { block_hash: B256, height: u64 },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConsensusStatus {
    pub algorithm: String,
    pub k: usize,
    pub alpha: usize,
    pub beta: u32,
    pub current_height: u64,
    pub finalized_height: u64,
    pub finalized_hash: B256,
    pub preferred_hash: Option<B256>,
    pub consecutive_successes: u32,
    pub total_polls: u64,
    pub validator_count: usize,
}

/// Snowman linear-chain probabilistic fast-finality state machine.
pub struct SnowmanEngine {
    pub config: SnowmanConfig,
    pub validators: Vec<ValidatorInfo>,
    pub current_height: u64,
    pub finalized_height: u64,
    pub finalized_hash: B256,
    counts: HashMap<B256, u32>,
    preferred: Option<B256>,
    last_vote: Option<B256>,
    consecutive: u32,
    total_polls: u64,
}

impl SnowmanEngine {
    pub fn new(
        config: SnowmanConfig,
        validators: Vec<ValidatorInfo>,
        genesis_hash: B256,
    ) -> Result<Self, ConsensusError> {
        config.validate()?;
        Ok(Self {
            config,
            validators,
            current_height: 0,
            finalized_height: 0,
            finalized_hash: genesis_hash,
            counts: HashMap::new(),
            preferred: None,
            last_vote: None,
            consecutive: 0,
            total_polls: 0,
        })
    }

    /// Starts consensus for the next block height with an initial proposed candidate.
    pub fn start_height(&mut self, height: u64, initial_candidate: B256) {
        self.current_height = height;
        self.counts.clear();
        self.counts.insert(initial_candidate, 0);
        self.preferred = Some(initial_candidate);
        self.last_vote = None;
        self.consecutive = 0;
    }

    /// Samples up to `k` random peer validators for a Snowman poll round.
    pub fn sample_peers(&self, self_id: &str) -> Vec<ValidatorInfo> {
        let mut peers: Vec<ValidatorInfo> = self
            .validators
            .iter()
            .filter(|v| v.id != self_id)
            .cloned()
            .collect();
        let mut rng = rand::thread_rng();
        peers.shuffle(&mut rng);
        peers.truncate(self.config.k);
        peers
    }

    /// Records the vote tally from one sampled poll round (`votes: Map<block_hash, count>`).
    /// Applies the canonical Snowball/Snowman confidence & finality transition.
    pub fn record_poll(&mut self, votes: &HashMap<B256, usize>) -> PollOutcome {
        self.total_polls += 1;

        // Find any candidate reaching quorum alpha
        let winner = votes
            .iter()
            .find(|(_, &count)| count >= self.config.alpha)
            .map(|(&hash, _)| hash);

        let Some(candidate) = winner else {
            self.consecutive = 0;
            self.last_vote = None;
            return PollOutcome::NoQuorum;
        };

        let entry = self.counts.entry(candidate).or_insert(0);
        *entry += 1;
        let cand_count = *entry;

        let pref_count = self
            .preferred
            .and_then(|p| self.counts.get(&p).copied())
            .unwrap_or(0);
        if self.preferred.is_none() || cand_count > pref_count {
            self.preferred = Some(candidate);
        }

        if self.last_vote == Some(candidate) {
            self.consecutive += 1;
        } else {
            self.last_vote = Some(candidate);
            self.consecutive = 1;
        }

        if self.consecutive >= self.config.beta {
            self.finalized_height = self.current_height;
            self.finalized_hash = candidate;
            return PollOutcome::Finalized {
                block_hash: candidate,
                height: self.current_height,
            };
        }

        PollOutcome::Progressed {
            preferred: self.preferred.unwrap_or(candidate),
            consecutive: self.consecutive,
            target_beta: self.config.beta,
        }
    }

    /// Verifies that a set of distinct validator attestations meets >= 2/3 stake weight.
    pub fn verify_quorum_certificate(
        &self,
        height: u64,
        block_hash: B256,
        attestations: &[BlockAttestation],
    ) -> Result<u64, ConsensusError> {
        let total_stake: u64 = self.validators.iter().map(|v| v.stake).sum();
        let required = (total_stake * 2) / 3 + 1;

        let validator_map: HashMap<Address, u64> = self
            .validators
            .iter()
            .map(|v| (v.address, v.stake))
            .collect();

        let mut seen = HashSet::new();
        let mut signed_stake = 0u64;

        for att in attestations {
            if att.height != height || att.block_hash != block_hash {
                continue;
            }
            if !seen.insert(att.validator) {
                continue;
            }
            let stake = *validator_map
                .get(&att.validator)
                .ok_or(ConsensusError::UnknownValidator(att.validator))?;
            att.verify()?;
            signed_stake += stake;
        }

        if signed_stake < required {
            return Err(ConsensusError::QuorumNotMet {
                got: signed_stake,
                required,
            });
        }

        Ok(signed_stake)
    }

    pub fn status(&self) -> ConsensusStatus {
        ConsensusStatus {
            algorithm: "Snowman Fast-Finality".to_string(),
            k: self.config.k,
            alpha: self.config.alpha,
            beta: self.config.beta,
            current_height: self.current_height,
            finalized_height: self.finalized_height,
            finalized_hash: self.finalized_hash,
            preferred_hash: self.preferred,
            consecutive_successes: self.consecutive,
            total_polls: self.total_polls,
            validator_count: self.validators.len(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_validators() -> (Vec<SigningKey>, Vec<ValidatorInfo>) {
        let keys_hex = [
            "ac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80",
            "59c6995e998f97a5a0044966f0945389dc9e86dae88c7a8412f4603b6b78690d",
            "5de4111afa1a4b94908f83103eb1f1706367c2e68ca870fc3fb9a804cdab365a",
        ];
        let sks: Vec<SigningKey> = keys_hex
            .iter()
            .map(|h| SigningKey::from_slice(&hex::decode(h).unwrap()).unwrap())
            .collect();
        let vals = sks
            .iter()
            .enumerate()
            .map(|(i, sk)| ValidatorInfo {
                id: format!("val-{i}"),
                address: address_from_signing_key(sk),
                stake: 100,
                p2p_url: None,
            })
            .collect();
        (sks, vals)
    }

    #[test]
    fn snowman_finalizes_after_beta_quorum_polls() {
        let (_, vals) = test_validators();
        let cfg = SnowmanConfig {
            k: 3,
            alpha: 2,
            beta: 4,
        };
        let mut engine = SnowmanEngine::new(cfg, vals, B256::ZERO).unwrap();
        let block_a = keccak256(b"block-1-a");
        engine.start_height(1, block_a);

        let mut poll = HashMap::new();
        poll.insert(block_a, 3);

        for i in 1..=3 {
            assert_eq!(
                engine.record_poll(&poll),
                PollOutcome::Progressed {
                    preferred: block_a,
                    consecutive: i,
                    target_beta: 4
                }
            );
        }
        assert_eq!(
            engine.record_poll(&poll),
            PollOutcome::Finalized {
                block_hash: block_a,
                height: 1
            }
        );
        assert_eq!(engine.finalized_height, 1);
        assert_eq!(engine.finalized_hash, block_a);
    }

    #[test]
    fn snowman_resolves_conflicting_fork_and_resets_on_no_quorum() {
        let (_, vals) = test_validators();
        let cfg = SnowmanConfig {
            k: 5,
            alpha: 4,
            beta: 3,
        };
        let mut engine = SnowmanEngine::new(cfg, vals, B256::ZERO).unwrap();
        let fork_a = keccak256(b"fork-a");
        let fork_b = keccak256(b"fork-b");
        engine.start_height(2, fork_a);

        // 1 poll for fork_a
        let mut p_a = HashMap::new();
        p_a.insert(fork_a, 4);
        assert!(matches!(
            engine.record_poll(&p_a),
            PollOutcome::Progressed { consecutive: 1, .. }
        ));

        // Split vote (no quorum) resets streak
        let mut split = HashMap::new();
        split.insert(fork_a, 3);
        split.insert(fork_b, 2);
        assert_eq!(engine.record_poll(&split), PollOutcome::NoQuorum);

        // Network converges on fork_b
        let mut p_b = HashMap::new();
        p_b.insert(fork_b, 5);
        assert!(matches!(
            engine.record_poll(&p_b),
            PollOutcome::Progressed { consecutive: 1, .. }
        ));
        assert!(matches!(
            engine.record_poll(&p_b),
            PollOutcome::Progressed { consecutive: 2, .. }
        ));
        assert_eq!(
            engine.record_poll(&p_b),
            PollOutcome::Finalized {
                block_hash: fork_b,
                height: 2
            }
        );
    }

    #[test]
    fn quorum_certificate_verifies_two_thirds_stake() {
        let (sks, vals) = test_validators();
        let engine = SnowmanEngine::new(SnowmanConfig::default(), vals, B256::ZERO).unwrap();
        let block_hash = keccak256(b"block-42");

        // 2 of 3 validators (200 / 300 < 201 -> fails; wait: 2*300/3 + 1 = 201, so 3 of 3 for equal 100 weights, or check 1 fails)
        let att0 = BlockAttestation::sign(&sks[0], 999001, 42, block_hash).unwrap();
        let att1 = BlockAttestation::sign(&sks[1], 999001, 42, block_hash).unwrap();
        let att2 = BlockAttestation::sign(&sks[2], 999001, 42, block_hash).unwrap();

        assert!(engine
            .verify_quorum_certificate(42, block_hash, std::slice::from_ref(&att0))
            .is_err());
        let stake = engine
            .verify_quorum_certificate(42, block_hash, &[att0, att1, att2])
            .unwrap();
        assert_eq!(stake, 300);
    }
}
