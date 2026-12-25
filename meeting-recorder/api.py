"""Local HTTP API so the dashboard can control the app. Listens on 127.0.0.1 only.

The server only talks to an `app` object; every api_* method must be safe to call from
the HTTP thread and returns None on success or an error string.
"""
import json
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

MAX_BODY = 64 * 1024

CORS = {
    "Access-Control-Allow-Origin": "*",
    "Access-Control-Allow-Methods": "GET, POST, OPTIONS",
    "Access-Control-Allow-Headers": "Content-Type",
    "Access-Control-Allow-Private-Network": "true",
}


def resolve_meeting(audio_root, meeting_id):
    """Folder for a meeting id, or None unless it is a meeting folder directly inside audio_root."""
    if not isinstance(meeting_id, str) or meeting_id in ("", ".", "..") or Path(meeting_id).name != meeting_id:
        return None
    root = Path(audio_root).resolve()
    d = root / meeting_id
    try:
        if d.resolve().parent != root or not (d.is_dir() and (d / "meta.json").exists()):
            return None
    except OSError:
        return None
    return d


def meeting_json(d, meta):
    """One /api/status meeting entry from a folder and its meta.json."""
    return {
        "id": d.name,
        "title": meta.get("title") or meta.get("label") or "meeting",
        "when": meta.get("started") or d.name,
        "durationSec": meta.get("duration_s"),
        "status": meta.get("status", ""),
        "hasSummary": (d / "summary.md").exists(),
    }


def _need_mode(app, body):
    mode = body.get("mode")
    return app.api_start(mode) if mode in ("audio", "screen") else "mode must be 'audio' or 'screen'"


def _need_auto(app, body):
    enabled = body.get("enabled")
    return app.api_auto(enabled) if isinstance(enabled, bool) else "enabled must be true or false"


def _with_id(method):
    def run(app, body):
        return getattr(app, method)(body.get("id"))
    return run


POST_ROUTES = {
    "/api/start": _need_mode,
    "/api/stop": lambda app, body: app.api_stop(),
    "/api/discard": lambda app, body: app.api_discard(),
    "/api/auto": _need_auto,
    "/api/open": _with_id("api_open"),
    "/api/notes": _with_id("api_notes"),
    "/api/reprocess": _with_id("api_reprocess"),
    "/api/delete": _with_id("api_delete"),
    "/api/show": lambda app, body: app.api_show(),
    "/api/settings": lambda app, body: app.api_settings(),
}


def make_handler(app):
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):  # pythonw has no stderr
            pass

        def _send(self, code, payload=None):
            data = b"" if payload is None else json.dumps(payload).encode("utf-8")
            self.send_response(code)
            for k, v in CORS.items():
                self.send_header(k, v)
            if payload is not None:
                self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def _body(self):
            n = int(self.headers.get("Content-Length") or 0)
            if n > MAX_BODY:
                raise ValueError("body too large")
            raw = self.rfile.read(n) if n else b""
            body = json.loads(raw.decode("utf-8")) if raw.strip() else {}
            if not isinstance(body, dict):
                raise ValueError("body must be a JSON object")
            return body

        def do_OPTIONS(self):
            self._send(204)

        def do_GET(self):
            if self.path.split("?")[0] != "/api/status":
                return self._send(404, {"ok": False, "error": "not found"})
            try:
                self._send(200, app.api_status())
            except Exception as e:  # noqa: BLE001
                self._send(500, {"ok": False, "error": str(e)})

        def do_POST(self):
            route = POST_ROUTES.get(self.path.split("?")[0])
            if route is None:
                return self._send(404, {"ok": False, "error": "not found"})
            try:
                error = route(app, self._body())
            except (ValueError, OSError) as e:
                error = f"bad request: {e}"
            except Exception as e:  # noqa: BLE001
                error = str(e) or repr(e)
            self._send(200, {"ok": True} if error is None else {"ok": False, "error": error})

    return Handler


def serve(app, port):
    """Start the API on 127.0.0.1:port in a daemon thread; returns the server (call .shutdown() to stop)."""
    server = ThreadingHTTPServer(("127.0.0.1", port), make_handler(app))
    server.daemon_threads = True
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server
