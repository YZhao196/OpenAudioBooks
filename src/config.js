'use strict';

const fs = require('fs');
const path = require('path');

const DATA_DIR = path.join(__dirname, '..', 'data');
const CONFIG_FILE = path.join(DATA_DIR, 'config.json');
const ENV_FILE = path.join(__dirname, '..', '.env');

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
  retentionDays: 0
};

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
  cfg.chunkChars = clampInt(cfg.chunkChars, 500, 8000, DEFAULTS.chunkChars);
  cfg.align = cfg.align !== false;
  cfg.retentionDays = clampInt(cfg.retentionDays, 0, 365, DEFAULTS.retentionDays);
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
  try {
    fs.mkdirSync(DATA_DIR, { recursive: true });
    fs.writeFileSync(
      CONFIG_FILE,
      JSON.stringify(
        {
          chunkChars: next.chunkChars,
          align: next.align,
          retentionDays: next.retentionDays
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
    ttsUrl: cfg.ttsUrl
  };
}

module.exports = { DATA_DIR, get, update, publicSettings };
