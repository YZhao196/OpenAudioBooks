'use strict';

const fs = require('fs');
const path = require('path');

const ROOT = path.join(__dirname, '..');

function pythonCommand() {
  if (process.env.KOKORO_PYTHON) return process.env.KOKORO_PYTHON;
  const candidates = [
    path.join(ROOT, '.venv', 'Scripts', 'python.exe'),
    path.join(ROOT, '.venv', 'bin', 'python'),
    'python',
    'python3'
  ];
  for (const candidate of candidates) {
    if (candidate === 'python' || candidate === 'python3') return candidate;
    if (fs.existsSync(candidate)) return candidate;
  }
  return 'python';
}

module.exports = { ROOT, pythonCommand };
