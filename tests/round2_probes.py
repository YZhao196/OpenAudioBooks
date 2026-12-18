"""Round 2 functional probes for tts_service.py.

Run with: python -I tests/round2_probes.py
"""

import importlib.util
import os
import pathlib
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location("tts_service_probe", ROOT / "tts_service.py")
service = importlib.util.module_from_spec(spec)
spec.loader.exec_module(service)

failures = 0


def check(name, condition):
    global failures
    if condition:
        print("ok - " + name)
    else:
        failures += 1
        print("not ok - " + name)


HOST_CASES = {
    "127.0.0.1:8799": True,
    "localhost:8799": True,
    "[::1]:8799": True,
    "[::1]": True,
    "127.0.0.1": True,
    "127.0.0.1:8799@evil.com": False,
    "[::1]evil:8799": False,
    "[127.0.0.1]:8799": False,
    "127.0.0.1.evil.com": False,
    "localhost.": False,
    "evil.com": False,
    "127.0.0.1:abc": False,
    "127.0.0.1:99999": False,
    "127.0.0.1:": False,
    "::1:8799": False,
    "": False,
}

for value, expected in HOST_CASES.items():
    check("Host %r -> %s" % (value, expected), service._host_is_loopback(value) is expected)


class FakeHandler:
    def __init__(self):
        self.headers = {}
        self.status = None

    def send_json(self, status, payload):
        self.status = status


service.TOKEN = ""
service.ALLOW_NO_TOKEN = False
check("token check fails closed without a configured token", service.Handler._require_token(FakeHandler()) is False)

try:
    service._token_configured_or_exit()
except SystemExit as exc:
    check("startup refuses to run without a token", exc.code == 2)
else:
    check("startup refuses to run without a token", False)

service.ALLOW_NO_TOKEN = True
check("explicit development flag allows no-token mode", service._token_configured_or_exit() is None)
check("token check allows no-token mode only with the flag", service.Handler._require_token(FakeHandler()) is True)

class AsciiHandler:
    headers = {"X-TTS-Token": "caf\u00e9"}

    def send_json(self, status, payload):
        self.status = status


service.TOKEN = "secret"
service.ALLOW_NO_TOKEN = False
handler = AsciiHandler()
try:
    allowed = service.Handler._require_token(handler)
except TypeError:
    allowed = "raised"
check("non-ASCII token header is rejected with 401, not an exception", allowed is False and handler.status == 401)

try:
    service.synthesize("a" * (service.MAX_TEXT_CHARS + 1), "af_heart", 1.0)
except ValueError as exc:
    check("oversized text is refused", "too long" in str(exc))
else:
    check("oversized text is refused", False)

check("English is always supported", service.language_supported("a") is True)
service.LANG_REQUIRES["q"] = ("definitely_not_installed_pkg",)
check("a language with a missing package is unsupported", service.language_supported("q") is False)
if not service.language_supported("j"):
    try:
        service.synthesize("hello", "jf_alpha", 1.0, False)
        check("unsupported-language voice is refused with a clear error", False)
    except ValueError as exc:
        check("unsupported-language voice is refused with a clear error", "not available" in str(exc))

if failures:
    print("\n%d probe(s) failed." % failures)
    sys.exit(1)
print("\nAll Round 2 Python probes passed.")
