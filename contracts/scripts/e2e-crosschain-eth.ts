import assert from 'node:assert/strict';
import { spawn, type ChildProcess } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { ethers } from 'ethers';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const ROOT_DIR = path.resolve(__dirname, '../..');
const ARTIFACTS_DIR = path.resolve(__dirname, '../artifacts');

const ETH_RPC = 'http://127.0.0.1:18545';
const DACITY_RPC_0 = 'http://127.0.0.1:19650';
const DACITY_RPC_1 = 'http://127.0.0.1:19652';

const ETH_CHAIN_ID = 31337;
const DACITY_CHAIN_ID = 999001;

// Standard local devnet test private keys matching dacity-primitives genesis accounts #0..#4
const KEYS = {
  deployer: '0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80',
  validator1: '0x59c6995e998f97a5a0044966f0945389dc9e86dae88c7a8412f4603b6b78690d',
  validator2: '0x5de4111afa1a4b94908f83103eb1f1706367c2e68ca870fc3fb9a804cdab365a',
  lp: '0x7c852118294e51e653712a81e05800f419141751be58f605c371e15141b007a6',
  user: '0x47e179ec197488593b187f80a00eb0da91f1b9d0b13f8733639f19c30a34926a',
};

function loadArtifact(name: string) {
  return JSON.parse(fs.readFileSync(path.join(ARTIFACTS_DIR, `${name}.json`), 'utf8')) as {
    abi: ethers.InterfaceAbi;
    bytecode: string;
  };
}

async function waitForRpc(url: string, label: string) {
  for (let i = 0; i < 60; i++) {
    try {
      const resp = await fetch(url, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'eth_chainId', params: [] }),
      });
      if (resp.ok) {
        const data = (await resp.json()) as { result?: string };
        if (data.result) {
          console.log(`[READY] ${label} (${url}) -> chainId=${parseInt(data.result, 16)}`);
          return;
        }
      }
    } catch {
      // retry
    }
    await new Promise((r) => setTimeout(r, 250));
  }
  throw new Error(`Timed out waiting for ${label} at ${url}`);
}

async function waitUntil(fn: () => Promise<boolean>, label: string, timeoutMs = 15_000) {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    if (await fn()) return;
    await new Promise((r) => setTimeout(r, 250));
  }
  throw new Error(`Timed out waiting for condition: ${label}`);
}

