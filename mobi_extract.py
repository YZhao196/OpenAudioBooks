#!/usr/bin/env python3
"""Convert a DRM-free AZW/AZW3/MOBI/PRC file to EPUB for the Node extractor."""

import json
import os
import shutil
import sys


def main():
    if len(sys.argv) != 3:
        print(json.dumps({"ok": False, "error": "Usage: mobi_extract.py input output-directory"}))
        return 2

    source, output_dir = sys.argv[1], sys.argv[2]
    try:
        import mobi
    except ModuleNotFoundError:
        print(
            json.dumps(
                {
                    "ok": False,
                    "error": "Kindle support needs the Python mobi package. Run: .venv\\Scripts\\pip install mobi",
                }
            )
        )
        return 2

    try:
        result = mobi.extract(source)
        if isinstance(result, tuple):
            temp_dir, converted = result
        else:
            converted = result
            temp_dir = os.path.dirname(converted)
        if not converted or not os.path.exists(converted):
            raise RuntimeError("The Kindle file did not contain a readable book.")

        extension = os.path.splitext(converted)[1].lower() or ".epub"
        target = os.path.join(output_dir, f"converted{extension}")
        shutil.copyfile(converted, target)
        try:
            shutil.rmtree(temp_dir)
        except OSError:
            pass
        print(json.dumps({"ok": True, "file": target}))
        return 0
    except Exception as exc:  # noqa: BLE001 - surface the reason to the app
        message = str(exc)
        lowered = message.lower()
        if "drm" in lowered or "encrypt" in lowered or "protected" in lowered:
            message = "This Kindle file is DRM-protected. Upload a DRM-free AZW3/MOBI file."
        print(json.dumps({"ok": False, "error": message}))
        return 1


if __name__ == "__main__":
    sys.exit(main())
