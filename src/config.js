'use strict';

const crypto = require('crypto');
const fs = require('fs');
const path = require('path');
const { execFileSync } = require('child_process');

// The packaged macOS app cannot write inside its signed bundle, so Electron
// points this at ~/Library/Application Support/OpenAudioBooks/data.
const DATA_DIR = process.env.OPEN_AUDIOBOOKS_DATA
  ? path.resolve(process.env.OPEN_AUDIOBOOKS_DATA)
  : path.join(__dirname, '..', 'data');
const CONFIG_FILE = path.join(DATA_DIR, 'config.json');
const ENV_FILE = path.join(__dirname, '..', '.env');

// One shared secret per app launch, generated here and handed to the Python
// speech service through the environment (and a private file for manual runs).
const TTS_TOKEN =
  String(process.env.TTS_SERVICE_TOKEN || '').trim() || crypto.randomBytes(32).toString('hex');

function isLoopbackUrl(value) {
  try {
    const url = new URL(String(value || ''));
    if (url.protocol !== 'http:' && url.protocol !== 'https:') return false;
    const host = url.hostname.toLowerCase().replace(/^\[|\]$/g, '');
    return host === '127.0.0.1' || host === 'localhost' || host === '::1';
  } catch {
    return false;
  }
}

// Node ignores `mode` on Windows, so the file inherits the parent directory
// ACL (typically readable by every local user). Restrict it explicitly. This
// is best effort: when icacls is unavailable we warn rather than silently
// leaving the secret world-readable.
function restrictTokenFileOnWindows(file) {
  if (process.platform !== 'win32') return;
  const user = String(process.env.USERNAME || '').trim();
  if (!user) {
    console.warn('Could not determine the current Windows user; TTS token file permissions were not restricted.');
    return;
  }
  try {
    execFileSync('icacls', [file, '/inheritance:r', '/grant:r', `${user}:F`], {
      stdio: 'ignore',
      windowsHide: true
    });
  } catch {
    console.warn(
      `Could not restrict permissions on ${file}. Other local users may be able to read the TTS token.`
    );
  }
}

function writeTokenFile() {
  const file = path.join(DATA_DIR, 'tts-token');
  try {
    fs.mkdirSync(DATA_DIR, { recursive: true });
    fs.writeFileSync(file, TTS_TOKEN, { mode: 0o600 });
  } catch {
    /* the environment variable still reaches a spawned engine */
  }
  restrictTokenFileOnWindows(file);
}

writeTokenFile();

