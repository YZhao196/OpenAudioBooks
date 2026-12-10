'use strict';

const express = require('express');
const path = require('path');
const fs = require('fs');
const crypto = require('crypto');

const config = require('./src/config');
const engine = require('./src/engine');
const { extractBook } = require('./src/extract');
const tts = require('./src/tts');
const jobs = require('./src/jobs');
const { ffmpegAvailable } = require('./src/audio');

const app = express();
app.disable('x-powered-by');

const PORT = Number(process.env.PORT || 4173);
const HOST = process.env.HOST || '127.0.0.1';
const PUBLIC_DIR = path.join(__dirname, 'public');

app.use(express.static(PUBLIC_DIR, { extensions: ['html'] }));
app.use(express.json({ limit: '1mb' }));

const books = new Map();
const BOOK_TTL = 2 * 60 * 60 * 1000;
const BOOK_DIR = path.join(__dirname, 'data', 'books');
const PREVIEW_DIR = path.join(__dirname, 'data', 'previews');
fs.mkdirSync(BOOK_DIR, { recursive: true });
fs.mkdirSync(PREVIEW_DIR, { recursive: true });
for (const name of fs.readdirSync(BOOK_DIR)) {
  fs.rmSync(path.join(BOOK_DIR, name), { force: true });
}

const PDFJS_BUILD = path.join(path.dirname(require.resolve('pdfjs-dist/package.json')), 'build');
const PREVIEW_TEXT = 'Hello. This is how this voice will read your book.';
const previewJobs = new Map();

function previewFile(voice, speed) {
  const key = crypto
    .createHash('sha1')
    .update(`${voice}\n${speed}\n${PREVIEW_TEXT}`)
    .digest('hex')
    .slice(0, 12);
  const name = String(voice).replace(/[^a-z0-9_]/gi, '_');
  return path.join(PREVIEW_DIR, `${name}-${String(speed).replace('.', '_')}-${key}.wav`);
}

function dropBook(id) {
  const book = books.get(id);
  books.delete(id);
  if (book?.file) {
    try {
      fs.rmSync(book.file, { force: true });
    } catch {
      /* already gone */
    }
  }
}

setInterval(() => {
  const cutoff = Date.now() - BOOK_TTL;
  for (const [id, book] of books) if (book.createdAt < cutoff) dropBook(id);
}, 15 * 60 * 1000).unref();

setInterval(() => {
  const days = config.get().retentionDays;
  if (!days) return;
  const cutoff = Date.now() - days * 24 * 60 * 60 * 1000;
  for (const job of jobs.listJobs()) {
    if (job.status === 'queued' || job.status === 'running') continue;
    if (job.finishedAt && job.finishedAt < cutoff) {
      try {
        jobs.remove(job.id);
      } catch {
        /* already gone */
      }
    }
  }
}, 60 * 60 * 1000).unref();

let voiceCache = { at: 0, list: null };

const UPDATE_REPO = process.env.UPDATE_REPO || 'YZhao196/OpenAudioBooks';
let updateCache = { at: 0, data: null };

function versionParts(value) {
  return String(value || '')
    .replace(/^v/i, '')
    .split(/[.\-+]/)
    .map((part) => Number(part) || 0);
}

function isNewer(latest, current) {
  const a = versionParts(latest);
  const b = versionParts(current);
  for (let i = 0; i < Math.max(a.length, b.length); i += 1) {
    const left = a[i] || 0;
    const right = b[i] || 0;
    if (left !== right) return left > right;
  }
  return false;
}

