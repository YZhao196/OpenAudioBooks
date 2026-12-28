#!/usr/bin/env python3
"""Local Kokoro-82M speech service for Audiobook Reader.

Runs one persistent process so the 82M model is loaded once. Returns a WAV file
per request plus per-segment timings, which the Node app uses to build the
audiobook and the word-seek timeline.
"""

import argparse
import errno
import functools
import hashlib
import hmac
import importlib.util
import json
import logging
import os
import re
import socket
import sys
import threading
import time
import traceback
import urllib.request
import uuid
import warnings
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import urlsplit

# Hugging Face links cache snapshots with symlinks. On Windows those can
# transiently fail to open (Errno 22) while the cache is being rewritten, so
# keep plain copies there. Must be set before huggingface_hub is imported.
# No usage telemetry from huggingface_hub (the app is local-only; model downloads are the one exception).
os.environ.setdefault("HF_HUB_DISABLE_TELEMETRY", "1")
if os.name == "nt":
    os.environ.setdefault("HF_HUB_DISABLE_SYMLINKS", "1")
    os.environ.setdefault("HF_HUB_DISABLE_SYMLINKS_WARNING", "1")

warnings.filterwarnings("ignore")
for _logger in (
    "huggingface_hub",
    "huggingface_hub.utils",
    "huggingface_hub.utils._http",
    "urllib3",
    "filelock",
):
    logging.getLogger(_logger).setLevel(logging.ERROR)

MODEL_ID = "hexgrad/Kokoro-82M"
# Model files are pinned so a changed or compromised upstream cannot reach users.
KOKORO_REVISION = "f3ff3571791e39611d31c381e3a41a3af07b4987"
PIPER_REVISION = "97f2183611472245675bc257b5849a85ad0e853e"
PIPER_URL = "https://huggingface.co/rhasspy/piper-voices/resolve/%s/en/%s/%s/%s/%s"
# model -> (sha256 of .onnx, sha256 of .onnx.json)
PIPER_SHA256 = {
    "en_GB-alan-medium": (
        "149984ff0aedb53d9d5a0051f5ce5d0532bca5237d7a8f16ec624d4d98904dd1",
        "7031e69a78c5341023de991664157704abc5c2e1e8068cdf0e91c7338fcfe685",
    ),
    "en_GB-alba-medium": (
        "1f9da809b6da1ef4190bb5dd6cce4f4af803274539e9cf9e0693085150bac3d7",
        "ed4b1f015a8aae5eb26d4bdeed7b712c660f5698a0dd954aa6df9c8be60b900b",
    ),
    "en_GB-cori-high": (
        "470b4dd634c98f8a4850d7626ffc3dfc90774628eeef6605a6dd8f88f30a5903",
        "9e7fb5b5671612c22f3c81cbe46c1ae87b031a4632bcb509e499dad6f1e2adec",
    ),
    "en_GB-northern_english_male-medium": (
        "41199d55776c142c151e018cf77bea80ca5f01b7b834f81cd781df5b751bf2fb",
        "0159d481609238e47e31114496d004b86d7b49d1f95a81adfb6e5ff758d99013",
    ),
    "en_US-lessac-medium": (
        "5efe09e69902187827af646e1a6e9d269dee769f9877d17b16b1b46eeaaf019f",
        "efe19c417bed055f2d69908248c6ba650fa135bc868b0e6abb3da181dab690a0",
    ),
    "en_US-ryan-high": (
        "b3990d7606e183ec8dbfba70a4607074f162de1a0c412e0180d1ff60bb154eca",
        "c6d3b98f08315cb4bebf0d49d50fc4ff491b503c64b940cd3d5ca28543b48011",
    ),
}
ALIGNER_SHA256 = "488fd4f16de84438ffc945334278c1b9fb9b7159a806c1080b16111a958c945d"
SAMPLE_RATE = 24000
ROOT = Path(__file__).resolve().parent
DATA_DIR = Path(os.environ.get("OPEN_AUDIOBOOKS_DATA") or (ROOT / "data")).resolve()
TMP_DIR = DATA_DIR / "tts-tmp"
TMP_DIR.mkdir(parents=True, exist_ok=True)


def _load_token():
    """Shared secret from the Node client (per launch), or the file it writes."""
    token = (os.environ.get("TTS_SERVICE_TOKEN") or "").strip()
    if token:
        return token
    try:
        return (DATA_DIR / "tts-token").read_text(encoding="utf-8").strip()
    except OSError:
        return ""