function loadEnvFile() {
  try {
    const lines = fs.readFileSync(ENV_FILE, 'utf8').split(/\r?\n/);
    for (const line of lines) {
      const match = line.match(/^\s*([A-Za-z_][A-Za-z0-9_]*)\s*=\s*(.*?)\s*$/);
      if (!match) continue;
      const value = match[2].replace(/^(['"])(.*)\1$/, '$2');
      if (process.env[match[1]] === undefined) process.env[match[1]] = value;
    }
  } catch {
    /* .env is optional */
  }
}

loadEnvFile();

const DEFAULTS = {
  ttsUrl: 'http://127.0.0.1:8765',
  chunkChars: 2000,
  align: true,
  // Retention is opt-in. 0 means keep finished audiobooks forever; the storage
  // budget below is what protects the disk, and it refuses new work instead of
  // deleting existing output.
  retentionDays: 0,
  storageBudgetGb: 20
};

const GIB = 1024 * 1024 * 1024;

let cached = null;

function get() {
  if (cached) return cached;

  let saved = {};
  try {
    saved = JSON.parse(fs.readFileSync(CONFIG_FILE, 'utf8'));
  } catch {
    saved = {};
  }

  const cfg = { ...DEFAULTS, ...saved };
  if (process.env.KOKORO_URL) cfg.ttsUrl = process.env.KOKORO_URL;
  if (process.env.TTS_CHUNK_CHARS) cfg.chunkChars = Number(process.env.TTS_CHUNK_CHARS);

  cfg.ttsUrl = String(cfg.ttsUrl || DEFAULTS.ttsUrl).replace(/\/+$/, '');
  // Only a loopback endpoint is trusted by default. Sending manuscript text to
  // a remote host must be an explicit, documented opt-in.
  if (!isLoopbackUrl(cfg.ttsUrl) && process.env.ALLOW_REMOTE_TTS !== '1') {
    cfg.ttsUrl = DEFAULTS.ttsUrl;
  }
  cfg.chunkChars = clampInt(cfg.chunkChars, 500, 8000, DEFAULTS.chunkChars);
  cfg.align = cfg.align !== false;
  cfg.retentionDays = clampInt(cfg.retentionDays, 0, 365, DEFAULTS.retentionDays);
  cfg.storageBudgetGb = clampInt(cfg.storageBudgetGb, 1, 2000, DEFAULTS.storageBudgetGb);
  cached = cfg;
  return cfg;
}

function update(patch) {
  const current = get();
  const next = { ...current };
  if (patch.chunkChars !== undefined && patch.chunkChars !== '' && patch.chunkChars !== null) {
    next.chunkChars = clampInt(patch.chunkChars, 500, 8000, current.chunkChars);
  }
  if (patch.align !== undefined) next.align = Boolean(patch.align);
  if (patch.retentionDays !== undefined && patch.retentionDays !== '' && patch.retentionDays !== null) {
    next.retentionDays = clampInt(patch.retentionDays, 0, 365, current.retentionDays);
  }
  if (
    patch.storageBudgetGb !== undefined &&
    patch.storageBudgetGb !== '' &&
    patch.storageBudgetGb !== null
  ) {
    next.storageBudgetGb = clampInt(patch.storageBudgetGb, 1, 2000, current.storageBudgetGb);
  }
  try {
    fs.mkdirSync(DATA_DIR, { recursive: true });
    fs.writeFileSync(
      CONFIG_FILE,
      JSON.stringify(
        {
          chunkChars: next.chunkChars,
          align: next.align,
          retentionDays: next.retentionDays,
          storageBudgetGb: next.storageBudgetGb
        },
        null,
        2
      )
    );
  } catch {
    /* keep the in-memory settings */
  }
  cached = next;
  return next;
}

function clampInt(value, min, max, fallback) {
  const number = Math.round(Number(value));
  if (!Number.isFinite(number)) return fallback;
  return Math.min(max, Math.max(min, number));
}

function storageBudgetBytes() {
  return get().storageBudgetGb * GIB;
}

// Returns a user-facing refusal message when the disk budget is already full.
// Callers must refuse to create new work rather than deleting existing output.
function storageBudgetError(usedBytes) {
  const used = Number(usedBytes) || 0;
  const budget = storageBudgetBytes();
  if (used < budget) return null;
  const usedGb = (used / GIB).toFixed(1);
  return (
    `The ${get().storageBudgetGb} GB storage budget is full (${usedGb} GB used). ` +
    'Delete finished jobs in Settings → Storage, or raise the budget, before starting another audiobook.'
  );
}

function publicSettings() {
  const cfg = get();
  return {
    version: require('../package.json').version,
    provider: 'kokoro',
    model: 'Kokoro-82M',
    modelUrl: 'https://huggingface.co/hexgrad/Kokoro-82M',
    license: 'Apache-2.0',
    sampleRate: 24000,
    chunkChars: cfg.chunkChars,
    align: cfg.align,
    retentionDays: cfg.retentionDays,
    storageBudgetGb: cfg.storageBudgetGb,
    storageBudgetBytes: cfg.storageBudgetGb * GIB,
    ttsUrl: cfg.ttsUrl
  };
}

module.exports = {
  DATA_DIR,
  DEFAULTS,
  TTS_TOKEN,
  isLoopbackUrl,
  get,
  update,
  publicSettings,
  storageBudgetBytes,
  storageBudgetError
};