async function latestRelease() {
  const headers = { 'user-agent': 'OpenAudioBooks', accept: 'application/vnd.github+json' };
  try {
    const res = await fetch(`https://api.github.com/repos/${UPDATE_REPO}/releases/latest`, {
      headers,
      signal: AbortSignal.timeout(5000)
    });
    if (res.ok) {
      const release = await res.json();
      return { version: release.tag_name, url: release.html_url };
    }
  } catch {
    /* offline or rate limited */
  }
  try {
    const res = await fetch(`https://api.github.com/repos/${UPDATE_REPO}/tags?per_page=1`, {
      headers,
      signal: AbortSignal.timeout(5000)
    });
    if (res.ok) {
      const tags = await res.json();
      const tag = Array.isArray(tags) && tags[0];
      if (tag) return { version: tag.name, url: `https://github.com/${UPDATE_REPO}/releases/tag/${tag.name}` };
    }
  } catch {
    /* offline or rate limited */
  }
  return null;
}

app.get('/api/update', async (req, res) => {
  const force = req.query.force === '1';
  if (!force && updateCache.data && Date.now() - updateCache.at < 60 * 60 * 1000) {
    return res.json(updateCache.data);
  }
  const current = require('./package.json').version;
  const release = await latestRelease();
  const latest = release ? String(release.version).replace(/^v/i, '') : null;
  const data = {
    current,
    latest,
    url: release ? release.url : `https://github.com/${UPDATE_REPO}/releases`,
    repo: UPDATE_REPO,
    available: Boolean(latest && isNewer(latest, current))
  };
  updateCache = { at: Date.now(), data };
  res.json(data);
});

app.get('/api/health', async (req, res) => {
  res.json({
    ok: true,
    ...config.publicSettings(),
    engine: await engine.status(),
    ffmpeg: ffmpegAvailable()
  });
});

app.get('/api/settings', async (req, res) => {
  res.json({
    ...config.publicSettings(),
    engine: await engine.status(),
    ffmpeg: ffmpegAvailable()
  });
});

app.post('/api/settings', async (req, res, next) => {
  try {
    const body = req.body || {};
    config.update({
      chunkChars: body.chunkChars,
      align: body.align,
      retentionDays: body.retentionDays
    });
    res.json({
      ...config.publicSettings(),
      engine: await engine.status(),
      ffmpeg: ffmpegAvailable()
    });
  } catch (error) {
    next(error);
  }
});

app.post('/api/engine/restart', async (req, res, next) => {
  try {
    await engine.restart();
    voiceCache = { at: 0, list: null };
    res.json({ engine: await engine.status(), ffmpeg: ffmpegAvailable() });
  } catch (error) {
    next(error);
  }
});

function directoryUsage(dir) {
  let bytes = 0;
  let files = 0;
  const walk = (current) => {
    let entries = [];
    try {
      entries = fs.readdirSync(current, { withFileTypes: true });
    } catch {
      return;
    }
    for (const entry of entries) {
      const full = path.join(current, entry.name);
      if (entry.isDirectory()) walk(full);
      else {
        files += 1;
        try {
          bytes += fs.statSync(full).size;
        } catch {
          /* ignore */
        }
      }
    }
  };
  walk(dir);
  return { bytes, files };
}

app.get('/api/storage', (req, res) => {
  const jobsDir = path.join(config.DATA_DIR, 'jobs');
  const jobsUsage = directoryUsage(jobsDir);
  const previews = directoryUsage(PREVIEW_DIR);
  const books = directoryUsage(BOOK_DIR);
  const tmp = directoryUsage(path.join(config.DATA_DIR, 'tts-tmp'));
  const list = jobs.listJobs();
  res.json({
    dataDir: config.DATA_DIR,
    jobs: list.length,
    activeJobs: list.filter((job) => job.status === 'queued' || job.status === 'running').length,
    finishedJobs: list.filter((job) => !['queued', 'running'].includes(job.status)).length,
    jobsBytes: jobsUsage.bytes,
    previewsBytes: previews.bytes,
    previewsFiles: previews.files,
    booksBytes: books.bytes,
    tmpBytes: tmp.bytes,
    totalBytes: jobsUsage.bytes + previews.bytes + books.bytes + tmp.bytes
  });
});

