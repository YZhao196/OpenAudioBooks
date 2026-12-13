'use strict';

const fs = require('fs');
const path = require('path');
const crypto = require('crypto');
const config = require('./config');
const tts = require('./tts');
const { scrubPaths } = require('./sanitize');
const { chunkText, tokenize, tokenizeIndexed } = require('./chunk');
const {
  concatMp3,
  slug,
  buildZip,
  parseWav,
  pcmToWav,
  encodeMp3,
  encodePcmToMp3
} = require('./audio');

const JOBS_DIR = path.join(config.DATA_DIR, 'jobs');
const jobs = new Map();
const chunksByJob = new Map();
const clients = new Map();
const textCache = new Map();
const aborters = new Map();

const MAX_JOBS = 200;

function isSafeChapterFile(name) {
  if (typeof name !== 'string' || !name || name.length > 200) return false;
  if (path.isAbsolute(name)) return false;
  if (/[\\/]/.test(name) || name.includes('..')) return false;
  if (path.basename(name) !== name) return false;
  return /\.mp3$/i.test(name);
}

class JobError extends Error {
  constructor(message, status = 400) {
    super(message);
    this.status = status;
  }
}

function jobDir(id) {
  return path.join(JOBS_DIR, id);
}

function round2(value) {
  return Math.round(value * 100) / 100;
}

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function publicJob(job) {
  return {
    id: job.id,
    createdAt: job.createdAt,
    updatedAt: job.updatedAt,
    title: job.title,
    format: job.format,
    voice: job.voice,
    speed: job.speed,
    status: job.status,
    chars: job.chars,
    words: job.words,
    totalRequests: job.totalRequests,
    completedRequests: job.completedRequests,
    charsUsed: job.charsUsed,
    message: scrubPaths(job.message),
    error: scrubPaths(job.error),
    startedAt: job.startedAt,
    finishedAt: job.finishedAt,
    audio: job.audio,
    zip: job.zip,
    engine: job.engine,
    chapters: job.chapters
      .filter((c) => c.status !== 'skipped')
      .map((c) => ({
        index: c.index,
        title: c.title,
        chars: c.chars,
        words: c.words,
        requests: c.requests,
        completed: c.completed,
        status: c.status,
        error: scrubPaths(c.error || ''),
        durationSec: c.durationSec,
        bytes: c.bytes,
        file: c.file || ''
      }))
  };
}

function persist(job) {
  job.updatedAt = Date.now();
  try {
    fs.writeFileSync(path.join(jobDir(job.id), 'job.json'), JSON.stringify(publicJob(job), null, 2));
  } catch {
    /* non-fatal */
  }
}

function persistTimeline(job) {
  try {
    fs.writeFileSync(path.join(jobDir(job.id), 'timeline.json'), JSON.stringify({ chapters: job.timeline || [] }));
  } catch {
    /* non-fatal */
  }
}

function emit(job) {
  const set = clients.get(job.id);
  if (!set) return;
  const payload = `data: ${JSON.stringify(publicJob(job))}\n\n`;
  for (const res of [...set]) {
    try {
      res.write(payload);
    } catch {
      set.delete(res);
    }
  }
}


function readJobBook(id) {
  if (textCache.has(id)) return textCache.get(id);
  try {
    const parsed = JSON.parse(fs.readFileSync(path.join(jobDir(id), 'book.json'), 'utf8'));
    textCache.set(id, parsed);
    return parsed;
  } catch {
    return null;
  }
}

function proportionalTimes(text, duration) {
  const indexed = tokenizeIndexed(text);
  const totalChars = Math.max(1, String(text).length);
  return indexed.map((token) => (token.index / totalChars) * Math.max(0, duration));
}

