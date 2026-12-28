# Third-party notices

OpenAudioBooks is distributed under the GNU General Public License v3.0 or
later (see `LICENSE`). The installers also redistribute the components below.
Where a component is GPL-licensed, its source is available from the link given
and from this repository's own source, satisfying the GPL's source
requirements for the combined distribution.

## Bundled in the Windows installer

| Component | License | Source |
|---|---|---|
| Tauri / wry (desktop shell, Rust) | MIT / Apache-2.0 | https://github.com/tauri-apps/tauri |
| PDFium (PDF text extraction) | BSD-3-Clause | https://pdfium.googlesource.com/pdfium/ · builds: https://github.com/bblanchon/pdfium-binaries |
| ffmpeg 9.1 (GPL build by gyan.dev) | GPL-3.0-or-later | https://ffmpeg.org/download.html · build: https://github.com/GyanD/codexffmpeg |
| CPython 3.11.9 (NuGet package) | PSF-2.0 | https://www.python.org/downloads/ |
| pdfjs-dist (browser PDF page previews) | Apache-2.0 | https://github.com/mozilla/pdf.js |
| word-list (embedded English dictionary, Rust) | MIT (data: various) | https://github.com/sindresorhus/word-list |

| Inter (UI font, `public/assets/fonts/inter-latin.woff2`) | SIL OFL 1.1 | https://github.com/rsms/inter |
| Rust crates `cssparser`, `cssparser-macros`, `dtoa-short`, `option-ext`, `selectors` (via Tauri) | MPL-2.0 (source unmodified) | https://crates.io/ |
| Rust crates `icu_*`, `zerovec`, `yoke` and related (via `url`) | Unicode-3.0 | https://github.com/unicode-org/icu4x |

Other Rust dependencies are MIT, Apache-2.0 or similar permissive licences;
`cargo metadata` in `src-tauri` lists them all.

Full licence texts that must travel with the software: `licenses/OFL-1.1-Inter.txt`
and `licenses/MPL-2.0.txt`.

## Bundled in the macOS DMG

The macOS build uses the same Tauri shell, PDFium (arm64), ffmpeg (npm package
`@ffmpeg-installer/darwin-arm64`, GPL build), CPython and pdfjs-dist as above.
Its speech packages are installed on first run from PyPI per
`requirements-tts-mac.txt` (same licences as the PyPI table below).

## Installed from PyPI

| Component | License | Source |
|---|---|---|
| kokoro | Apache-2.0 | https://github.com/hexgrad/kokoro |
| misaki | Apache-2.0 | https://github.com/hexgrad/misaki |
| phonemizer-fork | GPL-3.0-or-later | https://github.com/bootphon/phonemizer |
| espeak-ng (via espeakng-loader and piper-tts) | GPL-3.0-or-later | https://github.com/espeak-ng/espeak-ng |
| piper-tts | GPL-3.0-or-later | https://github.com/OHF-Voice/piper1-gpl |
| torch / torchaudio | BSD-3-Clause | https://github.com/pytorch/pytorch |
| transformers | Apache-2.0 | https://github.com/huggingface/transformers |
| spaCy | MIT | https://github.com/explosion/spaCy |
| onnxruntime / onnxruntime-directml | MIT | https://github.com/microsoft/onnxruntime |
| soundfile | BSD-3-Clause | https://github.com/bastibe/python-soundfile |
| mobi | MIT | https://github.com/iscc/mobi |
| numpy | BSD-3-Clause | https://github.com/numpy/numpy |

The exact pinned versions and wheel hashes are in `requirements-tts.txt`,
`requirements-tts-directml.txt` and `requirements-tts-mac.txt`.

## Models

| Model | License | Source |
|---|---|---|
| Kokoro-82M | Apache-2.0 | https://huggingface.co/hexgrad/Kokoro-82M |
| Wav2Vec2 ASR base 960h (word aligner) | MIT (model card) | https://pytorch.org/audio/stable/pipelines.html |

## Piper voices

Piper voice models carry the terms of the dataset they were trained on. Check
each model card before redistributing generated audio commercially.

| Voice | Model | Model card |
|---|---|---|
| Cori (en_GB) | `en_GB-cori-high` | https://huggingface.co/rhasspy/piper-voices |
| Northern (en_GB) | `en_GB-northern_english_male-medium` | https://huggingface.co/rhasspy/piper-voices |
| Alba (en_GB) | `en_GB-alba-medium` | https://huggingface.co/rhasspy/piper-voices |
| Alan (en_GB) | `en_GB-alan-medium` | https://huggingface.co/rhasspy/piper-voices |
| Ryan (en_US) | `en_US-ryan-high` | https://huggingface.co/rhasspy/piper-voices |
| Lessac (en_US) | `en_US-lessac-medium` | https://huggingface.co/rhasspy/piper-voices |

Books you convert remain subject to their own copyright. OpenAudioBooks does
not include or distribute any book content.