app.post('/api/storage/previews', (req, res) => {
  let removed = 0;
  try {
    for (const name of fs.readdirSync(PREVIEW_DIR)) {
      fs.rmSync(path.join(PREVIEW_DIR, name), { recursive: true, force: true });
      removed += 1;
    }
  } catch {
    /* directory may be empty */
  }
  res.json({ ok: true, removed });
});

app.post('/api/storage/temp', (req, res) => {
  const active = jobs.listJobs().some((job) => job.status === 'queued' || job.status === 'running');
  if (active) return res.status(409).json({ error: 'Wait for the active job to finish before clearing temporary audio.' });
  const dir = path.join(config.DATA_DIR, 'tts-tmp');
  let removed = 0;
  try {
    for (const name of fs.readdirSync(dir)) {
      fs.rmSync(path.join(dir, name), { recursive: true, force: true });
      removed += 1;
    }
  } catch {
    /* directory may be empty */
  }
  res.json({ ok: true, removed });
});

app.post('/api/storage/finished-jobs', (req, res) => {
  let removed = 0;
  for (const job of jobs.listJobs()) {
    if (job.status === 'queued' || job.status === 'running') continue;
    try {
      jobs.remove(job.id);
      removed += 1;
    } catch {
      /* already gone */
    }
  }
  res.json({ ok: true, removed });
});

app.get('/api/voices', async (req, res, next) => {
  try {
    const force = req.query.force === '1';
    if (!force && voiceCache.list && Date.now() - voiceCache.at < 10 * 60 * 1000) {
      return res.json({ voices: voiceCache.list, cached: true });
    }
    const list = await tts.voices();
    voiceCache = { at: Date.now(), list };
    res.json({ voices: list, cached: false });
  } catch (error) {
    next(error);
  }
});

app.post('/api/voices/preview', async (req, res, next) => {
  try {
    const { voice, speed } = req.body || {};
    if (!voice) return res.status(400).json({ error: 'Choose a voice.' });
    const voiceId = String(voice).slice(0, 64);
    const previewSpeed = Math.min(2, Math.max(0.5, Number(speed) || 1));
    const file = previewFile(voiceId, previewSpeed);
    if (!fs.existsSync(file)) {
      let pending = previewJobs.get(file);
      if (!pending) {
        pending = tts
          .synthesize(PREVIEW_TEXT, { voice: voiceId, speed: previewSpeed, align: false })
          .then((result) => fs.writeFileSync(file, result.wav))
          .finally(() => previewJobs.delete(file));
        previewJobs.set(file, pending);
      }
      await pending;
    }
    res.set('Cache-Control', 'private, max-age=86400');
    res.type('audio/wav').sendFile(file);
  } catch (error) {
    next(error);
  }
});

app.get('/vendor/pdf.js', (req, res, next) => {
  res.sendFile(path.join(PDFJS_BUILD, 'pdf.js'), (error) => {
    if (error && !res.headersSent) next(error);
  });
});

app.get('/vendor/pdf.worker.js', (req, res, next) => {
  res.sendFile(path.join(PDFJS_BUILD, 'pdf.worker.js'), (error) => {
    if (error && !res.headersSent) next(error);
  });
});