TOKEN = _load_token()
# Running unauthenticated must be an explicit development choice, never the
# silent default when no token happens to exist.
ALLOW_NO_TOKEN = (os.environ.get("TTS_ALLOW_NO_TOKEN") or "").strip() == "1"
MAX_BODY_BYTES = 2 * 1024 * 1024
MAX_TEXT_CHARS = 20000  # the app sends chunks of at most 8000
MAX_CONNECTIONS = 32
REQUEST_DEADLINE = 30.0
RATE_LIMIT = 120
RATE_WINDOW = 60.0

_rate_lock = threading.Lock()
_rate_times = []
_synth_slots = threading.BoundedSemaphore(1)


def _host_is_loopback(value):
    """Strictly parse a Host authority. Userinfo, bracket mismatches, junk
    after the port and invalid ports all fail closed."""
    if not value:
        return False
    raw = str(value).strip()
    if not raw or "@" in raw:
        return False
    try:
        parts = urlsplit("//" + raw)
    except ValueError:
        return False
    if parts.username is not None or parts.password is not None:
        return False
    if parts.path or parts.query or parts.fragment:
        return False
    netloc = parts.netloc
    if netloc.startswith("["):
        end = netloc.find("]")
        if end == -1:
            return False
        rest = netloc[end + 1 :]
        if rest and (not rest.startswith(":") or not rest[1:].isdigit()):
            return False
    else:
        if "[" in netloc or "]" in netloc:
            return False
        if ":" in netloc:
            _host, _, port = netloc.rpartition(":")
            if not port.isdigit():
                return False
    try:
        parts.port
    except ValueError:
        return False
    host = (parts.hostname or "").lower()
    return host in ("127.0.0.1", "localhost", "::1")


def _token_configured_or_exit():
    """Refuse to start unauthenticated unless the developer opted in."""
    if TOKEN:
        return
    if ALLOW_NO_TOKEN:
        print(
            "[kokoro] warning: no token configured; unauthenticated mode was explicitly "
            "enabled with TTS_ALLOW_NO_TOKEN=1 (development only).",
            flush=True,
        )
        return
    print(
        "[kokoro] error: no shared token configured. Start the app (it creates one) or set "
        "TTS_SERVICE_TOKEN. For an unauthenticated development run, set TTS_ALLOW_NO_TOKEN=1.",
        flush=True,
    )
    raise SystemExit(2)


def _rate_allowed():
    now = time.time()
    with _rate_lock:
        cutoff = now - RATE_WINDOW
        while _rate_times and _rate_times[0] < cutoff:
            _rate_times.pop(0)
        if len(_rate_times) >= RATE_LIMIT:
            return False
        _rate_times.append(now)
        return True

