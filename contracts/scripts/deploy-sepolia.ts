import fs from 'node:fs';
import path from 'node:path';
import { ethers } from 'ethers';

const SEPOLIA_CHAIN_ID = 11155111;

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

function loadArtifact(name: string): { abi: ethers.InterfaceAbi; bytecode: string } {
  const p = path.join(import.meta.dirname, '..', 'artifacts', `${name}.json`);
  if (!fs.existsSync(p)) {
    throw new Error(`Missing compiled artifact ${p}. Run 'npm run compile' first.`);
  }
  return JSON.parse(fs.readFileSync(p, 'utf8'));
}

async function main() {
  const rootDir = path.resolve(import.meta.dirname, '..', '..');
  loadEnvFile(path.join(rootDir, '.env.sepolia'));

  const sepoliaRpc = process.env.SEPOLIA_RPC_URL || 'https://ethereum-sepolia-rpc.publicnode.com';
  const dacityRpc = process.env.DACITY_RPC_URL || 'http://127.0.0.1:9650';
  const dacityChainId = Number(process.env.DACITY_CHAIN_ID || '999001');
  const sepoliaPk = process.env.SEPOLIA_PRIVATE_KEY;
  if (!sepoliaPk) {
    throw new Error(
      'SEPOLIA_PRIVATE_KEY is required. Generate .env.sepolia with: npm run check:sepolia -- --init-wallet'
    );
  }
  const dacityPk =
    process.env.DACITY_PRIVATE_KEY ||
    '0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80';

  const sepoliaProvider = new ethers.JsonRpcProvider(sepoliaRpc, SEPOLIA_CHAIN_ID, {
    staticNetwork: true,
    cacheTimeout: -1,
  });
  const sepoliaNet = await sepoliaProvider.getNetwork();
  if (sepoliaNet.chainId !== BigInt(SEPOLIA_CHAIN_ID)) {
    throw new Error(`Safety check failed: expected Sepolia (${SEPOLIA_CHAIN_ID}), got ${sepoliaNet.chainId}`);
  }

  const dacityProvider = new ethers.JsonRpcProvider(dacityRpc, dacityChainId, {
    staticNetwork: true,
    cacheTimeout: -1,
  });

  const sepoliaWallet = new ethers.Wallet(sepoliaPk, sepoliaProvider);
  const dacityWallet = new ethers.Wallet(dacityPk, dacityProvider);

  const sepoliaBal = await sepoliaProvider.getBalance(sepoliaWallet.address);
  console.log(`=== Deploying Dacity Chain <-> Ethereum Sepolia Bridge ===`);
  console.log(`  Sepolia RPC:      ${sepoliaRpc}`);
  console.log(`  Sepolia Deployer: ${sepoliaWallet.address} (${ethers.formatEther(sepoliaBal)} Sepolia ETH)`);
  console.log(`  Dacity RPC:       ${dacityRpc} (chainId=${dacityChainId})`);

  if (sepoliaBal < ethers.parseEther('0.005')) {
    throw new Error(
      `Insufficient Sepolia ETH on ${sepoliaWallet.address}. Claim free Sepolia ETH first (run 'npm run check:sepolia').`
    );
  }

  // Ensure Dacity Chain deployer & relayer have plenty of testnet DCTY
  const relayerAddr = process.env.RELAYER_KEY
    ? new ethers.Wallet('0x' + process.env.RELAYER_KEY.replace(/^0x/, '')).address
    : sepoliaWallet.address;
  await dacityProvider.send('dacity_faucet', [
    dacityWallet.address,
    '0x' + ethers.parseEther('100000').toString(16),
  ]);
  await dacityProvider.send('dacity_faucet', [
    relayerAddr,
    '0x' + ethers.parseEther('10000').toString(16),
  ]);

  const validators = (process.env.VALIDATOR_ADDRESSES || sepoliaWallet.address)
    .split(',')
    .map((s) => s.trim())
    .filter(Boolean);
  const threshold = Number(process.env.BRIDGE_THRESHOLD || String(Math.min(2, validators.length)));

  const startBlock = await sepoliaProvider.getBlockNumber();

  console.log(`\n[1/4] Deploying EthereumBridgeVault on Ethereum Sepolia (threshold=${threshold}/${validators.length})...`);
  const vaultArt = loadArtifact('EthereumBridgeVault');
  const vaultFactory = new ethers.ContractFactory(vaultArt.abi, vaultArt.bytecode, sepoliaWallet);
  const ethVault = await vaultFactory.deploy(validators, threshold);
  await ethVault.waitForDeployment();
  const ethVaultAddr = await ethVault.getAddress();
  console.log(`  EthereumBridgeVault: ${ethVaultAddr}`);
  console.log(`  Etherscan:           https://sepolia.etherscan.io/address/${ethVaultAddr}`);

  console.log(`\n[2/4] Deploying DacityBridge (+ WrappedETH) on Dacity Chain...`);
  const bridgeArt = loadArtifact('DacityBridge');
  const bridgeFactory = new ethers.ContractFactory(bridgeArt.abi, bridgeArt.bytecode, dacityWallet);
  const dacityBridge = await bridgeFactory.deploy(validators, threshold);
  await dacityBridge.waitForDeployment();
  const dacityBridgeAddr = await dacityBridge.getAddress();
  const dacityWethAddr = (await (dacityBridge as ethers.Contract).weth()) as string;
  console.log(`  DacityBridge:        ${dacityBridgeAddr}`);
  console.log(`  WrappedETH (wETH):   ${dacityWethAddr}`);

  console.log(`\n[3/4] Deploying DacityAMM (DCTY/wETH) on Dacity Chain...`);
  const ammArt = loadArtifact('DacityAMM');
  const ammFactory = new ethers.ContractFactory(ammArt.abi, ammArt.bytecode, dacityWallet);
  const dacityAmm = await ammFactory.deploy(dacityBridgeAddr);
  await dacityAmm.waitForDeployment();
  const dacityAmmAddr = await dacityAmm.getAddress();
  console.log(`  DacityAMM:           ${dacityAmmAddr}`);

  console.log(`\n[4/4] Deploying ValidatorStaking on Dacity Chain...`);
  const stakingArt = loadArtifact('ValidatorStaking');
  const stakingFactory = new ethers.ContractFactory(stakingArt.abi, stakingArt.bytecode, dacityWallet);
  const staking = await stakingFactory.deploy(ethers.parseEther('1000'));
  await staking.waitForDeployment();
  const stakingAddr = await staking.getAddress();
  console.log(`  ValidatorStaking:    ${stakingAddr}`);

  const manifest = {
    network: 'ethereum-sepolia',
    deployedAt: new Date().toISOString(),
    ethChainId: SEPOLIA_CHAIN_ID,
    ethRpcUrl: sepoliaRpc,
    ethStartBlock: startBlock,
    ethVault: ethVaultAddr,
    etherscanVaultUrl: `https://sepolia.etherscan.io/address/${ethVaultAddr}`,
    dacityChainId,
    dacityRpcUrl: dacityRpc,
    dacityBridge: dacityBridgeAddr,
    dacityWeth: dacityWethAddr,
    dacityAmm: dacityAmmAddr,
    validatorStaking: stakingAddr,
    validators,
    threshold,
  };

  const outDir = path.join(import.meta.dirname, '..', 'deployments');
  fs.mkdirSync(outDir, { recursive: true });
  const outPath = path.join(outDir, 'sepolia.json');
  fs.writeFileSync(outPath, JSON.stringify(manifest, null, 2));

  console.log(`\nSaved deployment manifest to ${outPath}`);
  console.log('\nNext step — start the Rust Cross-Chain Relayer against Ethereum Sepolia:');
  console.log(
    `  cargo run --bin dacity-relayer -- \\` +
      `\n    --eth-rpc "${sepoliaRpc}" \\` +
      `\n    --eth-chain-id ${SEPOLIA_CHAIN_ID} \\` +
      `\n    --eth-vault "${ethVaultAddr}" \\` +
      `\n    --eth-start-block ${startBlock} \\` +
      `\n    --eth-confirmations 2 \\` +
      `\n    --dacity-rpc "${dacityRpc}" \\` +
      `\n    --dacity-chain-id ${dacityChainId} \\` +
      `\n    --dacity-bridge "${dacityBridgeAddr}" \\` +
      `\n    --state-db "./.data/sepolia-relayer.db" \\` +
      `\n    --validator-keys "$VALIDATOR_KEYS" \\` +
      `\n    --relayer-key "$RELAYER_KEY"`
  );
}

main().catch((err) => {
  console.error('Sepolia deployment failed:', err);
  process.exit(1);
});
