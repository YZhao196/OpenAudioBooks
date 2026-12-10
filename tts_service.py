#!/usr/bin/env python3
"""Local Kokoro-82M speech service for Audiobook Reader.

Runs one persistent process so the 82M model is loaded once. Returns a WAV file
per request plus per-segment timings, which the Node app uses to build the
audiobook and the word-seek timeline.
"""

import argparse
import json
import logging
import os
import re
import threading
import time
import traceback
import uuid
import warnings
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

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
SAMPLE_RATE = 24000
ROOT = Path(__file__).resolve().parent
TMP_DIR = ROOT / "data" / "tts-tmp"
TMP_DIR.mkdir(parents=True, exist_ok=True)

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
            "downloaded": (ROOT / "data" / "piper" / f"{model}.onnx").exists(),
        }
    )

VOICE_IDS = {voice["id"]: voice for voice in VOICES}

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


def get_pipeline(lang_code):
    global _kokoro_device
    with _pipeline_lock:
        if lang_code not in _pipelines:
            from kokoro import KPipeline

            device = _kokoro_device
            print(f"[kokoro] loading language '{lang_code}' on {device}…", flush=True)
            try:
                _pipelines[lang_code] = KPipeline(lang_code=lang_code, repo_id=MODEL_ID, device=device)
            except Exception as exc:
                if device == "cpu":
                    raise
                print(f"[kokoro] {device} failed ({exc}); falling back to CPU", flush=True)
                _kokoro_device = "cpu"
                _pipelines[lang_code] = KPipeline(lang_code=lang_code, repo_id=MODEL_ID, device="cpu")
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
    cutoff = time.time() - 3600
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
    path = ROOT / "data" / "piper" / f"{model_name}.onnx"
    if not path.exists():
        raise RuntimeError(
            f"Piper voice '{model_name}' is not downloaded. "
            f"Run: python -m piper.download_voices {model_name} --data-dir data/piper"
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

    try:
        speed = float(speed)
    except (TypeError, ValueError):
        speed = 1.0
    speed = max(0.5, min(2.0, speed))

    voice = VOICE_IDS[voice_id]
    if voice.get("engine") == "piper":
        return synthesize_piper(text, voice, speed, align)

    lang_code = voice["langCode"]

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


class Handler(BaseHTTPRequestHandler):
    server_version = "KokoroService/1.0"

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

    def do_GET(self):
        if self.path == "/health":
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
        if self.path == "/voices":
            provider = "directml" if piper_has_directml() else "cpu"
            available = [
                {**voice, "provider": provider} if voice.get("engine") == "piper" else voice
                for voice in VOICES
                if voice.get("engine") != "piper" or voice.get("downloaded")
            ]
            self.send_json(200, {"voices": available, "model": MODEL_ID, "sampleRate": SAMPLE_RATE})
            return
        self.send_json(404, {"error": "Not found."})

    def do_POST(self):
        if self.path != "/synthesize":
            self.send_json(404, {"error": "Not found."})
            return
        try:
            length = int(self.headers.get("Content-Length") or 0)
            if length <= 0:
                raise ValueError("Empty request.")
            payload = json.loads(self.rfile.read(length).decode("utf-8"))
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
        except Exception as exc:
            traceback.print_exc()
            self.send_json(500, {"error": _hint(f"{type(exc).__name__}: {exc}")})


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--host", default="127.0.0.1")
    parser.add_argument("--port", type=int, default=8765)
    parser.add_argument("--no-preload", action="store_true")
    args = parser.parse_args()

    global _kokoro_device
    _kokoro_device = detect_kokoro_device()
    print(f"[kokoro] device: {_kokoro_device}", flush=True)
    sweep_temp_files()
    server = ThreadingHTTPServer((args.host, args.port), Handler)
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