function heardFromSegments(segments) {
  const heard = [];
  for (const segment of segments || []) {
    const segmentStart = Number(segment.startSec) || 0;
    for (const word of segment.words || []) {
      const tokens = tokenize(word.text);
      if (!tokens.length) continue;
      const start = Number.isFinite(Number(word.startSec)) ? Number(word.startSec) : segmentStart;
      const end = Number.isFinite(Number(word.endSec)) ? Number(word.endSec) : start + 0.12;
      if (tokens.length === 1) {
        heard.push({ text: tokens[0], start });
      } else {
        const span = Math.max(0.06, end - start);
        tokens.forEach((token, index) => heard.push({ text: token, start: start + (index / tokens.length) * span }));
      }
    }
  }
  return heard;
}

function heardFromWords(words) {
  const heard = [];
  for (const word of words || []) {
    const tokens = tokenize(word.text);
    if (!tokens.length) continue;
    const start = Number(word.startSec) || 0;
    const end = Number(word.endSec) || start + 0.12;
    if (tokens.length === 1) {
      heard.push({ text: tokens[0], start });
    } else {
      const span = Math.max(0.06, end - start);
      tokens.forEach((token, index) => heard.push({ text: token, start: start + (index / tokens.length) * span }));
    }
  }
  return heard;
}

function alignHeardTimes(text, heard) {
  const source = tokenize(text);
  if (!source.length) return [];
  if (!heard.length) return null;
  const norm = (value) => value.toLowerCase();
  if (heard.length === source.length && source.every((token, i) => norm(token) === norm(heard[i].text))) {
    return heard.map((word) => word.start);
  }

  // Tokenisation can drift on numbers, contractions and hyphenation. Align the
  // two sequences with an LCS so most words keep their real timestamps, then
  // interpolate only the few unmatched ones.
  const n = source.length;
  const m = heard.length;
  const dp = Array.from({ length: n + 1 }, () => new Uint16Array(m + 1));
  for (let i = n - 1; i >= 0; i -= 1) {
    const row = dp[i];
    const next = dp[i + 1];
    for (let j = m - 1; j >= 0; j -= 1) {
      row[j] =
        norm(source[i]) === norm(heard[j].text)
          ? next[j + 1] + 1
          : Math.max(next[j], row[j + 1]);
    }
  }

  const pairs = [];
  let i = 0;
  let j = 0;
  while (i < n && j < m) {
    if (norm(source[i]) === norm(heard[j].text)) {
      pairs.push([i, j]);
      i += 1;
      j += 1;
    } else if (dp[i + 1][j] >= dp[i][j + 1]) {
      i += 1;
    } else {
      j += 1;
    }
  }
  if (!pairs.length || pairs.length < Math.min(3, n * 0.2)) return null;

  const times = new Array(n);
  for (const [sourceIndex, heardIndex] of pairs) times[sourceIndex] = heard[heardIndex].start;

  const pace =
    pairs.length > 1
      ? (heard[pairs[pairs.length - 1][1]].start - heard[pairs[0][1]].start) /
        Math.max(1, pairs[pairs.length - 1][0] - pairs[0][0])
      : 0.15;
  const step = Math.max(0.05, pace);

  const first = pairs[0];
  for (let k = 0; k < first[0]; k += 1) {
    times[k] = Math.max(0, times[first[0]] - (first[0] - k) * step);
  }
  for (let p = 0; p < pairs.length - 1; p += 1) {
    const [i1, j1] = pairs[p];
    const [i2, j2] = pairs[p + 1];
    const t1 = heard[j1].start;
    const t2 = heard[j2].start;
    for (let k = i1 + 1; k < i2; k += 1) {
      times[k] = t1 + ((t2 - t1) * (k - i1)) / (i2 - i1);
    }
  }
  const last = pairs[pairs.length - 1];
  for (let k = last[0] + 1; k < n; k += 1) {
    times[k] = times[last[0]] + (k - last[0]) * step;
  }
  return times;
}

function timesFromSegments(text, segments) {
  return alignHeardTimes(text, heardFromSegments(segments));
}

function timesFromWords(text, words) {
  return alignHeardTimes(text, heardFromWords(words));
}

