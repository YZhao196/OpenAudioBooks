'use strict';

const AdmZip = require('adm-zip');
const mammoth = require('mammoth');
const zlib = require('zlib');
const path = require('path').posix;
const pathNative = require('path');
const fs = require('fs');
const os = require('os');
const { execFile } = require('child_process');
const { MAX_CHARS, countWords, estimateSeconds, splitIntoParts } = require('./chunk');
const { ROOT, pythonCommand } = require('./python');

const ENTITIES = {
  amp: '&', lt: '<', gt: '>', quot: '"', apos: "'", nbsp: ' ',
  ndash: '–', mdash: '—', hellip: '…', lsquo: '‘', rsquo: '’',
  ldquo: '“', rdquo: '”', copy: '©', reg: '®', trade: '™',
  eacute: 'é', egrave: 'è', agrave: 'à', uuml: 'ü', ouml: 'ö', auml: 'ä',
  ntilde: 'ñ', ccedil: 'ç', szlig: 'ß', middot: '·', bull: '•', deg: '°'
};

function decodeEntities(input) {
  return String(input || '')
    .replace(/&#x([0-9a-f]+);/gi, (_, hex) => safeChar(parseInt(hex, 16)))
    .replace(/&#(\d+);/g, (_, dec) => safeChar(parseInt(dec, 10)))
    .replace(/&([a-zA-Z][a-zA-Z0-9]+);/g, (m, name) => ENTITIES[name.toLowerCase()] ?? m);
}

function safeChar(code) {
  try {
    return String.fromCodePoint(code);
  } catch {
    return ' ';
  }
}

function htmlToText(html) {
  let out = String(html || '');
  out = out.replace(/<!--[\s\S]*?-->/g, ' ');
  out = out.replace(/<(script|style|head|svg|nav)\b[\s\S]*?<\/\1>/gi, ' ');
  out = out.replace(/<br\s*\/?>/gi, '\n');
  out = out.replace(/<\/(p|div|h[1-6]|li|tr|section|article|blockquote|figcaption|table|ul|ol)>/gi, '\n');
  out = out.replace(/<h([1-6])\b[^>]*>/gi, '\n\n');
  out = out.replace(/<[^>]+>/g, ' ');
  return tidy(decodeEntities(out));
}

function tidy(text) {
  return String(text || '')
    .replace(/\r\n?/g, '\n')
    .replace(/\u00ad/g, '')
    .replace(/[\u200b-\u200d\u2060\ufeff]/g, '')
    .replace(/\u2011/g, '-')
    .replace(/(\p{Ll})-\n(\p{Ll})/gu, '$1$2')
    .replace(/[\u00a0\u2007\u202f]/g, ' ')
    .replace(/[ \t]{2,}/g, ' ')
    .replace(/[ \t]+\n/g, '\n')
    .replace(/\n[ \t]+/g, '\n')
    .replace(/\n{3,}/g, '\n\n')
    .trim();
}

function decodeTextFile(buffer) {
  if (buffer.length > 1 && buffer[0] === 0xff && buffer[1] === 0xfe) {
    return buffer.toString('utf16le').replace(/^﻿/, '');
  }
  if (buffer.length > 1 && buffer[0] === 0xfe && buffer[1] === 0xff) {
    const swapped = Buffer.from(buffer);
    for (let i = 0; i + 1 < swapped.length; i += 2) {
      const a = swapped[i];
      swapped[i] = swapped[i + 1];
      swapped[i + 1] = a;
    }
    return swapped.toString('utf16le').replace(/^﻿/, '');
  }
  return buffer.toString('utf8').replace(/^﻿/, '');
}

function cleanHeading(text) {
  return String(text || '')
    .replace(/^#{1,6}\s*/, '')
    .replace(/\s*#+\s*$/, '')
    .replace(/\s+/g, ' ')
    .trim();
}

function htmlHeadings(html) {
  const re = /<h([12])\b[^>]*>([\s\S]*?)<\/h\1>/gi;
  const parts = [];
  let match;
  while ((match = re.exec(html))) {
    parts.push({
      start: match.index,
      end: re.lastIndex,
      title: cleanHeading(htmlToText(match[2])) || `Section ${parts.length + 1}`
    });
  }
  return parts;
}

function splitHtmlByHeadings(html) {
  const headings = htmlHeadings(html);
  if (!headings.length) return null;

  const out = [];
  if (headings[0].start > 300) {
    const front = htmlToText(html.slice(0, headings[0].start));
    if (front) out.push({ title: 'Front matter', text: front });
  }
  for (let i = 0; i < headings.length; i++) {
    const stop = i + 1 < headings.length ? headings[i + 1].start : html.length;
    const text = htmlToText(html.slice(headings[i].end, stop));
    if (!text) continue;
    if (text.length > 45000) {
      splitIntoParts(text, 22000).forEach((piece, n) => {
        out.push({ title: `${headings[i].title}${n ? ` (cont. ${n + 1})` : ''}`, text: piece });
      });
    } else {
      out.push({ title: headings[i].title, text });
    }
  }
  return out.length ? out : null;
}

/* ------------------------------------------------------------------ epub */

function attrMap(tag) {
  const map = {};
  const re = /([a-zA-Z_:][-a-zA-Z0-9_:.]*)\s*=\s*("([^"]*)"|'([^']*)')/g;
  let m;
  while ((m = re.exec(tag))) map[m[1].toLowerCase()] = m[3] ?? m[4] ?? '';
  return map;
}

function resolveZipPath(baseDir, href) {
  const clean = String(href || '').split('#')[0];
  let decoded = clean;
  try {
    decoded = decodeURIComponent(clean);
  } catch {
    /* keep raw */
  }
  const joined = path.normalize(path.join(baseDir, decoded));
  return joined.replace(/^\/+/, '').replace(/^\.\//, '');
}

/* --------------------------------------------------- archive safety limits */

const ZIP_LIMITS = {
  maxEntries: 5000,
  maxTotalBytes: 128 * 1024 * 1024,
  maxEntryBytes: 64 * 1024 * 1024,
  maxRatio: 500
};

function sizeLimitError(message) {
  const error = new Error(
    message || `This book is too large. The limit is ${Math.round(MAX_CHARS / 1000)}k characters.`
  );
  error.status = 413;
  return error;
}

function zipBombError() {
  const error = new Error('This archive is too large or expands too much to be read safely.');
  error.status = 413;
  return error;
}

function assertChapterChars(chapters) {
  let total = 0;
  for (const chapter of chapters) {
    total += String((chapter && chapter.text) || '').length;
    if (total > MAX_CHARS) throw sizeLimitError();
  }
}

function zipNumber(value) {
  const number = parseInt(String(value == null ? '' : value), 10);
  return Number.isFinite(number) && number > 0 ? number : 0;
}

// Decompress a single entry with a hard output cap, so a ZIP bomb cannot
// expand into memory even if its declared sizes lie.
function readZipEntry(entry, budget) {
  // adm-zip exposes the central header's numeric compression method (0
  // stored, 8 deflated); anything else is unsupported here.
  const method = Number(entry.header && entry.header.method);
  const compressed = entry.getCompressedData();
  let data;
  if (method === 0) {
    data = compressed;
  } else if (method === 8) {
    const cap = Math.min(ZIP_LIMITS.maxEntryBytes, Math.max(1, budget.remaining));
    try {
      data = zlib.inflateRawSync(compressed, { maxOutputLength: cap });
    } catch {
      throw zipBombError();
    }
  } else {
    throw zipBombError();
  }
  if (data.length > ZIP_LIMITS.maxEntryBytes || data.length > budget.remaining) {
    throw zipBombError();
  }
  budget.remaining -= data.length;
  return data;
}

function openZipGuarded(buffer) {
  let zip;
  try {
    zip = new AdmZip(buffer);
  } catch {
    throw zipBombError();
  }
  const entries = zip.getEntries();
  if (entries.length > ZIP_LIMITS.maxEntries) throw zipBombError();
  let declared = 0;
  let compressed = 0;
  for (const entry of entries) {
    if (entry.isDirectory) continue;
    const size = zipNumber(entry.header && entry.header.size);
    const compressedSize = zipNumber(entry.header && entry.header.compressedSize);
    if (size > ZIP_LIMITS.maxEntryBytes) throw zipBombError();
    declared += size;
    compressed += compressedSize;
    if (declared > ZIP_LIMITS.maxTotalBytes) throw zipBombError();
  }
  if (declared > 0 && (compressed === 0 || declared / compressed > ZIP_LIMITS.maxRatio)) {
    throw zipBombError();
  }
  const budget = { remaining: ZIP_LIMITS.maxTotalBytes };
  return {
    zip,
    entries,
    readEntry(entry) {
      return readZipEntry(entry, budget);
    },
    readText(entry) {
      try {
        return readZipEntry(entry, budget).toString('utf8');
      } catch (error) {
        if (error.status) throw error;
        return null;
      }
    },
    // Used before handing a buffer to a third-party unzipper (mammoth).
    validateAll() {
      const scratch = { remaining: ZIP_LIMITS.maxTotalBytes };
      for (const entry of entries) {
        if (!entry.isDirectory) readZipEntry(entry, scratch);
      }
    }
  };
}

function extractEpub(buffer, fallbackTitle) {
  const reader = openZipGuarded(buffer);
  const entries = reader.entries;
  const byLower = new Map(entries.map((e) => [e.entryName.toLowerCase(), e]));

  const read = (name) => {
    if (!name) return null;
    const entry = reader.zip.getEntry(name) || byLower.get(String(name).toLowerCase());
    if (!entry) return null;
    return reader.readText(entry);
  };

  const container = read('META-INF/container.xml');
  let opfPath = null;
  if (container) {
    const m = container.match(/<rootfile\b[^>]*full-path\s*=\s*["']([^"']+)["']/i);
    if (m) opfPath = m[1];
  }
  if (!opfPath) {
    const guess = entries.find((e) => /\.opf$/i.test(e.entryName));
    if (guess) opfPath = guess.entryName;
  }
  if (!opfPath) throw new Error('This EPUB is missing its package document (OPF).');

  const opf = read(opfPath);
  if (!opf) throw new Error('Could not read the EPUB package document.');

  const titleMatch =
    opf.match(/<dc:title\b[^>]*>([\s\S]*?)<\/dc:title>/i) ||
    opf.match(/<meta\b[^>]*name\s*=\s*["']title["'][^>]*content\s*=\s*["']([^"']*)["']/i);
  const bookTitle = titleMatch ? cleanHeading(htmlToText(titleMatch[1])) : '';
  const baseDir = path.dirname(opfPath) === '.' ? '' : path.dirname(opfPath);

  const items = new Map();
  const itemRe = /<item\b[^>]*\/?>/gi;
  let im;
  while ((im = itemRe.exec(opf))) {
    const attrs = attrMap(im[0]);
    if (attrs.id) items.set(attrs.id, attrs);
  }

  const spineRe = /<itemref\b[^>]*\/?>/gi;
  const spine = [];
  let sm;
  while ((sm = spineRe.exec(opf))) {
    const attrs = attrMap(sm[0]);
    const item = items.get(attrs.idref);
    if (!item) continue;
    if (String(attrs.linear || '').toLowerCase() === 'no') continue;
    if (/nav/i.test(item.properties || '')) continue;
    spine.push({ ...item, zipPath: resolveZipPath(baseDir, item.href) });
  }

  if (!spine.length) throw new Error('This EPUB has no readable spine.');

  const toc = new Map();
  const navItem = [...items.values()].find((i) => /nav/i.test(i.properties || '') && /html?/i.test(i['media-type'] || ''));
  if (navItem) {
    const navPath = resolveZipPath(baseDir, navItem.href);
    const navHtml = read(navPath);
    const navDir = path.dirname(navPath) === '.' ? '' : path.dirname(navPath);
    if (navHtml) {
      const linkRe = /<a\b[^>]*href\s*=\s*["']([^"']+)["'][^>]*>([\s\S]*?)<\/a>/gi;
      let lm;
      while ((lm = linkRe.exec(navHtml))) {
        const label = cleanHeading(htmlToText(lm[2]));
        if (label) toc.set(resolveZipPath(navDir, lm[1]).toLowerCase(), label);
      }
    }
  }

  const ncxItem = [...items.values()].find((i) => /dtbncx/i.test(i['media-type'] || ''));
  if (ncxItem) {
    const ncxPath = resolveZipPath(baseDir, ncxItem.href);
    const ncx = read(ncxPath);
    const ncxDir = path.dirname(ncxPath) === '.' ? '' : path.dirname(ncxPath);
    if (ncx) {
      const pointRe = /<navPoint\b[\s\S]*?<\/navPoint>/gi;
      let pm;
      while ((pm = pointRe.exec(ncx))) {
        const label = pm[0].match(/<text\b[^>]*>([\s\S]*?)<\/text>/i);
        const src = pm[0].match(/<content\b[^>]*src\s*=\s*["']([^"']+)["']/i);
        if (label && src) {
          const key = resolveZipPath(ncxDir, src[1]).toLowerCase();
          if (!toc.has(key)) toc.set(key, cleanHeading(decodeEntities(label[1])));
        }
      }
    }
  }

  const chapters = [];
  let extractedChars = 0;
  spine.forEach((item, index) => {
    if (/(^|\/)(nav|toc|cover|titlepage)\.[^/]+$/i.test(item.zipPath)) return;
    const html = read(item.zipPath);
    if (!html) return;
    if (html.length > MAX_CHARS * 4) throw sizeLimitError();

    const fullText = htmlToText(html);
    if (!fullText || fullText.length < 20) return;
    extractedChars += fullText.length;
    if (extractedChars > MAX_CHARS) throw sizeLimitError();

    const tocTitle = toc.get(item.zipPath.toLowerCase());
    let docTitle = '';
    const titleTag = html.match(/<title\b[^>]*>([\s\S]*?)<\/title>/i);
    if (titleTag) docTitle = cleanHeading(htmlToText(titleTag[1]));
    if (docTitle && bookTitle && docTitle.toLowerCase() === bookTitle.toLowerCase()) docTitle = '';
    const firstHeading = htmlHeadings(html)[0];

    const fallback = tocTitle || docTitle || firstHeading?.title || `Chapter ${index + 1}`;

    if (fullText.length > 40000) {
      const parts = splitHtmlByHeadings(html);
      if (parts) {
        parts.forEach((part) => chapters.push(part));
        return;
      }
    }
    chapters.push({ title: fallback, text: fullText });
  });

  return { title: bookTitle || fallbackTitle, format: 'EPUB', chapters };
}

/* ------------------------------------------------------------------- pdf */

function pdfItemText(raw) {
  const value = String(raw || '');
  // Typeset Bibles and similar InDesign PDFs use a double space for a real
  // word boundary and single spaces inside a word at syllable breaks.
  if (/\s{2,}/.test(value)) {
    return value
      .split(/\s{2,}/)
      .map((segment) => segment.replace(/\s+/g, ''))
      .filter(Boolean)
      .join(' ');
  }
  return value.replace(/\s+/g, ' ').trim();
}

function pdfPageText(items) {
  const heights = new Map();
  for (const item of items) {
    const height = Number(item.height) || 0;
    if (height < 30) continue;
    const bucket = Math.round(height);
    heights.set(bucket, (heights.get(bucket) || 0) + 1);
  }
  const bodyHeight = [...heights].sort((a, b) => b[1] - a[1])[0]?.[0] || 0;
  const minHeight = bodyHeight ? bodyHeight * 0.7 : 0;

  let text = '';
  let lastY = null;
  let previousEnd = null;
  const refs = [];
  for (const item of items) {
    if (!item.str || !item.str.trim()) continue;
    if (minHeight && (Number(item.height) || 0) < minHeight) {
      const refRe = /\b(\d{1,3}):(\d{1,3})(?=[A-Za-z]|\s|$)/g;
      let refMatch;
      while ((refMatch = refRe.exec(item.str))) {
        const chapter = Number(refMatch[1]);
        const verse = Number(refMatch[2]);
        if (chapter >= 1 && chapter <= 150 && verse >= 1 && verse <= 200) {
          refs.push({ chapter, verse });
        }
      }
      continue;
    }
    const x = item.transform ? item.transform[4] : 0;
    const y = item.transform ? item.transform[5] : undefined;
    if (y !== undefined && y < 20) continue;
    if (lastY !== null && y !== undefined && Math.abs(y - lastY) > 2) {
      text += '\n';
      previousEnd = null;
    }
    const piece = pdfItemText(item.str);
    if (!piece) continue;
    if (text && !text.endsWith('\n') && previousEnd !== null) {
      const gap = x - previousEnd;
      if (gap > 0.6 && !text.endsWith(' ')) text += ' ';
    }
    text += piece;
    previousEnd = x + (Number(item.width) || 0);
    if (item.hasEOL && !text.endsWith('\n')) text += '\n';
    if (y !== undefined) lastY = y;
  }
  return {
    text: text.replace(/[ \t]+/g, ' ').replace(/\n{3,}/g, '\n\n').trim(),
    refs
  };
}

let WORD_SET = null;
function englishWords() {
  if (WORD_SET) return WORD_SET;
  WORD_SET = new Set();
  try {
    const mod = require('word-list');
    const listPath = typeof mod === 'string' ? mod : mod.default;
    if (listPath) {
      for (const word of fs.readFileSync(listPath, 'utf8').split(/\r?\n/)) {
        const value = word.trim().toLowerCase();
        if (value) WORD_SET.add(value);
      }
    }
  } catch {
    /* dictionary is optional */
  }
  return WORD_SET;
}

function wordFragment(token) {
  const match = String(token || '').match(/^([A-Za-z][A-Za-z'’]*-?)([.,;:!?”"’)]*)$/);
  return match ? { core: match[1], tail: match[2] } : null;
}

const SPLIT_COMPOUNDS = new Set([
  'became', 'because', 'before', 'behind', 'below', 'beneath', 'beside', 'between', 'beyond',
  'cannot', 'everyone', 'everything', 'himself', 'herself', 'into', 'itself', 'myself',
  'nevertheless', 'nothing', 'notwithstanding', 'onto', 'ourselves', 'someone', 'something',
  'therefore', 'throughout', 'underneath', 'unless', 'until', 'upon', 'whatever', 'whenever',
  'wherever', 'whoever', 'within', 'without', 'yourself', 'yourselves'
]);

const STOPWORDS = new Set([
  'a', 'an', 'the', 'and', 'or', 'but', 'of', 'to', 'in', 'on', 'at', 'by', 'for', 'with',
  'from', 'as', 'is', 'are', 'was', 'were', 'be', 'been', 'being', 'it', 'its', 'he', 'him',
  'his', 'she', 'her', 'they', 'them', 'their', 'we', 'us', 'our', 'you', 'your', 'i', 'not',
  'no', 'so', 'if', 'then', 'than', 'that', 'this', 'these', 'those', 'who', 'whom', 'whose',
  'which', 'what', 'when', 'where', 'why', 'how', 'all', 'any', 'some', 'one'
]);

const SUFFIX_FRAGMENTS = new Set([
  'ing', 'ed', 'er', 'ers', 'est', 'ly', 'tion', 'sion', 'ness', 'ment', 'able', 'ible',
  'ous', 'ful', 'less'
]);

function rejoinPdfLine(line) {
  const words = englishWords();
  if (!words.size) return line;
  const tokens = line.split(' ');
  const out = [];
  for (let index = 0; index < tokens.length; ) {
    let joined = false;
    for (let take = 4; take >= 2; take -= 1) {
      if (index + take > tokens.length) continue;
      const parts = tokens.slice(index, index + take).map(wordFragment);
      if (parts.some((part) => !part)) continue;
      const candidate = parts.map((part) => part.core.replace(/-$/, '')).join('');
      if (candidate.length < 3 || !/^[A-Za-z][A-Za-z'’]*$/.test(candidate)) continue;
      const lower = candidate.toLowerCase();
      const known = words.has(lower);
      const partWords = parts.map((part) => words.has(part.core.replace(/-$/, '').toLowerCase()));
      const lastFragment = parts[parts.length - 1].core.replace(/-$/, '').toLowerCase();
      const allowKnown =
        !partWords.every(Boolean) ||
        SPLIT_COMPOUNDS.has(lower) ||
        SUFFIX_FRAGMENTS.has(lastFragment);
      const proper =
        take >= 2 &&
        take <= 4 &&
        /^[A-Z][a-z]+$/.test(candidate) &&
        parts.every((part) => part.core.length <= 4) &&
        !parts.some((part) => STOPWORDS.has(part.core.toLowerCase())) &&
        !partWords.every(Boolean);
      if (!(known && allowKnown) && !proper) continue;
      out.push(candidate + parts[parts.length - 1].tail);
      index += take;
      joined = true;
      break;
    }
    if (!joined) {
      out.push(tokens[index]);
      index += 1;
    }
  }
  return out.join(' ');
}

function normalizePdfLine(line) {
  return String(line || '')
    .toLowerCase()
    .replace(/\d+/g, '#')
    .replace(/\s+/g, ' ')
    .trim();
}

function isPageNumber(line) {
  return /^(?:\d{1,4}|[ivxlcdm]{1,10})$/i.test(line.trim());
}

function removeRepeatedPdfLines(pages) {
  const counts = new Map();
  for (const page of pages) {
    const lines = page.split('\n').map((line) => line.trim()).filter(Boolean);
    if (!lines.length) continue;
    for (const line of [lines[0], lines[lines.length - 1]]) {
      if (line.length < 3 || line.length > 120) continue;
      const key = normalizePdfLine(line);
      counts.set(key, (counts.get(key) || 0) + 1);
    }
  }
  const threshold = Math.max(3, Math.ceil(pages.length * 0.02));
  const repeated = new Set(
    [...counts].filter(([, count]) => count >= threshold).map(([key]) => key)
  );

  for (let pageIndex = 0; pageIndex < pages.length; pageIndex += 1) {
    const lines = pages[pageIndex].split('\n').map((line) => line.trim()).filter(Boolean);
    if (!lines.length) continue;
    pages[pageIndex] = lines
      .filter((line, lineIndex) => {
        if (lineIndex !== 0 && lineIndex !== lines.length - 1) return true;
        if (repeated.has(normalizePdfLine(line))) return false;
        if (isPageNumber(line)) return false;
        if (/indb|\d{1,2}\/\d{1,2}\/\d{2}\s+\d{1,2}:\d{2}\s*(?:AM|PM)/i.test(line)) return false;
        return true;
      })
      .join('\n');
  }
}

const BIBLE_BOOKS = [
  'Genesis', 'Exodus', 'Leviticus', 'Numbers', 'Deuteronomy', 'Joshua', 'Judges', 'Ruth',
  '1 Samuel', '2 Samuel', '1 Kings', '2 Kings', '1 Chronicles', '2 Chronicles',
  'Ezra', 'Nehemiah', 'Esther', 'Job', 'Psalms', 'Proverbs', 'Ecclesiastes', 'Song of Songs',
  'Isaiah', 'Jeremiah', 'Lamentations', 'Ezekiel', 'Daniel', 'Hosea', 'Joel', 'Amos',
  'Obadiah', 'Jonah', 'Micah', 'Nahum', 'Habakkuk', 'Zephaniah', 'Haggai', 'Zechariah',
  'Malachi', 'Matthew', 'Mark', 'Luke', 'John', 'Acts', 'Romans', '1 Corinthians',
  '2 Corinthians', 'Galatians', 'Ephesians', 'Philippians', 'Colossians', '1 Thessalonians',
  '2 Thessalonians', '1 Timothy', '2 Timothy', 'Titus', 'Philemon', 'Hebrews', 'James',
  '1 Peter', '2 Peter', '1 John', '2 John', '3 John', 'Jude', 'Revelation'
];

const BIBLE_ALIASES = new Map(
  BIBLE_BOOKS.map((name, order) => [name.toLowerCase().replace(/[^a-z0-9]/g, ''), { name, order }])
);
BIBLE_ALIASES.set('psalm', { name: 'Psalms', order: BIBLE_BOOKS.indexOf('Psalms') });
BIBLE_ALIASES.set('songofsolomon', { name: 'Song of Songs', order: BIBLE_BOOKS.indexOf('Song of Songs') });

function bibleBook(name) {
  const key = String(name || '').toLowerCase().replace(/[^a-z0-9]/g, '');
  return BIBLE_ALIASES.get(key) || null;
}

const BIBLE_CHAPTER_COUNTS = [
  50, 40, 27, 36, 34, 24, 21, 4, 31, 24, 22, 25, 29, 36, 10, 13, 10, 42, 150, 31, 12, 8,
  66, 52, 5, 48, 12, 14, 3, 9, 1, 4, 7, 3, 3, 3, 2, 14, 4, 28, 16, 24, 21, 28, 16, 16,
  13, 6, 6, 4, 4, 5, 3, 6, 4, 3, 1, 13, 5, 5, 3, 5, 1, 1, 1, 22
];

const BIBLE_KEYS = [...BIBLE_ALIASES.entries()]
  .map(([key, value]) => ({ key, ...value }))
  .sort((a, b) => b.key.length - a.key.length);

function splitChapterPage(digits, minimum, preferPage = false) {
  const candidates = [];
  for (let length = 1; length <= Math.min(3, digits.length); length += 1) {
    const chapter = Number(digits.slice(0, length));
    const pageText = digits.slice(length);
    const page = pageText ? Number(pageText) : null;
    if (chapter < minimum || chapter > 150 || chapter - minimum > 60) continue;
    if (page !== null && (page < 1 || page > 3000)) continue;
    candidates.push({ chapter, page });
  }
  const withPages = candidates.filter((candidate) => candidate.page !== null);
  const pool = preferPage && withPages.length ? withPages : candidates;
  return pool.reduce((best, candidate) => (!best || candidate.chapter > best.chapter ? candidate : best), null);
}

function parseChapterTail(tail, minimum = 1) {
  const parts = tail.split('-');
  const first = splitChapterPage(parts[0], minimum);
  if (!first) return null;
  if (parts.length === 1) {
    return { chapterStart: first.chapter, chapterEnd: first.chapter, page: first.page };
  }
  const second = splitChapterPage(parts[1], first.chapter, true);
  if (!second) return { chapterStart: first.chapter, chapterEnd: first.chapter, page: first.page };
  return { chapterStart: first.chapter, chapterEnd: second.chapter, page: second.page };
}

function bibleRunningHeader(line, preferOrder = null) {
  const text = line.trim();
  if (text.length < 4 || text.length > 40) return null;
  const compact = text.toLowerCase().replace(/[^a-z0-9-]/g, '');
  if (!compact) return null;

  const candidates = [];
  for (const entry of BIBLE_KEYS) {
    const index = compact.indexOf(entry.key);
    if (index === -1 || index > 4) continue;
    const prefix = compact.slice(0, index);
    if (prefix && !/^\d{1,4}$/.test(prefix)) continue;
    const tail = compact.slice(index + entry.key.length);
    if (!/^\d/.test(tail)) continue;
    const parsed = parseChapterTail(tail);
    if (!parsed) continue;
    const limit = BIBLE_CHAPTER_COUNTS[entry.order] || 150;
    if (parsed.chapterStart > limit || parsed.chapterEnd > limit) continue;
    const page = index > 0 ? Number(prefix) : parsed.page;
    if (page && (page < 1 || page > 3000)) continue;
    candidates.push({
      book: { name: entry.name, order: entry.order },
      chapterStart: parsed.chapterStart,
      chapterEnd: parsed.chapterEnd,
      index,
      keyLength: entry.key.length
    });
  }
  if (!candidates.length) return null;

  candidates.sort((a, b) => {
    if (preferOrder !== null) {
      const distance = Math.abs(a.book.order - preferOrder) - Math.abs(b.book.order - preferOrder);
      if (distance) return distance;
    }
    if (a.index !== b.index) return a.index - b.index;
    return b.keyLength - a.keyLength;
  });
  const chosen = candidates[0];
  return { book: chosen.book, chapterStart: chosen.chapterStart, chapterEnd: chosen.chapterEnd };
}

function isCapsHeading(line) {
  const text = line.trim();
  return (
    text.length >= 3 &&
    text.length <= 100 &&
    /[A-Z]{2}/.test(text) &&
    !/[a-z]/.test(text) &&
    /[A-Z]/.test(text)
  );
}

function bibleBookHeading(lines, index) {
  const line = lines[index].trim();
  if (!line || line.length > 26 || /\d{2,}/.test(line)) return null;
  const book = bibleBook(line);
  if (!book) return null;
  const following = [];
  for (let i = index + 1; i < lines.length && following.length < 5; i += 1) {
    if (lines[i].trim()) following.push(lines[i]);
  }
  if (following.some((line) => /\b\d{1,3}:\d{1,3}(?=[A-Za-z])/.test(line))) return null;
  if (following.some((line) => {
    const header = bibleRunningHeader(line);
    return header && header.book.order !== book.order;
  })) return null;
  return following.some(isCapsHeading) ? book : null;
}

const HEADING_WORD_NUMBERS = {
  one: 1, two: 2, three: 3, four: 4, five: 5, six: 6, seven: 7, eight: 8, nine: 9, ten: 10,
  eleven: 11, twelve: 12, thirteen: 13, fourteen: 14, fifteen: 15, sixteen: 16,
  seventeen: 17, eighteen: 18, nineteen: 19, twenty: 20, thirty: 30, forty: 40,
  fifty: 50, sixty: 60, seventy: 70, eighty: 80, ninety: 90, hundred: 100
};

function romanValue(value) {
  const text = value.toUpperCase();
  if (!/^[IVXLCDM]+$/.test(text)) return null;
  let total = 0;
  let previous = 0;
  for (let i = text.length - 1; i >= 0; i -= 1) {
    const digit = { I: 1, V: 5, X: 10, L: 50, C: 100, D: 500, M: 1000 }[text[i]];
    if (digit < previous) total -= digit;
    else {
      total += digit;
      previous = digit;
    }
  }
  return total || null;
}

function headingNumber(value) {
  const text = String(value || '').trim();
  if (/^\d{1,3}$/.test(text)) return Number(text);
  const word = HEADING_WORD_NUMBERS[text.toLowerCase()];
  if (word) return word;
  return romanValue(text);
}

function smartCaseHeading(text) {
  const value = String(text || '').trim();
  if (value && value === value.toUpperCase()) {
    return value
      .toLowerCase()
      .replace(/(^|[\s\-–—:/(])([a-z])/g, (match, lead, letter) => lead + letter.toUpperCase());
  }
  return value;
}

function chapterHeading(line) {
  const text = line.trim().replace(/\s+/g, ' ');
  if (!text || text.length > 90 || /[.!?;]$/.test(text)) return null;

  const numbered = text.match(/^(chapter|part|book)\s+([0-9]{1,3}|[ivxlcdm]{1,7}|[a-z]+)\b\s*[.:\-–—]?\s*(.*)$/i);
  if (numbered) {
    const kind = numbered[1].toLowerCase();
    const number = headingNumber(numbered[2]);
    const rest = numbered[3].trim();
    if (rest && !/^[A-Z0-9"'‘“(]/.test(rest)) return null;
    const label = `${kind[0].toUpperCase()}${kind.slice(1)} ${numbered[2].toUpperCase() === numbered[2] && /[A-Z]{2}/.test(numbered[2]) ? smartCaseHeading(numbered[2]) : numbered[2]}`;
    return { kind, number, label, subtitle: rest };
  }

  const named = text.match(/^(prologue|epilogue|introduction|preface|foreword|afterword|appendix)\b\s*[.:\-–—]?\s*(.*)$/i);
  if (named && (!named[2] || /^[A-Z0-9"'‘“(]/.test(named[2]))) {
    const label = smartCaseHeading(named[1]);
    return { kind: 'named', number: null, label, subtitle: named[2].trim() };
  }
  return null;
}

function titleFromPdfHeadings(headings) {
  if (!headings.length) return null;
  const chapters = headings.filter((heading) => heading.kind === 'chapter' && heading.number !== null);
  if (chapters.length) {
    const numbers = [...new Set(chapters.map((heading) => heading.number))];
    if (numbers.length === 1) {
      const heading = chapters[0];
      return `Chapter ${numbers[0]}${heading.subtitle ? `: ${smartCaseHeading(heading.subtitle)}` : ''}`;
    }
    const consecutive = numbers.every((number, index) => index === 0 || number === numbers[index - 1] + 1);
    return consecutive ? `Chapters ${numbers[0]}–${numbers[numbers.length - 1]}` : `Chapters ${numbers.join(', ')}`;
  }
  const first = headings[0];
  return `${first.label}${first.subtitle ? `: ${smartCaseHeading(first.subtitle)}` : ''}`;
}

function bibleBodyTail(text) {
  const body = [];
  for (const rawLine of String(text || '').split('\n')) {
    const line = rawLine.trim();
    if (!line) continue;
    if (/^\d{1,4}$/.test(line)) continue;
    if (bibleRunningHeader(line)) continue;
    if (/^\d{1,3}:\d{1,3}[A-Za-z]/.test(line)) continue;
    if (/^[a-z]$/.test(line)) continue;
    if (/^\d{1,4}\s/.test(line)) {
      const rest = line.replace(/^\d{1,4}\s+/, '');
      const named = rest.match(/^([A-Za-z][A-Za-z .'’-]*?)\s+\d/);
      if (named && bibleBook(named[1])) continue;
    }
    body.push(line);
  }
  return body.join('\n').slice(-6000);
}

function lastBodyVerse(text) {
  const tail = bibleBodyTail(text);
  const re = /(?:^|\s)(\d{1,3})(?=[A-Za-z“‘"'(]|\s+[A-Z])/g;
  let last = null;
  let match;
  while ((match = re.exec(tail))) {
    const verse = Number(match[1]);
    if (verse >= 1 && verse <= 200) last = verse;
  }
  return last;
}

function bibleReferenceTitle(refs, headers, text) {
  if (refs.length) {
    const first = refs[0];
    const last = refs[refs.length - 1];
    const endHeader = headers[headers.length - 1];
    let endBook = last.book;
    let endChapter = last.chapter;
    if (
      endHeader &&
      (endHeader.book.order > last.book.order ||
        (endHeader.book.order === last.book.order &&
          endHeader.chapterEnd >= last.chapter &&
          endHeader.chapterEnd - last.chapter <= 1))
    ) {
      endBook = endHeader.book;
      endChapter = endHeader.chapterEnd;
    }
    const endVerse = lastBodyVerse(text) || last.verse;
    if (first.book.order !== endBook.order) {
      return `${first.book.name} ${first.chapter} – ${endBook.name} ${endChapter}:${endVerse}`;
    }
    if (first.chapter === endChapter) {
      return `${first.book.name} ${first.chapter}:${first.verse}–${endVerse}`;
    }
    return `${first.book.name} ${first.chapter} – ${endBook.name} ${endChapter}:${endVerse}`;
  }
  if (headers.length) {
    const first = headers[0];
    const last = headers[headers.length - 1];
    const endVerse = lastBodyVerse(text);
    const end = endVerse ? `:${endVerse}` : '';
    if (first.book.order === last.book.order) {
      return first.chapterStart === last.chapterEnd
        ? `${first.book.name} ${first.chapterStart}:1–${endVerse || 1}`
        : `${first.book.name} ${first.chapterStart} – ${first.book.name} ${last.chapterEnd}${end}`;
    }
    return `${first.book.name} ${first.chapterStart} – ${last.book.name} ${last.chapterEnd}${end || ':1'}`;
  }
  return null;
}

function bibleModeForChapters(chapters) {
  let headerCount = 0;
  let headingCount = 0;
  let referenceCount = 0;
  for (const chapter of chapters) {
    const lines = chapter.text.split('\n');
    for (let index = 0; index < lines.length; index += 1) {
      const line = lines[index].trim();
      if (!line) continue;
      if (bibleRunningHeader(line)) headerCount += 1;
      if (bibleBookHeading(lines, index)) headingCount += 1;
      referenceCount += (line.match(/\b\d{1,3}:\d{1,3}(?=[A-Za-z])/g) || []).length;
    }
  }
  return headerCount >= 3 || (headingCount >= 4 && referenceCount >= 100);
}

function splitPdfAtHeadings(pages) {
  const starts = [];
  for (const page of pages) {
    const lines = page.text.split('\n');
    const first = lines.find((line) => line.trim());
    if (!first) continue;
    const heading = chapterHeading(first.trim());
    if (!heading) continue;
    const last = starts[starts.length - 1];
    if (last && last.label === heading.label && last.number === heading.number && last.page === page.pageNo - 1) {
      continue;
    }
    starts.push({ page: page.pageNo, heading, label: heading.label, number: heading.number });
  }
  if (starts.length < 2) return null;

  const chapters = [];
  const lastPage = pages[pages.length - 1].pageNo;
  if (starts[0].page > pages[0].pageNo) {
    const text = tidy(
      pages
        .filter((page) => page.pageNo < starts[0].page)
        .map((page) => page.text)
        .join('\n\n')
    );
    if (text.length > 20) {
      chapters.push({ title: 'Front matter', text, pageStart: pages[0].pageNo, pageEnd: starts[0].page - 1, refs: [] });
    }
  }

  starts.forEach((start, index) => {
    const end = index + 1 < starts.length ? starts[index + 1].page - 1 : lastPage;
    const included = pages.filter((page) => page.pageNo >= start.page && page.pageNo <= end);
    const text = tidy(included.map((page) => page.text).join('\n\n'));
    if (!text) return;
    const { heading } = start;
    chapters.push({
      title: `${heading.label}${heading.subtitle ? `: ${smartCaseHeading(heading.subtitle)}` : ''}`,
      text,
      pageStart: start.page,
      pageEnd: end,
      refs: included.flatMap((page) => page.refs || [])
    });
  });

  return chapters.length >= 2 ? chapters : null;
}

function titlePdfChapters(chapters) {
  const bibleMode = bibleModeForChapters(chapters);

  let currentBook = null;
  let currentOrder = -1;
  return chapters.map((chapter) => {
    const lines = chapter.text.split('\n');
    const dottedLeaders = (chapter.text.match(/\.{4,}/g) || []).length;
    const contentsLike =
      dottedLeaders >= 6 ||
      lines
        .slice(0, 300)
        .some((line) => /^(table of contents|contents|books of the bible.*)$/i.test(line.trim()));
    if (bibleMode && contentsLike) {
      return {
        ...chapter,
        title:
          chapter.pageStart === chapter.pageEnd
            ? `Page ${chapter.pageStart}`
            : `Pages ${chapter.pageStart}–${chapter.pageEnd}`
      };
    }

    const precomputedRefs = Array.isArray(chapter.refs) ? chapter.refs : [];
    const refs = [];
    let refBookOrder = -1;
    let refChapter = 0;
    let refVerse = 0;
    for (const ref of precomputedRefs) {
      if (!ref || !ref.book) continue;
      if (ref.book.order < refBookOrder) continue;
      if (ref.book.order > refBookOrder) {
        refBookOrder = ref.book.order;
        refChapter = 0;
        refVerse = 0;
      }
      if (ref.chapter < refChapter) continue;
      if (ref.chapter === refChapter && ref.verse < refVerse) continue;
      refs.push(ref);
      refChapter = ref.chapter;
      refVerse = Math.max(refVerse, ref.verse);
    }
    const headers = [];
    let book = currentBook;
    let order = currentOrder;

    for (let index = 0; index < lines.length; index += 1) {
      const line = lines[index].trim();
      if (!line) continue;

      const header = bibleRunningHeader(line, order >= 0 ? order : null);
      if (header) {
        if (header.book.order >= order) {
          book = header.book;
          order = header.book.order;
        }
        if (book) headers.push({ book, chapterStart: header.chapterStart, chapterEnd: header.chapterEnd });
      } else {
        const heading = bibleBookHeading(lines, index);
        if (heading && heading.order > order) {
          book = heading;
          order = heading.order;
          headers.push({ book, chapterStart: 1, chapterEnd: 1 });
        }
      }

      if (!book || precomputedRefs.length) continue;
      const refRe = /\b(\d{1,3}):(\d{1,3})(?=[A-Za-z])/g;
      let match;
      while ((match = refRe.exec(line))) {
        const chapterNo = Number(match[1]);
        const verse = Number(match[2]);
        if (chapterNo >= 1 && chapterNo <= 150 && verse >= 1 && verse <= 200) {
          refs.push({ book, chapter: chapterNo, verse });
        }
      }
    }

    currentBook = book;
    currentOrder = order;
    const pageTitle =
      chapter.pageStart === chapter.pageEnd
        ? `Page ${chapter.pageStart}`
        : `Pages ${chapter.pageStart}–${chapter.pageEnd}`;

    if (bibleMode) {
      return { ...chapter, title: bibleReferenceTitle(refs, headers, chapter.text) || pageTitle };
    }

    if (lines.slice(0, 300).some((line) => /^(table of contents|contents)$/i.test(line.trim()))) {
      return { ...chapter, title: 'Contents' };
    }

    const headings = [];
    for (const line of lines) {
      const heading = chapterHeading(line);
      if (heading) headings.push(heading);
    }
    return { ...chapter, title: titleFromPdfHeadings(headings) || pageTitle };
  });
}

function isBibleHeaderLine(line) {
  if (bibleRunningHeader(line)) return true;
  const pageFirst = line.match(/^(\d{1,4})\s+(.+)$/);
  if (!pageFirst) return false;
  const named = pageFirst[2].match(
    /^((?:[1-3]\s*)?[A-Za-z][A-Za-z .'’-]*?)\s+(\d{1,3})(?:\s*[-–]\s*(\d{1,3}))?$/
  );
  return Boolean(named && bibleBook(named[1]));
}

// PDF text arrives one printed line at a time. Those breaks are typesetting,
// not punctuation: feeding them straight to a speech engine restarts the
// intonation phrase every ~60 characters and makes the reading choppy. Reflow
// each block into running prose, keeping real headings as their own paragraph.
function flowPdfText(text) {
  const blocks = String(text || '').split(/\n{2,}/);
  const out = [];
  for (const block of blocks) {
    const lines = block.split('\n').map((line) => line.trim()).filter(Boolean);
    if (!lines.length) continue;
    let current = '';
    for (const line of lines) {
      const heading = chapterHeading(line) || (isCapsHeading(line) && line.length < 70);
      if (heading) {
        if (current) out.push(current);
        current = '';
        out.push(line);
        continue;
      }
      current = current ? `${current} ${line}` : line;
    }
    if (current) out.push(current);
  }
  return out.join('\n\n');
}

function cleanPdfChapters(chapters) {
  return chapters.map((chapter) => {
    const lines = chapter.text.split('\n');
    const footnoteRefs = lines.filter((line) => /^\d{1,3}:\d{1,3}(?:[-–]\d{1,3})?\b/.test(line.trim())).length;
    const text = lines
      .filter((line) => {
        const value = line.trim();
        if (!value) return true;
        if (isBibleHeaderLine(value)) return false;
        if (footnoteRefs >= 3 && /^\d{1,3}:\d{1,3}(?:[-–]\d{1,3})?\b/.test(value)) return false;
        if (/^\d{1,4}$/.test(value)) return false;
        return true;
      })
      .join('\n')
      .replace(/\n{3,}/g, '\n\n')
      .trim();
    return { ...chapter, text: flowPdfText(text) };
  });
}

// pdfjs-dist 4.x is ESM-only. Load the legacy ESM build once and cache it for
// the lifetime of the process.
let pdfjsModule = null;
function loadPdfJs() {
  if (!pdfjsModule) {
    pdfjsModule = import('pdfjs-dist/legacy/build/pdf.mjs').catch((error) => {
      pdfjsModule = null;
      throw error;
    });
  }
  return pdfjsModule;
}

async function openPdfDocument(buffer) {
  const pdfjs = await loadPdfJs();
  return pdfjs.getDocument({
    data: new Uint8Array(buffer),
    verbosity: 0,
    // CVE-2024-4367: never compile Type-3 glyphs with new Function().
    isEvalSupported: false
  }).promise;
}

async function outlineFromDocument(document) {
  const outline = await document.getOutline();
  if (!outline || !outline.length) return [];

  const pageOf = async (dest) => {
    try {
      let value = dest;
      if (typeof value === 'string') value = await document.getDestination(value);
      if (!Array.isArray(value) || !value.length) return null;
      if (typeof value[0] === 'number') return value[0] + 1;
      return (await document.getPageIndex(value[0])) + 1;
    } catch {
      return null;
    }
  };

  const entries = [];
  const walk = async (items, ancestors) => {
    for (const item of items || []) {
      const title = cleanHeading(item.title || '');
      if (!title) continue;
      const page = await pageOf(item.dest);
      const path = [...ancestors, title];
      entries.push({ title, page, path });
      if (item.items && item.items.length) await walk(item.items, path);
    }
  };
  await walk(outline, []);
  return entries;
}

function chaptersFromOutline(entries, pages, totalPages) {
  const usable = entries.filter((entry) => entry.page >= 1 && entry.page <= totalPages);
  if (usable.length < 2 || usable.length > 600) return null;

  const chapters = [];
  const first = usable[0].page;
  if (first > 1) {
    const text = tidy(
      pages
        .filter((page) => page.pageNo < first)
        .map((page) => page.text)
        .join('\n\n')
    );
    if (text.length > 20) {
      chapters.push({ title: 'Front matter', text, pageStart: 1, pageEnd: first - 1, refs: [] });
    }
  }

  usable.forEach((entry, index) => {
    const start = entry.page;
    const end = index + 1 < usable.length ? usable[index + 1].page - 1 : totalPages;
    if (end < start) return;
    const included = pages.filter((page) => page.pageNo >= start && page.pageNo <= end);
    const text = tidy(included.map((page) => page.text).join('\n\n'));
    if (text.length <= 20) return;
    const title = entry.path.map((part) => smartCaseHeading(part)).join(' · ');
    chapters.push({
      title,
      text,
      pageStart: start,
      pageEnd: end,
      refs: included.flatMap((page) => page.refs || [])
    });
  });

  return chapters.length >= 2 ? chapters : null;
}

async function extractPdf(buffer, fallbackTitle) {
  const originalWarn = console.warn;
  console.warn = () => {};
  let document;
  let pages;
  let info;
  let outline;
  try {
    document = await openPdfDocument(buffer);
    pages = [];
    let extractedChars = 0;
    for (let n = 1; n <= document.numPages; n += 1) {
      const page = await document.getPage(n);
      const content = await page.getTextContent({ normalizeWhitespace: false, disableCombineTextItems: true });
      const pageResult = pdfPageText(content.items || []);
      extractedChars += pageResult.text.length;
      if (extractedChars > MAX_CHARS) throw sizeLimitError();
      pages.push(pageResult);
      page.cleanup();
    }
    info = (await document.getMetadata().catch(() => null))?.info || {};
    outline = await outlineFromDocument(document).catch(() => []);
  } catch (error) {
    if (error?.name === 'PasswordException') {
      throw new Error('This PDF is password-protected. Remove the password and upload it again.');
    }
    if (error && error.status) throw error;
    throw new Error('This PDF could not be read. It may be damaged or in an unsupported format.');
  } finally {
    try {
      document?.destroy();
    } catch {
      /* already closed */
    }
    console.warn = originalWarn;
  }

  const pageTexts = pages.map((page, index) => ({ text: page.text, pageNo: index + 1, refs: page.refs }));
  const pageStrings = pageTexts.map((page) => page.text);
  removeRepeatedPdfLines(pageStrings);
  pageStrings.forEach((text, index) => {
    pageTexts[index].text = text;
  });

  const cleaned = pageTexts
    .map((page) => ({
      pageNo: page.pageNo,
      refs: page.refs || [],
      text: tidy(page.text)
        .replace(/([a-z])-\n([a-z])/g, '$1$2')
        .replace(/^\s*\d{1,4}\s*$/gm, '')
        .split('\n')
        .map(rejoinPdfLine)
        .join('\n')
        .trim()
    }))
    .filter((page) => page.text);

  if (!cleaned.length) throw new Error('No selectable text was found in this PDF.');

  const metaTitle = tidy(String(info?.Title || '')).replace(/\s+/g, ' ');
  const title = metaTitle && metaTitle.length > 1 ? metaTitle : fallbackTitle;
  const totalPages = pages.length || cleaned[cleaned.length - 1].pageNo;

  const outlineChapters = chaptersFromOutline(outline, cleaned, totalPages);
  if (outlineChapters) {
    return { title, format: 'PDF', chapters: cleanPdfChapters(outlineChapters) };
  }

  if (!bibleModeForChapters(cleaned)) {
    const headingChapters = splitPdfAtHeadings(cleaned);
    if (headingChapters) return { title, format: 'PDF', chapters: cleanPdfChapters(headingChapters) };
  }

  let pageBook = null;
  for (const page of cleaned) {
    const lines = page.text.split('\n');
    const dottedLeaders = (page.text.match(/\.{4,}/g) || []).length;
    const contentsLike =
      dottedLeaders >= 6 ||
      lines
        .slice(0, 300)
        .some((line) => /^(table of contents|contents|books of the bible.*)$/i.test(line.trim()));
    if (contentsLike) {
      page.refs = [];
      pageBook = null;
      continue;
    }

    const ranges = [];
    for (let index = 0; index < lines.length; index += 1) {
      const header = bibleRunningHeader(lines[index].trim(), pageBook?.order ?? null);
      if (header) {
        pageBook = header.book;
        ranges.push(header);
        continue;
      }
      const heading = bibleBookHeading(lines, index);
      if (heading) {
        pageBook = heading;
        ranges.push({ book: heading, chapterStart: 1, chapterEnd: 1 });
      }
    }
    if (!pageBook || !page.refs.length) {
      page.refs = [];
      continue;
    }
    let refs = page.refs;
    if (ranges.length) {
      const low = Math.min(...ranges.map((range) => range.chapterStart));
      const high = Math.max(...ranges.map((range) => range.chapterEnd));
      refs = refs.filter((ref) => ref.chapter >= low && ref.chapter <= high);
    }
    const limit = BIBLE_CHAPTER_COUNTS[pageBook.order] || 150;
    page.refs = refs
      .filter((ref) => ref.chapter <= limit)
      .map((ref) => ({ book: pageBook, chapter: ref.chapter, verse: ref.verse }));
  }

  const chapters = [];
  let current = [];
  let currentRefs = [];
  let startPage = cleaned[0].pageNo;
  let chars = 0;
  const flush = (endPage) => {
    const text = tidy(current.join('\n\n'));
    if (text) {
      chapters.push({
        title: startPage === endPage ? `Page ${startPage}` : `Pages ${startPage}–${endPage}`,
        text,
        pageStart: startPage,
        pageEnd: endPage,
        refs: currentRefs
      });
    }
    current = [];
    currentRefs = [];
    chars = 0;
  };

  cleaned.forEach((page) => {
    if (!current.length) startPage = page.pageNo;
    current.push(page.text);
    currentRefs.push(...page.refs);
    chars += page.text.length;
    if (chars >= 16000 || current.length >= 12) flush(page.pageNo);
  });
  if (current.length) flush(cleaned[cleaned.length - 1].pageNo);

  return { title, format: 'PDF', chapters: cleanPdfChapters(titlePdfChapters(chapters)) };
}

/* ------------------------------------------------------------------ docx */

function docxTitle(reader) {
  try {
    const core = reader.zip.getEntry('docProps/core.xml');
    if (!core) return '';
    const xml = reader.readText(core);
    if (!xml) return '';
    const match = xml.match(/<dc:title\b[^>]*>([\s\S]*?)<\/dc:title>/i);
    return match ? cleanHeading(htmlToText(match[1])) : '';
  } catch {
    return '';
  }
}

async function extractDocx(buffer, fallbackTitle) {
  // Inflate every entry once under our caps before mammoth's own unzip runs.
  const reader = openZipGuarded(buffer);
  reader.validateAll();

  const result = await mammoth.convertToHtml({ buffer });
  const html = result.value || '';
  if (!htmlToText(html)) throw new Error('No readable text was found in this DOCX file.');

  let chapters = splitHtmlByHeadings(html);
  if (!chapters) chapters = [{ title: fallbackTitle, text: htmlToText(html) }];
  assertChapterChars(chapters);

  return { title: docxTitle(reader) || fallbackTitle, format: 'DOCX', chapters };
}

/* ------------------------------------------------------------- txt / md */

function guessDocumentTitle(text) {
  const nonEmpty = String(text || '')
    .split('\n')
    .slice(0, 10)
    .map((line) => line.trim())
    .filter(Boolean);
  if (!nonEmpty.length) return '';

  const first = cleanHeading(nonEmpty[0]);
  if (!first || first.length > 100 || /[.!?]$/.test(first)) return '';

  const second = nonEmpty[1] || '';
  if (/^by\s+\S/i.test(second)) return first;
  if (first.length <= 60 && /^(chapter|part|book|section)\b/i.test(second)) return first;
  return '';
}

function splitPlainText(text, fallbackTitle, isMarkdown) {
  const lines = text.split('\n');
  const counts = new Map();
  for (const line of lines) {
    const key = line.trim();
    if (key) counts.set(key, (counts.get(key) || 0) + 1);
  }

  const mdRe = /^\s{0,3}#{1,3}\s+(.+?)\s*#*\s*$/;
  const chapterRe =
    /^\s*(chapter|part|section|book)\s+(?:[0-9]{1,4}|[ivxlcdm]{1,8}|one|two|three|four|five|six|seven|eight|nine|ten|eleven|twelve|thirteen|fourteen|fifteen|sixteen|seventeen|eighteen|nineteen|twenty)\b[^\n]{0,60}$/i;

  const marks = [];
  lines.forEach((line, index) => {
    const trimmed = line.trim();
    if (!trimmed || trimmed.length > 90) return;
    const isMd = mdRe.test(trimmed);
    const isChapter = !isMd && chapterRe.test(trimmed);
    if (!isMd && !isChapter) return;
    if ((counts.get(trimmed) || 0) > 4) return;
    marks.push({ index, title: cleanHeading(trimmed) || `Chapter ${marks.length + 1}` });
  });

  if (marks.length < 2) return null;

  const chapters = [];
  const before = tidy(lines.slice(0, marks[0].index).join('\n'));
  if (before.length > 300) chapters.push({ title: 'Front matter', text: before });

  for (let i = 0; i < marks.length; i++) {
    const start = marks[i].index + 1;
    const stop = i + 1 < marks.length ? marks[i + 1].index : lines.length;
    const body = tidy(lines.slice(start, stop).join('\n'));
    if (body.length < 20) continue;
    chapters.push({ title: marks[i].title, text: body });
  }

  return chapters.length > 1 ? chapters : null;
}

function stripMarkdown(text) {
  return tidy(
    text
      .replace(/```[\s\S]*?```/g, ' ')
      .replace(/!\[[^\]]*\]\([^)]*\)/g, ' ')
      .replace(/\[([^\]]+)\]\([^)]*\)/g, '$1')
      .replace(/^\s{0,3}>\s?/gm, '')
      .replace(/[*_]{1,2}([^*_]+)[*_]{1,2}/g, '$1')
      .replace(/`([^`]+)`/g, '$1')
      .replace(/^\s*[-+*]\s+/gm, '')
  );
}

function extractPlain(buffer, fallbackTitle, isMarkdown) {
  let text = decodeTextFile(buffer);
  if (isMarkdown) text = text.replace(/^---\n[\s\S]*?\n---\n/, '');

  const chapters = splitPlainText(text, fallbackTitle, isMarkdown) || [];
  const applyStrip = (t) => (isMarkdown ? stripMarkdown(t) : t);
  const title = guessDocumentTitle(text) || fallbackTitle;

  if (chapters.length) {
    return {
      title,
      format: isMarkdown ? 'Markdown' : 'Text',
      chapters: chapters.map((c) => ({ title: c.title, text: applyStrip(c.text) }))
    };
  }

  const whole = applyStrip(text);
  return {
    title,
    format: isMarkdown ? 'Markdown' : 'Text',
    chapters: splitIntoParts(whole, 22000).map((piece, i) => ({
      title: i ? `${title} · Part ${i + 1}` : title,
      text: piece
    }))
  };
}

/* ----------------------------------------------------------------- html */

function extractHtml(buffer, fallbackTitle) {
  const html = decodeTextFile(buffer);
  const titleTag = html.match(/<title\b[^>]*>([\s\S]*?)<\/title>/i);
  const title = titleTag ? cleanHeading(htmlToText(titleTag[1])) : '';
  let chapters = splitHtmlByHeadings(html);
  if (!chapters) chapters = [{ title: title || fallbackTitle, text: htmlToText(html) }];
  return { title: title || fallbackTitle, format: 'HTML', chapters };
}

/* ------------------------------------------------------------------ odt */

function zipText(reader, name) {
  const wanted = name.toLowerCase();
  const entries = reader.entries;
  const entry =
    entries.find((item) => item.entryName.toLowerCase() === wanted) ||
    entries.find((item) => item.entryName.toLowerCase().endsWith(`/${wanted}`));
  if (!entry) return null;
  return reader.readText(entry);
}

function extractOdt(buffer, fallbackTitle) {
  const reader = openZipGuarded(buffer);
  const content = zipText(reader, 'content.xml');
  if (!content) throw new Error('This ODT file is missing its content.xml.');
  const meta = zipText(reader, 'meta.xml') || '';
  const metaTitle = meta.match(/<dc:title\b[^>]*>([\s\S]*?)<\/dc:title>/i);
  const title = metaTitle ? cleanHeading(htmlToText(metaTitle[1])) : fallbackTitle;

  let xml = content;
  xml = xml.replace(/<text:h\b([^>]*)>([\s\S]*?)<\/text:h>/gi, (match, attrs, inner) => {
    const levelMatch = attrs.match(/outline-level\s*=\s*["'](\d+)["']/i);
    const level = Math.min(2, Math.max(1, Number(levelMatch ? levelMatch[1] : 1)));
    return `<h${level}>${inner}</h${level}>`;
  });
  xml = xml.replace(/<text:p\b[^>]*>/gi, '<p>').replace(/<\/text:p>/gi, '</p>');
  xml = xml.replace(/<text:line-break\s*\/>/gi, '<br>');
  xml = xml.replace(/<text:tab\s*\/>/gi, ' ');
  xml = xml.replace(/<text:s\b[^>]*\/>/gi, ' ');

  let chapters = splitHtmlByHeadings(xml);
  if (!chapters) chapters = [{ title, text: htmlToText(xml) }];
  assertChapterChars(chapters);
  return { title, format: 'ODT', chapters };
}

/* ------------------------------------------------------------------ rtf */

const RTF_DESTINATIONS =
  /^\\(?:fonttbl|colortbl|stylesheet|info|pict|header|footer|headerl|headerr|footerl|footerr|object|listtable|listoverridetable|rsidtbl|generator|xmlnstbl|themedata|colorschememapping|latentstyles|datastore|fldinst)\b/i;

function removeRtfGroups(rtf) {
  let out = '';
  let index = 0;
  while (index < rtf.length) {
    if (rtf[index] === '{') {
      let depth = 0;
      let end = index;
      for (; end < rtf.length; end++) {
        if (rtf[end] === '{') depth += 1;
        else if (rtf[end] === '}') {
          depth -= 1;
          if (depth === 0) break;
        } else if (rtf[end] === '\\') end += 1;
      }
      const group = rtf.slice(index, end + 1);
      const head = group.slice(1).trimStart();
      if (head.startsWith('\\*') || RTF_DESTINATIONS.test(head)) {
        index = end + 1;
        continue;
      }
    }
    out += rtf[index];
    index += 1;
  }
  return out;
}

const CP1252 = {
  0x80: '€', 0x82: '‚', 0x83: 'ƒ', 0x84: '„', 0x85: '…', 0x86: '†', 0x87: '‡',
  0x88: 'ˆ', 0x89: '‰', 0x8a: 'Š', 0x8b: '‹', 0x8c: 'Œ', 0x8e: 'Ž',
  0x91: '‘', 0x92: '’', 0x93: '“', 0x94: '”', 0x95: '•', 0x96: '–', 0x97: '—',
  0x98: '˜', 0x99: '™', 0x9a: 'š', 0x9b: '›', 0x9c: 'œ', 0x9e: 'ž', 0x9f: 'Ÿ'
};

function rtfText(rtf) {
  let text = String(rtf);
  text = text.replace(/\\'([0-9a-f]{2})/gi, (match, hex) => {
    const code = parseInt(hex, 16);
    if (CP1252[code]) return CP1252[code];
    if (code >= 0xa0) return String.fromCharCode(code);
    return ' ';
  });
  text = text.replace(/\\u(-?\d+)\s?\??/g, (match, value) => {
    let code = Number(value);
    if (code < 0) code += 65536;
    return safeChar(code);
  });
  text = text.replace(/\\emdash\b ?/g, '—')
    .replace(/\\endash\b ?/g, '–')
    .replace(/\\lquote\b ?/g, '‘')
    .replace(/\\rquote\b ?/g, '’')
    .replace(/\\ldblquote\b ?/g, '“')
    .replace(/\\rdblquote\b ?/g, '”')
    .replace(/\\bullet\b ?/g, '•')
    .replace(/\\~ ?/g, ' ')
    .replace(/\\_ ?/g, '-');
  text = text.replace(/\\(par|line)\b ?/g, '\n').replace(/\\tab\b ?/g, '\t');
  text = text.replace(/\\([\\{}])/g, '$1');
  text = text.replace(/\\[a-zA-Z]+-?\d* ?/g, '');
  text = text.replace(/[{}]/g, '');
  return text;
}

function extractRtf(buffer, fallbackTitle) {
  const rtf = decodeTextFile(buffer);
  const titleMatch = rtf.match(/\\title\s+((?:\\.|[^\\}])*)/i);
  const title = titleMatch ? cleanHeading(rtfText(removeRtfGroups(`{${titleMatch[1]}}`))) : '';
  const text = tidy(rtfText(removeRtfGroups(rtf)));
  const chapters = splitPlainText(text, title || fallbackTitle, false) || [];
  return {
    title: title || fallbackTitle,
    format: 'RTF',
    chapters: chapters.length ? chapters : [{ title: title || fallbackTitle, text }]
  };
}

/* ----------------------------------------------------------------- fb2 */

function extractFb2(buffer, fallbackTitle) {
  const decoded = decodeTextFile(buffer);
  if (decoded.length > MAX_CHARS * 4) throw sizeLimitError();
  const xml = decoded.replace(/<binary\b[\s\S]*?<\/binary>/gi, ' ');
  const titleMatch = xml.match(/<book-title\b[^>]*>([\s\S]*?)<\/book-title>/i);
  const bookTitle = titleMatch ? cleanHeading(htmlToText(titleMatch[1])) : '';
  const bodyMatch = xml.match(/<body\b[^>]*>([\s\S]*?)<\/body>/i);
  const body = bodyMatch ? bodyMatch[1] : xml;

  const chapters = [];
  let extractedChars = 0;
  const stack = [{ text: '', title: '' }];
  let inTitle = false;
  let titleText = '';
  let inParagraph = false;
  let paraText = '';

  const tokenRe = /<[^>]+>|[^<]+/g;
  let match;
  while ((match = tokenRe.exec(body))) {
    const token = match[0];
    if (token.startsWith('<!--')) continue;
    if (token.startsWith('</')) {
      const name = token.slice(2).split(/\s/)[0].toLowerCase();
      if (name.startsWith('section')) {
        if (stack.length > 1) {
          const section = stack.pop();
          const text = tidy(section.text);
          if (text.length > 19) {
            extractedChars += text.length;
            if (extractedChars > MAX_CHARS) throw sizeLimitError();
            chapters.push({ title: section.title || `Section ${chapters.length + 1}`, text });
          }
        }
      } else if (name.startsWith('title')) {
        inTitle = false;
        stack[stack.length - 1].title = cleanHeading(decodeEntities(titleText));
      } else if (name.startsWith('p') || name.startsWith('v')) {
        if (!inTitle) {
          inParagraph = false;
          const text = tidy(decodeEntities(paraText));
          if (text) stack[stack.length - 1].text += `${text}\n\n`;
        }
      }
    } else if (token.startsWith('<')) {
      const name = token.slice(1).split(/[\s/>]/)[0].toLowerCase();
      if (name === 'section' && !token.endsWith('/>')) {
        stack.push({ text: '', title: '' });
      } else if (name === 'title' && !token.endsWith('/>')) {
        inTitle = true;
        titleText = '';
      } else if ((name === 'p' || name === 'v') && !token.endsWith('/>')) {
        if (!inTitle) {
          inParagraph = true;
          paraText = '';
        }
      } else if (name === 'empty-line') {
        stack[stack.length - 1].text += '\n\n';
      }
    } else if (inTitle) {
      titleText += token;
    } else if (inParagraph) {
      paraText += token;
    }
  }

  if (!chapters.length) {
    const text = tidy(htmlToText(body));
    if (text) {
      if (text.length > MAX_CHARS) throw sizeLimitError();
      chapters.push({ title: bookTitle || fallbackTitle, text });
    }
  }
  return { title: bookTitle || fallbackTitle, format: 'FB2', chapters };
}

/* --------------------------------------------------------------- kindle */

function runPython(args, timeout = 180000) {
  return new Promise((resolve, reject) => {
    execFile(
      pythonCommand(),
      args,
      { windowsHide: true, timeout, maxBuffer: 32 * 1024 * 1024 },
      (error, stdout, stderr) => {
        if (error) {
          let message = String(stderr || '').trim() || error.message;
          const last = String(stdout || '').trim().split('\n').pop();
          try {
            const parsed = JSON.parse(last);
            if (parsed && parsed.error) message = parsed.error;
          } catch {
            /* keep stderr */
          }
          reject(new Error(message));
          return;
        }
        resolve(stdout);
      }
    );
  });
}

async function extractKindle(buffer, filename, fallbackTitle) {
  const ext = ((filename.match(/\.([^.]+)$/) || [, 'azw3'])[1] || 'azw3').toLowerCase();
  const tempDir = fs.mkdtempSync(pathNative.join(os.tmpdir(), 'audiobook-kindle-'));
  const input = pathNative.join(tempDir, `book.${ext}`);
  fs.writeFileSync(input, buffer);
  try {
    const stdout = await runPython([pathNative.join(ROOT, 'mobi_extract.py'), input, tempDir]);
    let payload = {};
    try {
      payload = JSON.parse(String(stdout || '').trim().split('\n').pop());
    } catch {
      payload = {};
    }
    const converted = payload.file;
    if (!converted || !fs.existsSync(converted)) {
      throw new Error('The Kindle file could not be converted to a readable book.');
    }

    let raw;
    const convertedExt = pathNative.extname(converted).toLowerCase();
    if (convertedExt === '.html' || convertedExt === '.htm') {
      raw = extractHtml(fs.readFileSync(converted), fallbackTitle);
    } else if (convertedExt === '.pdf') {
      raw = await extractPdf(fs.readFileSync(converted), fallbackTitle);
    } else {
      raw = extractEpub(fs.readFileSync(converted), fallbackTitle);
    }

    const label = ext === 'azw3' ? 'AZW3' : ext === 'azw' ? 'AZW' : ext === 'prc' ? 'PRC' : ext === 'pdb' ? 'PDB' : 'MOBI';
    return { ...raw, format: label };
  } finally {
    fs.rmSync(tempDir, { recursive: true, force: true });
  }
}

/* ----------------------------------------------------------------- build */

function normaliseChapters(chapters) {
  const cleaned = chapters
    .map((c, i) => ({
      title: String(c.title || `Chapter ${i + 1}`).slice(0, 160),
      text: tidy(c.text),
      pageStart: c.pageStart || null,
      pageEnd: c.pageEnd || null
    }))
    .filter((c) => c.text.length > 0);

  const merged = [];
  for (const chapter of cleaned) {
    if (chapter.text.length < 20 && merged.length) {
      const previous = merged[merged.length - 1];
      previous.text += `\n\n${chapter.text}`;
      if (chapter.pageEnd) previous.pageEnd = chapter.pageEnd;
    } else {
      merged.push(chapter);
    }
  }

  if (merged.length === 1 && merged[0].text.length > 40000) {
    const base = merged[0].title;
    return splitIntoParts(merged[0].text, 22000).map((text, i) => ({
      title: `${base} · Part ${i + 1}`,
      text,
      pageStart: null,
      pageEnd: null
    }));
  }
  return merged;
}

const FRONT_MATTER_TITLE =
  /^(copyright|title page|contents|table of contents|index|colophon|cover|imprint|also by|praise for|about the author|uncopyright|front matter|back matter|half title|title)$/i;
const BOILERPLATE_TEXT =
  /copyright|all rights reserved|isbn|library of congress|printed in|permission|publisher|terms of use|this ebook|project gutenberg|colophon|uncopyright/gi;

function isFrontMatterChapter(chapter, index, total) {
  const title = String(chapter.title || '').trim();
  if (FRONT_MATTER_TITLE.test(title)) return true;
  if (index < 2 || index >= total - 2) {
    const sample = String(chapter.text || '').slice(0, 4000);
    const matches = (sample.match(BOILERPLATE_TEXT) || []).length;
    if (matches >= 3 && matches / Math.max(1, sample.length / 1000) >= 1) return true;
  }
  return false;
}

function buildBook(raw, filename) {
  const fallbackTitle =
    filename
      .replace(/\.[^.]+$/, '')
      .replace(/[-_]+/g, ' ')
      .replace(/\s+/g, ' ')
      .trim() || 'Untitled book';

  const chapters = normaliseChapters(raw.chapters);
  if (!chapters.length) throw new Error('No readable text was found in this file.');

  let totalChars = 0;
  let totalWords = 0;
  const warnings = [];

  const built = chapters.map((chapter, index) => {
    const words = countWords(chapter.text);
    totalChars += chapter.text.length;
    totalWords += words;
    return {
      index,
      title: chapter.title,
      chars: chapter.text.length,
      words,
      seconds: estimateSeconds(words),
      frontMatter: isFrontMatterChapter(chapter, index, chapters.length),
      pageStart: chapter.pageStart || null,
      pageEnd: chapter.pageEnd || null,
      text: chapter.text
    };
  });

  if (totalChars > MAX_CHARS) {
    throw new Error(
      `This book is too large (${Math.round(totalChars / 1000)}k characters). The limit is ${Math.round(MAX_CHARS / 1000)}k.`
    );
  }
  if (built.length === 1) warnings.push('Only one chapter was detected, so the whole book will be read as a single chapter.');
  if (raw.format === 'PDF') warnings.push('PDF text is extracted page by page. Check the chapter list before generating.');
  const frontCount = built.filter((chapter) => chapter.frontMatter).length;
  if (frontCount) {
    warnings.push(`${frontCount} front/back-matter chapter${frontCount === 1 ? '' : 's'} detected and left unselected.`);
  }

  return {
    title: raw.title || fallbackTitle,
    format: raw.format,
    chapters: built,
    totalChars,
    totalWords,
    seconds: estimateSeconds(totalWords),
    warnings
  };
}

function assertBookSignature(buffer, ext) {
  const bad = () => {
    const error = new Error(
      'The file contents do not match its extension. Upload a valid EPUB, AZW3/MOBI, PDF, DOCX, ODT, RTF, HTML, FB2, TXT or Markdown file.'
    );
    error.status = 400;
    return error;
  };
  const head = buffer.subarray(0, 1024);
  const starts = (signature) =>
    buffer.length >= signature.length &&
    buffer.subarray(0, signature.length).toString('latin1') === signature;
  const zipMagic = starts('PK\x03\x04') || starts('PK\x05\x06') || starts('PK\x07\x08');

  if (ext === 'pdf') {
    if (head.indexOf(Buffer.from('%PDF-')) === -1) throw bad();
    return;
  }
  if (ext === 'epub' || ext === 'docx' || ext === 'odt') {
    if (!zipMagic) throw bad();
    return;
  }
  if (['azw3', 'azw', 'mobi', 'prc', 'pdb'].includes(ext)) {
    const kind = buffer.length >= 68 ? buffer.subarray(60, 68).toString('latin1') : '';
    if (!/^(BOOKMOBI|TEXtREAd)/.test(kind)) throw bad();
    return;
  }
  if (ext === 'fb2') {
    let text = head.toString('utf8');
    if (text.charCodeAt(0) === 0xfeff) text = text.slice(1);
    text = text.trimStart();
    if (!/^<\?xml/i.test(text) && !/^<fictionbook/i.test(text)) throw bad();
    return;
  }
  if (ext === 'rtf') {
    if (!/^\s*\{\\rtf/i.test(head.toString('latin1'))) throw bad();
    return;
  }
  if (['txt', 'text', 'md', 'markdown', 'html', 'htm', 'xhtml'].includes(ext)) {
    // UTF-16 text legitimately contains NUL bytes; everything else should not
    // look like a binary payload with a text extension.
    const utf16 =
      (buffer[0] === 0xff && buffer[1] === 0xfe) || (buffer[0] === 0xfe && buffer[1] === 0xff);
    if (!utf16 && buffer.subarray(0, 4096).includes(0)) throw bad();
  }
}

async function extractBook(buffer, filename) {
  if (!Buffer.isBuffer(buffer) || !buffer.length) {
    const error = new Error('No file was received.');
    error.status = 400;
    throw error;
  }
  const ext = (filename.match(/\.([^.]+)$/) || [, ''])[1].toLowerCase();
  assertBookSignature(buffer, ext);
  const fallbackTitle =
    filename
      .replace(/\.[^.]+$/, '')
      .replace(/[-_]+/g, ' ')
      .replace(/\s+/g, ' ')
      .trim() || 'Untitled book';
  let raw;

  if (ext === 'epub') raw = extractEpub(buffer, fallbackTitle);
  else if (['azw3', 'azw', 'mobi', 'prc', 'pdb'].includes(ext)) raw = await extractKindle(buffer, filename, fallbackTitle);
  else if (ext === 'pdf') raw = await extractPdf(buffer, fallbackTitle);
  else if (ext === 'docx') raw = await extractDocx(buffer, fallbackTitle);
  else if (ext === 'odt') raw = extractOdt(buffer, fallbackTitle);
  else if (ext === 'rtf') raw = extractRtf(buffer, fallbackTitle);
  else if (['html', 'htm', 'xhtml'].includes(ext)) raw = extractHtml(buffer, fallbackTitle);
  else if (ext === 'fb2') raw = extractFb2(buffer, fallbackTitle);
  else if (ext === 'md' || ext === 'markdown') raw = extractPlain(buffer, fallbackTitle, true);
  else if (ext === 'txt' || ext === 'text') raw = extractPlain(buffer, fallbackTitle, false);
  else {
    throw new Error(
      `Unsupported file type${ext ? ` “.${ext}”` : ''}. Upload EPUB, AZW3/MOBI, PDF, DOCX, ODT, RTF, HTML, FB2, TXT or Markdown.`
    );
  }

  return buildBook(raw, filename);
}

module.exports = { extractBook, htmlToText, decodeEntities };
