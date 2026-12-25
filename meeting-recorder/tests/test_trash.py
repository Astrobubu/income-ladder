import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import trash


class TrashTest(unittest.TestCase):
    def test_real_recycle_moves_folder_and_file(self):
        # throwaway folders under the temp dir; they end up in the real Recycle Bin
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp) / "recycle test folder"
            (folder / "sub").mkdir(parents=True)
            (folder / "sub" / "a.txt").write_text("x")
            video = Path(tmp) / "recycle test video.mkv"
            video.write_text("y")
            keep = Path(tmp) / "keep.txt"
            keep.write_text("z")
            trash.recycle(folder, video, Path(tmp) / "missing.mkv")
            self.assertFalse(folder.exists())
            self.assertFalse(video.exists())
            self.assertTrue(keep.exists())

    def test_nothing_to_do(self):
        trash.recycle()
        trash.recycle(None, "", str(Path(tempfile.gettempdir()) / "definitely missing 12345"))


if __name__ == "__main__":
    unittest.main()
