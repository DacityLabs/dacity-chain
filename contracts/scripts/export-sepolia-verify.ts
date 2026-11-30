import fs from 'node:fs';
import path from 'node:path';

const rootDir = path.resolve(import.meta.dirname, '..');
const srcPath = path.join(rootDir, 'src', 'EthereumBridgeVault.sol');
const outPath = path.join(rootDir, 'artifacts', 'EthereumBridgeVault.standard-input.json');

const standardInput = {
  language: 'Solidity',
  sources: {
    'EthereumBridgeVault.sol': {
      content: fs.readFileSync(srcPath, 'utf8'),
    },
  },
  settings: {
    optimizer: { enabled: true, runs: 200 },
    outputSelection: {
      '*': {
        '*': ['abi', 'evm.bytecode', 'evm.deployedBytecode', 'metadata'],
      },
    },
  },
};

fs.mkdirSync(path.dirname(outPath), { recursive: true });
fs.writeFileSync(outPath, JSON.stringify(standardInput, null, 2));
console.log(`Exported Etherscan Sepolia Standard-JSON-Input -> ${outPath}`);
console.log('Verify on https://sepolia.etherscan.io/verifyContract using:');
console.log('  Compiler Type: Solidity (Standard-Json-Input)');
console.log('  Compiler Version: v0.8.24+commit.e11b9ed9');
console.log('  License: MIT');
