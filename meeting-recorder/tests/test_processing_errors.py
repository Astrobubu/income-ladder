import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import app
import pipeline


class RunErrors(unittest.TestCase):
    def fail(self, code, stderr=b""):
        with mock.patch.object(pipeline.subprocess, "run", return_value=subprocess.CompletedProcess([], code, None, stderr)):
            with self.assertRaises(RuntimeError) as cm:
                pipeline._run([r"C:\bin\ffmpeg.EXE", "-i", "x.mp3"])
        return str(cm.exception)

    def test_shows_reason_not_command(self):
        self.assertEqual(self.fail(1, b"noise\nx.mp3: Invalid data found\n"), "ffmpeg: x.mp3: Invalid data found")

    def test_killed_without_output(self):
        self.assertEqual(self.fail(4294967295), "ffmpeg was stopped before it finished (code 4294967295)")

    def test_long_reason_is_cut(self):
        self.assertLess(len(self.fail(1, b"x" * 5000)), 250)


class StaleWarning(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.d = Path(self.tmp.name) / "m"
        self.d.mkdir()
        a = self.a = app.App.__new__(app.App)
        a.cfg, a.warning, a.progress = {}, None, ""

    def process(self, effect):
        with mock.patch.object(app.pipeline, "process", side_effect=effect):
            self.a._process(self.d)

    def test_failure_is_shown_then_cleared_when_meeting_is_deleted(self):
        self.process(RuntimeError("bad"))
        self.a._drop_stale_failure()
        self.assertEqual(self.a.warning, "Processing failed: bad")
        self.d.rmdir()
        self.a._drop_stale_failure()
        self.assertIsNone(self.a.warning)
        self.assertEqual(self.a.progress, "")

    def test_failure_cleared_when_reprocess_works(self):
        self.process(RuntimeError("bad"))
        self.process(None)
        self.assertIsNone(self.a.warning)

    def test_other_warnings_survive(self):
        self.process(RuntimeError("bad"))
        self.a.warning = "Microphone not captured"
        self.d.rmdir()
        self.a._drop_stale_failure()
        self.assertEqual(self.a.warning, "Microphone not captured")


if __name__ == "__main__":
    unittest.main()