app.post('/api/books', express.raw({ type: () => true, limit: '120mb' }), async (req, res) => {
  try {
    const filename = String(req.query.name || 'book').slice(0, 240).replace(/[\\/:*?"<>|]/g, ' ');
    if (!Buffer.isBuffer(req.body) || !req.body.length) {
      return res.status(400).json({ error: 'No file was received.' });
    }
    const book = await extractBook(req.body, filename);
    const id = crypto.randomUUID();
    let file = null;
    if (book.format === 'PDF') {
      file = path.join(BOOK_DIR, `${id}.pdf`);
      fs.writeFileSync(file, req.body);
    }
    books.set(id, { ...book, createdAt: Date.now(), file });
    res.json({
      bookId: id,
      title: book.title,
      format: book.format,
      totalChars: book.totalChars,
      totalWords: book.totalWords,
      seconds: book.seconds,
      warnings: book.warnings,
      chapters: book.chapters.map((c) => ({
        index: c.index,
        title: c.title,
        chars: c.chars,
        words: c.words,
        seconds: c.seconds,
        frontMatter: Boolean(c.frontMatter),
        pageStart: c.pageStart || null,
        pageEnd: c.pageEnd || null,
        text: c.text
      }))
    });
  } catch (err) {
    if (!err.status) console.error(err);
    res.status(err.status || 422).json({ error: err.message || 'Could not read this file.' });
  }
});

app.get('/api/books/:id/file', (req, res, next) => {
  const book = books.get(req.params.id);
  if (!book) return res.status(404).json({ error: 'The uploaded book has expired. Upload it again.' });
  if (!book.file || !fs.existsSync(book.file)) {
    return res.status(404).json({ error: 'Page previews are only available for PDF books.' });
  }
  res.set('Content-Disposition', 'inline; filename="book.pdf"');
  res.type('application/pdf');
  res.sendFile(book.file, (error) => {
    if (error && !res.headersSent) next(error);
  });
});

app.post('/api/jobs', async (req, res, next) => {
  try {
    const { bookId, chapters, voice, speed } = req.body || {};
    const book = books.get(bookId);
    if (!book) return res.status(410).json({ error: 'The uploaded book has expired. Upload it again.' });
    if (!voice) return res.status(400).json({ error: 'Choose a voice.' });

    const status = await engine.status();
    if (status.phase === 'error' || (!status.online && status.phase !== 'loading' && status.phase !== 'starting')) {
      return res.status(503).json({ error: status.message || 'The Kokoro engine is not ready.' });
    }
    if (!ffmpegAvailable()) {
      return res.status(503).json({ error: 'ffmpeg is required to encode chapters to MP3. Install ffmpeg and restart the app.' });
    }

    const cfg = config.get();
    const requested = Array.isArray(chapters) ? chapters : [];
    let requests = 0;
    let chars = 0;
    for (const index of requested) {
      const chapter = book.chapters[Number(index)];
      if (!chapter) continue;
      requests += Math.max(1, Math.ceil(chapter.chars / cfg.chunkChars));
      chars += chapter.chars;
    }

    const job = jobs.createJob(book, { chapters, voice, speed });
    res.status(201).json({
      job,
      estimate: { requests, chars, seconds: book.seconds }
    });
  } catch (error) {
    next(error);
  }
});

app.get('/api/books/:id/text/:n', (req, res) => {
  const book = books.get(req.params.id);
  if (!book) return res.status(404).json({ error: 'Book not found. Upload it again.' });
  const chapter = book.chapters.find((c) => c.index === Number(req.params.n));
  if (!chapter) return res.status(404).json({ error: 'Chapter not found.' });
  res.json({ index: chapter.index, title: chapter.title, text: chapter.text });
});

app.get('/api/jobs', (req, res) => {
  res.json({ jobs: jobs.listJobs() });
});

app.get('/api/jobs/:id/text/:n', (req, res) => {
  const chapter = jobs.getChapterText(req.params.id, req.params.n);
  if (!chapter) return res.status(404).json({ error: 'Chapter text not found.' });
  res.json({ index: chapter.index, title: chapter.title, text: chapter.text });
});

app.get('/api/jobs/:id/timeline/:n', (req, res) => {
  const entry = jobs.getTimeline(req.params.id, req.params.n);
  if (!entry) return res.status(404).json({ error: 'Timeline not found for this chapter.' });
  res.json(entry);
});

app.get('/api/jobs/:id/manuscript', (req, res) => {
  const manuscript = jobs.getManuscript(req.params.id);
  if (!manuscript) return res.status(404).json({ error: 'Manuscript not found for this job.' });
  res.json(manuscript);
});

app.get('/api/jobs/:id', (req, res) => {
  const job = jobs.getJob(req.params.id);
  if (!job) return res.status(404).json({ error: 'Job not found.' });
  res.json({ job: jobs.publicJob(job) });
});

app.get('/api/jobs/:id/events', (req, res) => {
  jobs.subscribe(req.params.id, req, res);
});

app.post('/api/jobs/:id/cancel', (req, res, next) => {
  try {
    res.json({ job: jobs.cancel(req.params.id) });
  } catch (error) {
    next(error);
  }
});

app.delete('/api/jobs/:id', (req, res, next) => {
  try {
    jobs.remove(req.params.id);
    res.json({ ok: true });
  } catch (error) {
    next(error);
  }
});

function sendJobFile(kind) {
  return (req, res, next) => {
    const job = jobs.getJob(req.params.id);
    if (!job) return res.status(404).json({ error: 'Job not found.' });

    let file;
    let downloadName;
    if (kind === 'audio') {
      if (!job.audio) return res.status(409).json({ error: 'Audio is not ready.' });
      file = path.join(jobs.jobDir(job.id), 'audiobook.mp3');
      downloadName = `${job.title} - audiobook.mp3`;
    } else if (kind === 'zip') {
      if (!job.zip) return res.status(409).json({ error: 'The ZIP is not ready.' });
      file = path.join(jobs.jobDir(job.id), 'audiobook.zip');
      downloadName = `${job.title} - chapters.zip`;
    } else if (kind === 'chapter') {
      const n = Number(req.params.n);
      const chapter = job.chapters.find((c) => c.index === n);
      if (!chapter || !chapter.file) return res.status(404).json({ error: 'Chapter audio not found.' });
      file = path.join(jobs.jobDir(job.id), chapter.file);
      downloadName = `${String(chapter.index + 1).padStart(3, '0')} - ${chapter.title}.mp3`;
    }

    if (!fs.existsSync(file)) return res.status(404).json({ error: 'File missing.' });
    const safeName = downloadName.replace(/[^\w .\-()]/g, '_');
    res.download(file, safeName, (error) => {
      if (error && !res.headersSent) next(error);
    });
  };
}

app.get('/api/jobs/:id/audio', sendJobFile('audio'));
app.get('/api/jobs/:id/zip', sendJobFile('zip'));
app.get('/api/jobs/:id/chapter/:n', sendJobFile('chapter'));

app.use('/api', (req, res) => {
  res.status(404).json({ error: 'Not found.' });
});

app.use((err, req, res, next) => {
  if (res.headersSent) return next(err);
  if (err.type === 'entity.too.large') {
    return res.status(413).json({ error: 'That file is too large. The limit is 120 MB.' });
  }
  if (err.type === 'entity.parse.failed') {
    return res.status(400).json({ error: 'Malformed JSON request.' });
  }
  const status = err.status || (err instanceof jobs.JobError ? err.status : 500);
  const message = status >= 500 ? err.message || 'Something went wrong on the server.' : err.message;
  if (status >= 500) console.error(err);
  res.status(status).json({ error: message });
});

jobs.loadJobs();

const server = app.listen(PORT, HOST, () => {
  console.log(`Audiobook Reader — http://${HOST}:${PORT}`);
  console.log(`Kokoro engine: ${config.get().ttsUrl}`);
  if (!ffmpegAvailable()) console.warn('ffmpeg was not found — install it to encode chapters to MP3.');
  engine.start().catch((error) => console.error('Kokoro engine failed to start:', error.message));
});

server.on('error', (error) => {
  if (error.code === 'EADDRINUSE') {
    console.error(`Port ${PORT} is already in use. Set PORT to another number.`);
    process.exit(1);
  }
  throw error;
});

let shuttingDown = false;
function shutdown() {
  if (shuttingDown) return;
  shuttingDown = true;
  engine.shutdown();
}

for (const signal of ['SIGINT', 'SIGTERM', 'SIGHUP']) {
  process.on(signal, () => {
    shutdown();
    process.exit(0);
  });
}
process.on('exit', shutdown);