# id, name, gender, locale, locale name, lang_code, grade
VOICE_ROWS = [
    ("af_heart", "Heart", "F", "en-US", "American English", "a", "A"),
    ("af_alloy", "Alloy", "F", "en-US", "American English", "a", "C"),
    ("af_aoede", "Aoede", "F", "en-US", "American English", "a", "C+"),
    ("af_bella", "Bella", "F", "en-US", "American English", "a", "A-"),
    ("af_jessica", "Jessica", "F", "en-US", "American English", "a", "D"),
    ("af_kore", "Kore", "F", "en-US", "American English", "a", "C+"),
    ("af_nicole", "Nicole", "F", "en-US", "American English", "a", "B-"),
    ("af_nova", "Nova", "F", "en-US", "American English", "a", "C"),
    ("af_river", "River", "F", "en-US", "American English", "a", "D"),
    ("af_sarah", "Sarah", "F", "en-US", "American English", "a", "C+"),
    ("af_sky", "Sky", "F", "en-US", "American English", "a", "C-"),
    ("am_adam", "Adam", "M", "en-US", "American English", "a", "F+"),
    ("am_echo", "Echo", "M", "en-US", "American English", "a", "D"),
    ("am_eric", "Eric", "M", "en-US", "American English", "a", "D"),
    ("am_fenrir", "Fenrir", "M", "en-US", "American English", "a", "C+"),
    ("am_liam", "Liam", "M", "en-US", "American English", "a", "D"),
    ("am_michael", "Michael", "M", "en-US", "American English", "a", "C+"),
    ("am_onyx", "Onyx", "M", "en-US", "American English", "a", "D"),
    ("am_puck", "Puck", "M", "en-US", "American English", "a", "C+"),
    ("am_santa", "Santa", "M", "en-US", "American English", "a", "D-"),
    ("bf_alice", "Alice", "F", "en-GB", "British English", "b", "D"),
    ("bf_emma", "Emma", "F", "en-GB", "British English", "b", "B-"),
    ("bf_isabella", "Isabella", "F", "en-GB", "British English", "b", "C"),
    ("bf_lily", "Lily", "F", "en-GB", "British English", "b", "D"),
    ("bm_daniel", "Daniel", "M", "en-GB", "British English", "b", "D"),
    ("bm_fable", "Fable", "M", "en-GB", "British English", "b", "C"),
    ("bm_george", "George", "M", "en-GB", "British English", "b", "C"),
    ("bm_lewis", "Lewis", "M", "en-GB", "British English", "b", "D+"),
    ("jf_alpha", "Alpha", "F", "ja-JP", "Japanese", "j", "C+"),
    ("jf_gongitsune", "Gongitsune", "F", "ja-JP", "Japanese", "j", "C"),
    ("jf_nezumi", "Nezumi", "F", "ja-JP", "Japanese", "j", "C-"),
    ("jf_tebukuro", "Tebukuro", "F", "ja-JP", "Japanese", "j", "C"),
    ("jm_kumo", "Kumo", "M", "ja-JP", "Japanese", "j", "C-"),
    ("zf_xiaobei", "Xiaobei", "F", "zh-CN", "Mandarin Chinese", "z", "D"),
    ("zf_xiaoni", "Xiaoni", "F", "zh-CN", "Mandarin Chinese", "z", "D"),
    ("zf_xiaoxiao", "Xiaoxiao", "F", "zh-CN", "Mandarin Chinese", "z", "D"),
    ("zf_xiaoyi", "Xiaoyi", "F", "zh-CN", "Mandarin Chinese", "z", "D"),
    ("zm_yunjian", "Yunjian", "M", "zh-CN", "Mandarin Chinese", "z", "D"),
    ("zm_yunxi", "Yunxi", "M", "zh-CN", "Mandarin Chinese", "z", "D"),
    ("zm_yunxia", "Yunxia", "M", "zh-CN", "Mandarin Chinese", "z", "D"),
    ("zm_yunyang", "Yunyang", "M", "zh-CN", "Mandarin Chinese", "z", "D"),
    ("ef_dora", "Dora", "F", "es-ES", "Spanish", "e", ""),
    ("em_alex", "Alex", "M", "es-ES", "Spanish", "e", ""),
    ("em_santa", "Santa", "M", "es-ES", "Spanish", "e", ""),
    ("ff_siwis", "Siwis", "F", "fr-FR", "French", "f", "B-"),
    ("hf_alpha", "Alpha", "F", "hi-IN", "Hindi", "h", "C"),
    ("hf_beta", "Beta", "F", "hi-IN", "Hindi", "h", "C"),
    ("hm_omega", "Omega", "M", "hi-IN", "Hindi", "h", "C"),
    ("hm_psi", "Psi", "M", "hi-IN", "Hindi", "h", "C"),
    ("if_sara", "Sara", "F", "it-IT", "Italian", "i", "C"),
    ("im_nicola", "Nicola", "M", "it-IT", "Italian", "i", "C"),
    ("pf_dora", "Dora", "F", "pt-BR", "Brazilian Portuguese", "p", ""),
    ("pm_alex", "Alex", "M", "pt-BR", "Brazilian Portuguese", "p", ""),
    ("pm_santa", "Santa", "M", "pt-BR", "Brazilian Portuguese", "p", ""),
]

VOICES = [
    {
        "id": row[0],
        "name": row[1],
        "gender": "Female" if row[2] == "F" else "Male",
        "locale": row[3],
        "localeName": row[4],
        "langCode": row[5],
        "grade": row[6],
        "engine": "kokoro",
    }
    for row in VOICE_ROWS
]

# Fast ONNX voices. Piper is roughly 10x faster than Kokoro on CPU, with
# lower voice quality, and is offered as a second engine choice.
PIPER_ROWS = [
    ("piper_en_GB-cori-high", "Cori", "F", "fast-en-GB", "Fast · British English", "en_GB-cori-high"),
    ("piper_en_GB-northern_english_male-medium", "Northern", "M", "fast-en-GB", "Fast · British English", "en_GB-northern_english_male-medium"),
    ("piper_en_GB-alba-medium", "Alba", "F", "fast-en-GB", "Fast · British English", "en_GB-alba-medium"),
    ("piper_en_GB-alan-medium", "Alan", "M", "fast-en-GB", "Fast · British English", "en_GB-alan-medium"),
    ("piper_en_US-ryan-high", "Ryan", "M", "fast-en-US", "Fast · American English", "en_US-ryan-high"),
    ("piper_en_US-lessac-medium", "Lessac", "F", "fast-en-US", "Fast · American English", "en_US-lessac-medium"),
]
for voice_id, name, gender, locale, locale_name, model in PIPER_ROWS:
    VOICES.append(
        {
            "id": voice_id,
            "name": name,
            "gender": "Female" if gender == "F" else "Male",
            "locale": locale,
            "localeName": locale_name,
            "langCode": "en",
            "grade": "High" if "-high" in model else "",
            "engine": "piper",
            "model": model,
            "downloaded": (DATA_DIR / "piper" / f"{model}.onnx").exists(),
        }
    )

