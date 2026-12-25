"""Give existing meetings a title, context, people and summary from their transcript.md, and rename the folders.

    python retitle.py "%USERPROFILE%\\Meetings\\2026-10-21 20-54" [more folders...]

No audio is touched and nothing is re-transcribed.
"""
import json
import sys
from pathlib import Path

import config
import pipeline


def main(folders):
    cfg = config.load()
    for f in map(Path, folders):
        text = (f / "transcript.md").read_text(encoding="utf-8").replace("# Transcript", "", 1).strip()
        if not text:
            print(f"{f.name}: empty transcript, skipped")
            continue
        new = pipeline.name_and_summarize(f, text, cfg)
        meta = json.loads((new / "meta.json").read_text(encoding="utf-8"))
        print(f"{f.name}  ->  {new.name}  {meta.get('note', '')}")


if __name__ == "__main__":
    main(sys.argv[1:])