// Never evict finished audiobooks to make room. When the cap is reached the
// user must delete jobs explicitly from Settings → Storage.
function jobCapacityError(count = jobs.size) {
  if (count < MAX_JOBS) return null;
  return new JobError(
    `The job limit (${MAX_JOBS}) has been reached. Delete finished jobs in Settings → Storage before starting another audiobook.`,
    507
  );
}

function createJob(book, options) {
  const indexes = Array.isArray(options.chapters) ? [...new Set(options.chapters.map(Number))] : [];
  const selected = indexes.map((i) => book.chapters[i]).filter(Boolean);
  if (!selected.length) throw new JobError('Select at least one chapter.');
  if (!options.voice) throw new JobError('Choose a voice.');

  const capacityError = jobCapacityError();
  if (capacityError) throw capacityError;

  const cfg = config.get();
  const id = crypto.randomUUID();
  fs.mkdirSync(jobDir(id), { recursive: true });
  fs.writeFileSync(
    path.join(jobDir(id), 'book.json'),
    JSON.stringify({
      title: book.title,
      chapters: book.chapters.map((c) => ({ index: c.index, title: c.title, text: c.text }))
    })
  );

  const chapters = book.chapters.map((chapter) => ({
    index: chapter.index,
    title: chapter.title,
    chars: chapter.chars,
    words: chapter.words,
    requests: 0,
    completed: 0,
    status: 'skipped',
    error: '',
    file: '',
    durationSec: chapter.seconds,
    bytes: 0
  }));

  let totalRequests = 0;
  let chars = 0;
  let words = 0;
  const plans = new Map();

  for (const chapter of selected) {
    const chunks = chunkText(chapter.text, cfg.chunkChars);
    const record = chapters[chapter.index];
    record.requests = chunks.length;
    record.status = 'queued';
    plans.set(chapter.index, chunks);
    totalRequests += chunks.length;
    chars += chapter.chars;
    words += chapter.words;
  }

  const job = {
    id,
    createdAt: Date.now(),
    updatedAt: Date.now(),
    title: book.title,
    format: book.format,
    voice: options.voice,
    speed: Number(options.speed) || 1,
    status: 'queued',
    chars,
    words,
    totalRequests,
    completedRequests: 0,
    charsUsed: 0,
    message: `Queued ${totalRequests} part${totalRequests === 1 ? '' : 's'}.`,
    error: '',
    startedAt: 0,
    finishedAt: 0,
    audio: false,
    zip: false,
    engine: String(options.voice).startsWith('piper_') ? 'Piper (fast)' : 'Kokoro-82M',
    chapters,
    timeline: [],
    cancelRequested: false
  };

  jobs.set(id, job);
  chunksByJob.set(id, plans);
  persist(job);
  setTimeout(() => run(job).catch(() => {}), 30);
  return publicJob(job);
}

