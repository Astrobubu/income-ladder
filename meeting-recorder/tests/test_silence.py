import sys
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import app
import recorder

RNG = np.random.default_rng(1)
SPEECH = (RNG.normal(0, 0.02, 1024) * 32768).astype(np.int16)
IDLE_MIC = ((RNG.normal(0, 0.001, 1024) + 0.0073) * 32768).astype(np.int16)  # hum plus the offset of a real USB mic
MIN = 60


class Quiet(unittest.TestCase):
    def call(self, times, block):
        a = recorder.Activity(now=0)
        for t in times:
            a.add(block, now=t)
        return a

    def test_not_before_the_time_is_up(self):
        a = self.call([], SPEECH)
        self.assertFalse(a.quiet_for(15 * MIN, now=14 * MIN))
        self.assertTrue(a.quiet_for(15 * MIN, now=15 * MIN))

    def test_idle_mic_is_silence(self):
        self.assertTrue(self.call(range(20 * MIN), IDLE_MIC).quiet_for(15 * MIN, now=20 * MIN))

    def test_speech_keeps_it_going_then_silence_ends_it(self):
        a = self.call(range(30 * MIN), SPEECH)
        self.assertFalse(a.quiet_for(15 * MIN, now=44 * MIN))
        self.assertTrue(a.quiet_for(15 * MIN, now=45 * MIN))

    def test_a_few_pings_do_not_keep_it_going(self):
        self.assertTrue(self.call(range(0, 20 * MIN, 5 * MIN), SPEECH).quiet_for(15 * MIN, now=20 * MIN))

    def test_occasional_talk_counts(self):
        self.assertFalse(self.call(range(0, 20 * MIN, MIN), SPEECH).quiet_for(15 * MIN, now=20 * MIN))


class Tick(unittest.TestCase):
    def tick(self, auto=True, minutes=15, quiet=True):
        a = app.App.__new__(app.App)
        for n in ("root", "status", "timer", "detail", "call_label", "tray", "auto_var"):
            setattr(a, n, mock.MagicMock())
        a.bars = {"sys": {}, "mic": {}}
        asked = []
        activity = SimpleNamespace(quiet_for=lambda s: asked.append(s) or quiet)
        a.session = SimpleNamespace(mode="audio", label="", elapsed=lambda: 1000, levels=lambda: (0, 0), activity=activity)
        a.cfg, a.auto_started = {"silence_stop_minutes": minutes}, auto
        a.detected, a.keep = ([("Google Meet", "chrome.exe")], {"chrome.exe"}), {"chrome.exe"}
        a._stopping, a.busy, a.progress, a.warning = False, 0, "", None
        a.suppress_auto, a.gone_since, a.call_since = False, None, None
        a._refresh_snapshot, a._sync_buttons, a.stop = mock.Mock(), mock.Mock(), mock.Mock()
        a.tick()
        return a.stop.called, asked

    def test_auto_recording_stops(self):
        self.assertEqual(self.tick(), (True, [900]))

    def test_talking_goes_on(self):
        self.assertFalse(self.tick(quiet=False)[0])

    def test_manual_recording_and_zero_never_stop(self):
        self.assertFalse(self.tick(auto=False)[0])
        self.assertFalse(self.tick(minutes=0)[0])


if __name__ == "__main__":
    unittest.main()
