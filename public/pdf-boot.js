// pdfjs-dist 4.x ships ES modules only. The rest of the app is classic
// scripts, so import the library here, expose it as window.pdfjsLib and let
// app.js wait for the ready event. This file is external because the CSP is
// `script-src 'self'` (no inline scripts).
(async () => {
  try {
    const pdfjsLib = await import('/vendor/pdf.mjs');
    window.pdfjsLib = pdfjsLib;
    window.dispatchEvent(new CustomEvent('pdfjs-ready'));
  } catch (error) {
    console.error('pdf.js failed to load:', error);
    window.dispatchEvent(new CustomEvent('pdfjs-error', { detail: error }));
  }
})();
