import http.client
import json
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from unittest import mock

import api

STATUS = {"state": "idle", "autoRecord": True, "callApps": [], "recording": None, "progress": None,
          "warning": None, "meetings": []}


class FakeApp:
    def __init__(self, audio_root):
        self.audio_root = audio_root
        self.calls = []
        self.start_error = None

    def api_status(self):
        return dict(STATUS)

    def api_start(self, mode):
        self.calls.append(("start", mode))
        return self.start_error

    def api_stop(self):
        self.calls.append(("stop",))

    def api_discard(self):
        self.calls.append(("discard",))

    def api_auto(self, enabled):
        self.calls.append(("auto", enabled))

    def _id(self, name, meeting_id):
        d = api.resolve_meeting(self.audio_root, meeting_id)
        if d is None:
            return "Unknown meeting"
        self.calls.append((name, d.name))

    def api_open(self, meeting_id):
        return self._id("open", meeting_id)

    def api_notes(self, meeting_id):
        return self._id("notes", meeting_id)

    def api_reprocess(self, meeting_id):
        return self._id("reprocess", meeting_id)

    def api_delete(self, meeting_id):
        return self._id("delete", meeting_id)

    def api_show(self):
        self.calls.append(("show",))

    def api_settings(self):
        self.calls.append(("settings",))


class ApiTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name) / "Meetings"
        (self.root / "2026-10-20 10-02 teams").mkdir(parents=True)
        (self.root / "2026-10-20 10-02 teams" / "meta.json").write_text("{}")
        (self.root / "no meta").mkdir()
        (Path(self.tmp.name) / "outside").mkdir()
        (Path(self.tmp.name) / "outside" / "meta.json").write_text("{}")
        self.app = FakeApp(self.root)
        self.server = api.serve(self.app, 0)
        self.port = self.server.server_address[1]

    def tearDown(self):
        self.server.shutdown()
        self.server.server_close()
        self.tmp.cleanup()

    def req(self, method, path, body=None, headers=None):
        conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=5)
        data = body if isinstance(body, (bytes, type(None))) else json.dumps(body).encode()
        conn.request(method, path, body=data, headers=headers or {})
        r = conn.getresponse()
        raw = r.read()
        conn.close()
        return r, (json.loads(raw) if raw else None)

    def test_binds_loopback_only(self):
        self.assertEqual(self.server.server_address[0], "127.0.0.1")

    def test_status_shape_and_cors(self):
        r, body = self.req("GET", "/api/status")
        self.assertEqual(r.status, 200)
        self.assertEqual(set(body), set(STATUS))
        self.assertEqual(r.getheader("Access-Control-Allow-Origin"), "*")
        self.assertEqual(r.getheader("Access-Control-Allow-Private-Network"), "true")
        self.assertEqual(r.getheader("Content-Type"), "application/json")

    def test_preflight(self):
        r, body = self.req("OPTIONS", "/api/start", headers={
            "Origin": "http://tauri.localhost", "Access-Control-Request-Method": "POST",
            "Access-Control-Request-Headers": "content-type", "Access-Control-Request-Private-Network": "true"})
        self.assertEqual(r.status, 204)
        self.assertIsNone(body)
        self.assertEqual(r.getheader("Access-Control-Allow-Origin"), "*")
        self.assertEqual(r.getheader("Access-Control-Allow-Methods"), "GET, POST, OPTIONS")
        self.assertEqual(r.getheader("Access-Control-Allow-Headers"), "Content-Type")
        self.assertEqual(r.getheader("Access-Control-Allow-Private-Network"), "true")

    def test_start_stop_auto_routing(self):
        self.assertEqual(self.req("POST", "/api/start", {"mode": "screen"})[1], {"ok": True})
        self.assertEqual(self.req("POST", "/api/start", {"mode": "audio"})[1], {"ok": True})
        self.assertEqual(self.req("POST", "/api/stop")[1], {"ok": True})
        self.assertEqual(self.req("POST", "/api/discard")[1], {"ok": True})
        self.assertEqual(self.req("POST", "/api/auto", {"enabled": False})[1], {"ok": True})
        self.assertEqual(self.req("POST", "/api/show")[1], {"ok": True})
        self.assertEqual(self.req("POST", "/api/settings")[1], {"ok": True})
        self.assertEqual(self.app.calls, [("start", "screen"), ("start", "audio"), ("stop",), ("discard",), ("auto", False),
                                          ("show",), ("settings",)])

    def test_start_error_is_returned(self):
        self.app.start_error = "no loopback device"
        r, body = self.req("POST", "/api/start", {"mode": "audio"})
        self.assertEqual(r.status, 200)
        self.assertEqual(body, {"ok": False, "error": "no loopback device"})

    def test_bad_bodies(self):
        for path, body in (("/api/start", {"mode": "video"}), ("/api/start", {}), ("/api/auto", {"enabled": "yes"}),
                           ("/api/start", b"not json"), ("/api/start", b"[1]")):
            r, out = self.req("POST", path, body)
            self.assertFalse(out["ok"], (path, body))
        self.assertEqual(self.app.calls, [])

    def test_id_routes(self):
        name = "2026-10-20 10-02 teams"
        for route, call in (("open", "open"), ("notes", "notes"), ("reprocess", "reprocess"), ("delete", "delete")):
            self.assertEqual(self.req("POST", f"/api/{route}", {"id": name})[1], {"ok": True})
            self.assertEqual(self.app.calls[-1], (call, name))

    def test_bad_ids_rejected(self):
        bad = ["..", ".", "", "..\\outside", "../outside", "..\\..\\Windows", "a/b", "a\\b", "no meta", "missing",
               "C:\\Windows", str(self.root / "2026-10-20 10-02 teams"), None, 5, ["x"]]
        for route in ("open", "notes", "reprocess", "delete"):
            for bad_id in bad:
                r, out = self.req("POST", f"/api/{route}", {"id": bad_id})
                self.assertEqual(out["ok"], False, (route, bad_id))
        self.assertEqual(self.app.calls, [])

    def test_unknown_paths(self):
        self.assertEqual(self.req("GET", "/nope")[0].status, 404)
        self.assertEqual(self.req("POST", "/api/nope", {})[0].status, 404)
        self.assertEqual(self.req("POST", "/api/deletes", {"id": "x"})[0].status, 404)
        self.assertEqual(self.req("GET", "/api/delete")[0].status, 404)
        self.assertEqual(self.req("GET", "/api/discard")[0].status, 404)
        r, _ = self.req("GET", "/api/start")
        self.assertEqual(r.status, 404)
        self.assertEqual(r.getheader("Access-Control-Allow-Origin"), "*")


