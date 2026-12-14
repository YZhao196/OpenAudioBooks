'use strict';

const fs = require('fs');
const path = require('path');
const config = require('./config');

const TTS_TMP_DIR = path.join(config.DATA_DIR, 'tts-tmp');

class TtsError extends Error {
  constructor(message, { status = 0 } = {}) {
    super(message);
    this.name = 'TtsError';
    this.status = status;
  }
}

function serviceUrl() {
  return config.get().ttsUrl.replace(/\/+$/, '');
}

function authHeaders() {
  // The per-launch token authenticates our own loopback service. Never send it
  // to an operator-approved remote endpoint.
  if (!config.isLoopbackUrl(serviceUrl())) return {};
  return { 'x-tts-token': config.TTS_TOKEN };
}

// The engine returns a WAV path. Only paths inside data/tts-tmp may be read or
// deleted, so a hostile endpoint cannot nominate an arbitrary local file.
function containedTtsFile(value) {
  const resolved = path.resolve(String(value || ''));
  const root = path.resolve(TTS_TMP_DIR);
  const fold = (p) => (process.platform === 'win32' ? p.toLowerCase() : p);
  const target = fold(resolved);
  const prefix = fold(root + path.sep);
  if (target === fold(root) || !target.startsWith(prefix)) {
    throw new TtsError('The speech engine returned an unexpected audio path.');
  }
  return resolved;
}

async function voices({ all = false } = {}) {
  let res;
  try {
    res = await fetch(`${serviceUrl()}/voices${all ? '?all=1' : ''}`, {
      headers: authHeaders(),
      signal: AbortSignal.timeout(10000)
    });
  } catch {
    throw new TtsError('The Kokoro engine is not running yet. Wait for it to load, or check Settings.');
  }
  const data = await res.json().catch(() => ({}));
  if (!res.ok) throw new TtsError(data.error || `Kokoro returned HTTP ${res.status}.`);
  if (!Array.isArray(data.voices)) throw new TtsError('Kokoro returned no voices.');
  return data.voices;
}

async function synthesize(text, { voice = 'af_heart', speed = 1, align = true, signal } = {}) {
  let res;
  try {
    res = await fetch(`${serviceUrl()}/synthesize`, {
      method: 'POST',
      headers: { 'content-type': 'application/json', ...authHeaders() },
      body: JSON.stringify({ text, voice, speed, align }),
      signal: signal || AbortSignal.timeout(15 * 60 * 1000)
    });
  } catch {
    throw new TtsError('Lost contact with the Kokoro engine. Restart the app and try again.');
  }

  const data = await res.json().catch(() => ({}));
  if (!res.ok) throw new TtsError(data.error || `Kokoro returned HTTP ${res.status}.`, { status: res.status });
  if (!data.file) throw new TtsError('Kokoro did not return an audio file.');

  const file = containedTtsFile(data.file);
  let wav;
  try {
    wav = fs.readFileSync(file);
  } catch {
    throw new TtsError('Kokoro wrote an audio file that could not be read.');
  }
  fs.unlink(file, () => {});

  return {
    wav,
    sampleRate: Number(data.sampleRate) || 24000,
    channels: Number(data.channels) || 1,
    durationSec: Number(data.durationSec) || 0,
    segments: Array.isArray(data.segments) ? data.segments : [],
    words: Array.isArray(data.words) ? data.words : []
  };
}

module.exports = { TtsError, voices, synthesize };
