import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import recorder


class ScreenRoot(unittest.TestCase):
    def test_usable_folder_is_kept(self):
        with tempfile.TemporaryDirectory() as t:
            root, warning = recorder.screen_root({"video_root": str(Path(t) / "Screens"), "audio_root": t})
            self.assertEqual(root, Path(t) / "Screens")
            self.assertIsNone(warning)

    def test_missing_drive_falls_back_next_to_the_audio(self):
        with tempfile.TemporaryDirectory() as t:
            blocker = Path(t) / "file"  # a file where a folder is needed: mkdir fails like a missing drive
            blocker.write_text("x")
            root, warning = recorder.screen_root({"video_root": str(blocker / "Screens"), "audio_root": t})
            self.assertEqual(root, Path(t) / "Screens")
            self.assertTrue(root.is_dir())
            self.assertIn("not available", warning)


if __name__ == "__main__":
    unittest.main()
