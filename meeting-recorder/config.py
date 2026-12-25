import json
import os
from pathlib import Path

APPDATA = Path(os.environ.get("APPDATA", str(Path.home()))) / "MeetingRecorder"
CONFIG_PATH = APPDATA / "config.json"

DEFAULTS = {
    # audio, transcript and summary (small files) stay on C:
    "audio_root": str(Path.home() / "Meetings"),
    # screen videos are big, so they default to D: when it exists
    "video_root": str(Path("D:/Meetings/Screens")) if Path("D:/").exists() else str(Path.home() / "Meetings" / "Screens"),
    "auto_record": True,
    "autostart": False,
    "silence_stop_minutes": 15,   # stop an auto recording after this long with no sound on either side; 0 = never
    "mic_device": None,        # device name; None = system default
    "output_device": None,     # pin system audio to one device (name part); None = every real output device
    "ignore_output_devices": ["Steam Streaming"],      # virtual outputs never worth recording
    "ignore_apps": ["python.exe", "pythonw.exe", "obs64.exe"],
    # auto-record only for these: exe name (or packaged app prefix) -> display name
    "meeting_apps": {
        "zoom.exe": "Zoom", "cpthost.exe": "Zoom",
        "ms-teams.exe": "Teams", "teams.exe": "Teams", "msteams": "Teams",
        "webex.exe": "Webex", "ciscocollabhost.exe": "Webex", "atmgr.exe": "Webex",
        "skype.exe": "Skype", "microsoft.skypeapp": "Skype",
        "slack.exe": "Slack",
        "gotomeeting.exe": "GoTo Meeting", "g2mcomm.exe": "GoTo Meeting",
    },
    # a browser holding the mic counts only if a window title matches one of meeting_sites
    "browser_apps": ["chrome.exe", "msedge.exe", "firefox.exe", "brave.exe", "opera.exe", "vivaldi.exe",
                     "comet.exe", "arc.exe"],
    "meeting_sites": [
        [r"^Meet\b", "Google Meet"],
        [r"Google Meet", "Google Meet"],
        [r"\b[a-z]{3}-[a-z]{4}-[a-z]{3}\b", "Google Meet"],
        [r"^Zoom\b", "Zoom (web)"],  # the web client's tab title starts with Zoom; "How to use Zoom - YouTube" doesn't count
        [r"Microsoft Teams", "Teams (web)"],
        [r"Webex", "Webex (web)"],
        [r"Jitsi Meet", "Jitsi"],
        [r"Whereby", "Whereby"],
    ],
    # transcription: "openai" (API, key from OPENAI_API_KEY) or "local" (whisper.cpp below)
    "transcribe_backend": "openai",
    "openai_transcribe_model": "gpt-transcribe",   # $0.0045/min (~$0.27/hour); best on Arabic/English mixes. gpt-4o-mini-transcribe is $0.003 but drops speech
    "openai_transcribe_prompt": "A business call in English and/or Arabic (Gulf dialect).",  # add your company name in config.json
    # local transcription: whisper.cpp (CUDA) + Whisper large-v3-turbo, no API key
    "whisper_dir": "D:/Temp/local-whisper/whispercpp",
    "whisper_model": "ggml-large-v3-turbo-q5_0.bin",
    "whisper_vad_model": "ggml-silero-v5.1.2.bin",   # skips silence so Whisper doesn't invent text
    "whisper_cublas_dir": "D:/Temp/local-whisper/legacy-runtime/nvidia/cublas/bin",  # cublas64_11.dll for the GTX 980M
    "whisper_language": "auto",                       # detected per 4-minute chunk, so Arabic/English mixes work
    # context + people + summary + title: "openrouter" (falls back to claude), "claude", or "none" = transcript only
    "summary_backend": "openrouter",
    "openrouter_model": "deepseek/deepseek-v4-flash",  # key from the OPENROUTER_API_KEY environment variable
    "claude_model": "sonnet",                          # headless `claude -p` on your Claude login
    "user_name": "the user",                           # who the recordings are of; set it in config.json
    # background given to the model so it gets roles right (who is the client, who is the provider)
    "user_context": "Not given.",
    "auto_process": True,
    "screen_monitor": None,    # label from recorder.monitors(); None = primary
    "screen_fps": 8,
    "min_free_gb_for_screen": 3.0,
    "api_port": 47654,         # dashboard API, 127.0.0.1 only
}


def load():
    cfg = dict(DEFAULTS)
    try:
        cfg.update(json.loads(CONFIG_PATH.read_text(encoding="utf-8")))
    except (OSError, ValueError):
        pass
    return cfg


def save(cfg):
    APPDATA.mkdir(parents=True, exist_ok=True)
    CONFIG_PATH.write_text(json.dumps(cfg, indent=2), encoding="utf-8")
