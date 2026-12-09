#!/usr/bin/env node
// Builds the npm packages for one release from the release's own files (no compiling).
//
//   node packaging/npm/build.mjs --version 2.0.0 --out <dir> \
//     --win32-x64 <extracted win-x64 zip> \
//     --linux-x64 <extracted linux-x86_64 tarball folder> \
//     --linux-arm64 <extracted linux-aarch64 tarball folder> \
//     --darwin-universal <folder holding CodeShellManager.app>
//
// Writes <out>/codeshellmanager (the launcher package) and <out>/<platform> for each platform
// package, each ready for `npm publish`. Used by .github/workflows/publish-packages.yml.
// Node's standard library only.

import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const repo = path.resolve(here, '..', '..');

const PLATFORMS = {
  'win32-x64': { os: ['win32'], cpu: ['x64'], label: 'Windows x64', must: ['codeshell.exe', 'csm.exe', 'conpty.dll', 'OpenConsole.exe'] },
  'linux-x64': { os: ['linux'], cpu: ['x64'], label: 'Linux x64', must: ['codeshell', 'csm'] },
  'linux-arm64': { os: ['linux'], cpu: ['arm64'], label: 'Linux arm64', must: ['codeshell', 'csm'] },
  'darwin-universal': {
    os: ['darwin'],
    cpu: ['arm64', 'x64'],
    label: 'macOS (Apple silicon and Intel)',
    must: ['CodeShellManager.app/Contents/MacOS/codeshell', 'CodeShellManager.app/Contents/MacOS/csm'],
  },
};
const SCOPE = '@umage-ai';
const EXECUTABLES = ['codeshell', 'csm', 'csm-review', 'csm-session-summary'];

function args() {
  const a = process.argv.slice(2);
  const o = {};
  for (let i = 0; i < a.length; i += 2) {
    if (!a[i].startsWith('--') || a[i + 1] === undefined) throw new Error(`bad argument: ${a[i]}`);
    o[a[i].slice(2)] = a[i + 1];
  }
  return o;
}

function common(version) {
  return {
    version,
    homepage: 'https://github.com/umage-ai/CodeShellManager',
    bugs: 'https://github.com/umage-ai/CodeShellManager/issues',
    repository: { type: 'git', url: 'git+https://github.com/umage-ai/CodeShellManager.git' },
    license: 'MIT',
    author: 'umage.ai <hello@umage.ai>',
  };
}

function main() {
  const o = args();
  const version = o.version;
  if (!/^[0-9]+\.[0-9]+\.[0-9]+(-(beta|rc)\.[0-9]+)?$/.test(version || '')) throw new Error('--version must be a release semver');
  if (!o.out) throw new Error('--out is required');
  fs.rmSync(o.out, { recursive: true, force: true });
  fs.mkdirSync(o.out, { recursive: true });
  const license = fs.readFileSync(path.join(repo, 'LICENSE'));

  const optional = {};
  for (const [key, p] of Object.entries(PLATFORMS)) {
    const src = o[key];
    if (!src) throw new Error(`--${key} is required`);
    for (const m of p.must) {
      if (!fs.existsSync(path.join(src, m))) throw new Error(`${key}: ${m} is missing from ${src}`);
    }
    const name = `${SCOPE}/codeshellmanager-${key}`;
    const dst = path.join(o.out, key);
    fs.cpSync(src, dst, { recursive: true, verbatimSymlinks: true });
    // npm keeps a file's executable bit: make sure the programs have it (a zip may not say).
    if (key.startsWith('linux')) {
      for (const f of EXECUTABLES) fs.chmodSync(path.join(dst, f), 0o755);
    } else if (key.startsWith('darwin')) {
      for (const f of EXECUTABLES) fs.chmodSync(path.join(dst, 'CodeShellManager.app', 'Contents', 'MacOS', f), 0o755);
    }
    const pkg = {
      name,
      ...common(version),
      description: `CodeShellManager ${version} for ${p.label} (installed by the codeshellmanager package)`,
      os: p.os,
      cpu: p.cpu,
      preferUnplugged: true,
    };
    fs.writeFileSync(path.join(dst, 'package.json'), JSON.stringify(pkg, null, 2) + '\n');
    fs.writeFileSync(
      path.join(dst, 'README.md'),
      `# ${name}\n\nThe ${p.label} build of [CodeShellManager](https://github.com/umage-ai/CodeShellManager) ${version}. ` +
        'Install [`codeshellmanager`](https://www.npmjs.com/package/codeshellmanager) instead: it picks this package for you.\n',
    );
    if (!fs.existsSync(path.join(dst, 'LICENSE'))) fs.writeFileSync(path.join(dst, 'LICENSE'), license);
    optional[name] = version;
    console.log(`${dst}: ${name}@${version}`);
  }

  // The launcher package: the template with the version and the platform packages filled in.
  const main = path.join(o.out, 'codeshellmanager');
  fs.cpSync(path.join(here, 'codeshellmanager'), main, { recursive: true });
  const pj = JSON.parse(fs.readFileSync(path.join(main, 'package.json'), 'utf8'));
  pj.version = version;
  pj.optionalDependencies = optional;
  fs.writeFileSync(path.join(main, 'package.json'), JSON.stringify(pj, null, 2) + '\n');
  fs.writeFileSync(path.join(main, 'LICENSE'), license);
  for (const b of ['codeshell.js', 'csm.js']) fs.chmodSync(path.join(main, 'bin', b), 0o755);
  console.log(`${main}: codeshellmanager@${version}`);
}

try {
  main();
} catch (e) {
  console.error(`build.mjs: ${e.message}`);
  process.exit(1);
}