VOICE_IDS = {voice["id"]: voice for voice in VOICES}

# Kokoro's Japanese and Mandarin front ends need extra packages that are not in the
# hash-locked install, so those voices are hidden (and refused) until they are present.
LANG_REQUIRES = {
    "j": ("pyopenjtalk",),
    "z": ("ordered_set", "jieba", "pypinyin", "cn2an", "pypinyin_dict"),
}


def language_supported(lang_code):
    return all(importlib.util.find_spec(m) is not None for m in LANG_REQUIRES.get(lang_code, ()))

_pipelines = {}
_pipeline_lock = threading.Lock()
_piper_voices = {}
_piper_lock = threading.Lock()
_synth_lock = threading.Lock()
_align_lock = threading.Lock()
_aligner = None
_align_error = None
_state = {
    "loading": True,
    "ready": False,
    "error": None,
    "loadedAt": None,
}


def detect_kokoro_device():
    try:
        import torch

        if torch.cuda.is_available():
            return "cuda"
        mps = getattr(torch.backends, "mps", None)
        if mps is not None and mps.is_available():
            return "mps"
    except Exception:
        pass
    return "cpu"


def _torch_info():
    try:
        import torch

        return {
            "torch": torch.__version__,
            "cuda": bool(torch.cuda.is_available()),
            "mps": bool(getattr(getattr(torch.backends, "mps", None), "is_available", lambda: False)()),
            "device": detect_kokoro_device(),
        }
    except Exception as exc:  # pragma: no cover - environment dependent
        return {"torch": None, "cuda": False, "mps": False, "device": "cpu", "error": str(exc)}


def _hint(message):
    lowered = message.lower()
    if "espeak" in lowered:
        return message + " Install espeak-ng (the Windows MSI, or `brew install espeak-ng` on macOS) and restart the engine."
    if "misaki" in lowered and "not found" in lowered:
        return message + " Install the matching misaki language extra, then restart."
    return message


_kokoro_device = "cpu"


def _remove_broken_cache_link(exc):
    """A cache symlink mid-rewrite can raise Errno 22 (or a loop on Unix)
    when opened. Removing just that link lets huggingface_hub rebuild it."""
    if exc.errno not in (errno.EINVAL, errno.ELOOP):
        return False
    filename = getattr(exc, "filename", None)
    if not filename:
        return False
    try:
        from huggingface_hub import constants

        cache_root = Path(constants.HF_HUB_CACHE).resolve()
        path = Path(filename)
        if not path.is_absolute():
            path = Path.cwd() / path
        parent = path.parent.resolve()
        if parent != cache_root and cache_root not in parent.parents:
            return False
        if not path.is_symlink():
            return False
        path.unlink()
        return True
    except OSError:
        return False


def download_voice(model):
    """Fetch one Piper voice at the pinned revision and keep it only if the hashes match."""
    locale, name, quality = model.split("-")
    folder = DATA_DIR / "piper"
    folder.mkdir(parents=True, exist_ok=True)
    # The .onnx goes last: its presence is what marks the voice as downloaded.
    for suffix, expected in zip((".onnx.json", ".onnx"), reversed(PIPER_SHA256[model])):
        url = PIPER_URL % (PIPER_REVISION, locale, name, quality, model + suffix)
        part = folder / (model + suffix + ".part")
        digest = hashlib.sha256()
        with urllib.request.urlopen(url, timeout=60) as response, open(part, "wb") as out:
            while chunk := response.read(1 << 20):
                digest.update(chunk)
                out.write(chunk)
        if digest.hexdigest() != expected:
            part.unlink()
            raise RuntimeError(f"Checksum mismatch for {model}{suffix}; the file was discarded.")
        os.replace(part, folder / (model + suffix))


def _new_pipeline(lang_code, device):
    import huggingface_hub
    import kokoro.model
    import kokoro.pipeline
    from kokoro import KPipeline

    pinned = functools.partial(huggingface_hub.hf_hub_download, revision=KOKORO_REVISION)
    kokoro.model.hf_hub_download = kokoro.pipeline.hf_hub_download = pinned

    try:
        return KPipeline(lang_code=lang_code, repo_id=MODEL_ID, device=device)
    except OSError as exc:
        if not _remove_broken_cache_link(exc):
            raise
        print(f"[kokoro] cleared broken cache link {exc.filename}; retrying", flush=True)
        return KPipeline(lang_code=lang_code, repo_id=MODEL_ID, device=device)


