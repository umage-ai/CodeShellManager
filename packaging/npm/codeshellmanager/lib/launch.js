'use strict';
// Finds the program in the platform package npm installed beside this one (an optional
// dependency picked by its `os` and `cpu` fields) and runs it with this process's arguments and
// standard streams. Nothing is downloaded: the binaries are in the platform package itself.

const { spawn, spawnSync } = require('child_process');
const fs = require('fs');
const path = require('path');

// process.platform-process.arch -> the platform package. macOS has one universal package.
const PACKAGES = {
  'win32-x64': '@umage-ai/codeshellmanager-win32-x64',
  'linux-x64': '@umage-ai/codeshellmanager-linux-x64',
  'linux-arm64': '@umage-ai/codeshellmanager-linux-arm64',
  'darwin-arm64': '@umage-ai/codeshellmanager-darwin-universal',
  'darwin-x64': '@umage-ai/codeshellmanager-darwin-universal',
};

function fail(message) {
  process.stderr.write(`codeshellmanager: ${message}\n`);
  process.exit(1);
}

function programPath(name) {
  const key = `${process.platform}-${process.arch}`;
  const pkg = PACKAGES[key];
  if (!pkg) {
    fail(`no build for ${key}. CodeShellManager ships for Windows x64, Linux x64 and arm64, and macOS (Apple silicon and Intel).`);
  }
  let dir;
  try {
    dir = path.dirname(require.resolve(`${pkg}/package.json`));
  } catch (_) {
    fail(`the platform package ${pkg} is not installed. It is an optional dependency: reinstall without --omit=optional (or --no-optional), e.g. npm install -g codeshellmanager`);
  }
  const file =
    process.platform === 'darwin'
      ? path.join(dir, 'CodeShellManager.app', 'Contents', 'MacOS', name)
      : path.join(dir, process.platform === 'win32' ? `${name}.exe` : name);
  if (!fs.existsSync(file)) {
    fail(`${file} is missing from ${pkg}`);
  }
  return file;
}

function run(name) {
  const file = programPath(name);
  const args = process.argv.slice(2);
  // On Windows the app is a GUI program: start it and return, as a Start-menu launch would,
  // instead of holding the console until the window closes.
  if (name === 'codeshell' && process.platform === 'win32') {
    const child = spawn(file, args, { detached: true, stdio: 'ignore', windowsHide: false });
    child.on('error', (e) => fail(`could not start ${file}: ${e.message}`));
    child.unref();
    return;
  }
  // Everything else runs in the foreground with this process's stdin, stdout and stderr, so
  // `csm mcp` speaks MCP over them directly. The exit code (or signal) is passed on.
  const r = spawnSync(file, args, { stdio: 'inherit' });
  if (r.error) {
    fail(`could not start ${file}: ${r.error.message}`);
  }
  if (r.signal) {
    process.kill(process.pid, r.signal);
  }
  process.exit(r.status === null ? 1 : r.status);
}

module.exports = { run, programPath, PACKAGES };
