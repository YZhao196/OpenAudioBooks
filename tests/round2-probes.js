'use strict';

// Round 2 functional probes for the behavioural and defence-in-depth fixes.
// Run with: node tests/round2-probes.js

const assert = require('assert');
const path = require('path');
const { spawn } = require('child_process');

const ROOT = path.join(__dirname, '..');
const config = require(path.join(ROOT, 'src', 'config'));
const jobs = require(path.join(ROOT, 'src', 'jobs'));
const engine = require(path.join(ROOT, 'src', 'engine'));
const { pythonCommand } = require(path.join(ROOT, 'src', 'python'));
const { scrubPaths } = require(path.join(ROOT, 'src', 'sanitize'));

let failures = 0;
function check(name, fn) {
  try {
    fn();
    console.log(`ok - ${name}`);
  } catch (error) {
    failures += 1;
    console.error(`not ok - ${name}: ${error.message}`);
  }
}

check('retention default is unlimited (0) so nothing is silently deleted', () => {
  assert.strictEqual(config.DEFAULTS.retentionDays, 0);
});

check('storage budget is enforced and refuses work when full', () => {
  const budget = config.storageBudgetBytes();
  assert.ok(budget > 0);
  assert.strictEqual(config.storageBudgetError(budget - 1), null);
  const message = config.storageBudgetError(budget);
  assert.ok(message && /storage budget/i.test(message));
});

check('job cap refuses work instead of deleting the oldest jobs', () => {
  assert.strictEqual(jobs.jobCapacityError(jobs.MAX_JOBS - 1), null);
  const error = jobs.jobCapacityError(jobs.MAX_JOBS);
  assert.ok(error, 'expected a capacity error at the cap');
  assert.strictEqual(error.status, 507);
  assert.ok(/delete finished jobs/i.test(error.message));
});

check('tool-output paths are scrubbed before reaching clients', () => {
  assert.strictEqual(scrubPaths('ffmpeg failed: C:\\Users\\me\\secret.mp3'), 'ffmpeg failed: [path]');
  assert.strictEqual(scrubPaths('error at /home/me/secret.wav'), 'error at [path]');
  assert.strictEqual(scrubPaths('http://127.0.0.1:8765/health stays'), 'http://127.0.0.1:8765/health stays');
});

check('PID verification rejects this process and unknown PIDs', () => {
  assert.strictEqual(engine._pidLooksLikeEngine(process.pid), false);
  assert.strictEqual(engine._pidLooksLikeEngine(999999), false);
});

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

async function main() {
  // An unrelated long-lived process must not look like the TTS engine.
  const unrelated = spawn(process.execPath, ['-e', 'setTimeout(() => {}, 8000)'], { stdio: 'ignore' });
  await sleep(500);
  check('PID verification rejects an unrelated process', () => {
    assert.strictEqual(engine._pidLooksLikeEngine(unrelated.pid), false);
  });
  unrelated.kill();

  // A real tts_service.py command line must be recognised (Windows CIM check).
  const service = spawn(
    pythonCommand(),
    ['tts_service.py', '--no-preload', '--port', '0'],
    {
      cwd: ROOT,
      env: { ...process.env, TTS_SERVICE_TOKEN: 'round2-probe-token', PYTHONUNBUFFERED: '1' },
      stdio: 'ignore',
      windowsHide: true
    }
  );
  await sleep(2500);
  check('PID verification accepts tts_service.py', () => {
    assert.strictEqual(engine._pidLooksLikeEngine(service.pid), true);
  });
  service.kill();

  if (failures) {
    console.error(`\n${failures} probe(s) failed.`);
    process.exitCode = 1;
  } else {
    console.log('\nAll Round 2 Node probes passed.');
  }
}

main().catch((error) => {
  console.error(error);
  process.exitCode = 1;
});
