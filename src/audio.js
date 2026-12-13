'use strict';

const AdmZip = require('adm-zip');
const { execFile, spawnSync } = require('child_process');
const { scrubPaths } = require('./sanitize');

const FFMPEG = process.env.FFMPEG_PATH || 'ffmpeg';
let ffmpegOk;

function stripMp3Tags(buffer) {
  let start = 0;
  let end = buffer.length;

  if (buffer.length > 10 && buffer[0] === 0x49 && buffer[1] === 0x44 && buffer[2] === 0x33) {
    const size = ((buffer[6] & 0x7f) << 21) | ((buffer[7] & 0x7f) << 14) | ((buffer[8] & 0x7f) << 7) | (buffer[9] & 0x7f);
    start = 10 + size + (buffer[5] & 0x10 ? 10 : 0);
  }
  if (end - start >= 128 && buffer[end - 128] === 0x54 && buffer[end - 127] === 0x41 && buffer[end - 126] === 0x47) {
    end -= 128;
  }
  return start || end !== buffer.length ? buffer.subarray(start, end) : buffer;
}

function concatMp3(buffers) {
  const playable = buffers.filter((b) => Buffer.isBuffer(b) && b.length);
  if (!playable.length) return Buffer.alloc(0);
  return Buffer.concat(playable.map(stripMp3Tags));
}

function slug(value) {
  return (
    String(value || 'chapter')
      .toLowerCase()
      .replace(/[^a-z0-9]+/g, '-')
      .replace(/^-+|-+$/g, '')
      .slice(0, 48) || 'chapter'
  );
}

const MP3_BITRATES = {
  v1l1: [0, 32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448],
  v1l2: [0, 32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384],
  v1l3: [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320],
  v2l1: [0, 32, 48, 56, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256],
  v2l2: [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160]
};
const MP3_RATES = {
  3: [44100, 48000, 32000],
  2: [22050, 24000, 16000],
  0: [11025, 12000, 8000]
};

// Sums MPEG audio frames. Used for chapter offsets in the word timeline and
// for real durations in the UI, without shelling out to ffprobe.
function mp3Duration(buffer) {
  if (!Buffer.isBuffer(buffer) || buffer.length < 4) return 0;
  let offset = 0;
  if (buffer[0] === 0x49 && buffer[1] === 0x44 && buffer[2] === 0x33) {
    const size = ((buffer[6] & 0x7f) << 21) | ((buffer[7] & 0x7f) << 14) | ((buffer[8] & 0x7f) << 7) | (buffer[9] & 0x7f);
    offset = 10 + size + (buffer[5] & 0x10 ? 10 : 0);
  }

  let samples = 0;
  let sampleRate = 0;
  let guard = 0;
  const end = buffer.length - (buffer.length >= 128 && buffer[buffer.length - 128] === 0x54 ? 128 : 0);

  while (offset + 4 <= end && guard++ < 2000000) {
    if (buffer[offset] !== 0xff || (buffer[offset + 1] & 0xe0) !== 0xe0) {
      offset += 1;
      continue;
    }
    const versionBits = (buffer[offset + 1] >> 3) & 3;
    const layerBits = (buffer[offset + 1] >> 1) & 3;
    const bitrateIndex = (buffer[offset + 2] >> 4) & 0x0f;
    const rateIndex = (buffer[offset + 2] >> 2) & 3;
    const padding = (buffer[offset + 2] >> 1) & 1;
    if (versionBits === 1 || layerBits === 0 || bitrateIndex === 0 || bitrateIndex === 15 || rateIndex === 3) {
      offset += 1;
      continue;
    }

    const rates = MP3_RATES[versionBits];
    if (!rates) {
      offset += 1;
      continue;
    }
    sampleRate = rates[rateIndex];
    let bitrate;
    let frameLength;
    let frameSamples;
    if (versionBits === 3) {
      bitrate = (layerBits === 3 ? MP3_BITRATES.v1l1 : layerBits === 2 ? MP3_BITRATES.v1l2 : MP3_BITRATES.v1l3)[bitrateIndex];
      frameSamples = layerBits === 3 ? 384 : 1152;
      frameLength = layerBits === 3
        ? Math.floor((12 * bitrate * 1000) / sampleRate + padding) * 4
        : Math.floor((144 * bitrate * 1000) / sampleRate + padding);
    } else {
      bitrate = (layerBits === 3 ? MP3_BITRATES.v2l1 : MP3_BITRATES.v2l2)[bitrateIndex];
      frameSamples = layerBits === 3 ? 384 : layerBits === 2 ? 1152 : 576;
      frameLength = layerBits === 3
        ? Math.floor((12 * bitrate * 1000) / sampleRate + padding) * 4
        : Math.floor(((layerBits === 2 ? 144 : 72) * bitrate * 1000) / sampleRate + padding);
    }
    if (!bitrate || frameLength < 4) {
      offset += 1;
      continue;
    }
    samples += frameSamples;
    offset += frameLength;
  }

  return sampleRate ? samples / sampleRate : 0;
}