async function run(job) {
  if (job.cancelRequested || job.status === 'cancelled') return;

  job.status = 'running';
  job.startedAt = Date.now();
  job.message = 'Starting the local engine…';
  persist(job);
  emit(job);

  const plans = chunksByJob.get(job.id) || new Map();
  const controller = new AbortController();
  aborters.set(job.id, controller);
  const timeline = [];
  const bookPcmPath = path.join(jobDir(job.id), 'book.pcm');
  fs.writeFileSync(bookPcmPath, Buffer.alloc(0));
  let bookFormat = null;
  let chapterStart = 0;

  try {
    for (const chapter of job.chapters) {
      if (chapter.status !== 'queued') continue;
      if (job.cancelRequested) throw new Error('__cancelled__');

      chapter.status = 'running';
      job.message = `Chapter ${chapter.index + 1}: ${chapter.title}`;
      persist(job);
      emit(job);

      const chunks = plans.get(chapter.index) || [];
      const pcmParts = [];
      const wordTimes = [];
      let chapterDuration = 0;
      let format = null;

      for (let i = 0; i < chunks.length; i++) {
        if (job.cancelRequested) throw new Error('__cancelled__');
        job.message = `Synthesising “${chapter.title}” · part ${i + 1} of ${chunks.length}`;
        emit(job);

        let result;
        try {
          result = await tts.synthesize(chunks[i], {
            voice: job.voice,
            speed: job.speed,
            align: config.get().align !== false,
            signal: controller.signal
          });
        } catch (error) {
          if (job.cancelRequested) throw new Error('__cancelled__');
          job.message = `Retrying after an engine error…`;
          emit(job);
          await sleep(2000);
          result = await tts.synthesize(chunks[i], {
            voice: job.voice,
            speed: job.speed,
            align: config.get().align !== false,
            signal: controller.signal
          });
        }

        const wav = parseWav(result.wav);
        if (wav.bits !== 16) throw new Error('Kokoro returned an unsupported audio depth.');
        const duration = wav.pcm.length / (wav.sampleRate * wav.channels * (wav.bits / 8));
        const times =
          timesFromWords(chunks[i], result.words) ||
          timesFromSegments(chunks[i], result.segments) ||
          proportionalTimes(chunks[i], duration);
        for (const time of times) wordTimes.push(chapterDuration + Math.min(time, duration));

        pcmParts.push(wav.pcm);
        chapterDuration += duration;
        format = wav;
        job.charsUsed += chunks[i].length;
        chapter.completed += 1;
        job.completedRequests += 1;
        persist(job);
        emit(job);
      }

      if (!pcmParts.length) throw new Error('Kokoro produced no audio for this chapter.');

      job.message = `Encoding “${chapter.title}” to MP3…`;
      emit(job);

      const pcm = Buffer.concat(pcmParts);
      fs.appendFileSync(bookPcmPath, pcm);
      if (!bookFormat) bookFormat = { sampleRate: format.sampleRate, channels: format.channels, bits: format.bits };

      const pcmDuration = pcm.length / (format.sampleRate * format.channels * (format.bits / 8));
      const tmpWav = path.join(jobDir(job.id), `.chapter-${chapter.index}.wav`);
      fs.writeFileSync(tmpWav, pcmToWav(pcm, format.sampleRate, format.channels, format.bits));

      const file = `${String(chapter.index + 1).padStart(3, '0')}-${slug(chapter.title)}.mp3`;
      const mp3Path = path.join(jobDir(job.id), file);
      await encodeMp3(tmpWav, mp3Path);
      fs.rmSync(tmpWav, { force: true });

      chapter.file = file;
      chapter.bytes = fs.statSync(mp3Path).size;
      chapter.durationSec = Math.max(1, Math.round(pcmDuration));
      chapter.status = 'done';

      timeline.push({
        index: chapter.index,
        startSec: round2(chapterStart),
        durationSec: round2(pcmDuration),
        wordTimes: wordTimes.map(round2)
      });
      chapterStart += pcmDuration;
      job.timeline = timeline;
      persistTimeline(job);

      job.message = `Finished “${chapter.title}”.`;
      persist(job);
      emit(job);
    }

    job.message = 'Encoding the full book MP3…';
    emit(job);
    await assemble(job, bookPcmPath, bookFormat);

    job.status = 'done';
    job.finishedAt = Date.now();
    job.message = `Audiobook ready — ${job.completedRequests} part${job.completedRequests === 1 ? '' : 's'} synthesized.`;
    persist(job);
    emit(job);
  } catch (error) {
    const cancelled = error.message === '__cancelled__' || job.cancelRequested;
    job.status = cancelled ? 'cancelled' : 'error';
    job.finishedAt = Date.now();
    job.message = cancelled ? 'Cancelled.' : 'Generation failed.';
    job.error = cancelled ? '' : error.message || 'Unknown error.';
    for (const chapter of job.chapters) {
      if (chapter.status === 'running') chapter.status = cancelled ? 'skipped' : 'error';
      if (chapter.status === 'queued') chapter.status = 'skipped';
    }
    fs.rmSync(bookPcmPath, { force: true });
    for (const file of fs.readdirSync(jobDir(job.id))) {
      if (file.startsWith('.chapter-') && file.endsWith('.wav')) {
        fs.rmSync(path.join(jobDir(job.id), file), { force: true });
      }
    }
    persist(job);
    emit(job);
  } finally {
    chunksByJob.delete(job.id);
    aborters.delete(job.id);
  }
}

