'use strict';

const { spawn, execFileSync } = require('child_process');
const fs = require('fs');
const path = require('path');
const config = require('./config');
const { ROOT, pythonCommand } = require('./python');

const SCRIPT = path.join(ROOT, 'tts_service.py');

const LOG_LIMIT = 40;

let child = null;
let phase = 'stopped';
let message = '';
let logs = [];
let starting = null;

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function ttsUrl() {
  return config.get().ttsUrl.replace(/\/+$/, '');
}

function ttsPort() {
  try {
    return Number(new URL(ttsUrl()).port || 80);
  } catch {
    return 8765;
  }
}

function localBuild() {
  try {
    return Math.floor(fs.statSync(SCRIPT).mtimeMs);
  } catch {
    return 0;
  }
}

// The service is spawned through the venv launcher, which starts a second
// Python process. Kill the whole tree so a stale engine cannot keep serving
// the port after the launcher exits.
function killTree(pid) {
  if (!pid) return;
  try {
    if (process.platform === 'win32') {
      execFileSync('taskkill', ['/pid', String(pid), '/T', '/F'], { stdio: 'ignore' });
    } else {
      process.kill(pid, 'SIGTERM');
    }
  } catch {
    /* already gone */
  }
}

async function waitForPortFree(attempts = 20) {
  for (let i = 0; i < attempts; i += 1) {
    if (!(await probe())) return true;
    await sleep(500);
  }
  return false;
}

function appendLog(chunk) {
  const text = String(chunk || '');
  for (const line of text.split(/\r?\n/)) {
    if (!line.trim()) continue;
    logs.push(line.trim());
    if (logs.length > LOG_LIMIT) logs.shift();
    console.log(line.trim());
  }
}

async function probe() {
  try {
    const res = await fetch(`${ttsUrl()}/health`, { signal: AbortSignal.timeout(2500) });
    if (!res.ok) return null;
    return await res.json();
  } catch {
    return null;
  }
}

function applyHealth(health) {
  if (health.error) {
    phase = 'error';
    message = health.error;
  } else if (health.ready) {
    phase = 'ready';
    message = 'Kokoro-82M is ready.';
  } else if (health.loading) {
    phase = 'loading';
    message = 'Loading Kokoro-82M. The first run downloads the model.';
  } else {
    phase = 'starting';
    message = 'Kokoro engine is starting.';
  }
}

async function start() {
  if (starting) return starting;
  starting = (async () => {
    const existing = await probe();
    if (existing) {
      const managed = process.env.KOKORO_AUTOSTART !== '0';
      const sameCode = Number(existing.build) === localBuild() && existing.pid;
      if (!managed || sameCode) {
        applyHealth(existing);
        return current();
      }
      // A leftover engine from an earlier run (or another checkout) is still
      // holding the port. Replace it so the running code matches this one.
      killTree(existing.pid);
      if (!(await waitForPortFree())) {
        phase = 'error';
        message = 'An old speech engine is still using the engine port. Restart it from Settings.';
        return current();
      }
    }

    if (process.env.KOKORO_AUTOSTART === '0') {
      phase = 'disabled';
      message = 'Auto-start is off. Run tts_service.py yourself or set KOKORO_AUTOSTART=1.';
      return current();
    }

    phase = 'starting';
    message = 'Starting the local Kokoro engine…';

    const proc = spawn(pythonCommand(), [SCRIPT, '--port', String(ttsPort())], {
      cwd: ROOT,
      windowsHide: true,
      env: { ...process.env, PYTHONUNBUFFERED: '1' }
    });
    child = proc;

    proc.stdout.on('data', appendLog);
    proc.stderr.on('data', appendLog);
    proc.on('error', (error) => {
      appendLog(error.message);
      if (child === proc) {
        child = null;
        phase = 'error';
        message = `Could not start the Kokoro engine: ${error.message}`;
      }
    });
    proc.on('exit', (code) => {
      if (child !== proc) return;
      child = null;
      if (phase !== 'ready') {
        phase = code === 0 ? 'stopped' : 'error';
        if (!message || phase === 'error') message = `Kokoro engine exited with code ${code}.`;
      }
    });

    for (let i = 0; i < 120; i++) {
      await sleep(1000);
      const health = await probe();
      if (health) {
        applyHealth(health);
        return current();
      }
      if (!child) break;
    }
    if (!child && phase !== 'error') {
      phase = 'error';
      message = 'The Kokoro engine stopped before it was ready. Run `python tts_service.py` to see the error.';
    }
    return current();
  })();

  try {
    return await starting;
  } finally {
    starting = null;
  }
}

async function status() {
  const health = await probe();
  if (health) {
    applyHealth(health);
  } else if (phase === 'ready' || phase === 'loading') {
    phase = 'stopped';
    message = 'The Kokoro engine is not responding.';
  }
  return {
    ...current(),
    online: Boolean(health),
    ready: Boolean(health && health.ready),
    loading: Boolean(health && health.loading),
    model: health ? health.model : 'Kokoro-82M',
    voices: health ? health.voices : 0,
    sampleRate: health ? health.sampleRate : 24000,
    torch: health ? health.torch : null,
    cuda: health ? Boolean(health.cuda) : false,
    mps: health ? Boolean(health.mps) : false,
    device: health ? health.device || 'cpu' : 'cpu'
  };
}

function current() {
  return {
    phase,
    message,
    logs: logs.slice(-12)
  };
}

async function restart() {
  shutdown();
  logs = [];
  phase = 'stopped';
  message = '';
  await waitForPortFree(10);
  return start();
}

function shutdown() {
  if (!child) return;
  const proc = child;
  child = null;
  killTree(proc.pid);
}

module.exports = { start, status, restart, shutdown, probe };