def get_pipeline(lang_code):
    global _kokoro_device
    with _pipeline_lock:
        if lang_code not in _pipelines:
            device = _kokoro_device
            print(f"[kokoro] loading language '{lang_code}' on {device}…", flush=True)
            try:
                _pipelines[lang_code] = _new_pipeline(lang_code, device)
            except Exception as exc:
                if device == "cpu":
                    raise
                print(f"[kokoro] {device} failed ({exc}); falling back to CPU", flush=True)
                _kokoro_device = "cpu"
                _pipelines[lang_code] = _new_pipeline(lang_code, "cpu")
            print(f"[kokoro] language '{lang_code}' ready", flush=True)
        return _pipelines[lang_code]


def preload():
    started = time.time()
    try:
        get_pipeline("a")
        _state["ready"] = True
        _state["loadedAt"] = time.time()
        print(f"[kokoro] model ready in {time.time() - started:.1f}s", flush=True)
    except Exception as exc:
        message = _hint(f"{type(exc).__name__}: {exc}")
        _state["error"] = message
        print(f"[kokoro] failed to load: {message}", flush=True)
        traceback.print_exc()
    finally:
        _state["loading"] = False


def sweep_temp_files():
    cutoff = time.time() - 900
    for path in TMP_DIR.glob("*.wav"):
        try:
            if path.stat().st_mtime < cutoff:
                path.unlink()
        except OSError:
            pass


def to_numpy(audio):
    try:
        import numpy as np

        if hasattr(audio, "detach"):
            audio = audio.detach().cpu().numpy()
        return np.asarray(audio, dtype="float32").reshape(-1)
    except Exception as exc:
        raise RuntimeError(f"Could not read Kokoro audio output: {exc}") from exc


def word_timestamps(tokens, offset):
    """Kokoro's duration model assigns start/end times to each token."""
    words = []
    for token in tokens or []:
        start = getattr(token, "start_ts", None)
        end = getattr(token, "end_ts", None)
        text = str(getattr(token, "text", "") or "").strip()
        if start is None or end is None or not text:
            continue
        if not re.search(r"[^\W_]", text, re.UNICODE):
            continue
        words.append(
            {
                "text": text,
                "startSec": round(offset + float(start), 3),
                "endSec": round(offset + float(end), 3),
            }
        )
    return words


def get_aligner():
    global _aligner
    with _align_lock:
        if _aligner is None:
            import torch
            from torchaudio.pipelines import WAV2VEC2_ASR_BASE_960H

            print("[kokoro] loading word aligner…", flush=True)
            # torchaudio does not check its download, and loading it unpickles the file.
            checkpoint = Path(torch.hub.get_dir()) / "checkpoints" / WAV2VEC2_ASR_BASE_960H._path
            if not checkpoint.exists():
                checkpoint.parent.mkdir(parents=True, exist_ok=True)
                url = "https://download.pytorch.org/torchaudio/models/" + WAV2VEC2_ASR_BASE_960H._path
                torch.hub.download_url_to_file(url, str(checkpoint), hash_prefix=ALIGNER_SHA256)
            if hashlib.sha256(checkpoint.read_bytes()).hexdigest() != ALIGNER_SHA256:
                raise RuntimeError("The word aligner file failed its checksum. Delete it and try again.")
            model = WAV2VEC2_ASR_BASE_960H.get_model()
            model.eval()
            labels = WAV2VEC2_ASR_BASE_960H.get_labels()
            _aligner = (
                model,
                labels,
                labels.index("-"),
                labels.index("|"),
                {label: index for index, label in enumerate(labels)},
            )
            print("[kokoro] word aligner ready", flush=True)
        return _aligner


