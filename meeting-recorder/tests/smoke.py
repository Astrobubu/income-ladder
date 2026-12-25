"""Manual end-to-end check: records 14 s of screen + audio while TTS plays, then runs the pipeline."""
import json
import subprocess
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import config
import pipeline
import recorder

out = Path(sys.argv[1])
cfg = config.load()
cfg.update(audio_root=str(out / "audio"), video_root=str(out / "video"), min_free_gb_for_screen=0.5)
s = recorder.Session(cfg, mode="screen", label="smoke")
subprocess.Popen(["powershell", "-NoProfile", "-Command",
                  "Add-Type -AssemblyName System.Speech; $s=New-Object System.Speech.Synthesis.SpeechSynthesizer; "
                  "Start-Sleep 2; $s.Speak('Hello. In this meeting we agreed that the proposal must be sent by Monday evening. "
                  "Please also prepare the quote, and remember the deadline on Wednesday.')"])
for _ in range(40):
    time.sleep(1)
    print("levels", [round(x, 3) for x in s.levels()], flush=True)
folder = s.stop()
print("warnings", s.warnings)
pipeline.process(folder, cfg, print)
print(json.dumps(json.loads((folder / "meta.json").read_text()), indent=1))
for f in sorted(folder.iterdir()):
    print(f.name, f.stat().st_size)
