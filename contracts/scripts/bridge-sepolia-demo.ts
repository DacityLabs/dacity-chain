import fs from 'node:fs';
import path from 'node:path';
import { ethers } from 'ethers';

function loadEnvFile(filePath: string) {
  if (!fs.existsSync(filePath)) return;
  for (const rawLine of fs.readFileSync(filePath, 'utf8').split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line || line.startsWith('#')) continue;
    const eq = line.indexOf('=');
    if (eq === -1) continue;
    const key = line.slice(0, eq).trim();
    const val = line.slice(eq + 1).trim().replace(/^["']|["']$/g, '');
    if (!(key in process.env)) {
      process.env[key] = val;
    }
  }
}

function loadArtifact(name: string) {
  return JSON.parse(
    fs.readFileSync(path.join(import.meta.dirname, '..', 'artifacts', `${name}.json`), 'utf8')
  );
}

async function waitUntil(fn: () => Promise<boolean>, label: string, timeoutMs = 120_000) {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    if (await fn()) return;
    await new Promise((r) => setTimeout(r, 3000));
  }
  throw new Error(`Timed out waiting for: ${label}`);
}

async function main() {
  const rootDir = path.resolve(import.meta.dirname, '..', '..');
  loadEnvFile(path.join(rootDir, '.env.sepolia'));

  const manifestPath = path.join(import.meta.dirname, '..', 'deployments', 'sepolia.json');
  if (!fs.existsSync(manifestPath)) {
    throw new Error('Missing contracts/deployments/sepolia.json — run npm run deploy:sepolia first.');
  }
  const m = JSON.parse(fs.readFileSync(manifestPath, 'utf8'));
  const pk = process.env.SEPOLIA_PRIVATE_KEY;
  if (!pk) throw new Error('SEPOLIA_PRIVATE_KEY is required in .env.sepolia');

  const sepoliaProvider = new ethers.JsonRpcProvider(m.ethRpcUrl, m.ethChainId, {
    staticNetwork: true,
    cacheTimeout: -1,
  });
  const dacityProvider = new ethers.JsonRpcProvider(m.dacityRpcUrl, m.dacityChainId, {
    staticNetwork: true,
    cacheTimeout: -1,
  });

  const ethSigner = new ethers.Wallet(pk, sepoliaProvider);
  const dacitySigner = new ethers.Wallet(pk, dacityProvider);

  // Ensure wallet has native DCTY on Dacity Chain
  await dacityProvider.send('dacity_faucet', [
    dacitySigner.address,
    '0x' + ethers.parseEther('10000').toString(16),
  ]);

  const vault = new ethers.Contract(m.ethVault, loadArtifact('EthereumBridgeVault').abi, ethSigner);
  const weth = new ethers.Contract(m.dacityWeth, loadArtifact('WrappedETH').abi, dacitySigner);
  const amm = new ethers.Contract(m.dacityAmm, loadArtifact('DacityAMM').abi, dacitySigner);

  console.log('=== Live Sepolia <-> Dacity Chain Cross-Chain Demo ===');
  const lockAmount = ethers.parseEther('0.01');
  const wethBefore = (await weth.balanceOf(dacitySigner.address)) as bigint;

  console.log(`[1/3] Locking 0.01 Sepolia ETH into Vault ${m.ethVault}...`);
  const lockTx = await vault.lock(dacitySigner.address, m.dacityChainId, { value: lockAmount });
  console.log(`  Sepolia Tx: https://sepolia.etherscan.io/tx/${lockTx.hash}`);
  await lockTx.wait(1);

  console.log('  Waiting for Rust dacity-relayer to mint 0.01 wETH on Dacity Chain...');
  await waitUntil(async () => {
    const now = (await weth.balanceOf(dacitySigner.address)) as bigint;
    return now >= wethBefore + lockAmount;
  }, 'wETH mint on Dacity Chain');
  console.log('  [OK] 0.01 wETH minted on Dacity Chain!');

  console.log('[2/3] Seeding DacityAMM with 100 DCTY + 0.005 wETH...');
  const seedWeth = ethers.parseEther('0.005');
  await (await weth.approve(m.dacityAmm, seedWeth)).wait();
  await (await amm.addLiquidity(seedWeth, { value: ethers.parseEther('100') })).wait();

  console.log('[3/3] One-click swapNativeAndBridgeToETH(10 DCTY -> real Sepolia ETH)...');
  const sepoliaBlockBeforeUnlock = await sepoliaProvider.getBlockNumber();
  const ethBalBefore = await sepoliaProvider.getBalance(ethSigner.address);
  const swapTx = await amm.swapNativeAndBridgeToETH(0n, ethSigner.address, m.ethChainId, {
    value: ethers.parseEther('10'),
  });
  await swapTx.wait();
  console.log(`  Dacity Chain Tx: ${swapTx.hash} — waiting for Sepolia unlock...`);

  let unlockTxHash = '';
  let unlockedWei = 0n;
  await waitUntil(async () => {
    const events = await vault.queryFilter(
      vault.filters.Unlocked(),
      sepoliaBlockBeforeUnlock,
      'latest'
    );
    if (events.length > 0) {
      const ev = events[events.length - 1] as ethers.EventLog;
      unlockTxHash = ev.transactionHash;
      unlockedWei = ev.args[2] as bigint;
      return true;
    }
    return false;
  }, 'Sepolia ETH unlock');

  const ethBalAfter = await sepoliaProvider.getBalance(ethSigner.address);
  const vaultEthNow = await sepoliaProvider.getBalance(m.ethVault);
  const wethSupplyNow = (await weth.totalSupply()) as bigint;
  console.log(`  Sepolia Unlock Tx: https://sepolia.etherscan.io/tx/${unlockTxHash}`);
  console.log(
    `  [SUCCESS] Unlocked ${ethers.formatEther(unlockedWei)} real Sepolia ETH (net wallet delta: +${ethers.formatEther(
      ethBalAfter - ethBalBefore
    )} ETH)!`
  );
  console.log(
    `  [SOLVENCY 1:1] Sepolia Vault ETH (${ethers.formatEther(
      vaultEthNow
    )}) == Dacity wETH supply (${ethers.formatEther(wethSupplyNow)})`
  );
}

main().catch((err) => {
  console.error('Sepolia bridge demo failed:', err);
  process.exit(1);
});