class MeetingJsonTest(unittest.TestCase):
    def test_mapping(self):
        with tempfile.TemporaryDirectory() as tmp:
            d = Path(tmp) / "2026-10-20 10-02 teams"
            d.mkdir()
            meta = {"started": "2026-10-20T10:02:11", "label": "teams", "duration_s": 1830, "status": "done"}
            self.assertEqual(api.meeting_json(d, meta), {
                "id": d.name, "title": "teams", "when": "2026-10-20T10:02:11", "durationSec": 1830,
                "status": "done", "hasSummary": False})
            (d / "summary.md").write_text("x")
            self.assertTrue(api.meeting_json(d, meta)["hasSummary"])
            bare = api.meeting_json(d, {"status": "recording"})
            self.assertIsNone(bare["durationSec"])
            self.assertEqual(bare["title"], "meeting")


class RealAppTest(unittest.TestCase):
    """The App's thread marshalling and snapshot, without building a window."""

    def setUp(self):
        try:
            import app
        except ImportError as e:
            self.skipTest(f"app deps missing: {e}")
        self.app = app
        a = app.App.__new__(app.App)
        a.root = type("Root", (), {"after": lambda self, ms, fn: threading.Thread(target=fn).start()})()
        a._snap_lock = threading.Lock()
        a._snap = {}
        a.session = None
        a._stopping = False
        a.busy = 0
        a.progress = ""
        a.warning = None
        a.auto_started = False
        a.auto_var = type("V", (), {"get": lambda self: True})()
        a.processing = set()
        a.suppress_auto = False
        a._sync_buttons = lambda: None
        a._set_tray_icon = lambda color: None
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name) / "Meetings"
        self.videos = Path(self.tmp.name) / "Screens"
        self.videos.mkdir()
        a.cfg = {"audio_root": str(self.root), "auto_process": True}
        self.a = a

    def make_meeting(self, name, screen=True):
        d = self.root / name
        d.mkdir(parents=True)
        video = self.videos / f"{name}.mkv"
        video.write_text("v")
        (d / "meta.json").write_text(json.dumps({"screen_file": str(video) if screen else None}))
        return d, video

    def wait_idle(self):
        for _ in range(100):
            if not self.a._stopping:
                return
            time.sleep(0.02)
        self.fail("still stopping")

    def test_state_and_snapshot(self):
        a = self.a
        a._refresh_snapshot(None, [])
        self.assertEqual(a._snap["state"], "idle")
        a.busy, a.progress = 1, "Transcribing 2/5"
        a._refresh_snapshot(None, ["Google Meet", "Google Meet"])
        self.assertEqual((a._snap["state"], a._snap["progress"], a._snap["callApps"]),
                         ("processing", "Transcribing 2/5", ["Google Meet"]))
        a._stopping = True
        a._refresh_snapshot(None, [])
        self.assertEqual(a._snap["state"], "stopping")
        sess = type("S", (), {"mode": "audio", "label": "teams", "elapsed": lambda self: 754.24})()
        a._refresh_snapshot(sess, [])
        self.assertEqual(a._snap["state"], "recording")
        self.assertEqual(a._snap["recording"], {"mode": "audio", "label": "teams", "auto": False, "elapsed": 754.2})

    def fake_session(self, d):
        stopped = []

        def stop():
            stopped.append(1)
            return d
        return type("S", (), {"dir": d, "stop": staticmethod(stop), "stopped": stopped})()

    def test_discard_stops_without_processing_and_recycles(self):
        a = self.a
        d, video = self.make_meeting("2026-10-20 10-02 zoom")
        a.session = self.fake_session(d)
        with mock.patch.object(self.app.pipeline, "process") as process, \
                mock.patch.object(self.app.trash, "recycle") as recycle:
            self.assertIsNone(a.api_discard())
            self.wait_idle()
        process.assert_not_called()
        recycle.assert_called_once_with(d, video, video.with_suffix(".mp4"))
        self.assertEqual(a.session, None)
        self.assertEqual(a.busy, 0)
        self.assertTrue(a.suppress_auto)
        self.assertEqual(a.processing, set())

    def test_normal_stop_still_processes(self):
        a = self.a
        d, _ = self.make_meeting("2026-10-20 10-02 zoom")
        a.session = self.fake_session(d)
        with mock.patch.object(self.app.pipeline, "process") as process, \
                mock.patch.object(self.app.trash, "recycle") as recycle:
            self.assertIsNone(a.api_stop())
            self.wait_idle()
        process.assert_called_once()
        recycle.assert_not_called()

    def test_discard_when_idle(self):
        with mock.patch.object(self.app.trash, "recycle") as recycle:
            self.assertEqual(self.a.api_discard(), "Not recording")
        recycle.assert_not_called()
        self.assertFalse(self.a.suppress_auto)

    def test_discard_reports_recycle_failure(self):
        a = self.a
        d, _ = self.make_meeting("2026-10-20 10-02 zoom")
        a.session = self.fake_session(d)
        with mock.patch.object(self.app.trash, "recycle", side_effect=OSError("bin full")):
            a.api_discard()
            self.wait_idle()
        self.assertEqual(a.warning, "bin full")

    def test_delete_recycles_folder_and_screen_video(self):
        d, video = self.make_meeting("2026-10-20 10-02 teams")
        with mock.patch.object(self.app.trash, "recycle") as recycle:
            self.assertIsNone(self.a.api_delete(d.name))
        recycle.assert_called_once_with(d, video, video.with_suffix(".mp4"))

    def test_delete_without_screen_video(self):
        d, _ = self.make_meeting("2026-10-20 10-02 teams", screen=False)
        with mock.patch.object(self.app.trash, "recycle") as recycle:
            self.assertIsNone(self.a.api_delete(d.name))
        recycle.assert_called_once_with(d)

    def test_delete_refuses_recording_and_processing(self):
        a = self.a
        d, _ = self.make_meeting("2026-10-20 10-02 teams")
        with mock.patch.object(self.app.trash, "recycle") as recycle:
            a.processing.add(a._key(d))
            self.assertIn("recording or being processed", a.api_delete(d.name))
            a.processing.clear()
            a.session = self.fake_session(d)  # being recorded
            a.processing.add(a._key(a.session.dir))
            self.assertIn("recording or being processed", a.api_delete(d.name))
        recycle.assert_not_called()
        self.assertTrue(d.exists())

    def test_delete_refuses_during_reprocess(self):
        a = self.a
        d, _ = self.make_meeting("2026-10-20 10-02 teams")
        gate = threading.Event()
        with mock.patch.object(self.app.pipeline, "process", side_effect=lambda *x: gate.wait(2)), \
                mock.patch.object(self.app.trash, "recycle") as recycle:
            a.reprocess(d)
            self.assertIn("recording or being processed", a.api_delete(d.name))
            gate.set()
            for _ in range(100):
                if not a.busy:
                    break
                time.sleep(0.02)
            self.assertIsNone(a.api_delete(d.name))
        recycle.assert_called_once()

    def test_delete_validates_id(self):
        d, _ = self.make_meeting("2026-10-20 10-02 teams")
        (self.root / "no meta").mkdir()
        with mock.patch.object(self.app.trash, "recycle") as recycle:
            for bad in ("..", "", "missing", "no meta", "a\\b", "..\\..\\Windows", str(d), None, 5):
                self.assertEqual(self.a.api_delete(bad), "Unknown meeting", bad)
        recycle.assert_not_called()

    def test_delete_returns_recycle_error(self):
        d, _ = self.make_meeting("2026-10-20 10-02 teams")
        with mock.patch.object(self.app.trash, "recycle", side_effect=OSError("denied")):
            self.assertEqual(self.a.api_delete(d.name), "denied")

    def test_on_tk_returns_result_and_errors(self):
        self.assertIsNone(self.a._on_tk(lambda: None))
        self.assertEqual(self.a._on_tk(lambda: "boom"), "boom")

        def fail():
            raise ValueError("bad")
        self.assertEqual(self.a._on_tk(fail), "bad")

    def test_on_tk_times_out(self):
        self.a.root = type("Root", (), {"after": lambda self, ms, fn: None})()
        self.assertIn("Timed out", self.a._on_tk(lambda: None, timeout=0.1))


if __name__ == "__main__":
    unittest.main()
