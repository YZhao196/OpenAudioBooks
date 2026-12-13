'use strict';

const { spawn, execFileSync } = require('child_process');
const fs = require('fs');
const path = require('path');
const config = require('./config');
const { scrubPaths } = require('./sanitize');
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

function isLocalEndpoint() {
  return config.isLoopbackUrl(ttsUrl());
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

// Query the full command line for a PID on Windows. CIM is preferred; wmic is
// a fallback for older hosts. Returns null when the process cannot be
// inspected, in which case callers must fail closed.
function windowsCommandLine(pid) {
  try {
    const out = execFileSync(
      'powershell',
      [
        '-NoProfile',
        '-NonInteractive',
        '-Command',
        `(Get-CimInstance Win32_Process -Filter 'ProcessId=${pid}').CommandLine`
      ],
      { stdio: ['ignore', 'pipe', 'ignore'], windowsHide: true, timeout: 10000 }
    );
    const text = String(out).trim();
    if (text) return text;
  } catch {
    /* try wmic */
  }
  try {
    const out = execFileSync('wmic', ['process', 'where', `ProcessId=${pid}`, 'get', 'CommandLine', '/value'], {
      stdio: ['ignore', 'pipe', 'ignore'],
      windowsHide: true,
      timeout: 10000
    });
    const text = String(out).trim();
    if (text) return text;
  } catch {
    /* fall through */
  }
  return null;
}

// Never kill a PID reported by a remote endpoint. Only a loopback engine that
// we can identify may be terminated, and only if the PID looks like our
// Python service. Inspection failures fail closed: we would rather leave a
// stale engine running than kill an unrelated process.
function pidLooksLikeEngine(pid) {
  const value = Number(pid);
  if (!Number.isInteger(value) || value <= 0 || value === process.pid) return false;
  try {
    process.kill(value, 0);
  } catch {
    return false;
  }
  try {
    if (process.platform === 'linux') {
      const cmdline = fs.readFileSync(`/proc/${value}/cmdline`, 'utf8');
      return cmdline.includes('tts_service.py');
    }
    if (process.platform === 'darwin') {
      const out = execFileSync('ps', ['-p', String(value), '-o', 'command='], {
        stdio: ['ignore', 'pipe', 'ignore']
      });
      return String(out).includes('tts_service.py');
    }
    if (process.platform === 'win32') {
      const cmdline = windowsCommandLine(value);
      if (!cmdline) return false;
      return /tts_service\.py/i.test(cmdline);
    }
  } catch {
    return false;
  }
  return false;
}

function killTrustedEngine(pid) {
  if (!isLocalEndpoint()) return false;
  if (!pidLooksLikeEngine(pid)) return false;
  killTree(pid);
  return true;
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
    const headers = isLocalEndpoint() ? { 'x-tts-token': config.TTS_TOKEN } : {};
    const res = await fetch(`${ttsUrl()}/health`, {
      headers,
      signal: AbortSignal.timeout(2500)
    });
    const data = await res.json().catch(() => null);
    if (res.status === 401 && data && isLocalEndpoint()) {
      // A leftover engine from an earlier launch presents a different token.
      // Its PID is only usable because this is a loopback endpoint.
      return { unauthorized: true, pid: data.pid, build: data.build };
    }
    if (!res.ok) return null;
    return data;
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
    if (existing && existing.unauthorized) {
      if (!killTrustedEngine(existing.pid)) {
        phase = 'error';
        message = 'An existing speech engine is using the port but could not be authenticated. Stop it and restart the app.';
        return current();
      }
      if (!(await waitForPortFree())) {
        phase = 'error';
        message = 'An old speech engine is still using the engine port. Restart it from Settings.';
        return current();
      }
    } else if (existing) {
      const managed = process.env.KOKORO_AUTOSTART !== '0';
      const sameCode = Number(existing.build) === localBuild() && existing.pid;
      if (!managed || sameCode) {
        applyHealth(existing);
        return current();
      }
      // A leftover engine from an earlier run (or another checkout) is still
      // holding the port. Replace it so the running code matches this one.
      if (!killTrustedEngine(existing.pid)) {
        phase = 'error';
        message = 'An old speech engine is still using the engine port. Restart it from Settings.';
        return current();
      }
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
      env: { ...process.env, PYTHONUNBUFFERED: '1', TTS_SERVICE_TOKEN: config.TTS_TOKEN }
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
  let health = await probe();
  if (health && health.unauthorized) {
    health = null;
    phase = 'error';
    message = 'The speech engine rejected this app session. Restart the app to refresh its credentials.';
  }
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
    logs: logs.slice(-12).map(scrubPaths)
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

module.exports = {
  start,
  status,
  restart,
  shutdown,
  probe,
  // Exposed for the Round 2 functional probe.
  _pidLooksLikeEngine: pidLooksLikeEngine
};
