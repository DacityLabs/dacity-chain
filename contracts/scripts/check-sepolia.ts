import fs from 'node:fs';
import path from 'node:path';
import { ethers } from 'ethers';

const DEFAULT_SEPOLIA_RPCS = [
  'https://ethereum-sepolia-rpc.publicnode.com',
  'https://1rpc.io/sepolia',
];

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

async function connectSepolia(): Promise<{ provider: ethers.JsonRpcProvider; rpcUrl: string }> {
  const candidates = process.env.SEPOLIA_RPC_URL
    ? [process.env.SEPOLIA_RPC_URL, ...DEFAULT_SEPOLIA_RPCS]
    : DEFAULT_SEPOLIA_RPCS;

  for (const url of candidates) {
    try {
      const provider = new ethers.JsonRpcProvider(url, 11155111, {
        staticNetwork: true,
        cacheTimeout: -1,
      });
      const net = await provider.getNetwork();
      if (net.chainId === 11155111n) {
        return { provider, rpcUrl: url };
      }
    } catch {
      // try next public RPC
    }
  }
  throw new Error('Could not reach any Ethereum Sepolia RPC endpoint. Set SEPOLIA_RPC_URL.');
}

async function main() {
  const rootDir = path.resolve(import.meta.dirname, '..', '..');
  const envFile = path.join(rootDir, '.env.sepolia');
  loadEnvFile(envFile);

  if (process.argv.includes('--init-wallet')) {
    if (fs.existsSync(envFile)) {
      console.log(`.env.sepolia already exists at ${envFile} (refusing to overwrite).`);
      return;
    }
    const deployer = ethers.Wallet.createRandom();
    const val1 = ethers.Wallet.createRandom();
    const val2 = ethers.Wallet.createRandom();
    const content = [
      '# Auto-generated local Ethereum Sepolia testnet credentials (NEVER commit to git)',
      'SEPOLIA_RPC_URL=https://ethereum-sepolia-rpc.publicnode.com',
      'ETH_CHAIN_ID=11155111',
      'DACITY_RPC_URL=http://127.0.0.1:9650',
      'DACITY_CHAIN_ID=999001',
      '',
      `# Deployer & Relayer wallet (${deployer.address}) — fund with ~0.05 free Sepolia ETH`,
      `SEPOLIA_PRIVATE_KEY=${deployer.privateKey}`,
      `RELAYER_KEY=${deployer.privateKey.slice(2)}`,
      '',
      `# 2-of-3 Threshold Bridge Validators:`,
      `#   Validator 0: ${deployer.address}`,
      `#   Validator 1: ${val1.address}`,
      `#   Validator 2: ${val2.address}`,
      `VALIDATOR_KEYS=${deployer.privateKey.slice(2)},${val1.privateKey.slice(2)}`,
      `VALIDATOR_ADDRESSES=${deployer.address},${val1.address},${val2.address}`,
      'BRIDGE_THRESHOLD=2',
      '',
    ].join('\n');
    fs.writeFileSync(envFile, content, { mode: 0o600 });
    console.log(`Generated fresh Sepolia testnet wallet config at ${envFile}`);
    console.log(`Fund this address with free Sepolia ETH (~0.05 ETH): ${deployer.address}`);
    console.log('Free $0 Sepolia Faucets:');
    console.log('  - Google Cloud Web3 Faucet: https://cloud.google.com/application/web3/faucet/ethereum/sepolia');
    console.log('  - PoW Faucet (no account):  https://sepolia-faucet.pk910.de');
    return;
  }

  console.log('=== Ethereum Sepolia Free Testnet Pre-Flight Check ===');
  const { provider, rpcUrl } = await connectSepolia();
  const [blockNumber, feeData] = await Promise.all([
    provider.getBlockNumber(),
    provider.getFeeData(),
  ]);

  const gasPrice = feeData.gasPrice ?? 1_000_000_000n;
  console.log(`  RPC URL:          ${rpcUrl}`);
  console.log(`  Chain ID:         11155111 (Ethereum Sepolia)`);
  console.log(`  Latest Block:     #${blockNumber}`);
  console.log(`  Live Gas Price:   ${ethers.formatUnits(gasPrice, 'gwei')} gwei`);

  // Estimate cost of deploying EthereumBridgeVault.sol
  const vaultArtPath = path.join(import.meta.dirname, '..', 'artifacts', 'EthereumBridgeVault.json');
  if (fs.existsSync(vaultArtPath)) {
    const vaultArt = JSON.parse(fs.readFileSync(vaultArtPath, 'utf8'));
    const dummyAddr = '0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266';
    const iface = new ethers.Interface(vaultArt.abi);
    const deployData = vaultArt.bytecode + iface.encodeDeploy([[dummyAddr], 1]).slice(2);
    try {
      const estGas = await provider.estimateGas({ data: deployData });
      const estCost = estGas * gasPrice;
      console.log(`  Vault Deploy Gas: ~${estGas.toString()} gas (~${ethers.formatEther(estCost)} Sepolia ETH)`);
    } catch {
      console.log('  Vault Deploy Gas: ~1,100,000 gas (typical)');
    }
  }

  if (process.env.SEPOLIA_PRIVATE_KEY) {
    const wallet = new ethers.Wallet(process.env.SEPOLIA_PRIVATE_KEY, provider);
    const bal = await provider.getBalance(wallet.address);
    console.log(`  Deployer Address: ${wallet.address}`);
    console.log(`  Sepolia Balance:  ${ethers.formatEther(bal)} Sepolia ETH`);
    if (bal < ethers.parseEther('0.01')) {
      console.log('\n  [ACTION NEEDED] Balance < 0.01 Sepolia ETH. Claim free testnet ETH at:');
      console.log('    - https://cloud.google.com/application/web3/faucet/ethereum/sepolia');
      console.log('    - https://sepolia-faucet.pk910.de');
    } else {
      console.log('\n  [READY] Sufficient Sepolia ETH detected! Run: npm run deploy:sepolia');
    }
  } else {
    console.log('\n  [TIP] No .env.sepolia found yet. Generate a free local wallet with:');
    console.log('        npm run check:sepolia -- --init-wallet');
  }
}

main().catch((err) => {
  console.error('Sepolia check failed:', err);
  process.exit(1);
});