def align_words(audio, text, sample_rate=SAMPLE_RATE):
    """Force-align the known text to the synthesized audio."""
    global _align_error
    try:
        import numpy as np
        import torch
        import torchaudio

        model, _labels, blank, separator, char_to_index = get_aligner()

        waveform = torch.from_numpy(np.asarray(audio, dtype="float32")).unsqueeze(0)
        if sample_rate != 16000:
            waveform = torchaudio.functional.resample(waveform, sample_rate, 16000)

        targets = []
        for char in str(text).upper():
            if char.isalpha() or char == "'":
                index = char_to_index.get(char)
                if index is not None:
                    targets.append(index)
            elif char.isspace() and targets and targets[-1] != separator:
                targets.append(separator)
        while targets and targets[-1] == separator:
            targets.pop()
        while targets and targets[0] == separator:
            targets.pop(0)
        if not targets:
            return []

        with torch.inference_mode():
            emission, _ = model(waveform)
        log_probs = torch.log_softmax(emission[0], dim=-1)
        aligned, scores = torchaudio.functional.forced_align(
            log_probs.unsqueeze(0), torch.tensor([targets], dtype=torch.int32), blank=blank
        )
        spans = torchaudio.functional.merge_tokens(aligned[0], scores[0])

        groups = []
        current = None
        for span in spans:
            if span.token == blank:
                continue
            if span.token == separator:
                if current:
                    groups.append(current)
                    current = None
            else:
                if current is None:
                    current = [float(span.start), float(span.end)]
                else:
                    current[1] = float(span.end)
        if current:
            groups.append(current)

        source_words = re.findall(r"[^\W_](?:[^\W_]|['’\-])*", str(text), re.UNICODE)
        with_letters = [word for word in source_words if re.search(r"[^\W\d_]", word, re.UNICODE)]
        if len(with_letters) != len(groups):
            return []

        return [
            {
                "text": with_letters[i],
                "startSec": round(groups[i][0] * 0.02, 3),
                "endSec": round(groups[i][1] * 0.02, 3),
            }
            for i in range(len(groups))
        ]
    except Exception as exc:  # noqa: BLE001 - fall back to Kokoro's timing
        _align_error = str(exc)
        print(f"[kokoro] word alignment unavailable: {exc}", flush=True)
        return []


_piper_device = None


def piper_has_directml():
    try:
        import onnxruntime as ort

        return "DmlExecutionProvider" in ort.get_available_providers()
    except Exception:
        return False


def load_piper_voice(model_name, device):
    path = DATA_DIR / "piper" / f"{model_name}.onnx"
    if not path.exists():
        raise RuntimeError(
            f"Piper voice '{model_name}' is not downloaded. "
            f"Run: python tts_service.py --download-voice {model_name}"
        )
    from piper import PiperVoice

    import onnxruntime as ort

    if device == "dml":
        original = ort.InferenceSession

        def directml_session(*args, **kwargs):
            kwargs["providers"] = ["DmlExecutionProvider", "CPUExecutionProvider"]
            return original(*args, **kwargs)

        ort.InferenceSession = directml_session
        try:
            return PiperVoice.load(str(path))
        finally:
            ort.InferenceSession = original
    return PiperVoice.load(str(path))


def get_piper_voice(model_name, device=None):
    if device is None:
        device = _piper_device or ("dml" if piper_has_directml() else "cpu")
    key = f"{model_name}:{device}"
    with _piper_lock:
        if key not in _piper_voices:
            print(f"[piper] loading voice '{model_name}' on {device}…", flush=True)
            _piper_voices[key] = load_piper_voice(model_name, device)
            print(f"[piper] voice '{model_name}' ready on {device}", flush=True)
        return _piper_voices[key]


def synthesize_piper(text, voice, speed, align):
    global _piper_device

    with _synth_lock:
        import numpy as np
        import soundfile as sf
        from piper import SynthesisConfig

        device = _piper_device or ("dml" if piper_has_directml() else "cpu")
        config = SynthesisConfig(length_scale=1.0 / speed)
        try:
            piper_voice = get_piper_voice(voice["model"], device)
            chunks = list(piper_voice.synthesize(text, syn_config=config))
        except Exception as exc:
            if device != "dml":
                raise
            print(f"[piper] DirectML failed ({exc}); falling back to CPU", flush=True)
            _piper_device = "cpu"
            piper_voice = get_piper_voice(voice["model"], "cpu")
            chunks = list(piper_voice.synthesize(text, syn_config=config))
        parts = [np.asarray(chunk.audio_float_array, dtype="float32") for chunk in chunks]
        parts = [part for part in parts if part.size]
        if not parts:
            raise RuntimeError("Piper produced no audio for this text.")
        audio = np.concatenate(parts)
        sample_rate = int(chunks[0].sample_rate)
        duration = float(audio.size) / sample_rate

        aligned = []
        if align:
            aligned = align_words(audio, text, sample_rate)

        segments = [
            {
                "text": text,
                "startSec": 0.0,
                "durationSec": round(duration, 3),
                "words": aligned,
            }
        ]
        file_path = TMP_DIR / f"{uuid.uuid4().hex}.wav"
        sf.write(str(file_path), audio, sample_rate, subtype="PCM_16")
        return {
            "file": str(file_path),
            "sampleRate": sample_rate,
            "channels": 1,
            "durationSec": round(duration, 3),
            "segments": segments,
            "words": aligned,
            "voice": voice["id"],
            "speed": speed,
            "engine": "piper",
        }


