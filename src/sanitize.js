'use strict';

// Tool output (ffmpeg stderr, Python tracebacks) and filesystem errors often
// contain absolute paths. Keep them in the server log, but never show them to
// API clients.
function scrubPaths(value) {
  let text = String(value == null ? '' : value);
  // Windows drive paths (C:\... or C:/...), but not URL schemes such as
  // http:// (where the "p:" would otherwise look like a drive letter).
  // Spaces are allowed inside a segment so "C:\Users\John Doe\x.mp3" is
  // replaced whole rather than leaving a partial path behind.
  text = text.replace(/(?<![A-Za-z0-9])[A-Za-z]:[\\/](?:[^\\/:*?"<>|\r\n]+[\\/])*[^\\/:*?"<>|\r\n]*/g, '[path]');
  // POSIX absolute paths, but not URL schemes or protocol-relative slashes.
  text = text.replace(/(^|[\s"'(=])\/(?:[^/\s"'<>|]+\/)+[^/\s"'<>|]*/g, '$1[path]');
  return text;
}

module.exports = { scrubPaths };
