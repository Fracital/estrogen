#!/usr/bin/env node
// estrogen launcher. Resolves the per-platform binary from the installed
// @sysce/estrogen-<os>-<cpu> optional dependency and execs it, forwarding argv and
// the exit code. A missing binary is a clear error, not a stack trace.
import { spawn } from 'node:child_process';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';

import {
  LauncherLoopError,
  MissingBinaryError,
  resolveLaunchTarget,
} from '../dist/esm/resolve-binary.js';

const require = createRequire(import.meta.url);

let target;
try {
  // ESTROGEN_BINARY lets a local build or a test point the launcher at its own
  // binary without installing a per-platform package. A value that names this
  // launcher, or any launcher once one has run, is ignored: following it
  // spawned the launcher again with the same environment, forever.
  target = resolveLaunchTarget(require, fileURLToPath(import.meta.url));
} catch (error) {
  if (error instanceof MissingBinaryError || error instanceof LauncherLoopError) {
    process.stderr.write(`${error.message}\n`);
    process.exit(1);
  }
  throw error;
}
if (target.ignored !== undefined) {
  process.stderr.write(
    `estrogen: ESTROGEN_BINARY=${target.ignored} is an estrogen launcher, ` +
      `not the native binary; running ${target.binary}\n`,
  );
}

const child = spawn(target.binary, process.argv.slice(2), {
  stdio: 'inherit',
  env: target.env,
});

child.on('error', (error) => {
  process.stderr.write(`estrogen failed to start: ${error.message}\n`);
  process.exit(1);
});

child.on('close', (code, signal) => {
  if (signal) {
    process.kill(process.pid, signal);
    return;
  }
  process.exit(code ?? 1);
});