function buildZip(entries) {
  const zip = new AdmZip();
  const used = new Set();
  for (const entry of entries) {
    let name = entry.name;
    if (used.has(name)) {
      const dot = name.lastIndexOf('.');
      name = dot > 0 ? `${name.slice(0, dot)}-${used.size}${name.slice(dot)}` : `${name}-${used.size}`;
    }
    used.add(name);
    zip.addFile(name, entry.buffer);
  }
  return zip.toBuffer();
}

function parseWav(buffer) {
  if (buffer.length < 44 || buffer.toString('ascii', 0, 4) !== 'RIFF' || buffer.toString('ascii', 8, 12) !== 'WAVE') {
    throw new Error('Kokoro returned an invalid WAV file.');
  }
  let offset = 12;
  let format = null;
  let data = null;
  while (offset + 8 <= buffer.length) {
    const id = buffer.toString('ascii', offset, offset + 4);
    const size = buffer.readUInt32LE(offset + 4);
    const start = offset + 8;
    if (id === 'fmt ' && start + 16 <= buffer.length) {
      format = {
        audioFormat: buffer.readUInt16LE(start),
        channels: buffer.readUInt16LE(start + 2),
        sampleRate: buffer.readUInt32LE(start + 4),
        bits: buffer.readUInt16LE(start + 14)
      };
    } else if (id === 'data') {
      data = buffer.subarray(start, Math.min(buffer.length, start + size));
    }
    offset = start + size + (size & 1);
  }
  if (!format || !data) throw new Error('Kokoro returned a WAV without audio data.');
  if (format.audioFormat !== 1 || format.bits !== 16) {
    throw new Error('Kokoro returned a WAV format this app cannot read (expected 16-bit PCM).');
  }
  return { pcm: data, ...format };
}

function pcmToWav(pcm, sampleRate, channels = 1, bits = 16) {
  const header = Buffer.alloc(44);
  const byteRate = sampleRate * channels * (bits / 8);
  header.write('RIFF', 0);
  header.writeUInt32LE(36 + pcm.length, 4);
  header.write('WAVE', 8);
  header.write('fmt ', 12);
  header.writeUInt32LE(16, 16);
  header.writeUInt16LE(1, 20);
  header.writeUInt16LE(channels, 22);
  header.writeUInt32LE(sampleRate, 24);
  header.writeUInt32LE(byteRate, 28);
  header.writeUInt16LE(channels * (bits / 8), 32);
  header.writeUInt16LE(bits, 34);
  header.write('data', 36);
  header.writeUInt32LE(pcm.length, 40);
  return Buffer.concat([header, pcm]);
}

function encodeMp3(wavPath, mp3Path) {
  return new Promise((resolve, reject) => {
    execFile(
      FFMPEG,
      ['-y', '-v', 'error', '-i', wavPath, '-codec:a', 'libmp3lame', '-b:a', '96k', mp3Path],
      { windowsHide: true, maxBuffer: 8 * 1024 * 1024 },
      (error, _stdout, stderr) => {
        if (error) reject(new Error(scrubPaths((stderr || '').trim() || error.message)));
        else resolve();
      }
    );
  });
}

function encodePcmToMp3(pcmPath, mp3Path, sampleRate, channels) {
  return new Promise((resolve, reject) => {
    execFile(
      FFMPEG,
      [
        '-y', '-v', 'error',
        '-f', 's16le',
        '-ar', String(sampleRate),
        '-ac', String(channels),
        '-i', pcmPath,
        '-codec:a', 'libmp3lame',
        '-b:a', '96k',
        mp3Path
      ],
      { windowsHide: true, maxBuffer: 8 * 1024 * 1024 },
      (error, _stdout, stderr) => {
        if (error) reject(new Error(scrubPaths((stderr || '').trim() || error.message)));
        else resolve();
      }
    );
  });
}

function ffmpegAvailable() {
  if (ffmpegOk === undefined) {
    ffmpegOk = spawnSync(FFMPEG, ['-version'], { windowsHide: true }).status === 0;
  }
  return ffmpegOk;
}

module.exports = {
  stripMp3Tags,
  concatMp3,
  slug,
  buildZip,
  mp3Duration,
  parseWav,
  pcmToWav,
  encodeMp3,
  encodePcmToMp3,
  ffmpegAvailable
};

