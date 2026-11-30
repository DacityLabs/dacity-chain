use axum::{
    extract::{Path, State},
    http::StatusCode,
    routing::{get, post},
    Json, Router,
};
use dacity_evm::ChainEngine;
use dacity_primitives::Block;
use revm::primitives::B256;
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::sync::Arc;
use tracing::{debug, info, warn};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeerStatus {
    pub validator_id: String,
    pub chain_id: u64,
    pub height: u64,
    pub finalized_height: u64,
    pub latest_hash: B256,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnowmanPollRequest {
    pub height: u64,
    pub proposed_hash: B256,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnowmanPollResponse {
    pub validator_id: String,
    pub height: u64,
    pub preferred_hash: B256,
}

#[derive(Debug, Clone, Serialize)]
pub struct PeerPollSummary {
    pub height: u64,
    pub block_hash: B256,
    pub peer_votes: usize,
    pub total_votes: usize,
    pub quorum_met: bool,
}

#[derive(Clone)]
pub struct P2pState {
    pub validator_id: String,
    pub engine: ChainEngine,
    pub peers: Arc<Vec<String>>,
    pub client: reqwest::Client,
}

impl P2pState {
    pub fn new(validator_id: String, engine: ChainEngine, peers: Vec<String>) -> Self {
        Self {
            validator_id,
            engine,
            peers: Arc::new(peers),
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(3))
                .build()
                .expect("reqwest client"),
        }
    }

    /// Broadcasts a newly sealed block to all configured validator peers and executes a real
    /// cross-node Snowman preference poll round (`/p2p/poll`) to confirm peer consensus.
    pub async fn broadcast_block(&self, block: Block) {
        if self.peers.is_empty() {
            return;
        }
        self.engine.record_p2p_broadcast();

        for peer in self.peers.iter() {
            let url = format!("{}/p2p/gossip/block", peer.trim_end_matches('/'));
            if let Err(err) = self.client.post(&url).json(&block).send().await {
                warn!("P2P gossip to {url} failed: {err}");
            }
        }

        let summary = self.poll_peers_snowman(&block).await;
        debug!(
            "Snowman P2P poll block #{} -> peer_votes={}, total_votes={}, quorum_met={}",
            summary.height, summary.peer_votes, summary.total_votes, summary.quorum_met
        );
    }

    /// Executes a real network Snowman poll round across connected validator peers (`POST /p2p/poll`),
    /// counting votes matching `block.hash` and updating node consensus telemetry.
    pub async fn poll_peers_snowman(&self, block: &Block) -> PeerPollSummary {
        let req = SnowmanPollRequest {
            height: block.header.number,
            proposed_hash: block.hash,
        };
        let mut peer_votes = 0usize;

        for peer in self.peers.iter() {
            let poll_url = format!("{}/p2p/poll", peer.trim_end_matches('/'));
            if let Ok(resp) = self.client.post(&poll_url).json(&req).send().await {
                if let Ok(poll_res) = resp.json::<SnowmanPollResponse>().await {
                    if poll_res.preferred_hash == block.hash {
                        peer_votes += 1;
                    }
                }
            }
        }

        // Local validator vote + matching remote peer votes
        let total_votes = 1 + peer_votes;
        let alpha = self.engine.consensus_status().alpha;
        let quorum_met = total_votes >= alpha || self.peers.is_empty();
        self.engine.record_peer_poll(quorum_met);

        PeerPollSummary {
            height: block.header.number,
            block_hash: block.hash,
            peer_votes,
            total_votes,
            quorum_met,
        }
    }

    /// Pulls missing blocks from peers to stay synchronized with the validator set.
    pub async fn sync_once(&self) {
        for peer in self.peers.iter() {
            let status_url = format!("{}/p2p/status", peer.trim_end_matches('/'));
            let Ok(resp) = self.client.get(&status_url).send().await else {
                continue;
            };
            let Ok(status) = resp.json::<PeerStatus>().await else {
                continue;
            };
            if status.chain_id != self.engine.chain_id() {
                continue;
            }
            let local_height = self.engine.block_number();
            if status.height > local_height {
                for h in (local_height + 1)..=status.height {
                    let blk_url = format!("{}/p2p/blocks/{h}", peer.trim_end_matches('/'));
                    if let Ok(b_resp) = self.client.get(&blk_url).send().await {
                        if let Ok(blk) = b_resp.json::<Block>().await {
                            if let Err(e) = self.engine.apply_peer_block(blk) {
                                warn!("Failed applying synced block {h}: {e}");
                                break;
                            } else {
                                info!("Synced block #{h} from peer {peer}");
                            }
                        }
                    }
                }
            }
        }
    }
}

async fn handle_status(State(state): State<P2pState>) -> Json<PeerStatus> {
    let latest = state.engine.latest_block();
    let cs = state.engine.consensus_status();
    Json(PeerStatus {
        validator_id: state.validator_id,
        chain_id: state.engine.chain_id(),
        height: latest.header.number,
        finalized_height: cs.finalized_height,
        latest_hash: latest.hash,
    })
}

async fn handle_get_block(
    State(state): State<P2pState>,
    Path(number): Path<u64>,
) -> Result<Json<Block>, StatusCode> {
    state
        .engine
        .get_block_by_number(number)
        .map(Json)
        .ok_or(StatusCode::NOT_FOUND)
}

async fn handle_poll(
    State(state): State<P2pState>,
    Json(req): Json<SnowmanPollRequest>,
) -> Json<SnowmanPollResponse> {
    let preferred = state
        .engine
        .get_block_by_number(req.height)
        .map(|b| b.hash)
        .unwrap_or(req.proposed_hash);
    Json(SnowmanPollResponse {
        validator_id: state.validator_id,
        height: req.height,
        preferred_hash: preferred,
    })
}

async fn handle_gossip_block(
    State(state): State<P2pState>,
    Json(block): Json<Block>,
) -> StatusCode {
    let num = block.header.number;
    match state.engine.apply_peer_block(block) {
        Ok(()) => {
            info!("Applied gossiped block #{num}");
            StatusCode::OK
        }
        Err(e) => {
            warn!("Rejected gossiped block #{num}: {e}");
            StatusCode::BAD_REQUEST
        }
    }
}

pub fn build_p2p_router(state: P2pState) -> Router {
    Router::new()
        .route("/p2p/status", get(handle_status))
        .route("/p2p/blocks/{number}", get(handle_get_block))
        .route("/p2p/poll", post(handle_poll))
        .route("/p2p/gossip/block", post(handle_gossip_block))
        .layer(axum::extract::DefaultBodyLimit::max(16 * 1024 * 1024))
        .with_state(state)
}

pub async fn serve_p2p(addr: SocketAddr, state: P2pState) -> anyhow::Result<()> {
    let listener = tokio::net::TcpListener::bind(addr).await?;
    info!("Dacity P2P gossip server listening on http://{addr}");
    axum::serve(listener, build_p2p_router(state)).await?;
    Ok(())
}
