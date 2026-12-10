'use strict';

const fs = require('fs');
const config = require('./config');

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

async function voices() {
  let res;
  try {
    res = await fetch(`${serviceUrl()}/voices`, { signal: AbortSignal.timeout(10000) });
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
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ text, voice, speed, align }),
      signal: signal || AbortSignal.timeout(15 * 60 * 1000)
    });
  } catch {
    throw new TtsError('Lost contact with the Kokoro engine. Restart the app and try again.');
  }

  const data = await res.json().catch(() => ({}));
  if (!res.ok) throw new TtsError(data.error || `Kokoro returned HTTP ${res.status}.`, { status: res.status });
  if (!data.file) throw new TtsError('Kokoro did not return an audio file.');

  let wav;
  try {
    wav = fs.readFileSync(data.file);
  } catch {
    throw new TtsError('Kokoro wrote an audio file that could not be read.');
  }
  fs.unlink(data.file, () => {});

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