async function assemble(job, bookPcmPath, bookFormat) {
  const done = job.chapters.filter(
    (c) => c.status === 'done' && isSafeChapterFile(c.file)
  );
  const combined = path.join(jobDir(job.id), 'audiobook.mp3');

  if (done.length && bookFormat) {
    await encodePcmToMp3(bookPcmPath, combined, bookFormat.sampleRate, bookFormat.channels);
    job.audio = fs.existsSync(combined) && fs.statSync(combined).size > 0;
  } else {
    job.audio = false;
  }
  fs.rmSync(bookPcmPath, { force: true });

  const entries = done.map((chapter) => ({
    name: `${String(chapter.index + 1).padStart(3, '0')} - ${slug(chapter.title)}.mp3`,
    buffer: fs.readFileSync(path.join(jobDir(job.id), chapter.file))
  }));

  const minutes = Math.round(done.reduce((sum, c) => sum + c.durationSec, 0) / 60);
  const manifest = [
    job.title,
    '',
    `Voice: ${job.voice}`,
    `Chapters: ${done.length}`,
    `Approx. length: ${minutes} min`,
    `Generated: ${new Date().toISOString().slice(0, 10)}`,
    '',
    ...done.map(
      (c, i) => `${String(i + 1).padStart(3, '0')}  ${c.title}  (${Math.max(1, Math.round(c.durationSec / 60))} min)`
    )
  ].join('\n');
  entries.push({ name: 'chapters.txt', buffer: Buffer.from(manifest, 'utf8') });

  fs.writeFileSync(path.join(jobDir(job.id), 'audiobook.zip'), buildZip(entries));
  job.zip = true;
}

function getJob(id) {
  return jobs.get(id) || null;
}

function getChapterText(id, index) {
  const job = jobs.get(id);
  if (!job) return null;
  const book = readJobBook(id);
  if (!book) return null;
  const state = job.chapters.find((c) => c.index === Number(index));
  if (!state || state.status === 'skipped') return null;
  return (book.chapters || []).find((c) => c.index === Number(index)) || null;
}

function getTimeline(id, index) {
  const job = jobs.get(id);
  if (!job) return null;
  return (job.timeline || []).find((entry) => entry.index === Number(index)) || null;
}

function getManuscript(id) {
  const job = jobs.get(id);
  if (!job) return null;
  const book = readJobBook(id);
  if (!book) return null;
  const timeline = job.timeline || [];
  const states = new Map(job.chapters.map((chapter) => [chapter.index, chapter]));
  return {
    title: book.title,
    audio: Boolean(job.audio),
    chapters: (book.chapters || [])
      .filter((chapter) => states.get(chapter.index)?.status !== 'skipped')
      .map((chapter) => ({
        index: chapter.index,
        title: chapter.title,
        text: chapter.text,
        timing: timeline.find((entry) => entry.index === chapter.index) || null,
        status: states.get(chapter.index)?.status || 'queued'
      }))
  };
}

function listJobs() {
  return [...jobs.values()].sort((a, b) => b.createdAt - a.createdAt).map(publicJob);
}

function cancel(id) {
  const job = jobs.get(id);
  if (!job) throw new JobError('Job not found.', 404);
  if (job.status === 'queued' || job.status === 'running') {
    job.cancelRequested = true;
    job.message = 'Cancelling…';
    aborters.get(id)?.abort();
    if (job.status === 'queued') {
      job.status = 'cancelled';
      job.finishedAt = Date.now();
      job.message = 'Cancelled.';
      for (const chapter of job.chapters) if (chapter.status === 'queued') chapter.status = 'skipped';
    }
    persist(job);
    emit(job);
  }
  return publicJob(job);
}

