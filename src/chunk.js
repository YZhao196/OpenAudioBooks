'use strict';

const MAX_CHARS = 20000000;

function chunkText(text, max) {
  const clean = String(text || '').replace(/\r\n?/g, '\n').trim();
  if (!clean) return [];

  const paragraphs = clean.split(/\n{2,}/).map((p) => p.trim()).filter(Boolean);
  const chunks = [];
  let current = '';

  const flush = () => {
    const t = current.trim();
    if (t) chunks.push(t);
    current = '';
  };

  for (const paragraph of paragraphs) {
    const joined = current ? `${current}\n\n${paragraph}` : paragraph;
    if (joined.length <= max) {
      current = joined;
      continue;
    }
    flush();
    if (paragraph.length <= max) {
      current = paragraph;
      continue;
    }
    for (const piece of splitBySentence(paragraph, max)) {
      if (piece.length) chunks.push(piece);
    }
  }
  flush();

  return chunks;
}

function splitBySentence(text, max) {
  const sentences = text.match(/[^.!?…]+[.!?…]+["')\]]*\s*|[^.!?…]+$/g) || [text];
  const out = [];
  let current = '';

  const flush = () => {
    const t = current.trim();
    if (t) out.push(t);
    current = '';
  };

  for (let sentence of sentences) {
    sentence = sentence.trim();
    if (!sentence) continue;
    if (sentence.length > max) {
      flush();
      out.push(...splitByWord(sentence, max));
      continue;
    }
    const joined = current ? `${current} ${sentence}` : sentence;
    if (joined.length <= max) current = joined;
    else {
      flush();
      current = sentence;
    }
  }
  flush();
  return out;
}

function splitByWord(text, max) {
  const words = text.split(/\s+/).filter(Boolean);
  const out = [];
  let current = '';
  for (const word of words) {
    if (word.length > max) {
      if (current) {
        out.push(current);
        current = '';
      }
      for (let i = 0; i < word.length; i += max) out.push(word.slice(i, i + max));
      continue;
    }
    const joined = current ? `${current} ${word}` : word;
    if (joined.length <= max) current = joined;
    else {
      out.push(current);
      current = word;
    }
  }
  if (current) out.push(current);
  return out;
}

function splitIntoParts(text, max) {
  return chunkText(text, max);
}

const WORD_PATTERN = /[\p{L}\p{N}][\p{L}\p{N}'’\-]*/gu;

function tokenize(text) {
  return String(text || '').match(new RegExp(WORD_PATTERN.source, 'gu')) || [];
}

function tokenizeIndexed(text) {
  const source = String(text || '');
  const re = new RegExp(WORD_PATTERN.source, 'gu');
  const out = [];
  let match;
  while ((match = re.exec(source))) out.push({ word: match[0], index: match.index });
  return out;
}

function countWords(text) {
  return tokenize(text).length;
}

function estimateSeconds(words) {
  return Math.round(words / 2.55);
}

module.exports = {
  MAX_CHARS,
  chunkText,
  splitIntoParts,
  countWords,
  tokenize,
  tokenizeIndexed,
  estimateSeconds
};
