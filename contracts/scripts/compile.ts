import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import solc from 'solc';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const SRC_DIR = path.resolve(__dirname, '../src');
const OUT_DIR = path.resolve(__dirname, '../artifacts');

const contractFiles = fs
  .readdirSync(SRC_DIR)
  .filter((f) => f.endsWith('.sol'))
  .sort();

const sources: Record<string, { content: string }> = {};
for (const file of contractFiles) {
  sources[file] = {
    content: fs.readFileSync(path.join(SRC_DIR, file), 'utf8'),
  };
}

const input = {
  language: 'Solidity',
  sources,
  settings: {
    evmVersion: 'paris',
    optimizer: { enabled: true, runs: 200 },
    outputSelection: {
      '*': {
        '*': ['abi', 'evm.bytecode.object'],
      },
    },
  },
};

function findImport(importPath: string) {
  const clean = importPath.replace(/^\.\//, '');
  const full = path.join(SRC_DIR, clean);
  if (fs.existsSync(full)) {
    return { contents: fs.readFileSync(full, 'utf8') };
  }
  return { error: `File not found: ${importPath}` };
}

const output = JSON.parse(solc.compile(JSON.stringify(input), { import: findImport })) as {
  errors?: Array<{ severity: string; formattedMessage: string }>;
  contracts?: Record<string, Record<string, { abi: unknown[]; evm: { bytecode: { object: string } } }>>;
};

let hasError = false;
for (const err of output.errors ?? []) {
  if (err.severity === 'error') {
    console.error(err.formattedMessage);
    hasError = true;
  } else {
    console.warn(err.formattedMessage);
  }
}
if (hasError) process.exit(1);

fs.mkdirSync(OUT_DIR, { recursive: true });
let count = 0;
for (const [fileName, contracts] of Object.entries(output.contracts ?? {})) {
  for (const [name, artifact] of Object.entries(contracts)) {
    const outPath = path.join(OUT_DIR, `${name}.json`);
    fs.writeFileSync(
      outPath,
      JSON.stringify(
        {
          contractName: name,
          sourceName: fileName,
          abi: artifact.abi,
          bytecode: `0x${artifact.evm.bytecode.object}`,
        },
        null,
        2
      )
    );
    console.log(`Compiled ${name} (${fileName}) -> artifacts/${name}.json`);
    count++;
  }
}

console.log(`\nSuccessfully compiled ${count} contracts.`);