function remove(id) {
  const job = jobs.get(id);
  if (!job) throw new JobError('Job not found.', 404);
  if (job.status === 'running' || job.status === 'queued') {
    throw new JobError('Cancel this job before removing it.', 409);
  }
  jobs.delete(id);
  chunksByJob.delete(id);
  clients.delete(id);
  textCache.delete(id);
  fs.rmSync(jobDir(id), { recursive: true, force: true });
}

function subscribe(id, req, res) {
  const job = jobs.get(id);
  if (!job) {
    res.status(404).json({ error: 'Job not found.' });
    return;
  }
  res.writeHead(200, {
    'Content-Type': 'text/event-stream',
    'Cache-Control': 'no-cache, no-transform',
    Connection: 'keep-alive',
    'X-Accel-Buffering': 'no'
  });
  res.write('retry: 3000\n\n');
  res.write(`data: ${JSON.stringify(publicJob(job))}\n\n`);

  let set = clients.get(id);
  if (!set) {
    set = new Set();
    clients.set(id, set);
  }
  set.add(res);

  const heartbeat = setInterval(() => {
    try {
      res.write(': keep-alive\n\n');
    } catch {
      clearInterval(heartbeat);
    }
  }, 15000);

  req.on('close', () => {
    clearInterval(heartbeat);
    set.delete(res);
    if (!set.size) clients.delete(id);
  });
}

function loadJobs() {
  fs.mkdirSync(JOBS_DIR, { recursive: true });
  for (const name of fs.readdirSync(JOBS_DIR)) {
    const file = path.join(JOBS_DIR, name, 'job.json');
    if (!fs.existsSync(file)) continue;
    try {
      const saved = JSON.parse(fs.readFileSync(file, 'utf8'));
      // The persisted id must match its directory and be a UUID; otherwise a
      // tampered job.json could drive path joins elsewhere.
      if (saved.id !== name || !/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(saved.id)) {
        continue;
      }
      if (saved.status === 'running' || saved.status === 'queued') {
        saved.status = 'interrupted';
        saved.message = 'The app restarted before this job finished.';
        for (const chapter of saved.chapters || []) {
          if (chapter.status === 'running') {
            chapter.status = 'error';
            chapter.error = 'Interrupted when the app restarted.';
          } else if (chapter.status === 'queued') {
            chapter.status = 'skipped';
          }
        }
      }
      saved.cancelRequested = false;
      for (const chapter of saved.chapters || []) {
        if (chapter.file && !isSafeChapterFile(chapter.file)) chapter.file = '';
        if (chapter.file) continue;
        const prefix = `${String(chapter.index + 1).padStart(3, '0')}-`;
        const match = fs.readdirSync(path.join(JOBS_DIR, name)).find((entry) => entry.startsWith(prefix) && entry.endsWith('.mp3'));
        if (match) chapter.file = match;
      }
      if (fs.existsSync(path.join(JOBS_DIR, name, 'audiobook.mp3'))) saved.audio = true;
      if (fs.existsSync(path.join(JOBS_DIR, name, 'audiobook.zip'))) saved.zip = true;
      try {
        const timeline = JSON.parse(fs.readFileSync(path.join(JOBS_DIR, name, 'timeline.json'), 'utf8'));
        saved.timeline = timeline.chapters || [];
      } catch {
        saved.timeline = [];
      }
      jobs.set(saved.id, saved);
    } catch {
      /* skip malformed */
    }
  }
}

module.exports = {
  JobError,
  MAX_JOBS,
  jobCapacityError,
  createJob,
  getJob,
  getChapterText,
  getTimeline,
  getManuscript,
  listJobs,
  cancel,
  remove,
  subscribe,
  loadJobs,
  publicJob,
  jobDir,
  isSafeChapterFile
};