def synthesize(text, voice_id, speed, align=True):
    if voice_id not in VOICE_IDS:
        raise ValueError(f"Unknown voice '{voice_id}'.")
    text = str(text or "").strip()
    if not text:
        raise ValueError("No text to synthesize.")
    if len(text) > MAX_TEXT_CHARS:
        raise ValueError("That text is too long for one request.")

    try:
        speed = float(speed)
    except (TypeError, ValueError):
        speed = 1.0
    speed = max(0.5, min(2.0, speed))

    voice = VOICE_IDS[voice_id]
    if voice.get("engine") == "piper":
        return synthesize_piper(text, voice, speed, align)

    lang_code = voice["langCode"]
    if not language_supported(lang_code):
        raise ValueError(f"{voice['localeName']} voices are not available in this install.")

    with _synth_lock:
        pipeline = get_pipeline(lang_code)
        parts = []
        segments = []
        cursor = 0.0

        for result in pipeline(text, voice=voice_id, speed=speed, split_pattern=r"\n+"):
            samples = to_numpy(result.audio)
            if not samples.size:
                continue
            duration = float(samples.size) / SAMPLE_RATE
            segments.append(
                {
                    "text": str(result.graphemes or ""),
                    "startSec": round(cursor, 3),
                    "durationSec": round(duration, 3),
                    "words": word_timestamps(result.tokens, cursor),
                }
            )
            parts.append(samples)
            cursor += duration

        if not parts:
            raise RuntimeError("Kokoro produced no audio for this text.")

        import numpy as np

        audio = np.concatenate(parts)
        aligned = []
        if align and lang_code in ("a", "b"):
            align_started = time.time()
            aligned = align_words(audio, text)
            if aligned:
                print(
                    f"[kokoro] aligned {len(aligned)} words in {time.time() - align_started:.1f}s",
                    flush=True,
                )

        file_path = TMP_DIR / f"{uuid.uuid4().hex}.wav"

        import soundfile as sf

        sf.write(str(file_path), audio, SAMPLE_RATE, subtype="PCM_16")

    return {
        "file": str(file_path),
        "sampleRate": SAMPLE_RATE,
        "channels": 1,
        "durationSec": round(cursor, 3),
        "segments": segments,
        "words": aligned,
        "voice": voice_id,
        "speed": speed,
    }


class CappedServer(ThreadingHTTPServer):
    """Refuses new connections beyond MAX_CONNECTIONS so stalled clients cannot exhaust threads."""

    _slots = threading.BoundedSemaphore(MAX_CONNECTIONS)

    def process_request(self, request, client_address):
        if not self._slots.acquire(blocking=False):
            self.shutdown_request(request)
            return
        try:
            super().process_request(request, client_address)
        except BaseException:
            self._slots.release()
            raise

    def handle_error(self, request, client_address):
        # A client that drops, or is cut off at the deadline, is not worth a traceback.
        if not isinstance(sys.exc_info()[1], ConnectionError):
            super().handle_error(request, client_address)

    def process_request_thread(self, request, client_address):
        try:
            super().process_request_thread(request, client_address)
        finally:
            self._slots.release()