async function main() {
  const nodeBin = path.join(ROOT_DIR, 'target/debug/dacity-node');
  const relayerBin = path.join(ROOT_DIR, 'target/debug/dacity-relayer');
  if (!fs.existsSync(nodeBin) || !fs.existsSync(relayerBin)) {
    throw new Error('Rust binaries missing. Run `cargo build --workspace` first.');
  }

  const children: ChildProcess[] = [];
  const spawnLogged = (name: string, bin: string, args: string[]) => {
    const child = spawn(bin, args, { stdio: ['ignore', 'pipe', 'pipe'] });
    child.stderr?.on('data', (chunk) => {
      const text = chunk.toString().trim();
      if (text) console.log(`  [${name}] ${text}`);
    });
    children.push(child);
    return child;
  };

  const tmpBase = fs.mkdtempSync(path.join(os.tmpdir(), 'dacity-e2e-'));
  const v0DataDir = path.join(tmpBase, 'validator-0');
  const relayerDbPath = path.join(tmpBase, 'relayer.db');

  try {
    console.log('=== 1. Starting Multi-Chain Local Testnet (3 Rust L1 Nodes + SQLite WAL) ===');
    // Chain A: Simulated Ethereum L1 (chainId 31337)
    spawnLogged('eth-l1', nodeBin, [
      '--chain-id', String(ETH_CHAIN_ID),
      '--chain-name', 'Ethereum Local',
      '--symbol', 'ETH',
      '--validator-id', 'eth-val-0',
      '--rpc-addr', '127.0.0.1:18545',
      '--p2p-addr', '127.0.0.1:18546',
    ]);

    // Chain B: Dacity Chain Validator 0 (chainId 999001) backed by SQLite WAL persistence
    let v0Proc = spawnLogged('dacity-v0', nodeBin, [
      '--chain-id', String(DACITY_CHAIN_ID),
      '--chain-name', 'Dacity Chain',
      '--symbol', 'DCTY',
      '--validator-id', 'validator-0',
      '--data-dir', v0DataDir,
      '--rpc-addr', '127.0.0.1:19650',
      '--p2p-addr', '127.0.0.1:19651',
      '--peers', 'http://127.0.0.1:19653',
    ]);

    // Chain B: Dacity Chain Validator 1 (P2P replica syncing from validator-0)
    spawnLogged('dacity-v1', nodeBin, [
      '--chain-id', String(DACITY_CHAIN_ID),
      '--chain-name', 'Dacity Chain',
      '--symbol', 'DCTY',
      '--validator-id', 'validator-1',
      '--rpc-addr', '127.0.0.1:19652',
      '--p2p-addr', '127.0.0.1:19653',
      '--peers', 'http://127.0.0.1:19651',
    ]);

    await Promise.all([
      waitForRpc(ETH_RPC, 'Simulated Ethereum'),
      waitForRpc(DACITY_RPC_0, 'Dacity Chain Validator-0'),
      waitForRpc(DACITY_RPC_1, 'Dacity Chain Validator-1'),
    ]);

    const ethProvider = new ethers.JsonRpcProvider(ETH_RPC, ETH_CHAIN_ID, {
      staticNetwork: true,
      cacheTimeout: -1,
    });
    const dacityProvider = new ethers.JsonRpcProvider(DACITY_RPC_0, DACITY_CHAIN_ID, {
      staticNetwork: true,
      cacheTimeout: -1,
    });
    const dacityPeerProvider = new ethers.JsonRpcProvider(DACITY_RPC_1, DACITY_CHAIN_ID, {
      staticNetwork: true,
      cacheTimeout: -1,
    });

    const ethDeployer = new ethers.Wallet(KEYS.deployer, ethProvider);
    const dacityDeployer = new ethers.Wallet(KEYS.deployer, dacityProvider);
    const ethUser = new ethers.Wallet(KEYS.user, ethProvider);
    const dacityUser = new ethers.Wallet(KEYS.user, dacityProvider);
    const ethLp = new ethers.Wallet(KEYS.lp, ethProvider);
    const dacityLp = new ethers.Wallet(KEYS.lp, dacityProvider);

    const validators = [
      new ethers.Wallet(KEYS.deployer).address,
      new ethers.Wallet(KEYS.validator1).address,
      new ethers.Wallet(KEYS.validator2).address,
    ];
    const THRESHOLD = 2;

    console.log('\n=== 2. Deploying Cross-Chain Bridge, AMM & Staking Contracts ===');
    const vaultArt = loadArtifact('EthereumBridgeVault');
    const bridgeArt = loadArtifact('DacityBridge');
    const wethArt = loadArtifact('WrappedETH');
    const ammArt = loadArtifact('DacityAMM');
    const stakingArt = loadArtifact('ValidatorStaking');

    const vaultFactory = new ethers.ContractFactory(vaultArt.abi, vaultArt.bytecode, ethDeployer);
    const ethVault = await vaultFactory.deploy(validators, THRESHOLD);
    await ethVault.waitForDeployment();
    const ethVaultAddr = await ethVault.getAddress();
    console.log(`  [Ethereum] EthereumBridgeVault deployed at ${ethVaultAddr}`);

    const bridgeFactory = new ethers.ContractFactory(bridgeArt.abi, bridgeArt.bytecode, dacityDeployer);
    const dacityBridge = await bridgeFactory.deploy(validators, THRESHOLD);
    await dacityBridge.waitForDeployment();
    const dacityBridgeAddr = await dacityBridge.getAddress();
    const wethAddr = (await (dacityBridge as ethers.Contract).weth()) as string;
    console.log(`  [Dacity]   DacityBridge deployed at ${dacityBridgeAddr} (wETH=${wethAddr})`);

    const ammFactory = new ethers.ContractFactory(ammArt.abi, ammArt.bytecode, dacityDeployer);
    const dacityAmm = await ammFactory.deploy(dacityBridgeAddr);
    await dacityAmm.waitForDeployment();
    const dacityAmmAddr = await dacityAmm.getAddress();
    console.log(`  [Dacity]   DacityAMM deployed at ${dacityAmmAddr}`);

    const stakingFactory = new ethers.ContractFactory(stakingArt.abi, stakingArt.bytecode, dacityDeployer);
    const staking = await stakingFactory.deploy(ethers.parseEther('1000'));
    await staking.waitForDeployment();
    console.log(`  [Dacity]   ValidatorStaking deployed at ${await staking.getAddress()}`);

    // Register validator stake on-chain
    const stakeTx = await (staking as ethers.Contract).registerValidator('validator-0', {
      value: ethers.parseEther('5000'),
    });
    await stakeTx.wait();
    assert.equal(await (staking as ethers.Contract).validatorCount(), 1n);

    console.log('\n=== 3. Starting Rust Cross-Chain Relayer (2-of-3 Quorum + SQLite State + Chunked Scan) ===');
    let relayerProc = spawnLogged('relayer', relayerBin, [
      '--eth-rpc', ETH_RPC,
      '--eth-chain-id', String(ETH_CHAIN_ID),
      '--eth-vault', ethVaultAddr,
      '--dacity-rpc', DACITY_RPC_0,
      '--dacity-chain-id', String(DACITY_CHAIN_ID),
      '--dacity-bridge', dacityBridgeAddr,
      '--state-db', relayerDbPath,
      '--max-log-range', '2',
      '--validator-keys', `${KEYS.deployer.slice(2)},${KEYS.validator1.slice(2)}`,
      '--relayer-key', KEYS.validator2.slice(2),
      '--poll-ms', '200',
    ]);

    const wethContract = new ethers.Contract(wethAddr, wethArt.abi, dacityProvider);

    console.log('\n=== 4. Test A: Lock 10.0 ETH on Ethereum -> Auto-Mint 10.0 wETH on Dacity Chain ===');
    const vaultAsLp = new ethers.Contract(ethVaultAddr, vaultArt.abi, ethLp);
    const lockTx = await vaultAsLp.lock(dacityLp.address, DACITY_CHAIN_ID, {
      value: ethers.parseEther('10'),
    });
    const lockReceipt = await lockTx.wait();
    const depositId = lockReceipt!.logs[0].topics[1];

    await waitUntil(async () => {
      const bal = (await wethContract.balanceOf(dacityLp.address)) as bigint;
      return bal === ethers.parseEther('10');
    }, 'LP wETH mint on Dacity Chain');
    console.log('  [PASS] LP received exact 10.0 wETH on Dacity Chain via Rust Relayer!');

    console.log('\n=== 5. Test B: Seed DacityAMM Pool (50,000 DCTY + 5.0 wETH) ===');
    const wethAsLp = new ethers.Contract(wethAddr, wethArt.abi, dacityLp);
    const ammAsLp = new ethers.Contract(dacityAmmAddr, ammArt.abi, dacityLp);
    await (await wethAsLp.approve(dacityAmmAddr, ethers.parseEther('5'))).wait();
    await (
      await ammAsLp.addLiquidity(ethers.parseEther('5'), {
        value: ethers.parseEther('50000'),
      })
    ).wait();
    console.log('  [PASS] DacityAMM seeded: 50,000 DCTY / 5.0 wETH');

    console.log('\n=== 6. Test C: ONE-CLICK Swap 5,000 Native DCTY -> Real Native ETH on Ethereum ===');
    const ethBalBefore = await ethProvider.getBalance(ethUser.address);
    const ammAsUser = new ethers.Contract(dacityAmmAddr, ammArt.abi, dacityUser);
    const expectedEthOut = (await ammAsUser.getAmountOut(
      ethers.parseEther('5000'),
      ethers.parseEther('50000'),
      ethers.parseEther('5')
    )) as bigint;
    console.log(`  Expected AMM output: ${ethers.formatEther(expectedEthOut)} ETH`);

    const swapBridgeTx = await ammAsUser.swapNativeAndBridgeToETH(
      expectedEthOut,
      ethUser.address,
      ETH_CHAIN_ID,
      { value: ethers.parseEther('5000') }
    );
    await swapBridgeTx.wait();

    await waitUntil(async () => {
      const now = await ethProvider.getBalance(ethUser.address);
      return now === ethBalBefore + expectedEthOut;
    }, 'Real ETH unlock on Ethereum Vault');

    const ethBalAfter = await ethProvider.getBalance(ethUser.address);
    console.log(
      `  [PASS] User's REAL ETH on Ethereum increased by +${ethers.formatEther(
        ethBalAfter - ethBalBefore
      )} ETH in 1 click!`
    );

    console.log('\n=== 7. Test D: Direct 2.0 wETH Withdrawal -> Unlock 2.0 Real ETH on Ethereum ===');
    const lpEthBefore = await ethProvider.getBalance(ethLp.address);
    const bridgeAsLp = new ethers.Contract(dacityBridgeAddr, bridgeArt.abi, dacityLp);
    await (await bridgeAsLp.withdrawToEthereum(ethLp.address, ethers.parseEther('2'), ETH_CHAIN_ID)).wait();

    await waitUntil(async () => {
      const now = await ethProvider.getBalance(ethLp.address);
      return now === lpEthBefore + ethers.parseEther('2');
    }, 'Direct 2.0 ETH unlock on Ethereum');
    console.log('  [PASS] LP withdrew 2.0 wETH -> unlocked exact 2.0000 ETH on Ethereum!');

    console.log('\n=== 8. Test E: Verify P2P Validator-1 Synced All Dacity Chain Blocks & State ===');
    const v0Height = await dacityProvider.getBlockNumber();
    await waitUntil(async () => {
      const v1Height = await dacityPeerProvider.getBlockNumber();
      return v1Height === v0Height;
    }, 'Validator-1 P2P catch-up sync');
    const v1Weth = new ethers.Contract(wethAddr, wethArt.abi, dacityPeerProvider);
    const lpWethOnV1 = (await v1Weth.balanceOf(dacityLp.address)) as bigint;
    assert.equal(lpWethOnV1, ethers.parseEther('3')); // 10 - 5 (AMM) - 2 (withdrawn) = 3 wETH
    console.log(`  [PASS] Validator-1 synced to block #${v0Height} with identical EVM state (LP wETH = 3.0)!`);

    console.log('\n=== 9. Test F: 1:1 Bridge Solvency Invariant & Replay-Attack Protection ===');
    const vaultEthBalance = await ethProvider.getBalance(ethVaultAddr);
    const wethTotalSupply = (await wethContract.totalSupply()) as bigint;
    assert.equal(vaultEthBalance, wethTotalSupply);
    assert.equal(await (dacityBridge as ethers.Contract).processedDeposits(depositId), true);
    let replayBlocked = false;
    try {
      await (dacityBridge as ethers.Contract).mintFromEthereum.staticCall(
        depositId,
        dacityLp.address,
        ethers.parseEther('10'),
        ETH_CHAIN_ID,
        []
      );
    } catch {
      replayBlocked = true;
    }
    assert.equal(replayBlocked, true);
    console.log(
      `  [PASS] Exact 1:1 Solvency verified: Vault ETH (${ethers.formatEther(
        vaultEthBalance
      )}) == wETH supply (${ethers.formatEther(wethTotalSupply)}); replay attack rejected!`
    );

    console.log('\n=== 10. Test G: Embedded Live Block Explorer UI & REST APIs ===');
    const htmlRes = await fetch(`${DACITY_RPC_0}/`);
    assert.equal(htmlRes.status, 200);
    const htmlText = await htmlRes.text();
    assert.ok(htmlText.includes('Dacity Chain'), 'Explorer HTML should include Dacity Chain');

    const overview = (await (await fetch(`${DACITY_RPC_0}/api/overview`)).json()) as {
      chainId: number;
      blockNumber: number;
      totalTransactions: number;
      storageBackend: string;
    };
    assert.equal(overview.chainId, DACITY_CHAIN_ID);
    assert.equal(overview.blockNumber, v0Height);
    assert.ok(overview.storageBackend.startsWith('sqlite-wal'), 'Expected SQLite WAL backend');

    const swapTxDetail = (await (
      await fetch(`${DACITY_RPC_0}/api/tx/${swapBridgeTx.hash}`)
    ).json()) as { status: number; logs: Array<{ eventName?: string }> };
    assert.equal(swapTxDetail.status, 1);
    assert.ok(
      swapTxDetail.logs.some((l) => l.eventName === 'WithdrawalInitiated'),
      'Expected decoded WithdrawalInitiated event in Explorer API'
    );
    const ammAddrInfo = (await (
      await fetch(`${DACITY_RPC_0}/api/address/${dacityAmmAddr}`)
    ).json()) as { isContract: boolean; codeSize: number };
    assert.equal(ammAddrInfo.isContract, true);
    assert.ok(ammAddrInfo.codeSize > 100);
    console.log(
      `  [PASS] Block Explorer HTML + REST APIs verified (height=#${overview.blockNumber}, txs=${overview.totalTransactions}, decoded bridge events, storage=${overview.storageBackend})!`
    );

    console.log('\n=== 11. Test H: Hard Node Kill & SQLite WAL Persistence Recovery ===');
    const latestBlockBefore = await dacityProvider.getBlock('latest');
    assert.ok(latestBlockBefore && latestBlockBefore.hash);
    const v0ExitPromise = new Promise<void>((resolve) => v0Proc.once('exit', () => resolve()));
    v0Proc.kill('SIGTERM');
    await v0ExitPromise;

    // Relaunch brand-new dacity-node pointing at the exact same SQLite --data-dir
    v0Proc = spawnLogged('dacity-v0-restarted', nodeBin, [
      '--chain-id', String(DACITY_CHAIN_ID),
      '--chain-name', 'Dacity Chain',
      '--symbol', 'DCTY',
      '--validator-id', 'validator-0',
      '--data-dir', v0DataDir,
      '--rpc-addr', '127.0.0.1:19650',
      '--p2p-addr', '127.0.0.1:19651',
      '--eth-chain-id', String(ETH_CHAIN_ID),
      '--eth-rpc-url', ETH_RPC,
      '--eth-vault', ethVaultAddr,
      '--dacity-bridge', dacityBridgeAddr,
      '--dacity-weth', wethAddr,
      '--dacity-amm', dacityAmmAddr,
    ]);
    await waitForRpc(DACITY_RPC_0, 'Dacity Chain Validator-0 (Restarted from SQLite)');

    const restartedBlock = await dacityProvider.getBlock('latest');
    assert.equal(restartedBlock?.number, latestBlockBefore.number);
    assert.equal(restartedBlock?.hash, latestBlockBefore.hash);
    const recoveredWethSupply = (await wethContract.totalSupply()) as bigint;
    const recoveredLpWeth = (await wethContract.balanceOf(dacityLp.address)) as bigint;
    assert.equal(recoveredWethSupply, wethTotalSupply);
    assert.equal(recoveredLpWeth, ethers.parseEther('3'));
    console.log(
      `  [PASS] SQLite WAL recovery verified: block #${restartedBlock?.number} (${restartedBlock?.hash?.slice(0, 12)}...), wETH supply & LP balance 100% intact across hard restart!`
    );

    console.log('\n=== 12. Test I: Relayer SQLite Checkpoint & Idempotent Restart ===');
    assert.ok(fs.existsSync(relayerDbPath), 'Relayer SQLite DB file should exist on disk');
    const relayerExit = new Promise<void>((resolve) => relayerProc.once('exit', () => resolve()));
    relayerProc.kill('SIGTERM');
    await relayerExit;

    // Relaunch relayer from same SQLite state-db and confirm zero duplicate mint/unlock
    relayerProc = spawnLogged('relayer-restarted', relayerBin, [
      '--eth-rpc', ETH_RPC,
      '--eth-chain-id', String(ETH_CHAIN_ID),
      '--eth-vault', ethVaultAddr,
      '--dacity-rpc', DACITY_RPC_0,
      '--dacity-chain-id', String(DACITY_CHAIN_ID),
      '--dacity-bridge', dacityBridgeAddr,
      '--state-db', relayerDbPath,
      '--max-log-range', '2',
      '--validator-keys', `${KEYS.deployer.slice(2)},${KEYS.validator1.slice(2)}`,
      '--relayer-key', KEYS.validator2.slice(2),
      '--poll-ms', '200',
    ]);
    await new Promise((r) => setTimeout(r, 800));
    assert.equal(await wethContract.totalSupply(), wethTotalSupply);
    assert.equal(await ethProvider.getBalance(ethVaultAddr), vaultEthBalance);
    console.log('  [PASS] Relayer SQLite cursor & processed-ID persistence verified (zero duplicates on restart)!');

    console.log('\n=== 13. Test J: WebSocket eth_subscribe(newHeads), Prometheus /metrics & Snowman P2P Polls ===');
    const metricsRes = await fetch(`${DACITY_RPC_0}/metrics`);
    assert.equal(metricsRes.status, 200);
    const metricsText = await metricsRes.text();
    assert.ok(metricsText.includes(`dacity_block_height ${v0Height}`), 'Expected Prometheus block height');
    assert.ok(metricsText.includes('dacity_snowman_finalized_height'), 'Expected Snowman finalized gauge');
    assert.ok(metricsText.includes('dacity_p2p_peer_polls_total'), 'Expected Snowman P2P polls counter');

    // Open a real Node 22 native WebSocket to /ws, subscribe to newHeads, send a live tx, and assert instant push!
    let sentTxPromise: Promise<ethers.TransactionResponse> | null = null;
    const wsHeadPromise = new Promise<{ number: string; hash: string }>((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error('WS newHeads notification timeout')), 8000);
      const ws = new WebSocket(DACITY_RPC_0.replace(/^http/, 'ws') + '/ws');
      ws.addEventListener('open', () => {
        ws.send(JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'eth_subscribe', params: ['newHeads'] }));
      });
      ws.addEventListener('message', (ev) => {
        const msg = JSON.parse(String(ev.data));
        if (msg.id === 1 && msg.result) {
          // Subscription confirmed -> trigger a real tx on Dacity Chain
          sentTxPromise = dacityDeployer.sendTransaction({
            to: dacityUser.address,
            value: ethers.parseEther('1'),
          });
        } else if (msg.method === 'eth_subscription' && msg.params?.result) {
          clearTimeout(timer);
          ws.close();
          resolve(msg.params.result);
        }
      });
      ws.addEventListener('error', (err) => {
        clearTimeout(timer);
        reject(err);
      });
    });

    const pushedHead = await wsHeadPromise;
    if (sentTxPromise) {
      await sentTxPromise;
    }
    assert.equal(parseInt(pushedHead.number, 16), v0Height + 1);
    console.log(
      `  [PASS] WebSocket /ws eth_subscribe(newHeads) pushed block #${parseInt(
        pushedHead.number,
        16
      )} (${pushedHead.hash.slice(0, 12)}...) & Prometheus /metrics verified!`
    );

    ethProvider.destroy();
    dacityProvider.destroy();
    dacityPeerProvider.destroy();

    console.log('\n======================================================================');
    console.log('  ALL 10 END-TO-END L1, WS, METRICS, EXPLORER, SQLITE & BRIDGE PASSED!');
    console.log('======================================================================');
  } finally {
    for (const c of children) {
      c.kill('SIGTERM');
    }
    fs.rmSync(tmpBase, { recursive: true, force: true });
  }
}

main().catch((err) => {
  console.error('E2E FAILED:', err);
  process.exit(1);
});