class Handler(BaseHTTPRequestHandler):
    server_version = "KokoroService/1.0"
    timeout = 120  # seconds; bounds slow/stalled local clients

    def setup(self):
        super().setup()
        # Total deadline for receiving a request; the per-read timeout alone allows a slow drip.
        self._deadline = threading.Timer(REQUEST_DEADLINE, self._stop_reading)
        self._deadline.daemon = True
        self._deadline.start()

    def _stop_reading(self):
        try:
            self.connection.shutdown(socket.SHUT_RD)
        except OSError:
            pass

    def finish(self):
        self._deadline.cancel()
        super().finish()

    def log_message(self, fmt, *args):
        # Keep the Node log useful without printing every health poll.
        if self.path.startswith("/synthesize"):
            print(f"[kokoro] {fmt % args}", flush=True)

    def send_json(self, status, payload):
        body = json.dumps(payload).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(body)

    def _require_host(self):
        # Same DNS-rebinding defence as the Node app: only loopback Hosts.
        if not _host_is_loopback(self.headers.get("Host")):
            self.send_json(403, {"error": "Forbidden host."})
            return False
        return True

    def _require_token(self, expose_pid=False):
        if not TOKEN:
            # Fail closed. main() refuses to start without a token unless the
            # developer explicitly set TTS_ALLOW_NO_TOKEN=1.
            return ALLOW_NO_TOKEN
        provided = self.headers.get("X-TTS-Token", "")
        # Compare bytes: compare_digest raises TypeError on non-ASCII str.
        if hmac.compare_digest(str(provided).encode("utf-8", "replace"), str(TOKEN).encode("utf-8", "replace")):
            return True
        payload = {"error": "Unauthorized."}
        if expose_pid:
            # Only reachable from a loopback Host; a cross-origin page cannot
            # read the body, so this is safe and lets Node replace a stale
            # engine from an earlier launch.
            payload["pid"] = os.getpid()
            payload["build"] = int(os.path.getmtime(__file__) * 1000)
        self.send_json(401, payload)
        return False

    def do_GET(self):
        if not self._require_host():
            return
        if self.path == "/health":
            if not self._require_token(expose_pid=True):
                return
            info = _torch_info()
            self.send_json(
                200,
                {
                    "ok": True,
                    "pid": os.getpid(),
                    "build": int(os.path.getmtime(__file__) * 1000),
                    "model": MODEL_ID,
                    "ready": _state["ready"],
                    "loading": _state["loading"],
                    "error": _state["error"],
                    "sampleRate": SAMPLE_RATE,
                    "voices": len(VOICES),
                    "loadedAt": _state["loadedAt"],
                    "alignReady": _aligner is not None,
                    "alignError": _align_error,
                    **info,
                },
            )
            return
        if self.path.startswith("/voices"):
            if not self._require_token():
                return
            include_all = "all=1" in self.path
            provider = "directml" if piper_has_directml() else "cpu"
            available = []
            for voice in VOICES:
                if voice.get("engine") != "piper":
                    if language_supported(voice["langCode"]):
                        available.append(voice)
                    continue
                downloaded = (DATA_DIR / "piper" / f"{voice['model']}.onnx").exists()
                if not downloaded and not include_all:
                    continue
                available.append({**voice, "downloaded": downloaded, "provider": provider})
            self.send_json(200, {"voices": available, "model": MODEL_ID, "sampleRate": SAMPLE_RATE})
            return
        self.send_json(404, {"error": "Not found."})

    def do_POST(self):
        if not self._require_host():
            return
        if self.path != "/synthesize":
            self.send_json(404, {"error": "Not found."})
            return
        if not self._require_token():
            return
        try:
            length = int(self.headers.get("Content-Length") or 0)
        except ValueError:
            length = 0
        if length <= 0 or length > MAX_BODY_BYTES:
            self.send_json(413, {"error": "Request body is empty or too large."})
            return
        if not _rate_allowed():
            self.send_json(429, {"error": "Too many requests."})
            return
        body = self.rfile.read(length)  # before the slot, so a slow sender cannot hold it
        if not _synth_slots.acquire(blocking=False):
            self.send_json(429, {"error": "The speech engine is busy. Try again shortly."})
            return
        try:
            payload = json.loads(body.decode("utf-8"))
            if _state["error"]:
                raise RuntimeError(_state["error"])
            sweep_temp_files()
            result = synthesize(
                payload.get("text"),
                payload.get("voice", "af_heart"),
                payload.get("speed", 1.0),
                bool(payload.get("align", True)),
            )
            self.send_json(200, result)
        except ValueError as exc:
            self.send_json(400, {"error": str(exc)})
        except RuntimeError as exc:
            self.send_json(500, {"error": _hint(str(exc))})
        except Exception:
            traceback.print_exc()
            self.send_json(500, {"error": "The speech engine could not synthesize this text."})
        finally:
            _synth_slots.release()


def exit_when_parent_closes_stdin():
    # Move the pipe off fd 0: on Windows a blocked read on the standard handle stalls DLL loading.
    pipe = os.dup(0)
    devnull = os.open(os.devnull, os.O_RDONLY)
    os.dup2(devnull, 0)
    os.close(devnull)

    def wait():
        while os.read(pipe, 1024):
            pass
        os._exit(0)

    threading.Thread(target=wait, daemon=True).start()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--host", default="127.0.0.1")
    parser.add_argument("--port", type=int, default=8765)
    parser.add_argument("--no-preload", action="store_true")
    parser.add_argument("--download-voice", nargs="+", choices=sorted(PIPER_SHA256), metavar="MODEL")
    args = parser.parse_args()

    if args.download_voice:
        for model in args.download_voice:
            download_voice(model)
            print(f"[piper] downloaded {model}", flush=True)
        return

    global _kokoro_device
    _token_configured_or_exit()
    if os.environ.get("TTS_EXIT_ON_STDIN_EOF") == "1":
        exit_when_parent_closes_stdin()
    _kokoro_device = detect_kokoro_device()
    print(f"[kokoro] device: {_kokoro_device}", flush=True)
    sweep_temp_files()
    server = CappedServer((args.host, args.port), Handler)
    server.daemon_threads = True
    print(f"[kokoro] listening on http://{args.host}:{args.port}", flush=True)
    print(f"[kokoro] model {MODEL_ID} (82M) · {len(VOICES)} voices · {SAMPLE_RATE} Hz", flush=True)

    if not args.no_preload:
        threading.Thread(target=preload, daemon=True).start()

    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()


if __name__ == "__main__":
    main()
