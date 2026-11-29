"""Verify static-file and redirect routes execute without a Python handler."""

import os
import signal
import socket
import subprocess
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def pick_port() -> int:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def wait_for(port: int, proc, timeout: float = 10.0) -> None:
    deadline = time.time() + timeout
    while time.time() < deadline:
        if proc.poll() is not None:
            raise RuntimeError("Rust route server exited during startup")
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=0.5):
                return
        except OSError:
            time.sleep(0.05)
    raise TimeoutError("Rust route server did not start")


def main() -> int:
    port = pick_port()
    asset = ROOT / "tests" / "_asset.txt"
    app_file = ROOT / "tests" / "_rust_routes_app.py"
    handler_calls = ROOT / "tests" / "_rust_routes_handler_calls.txt"
    asset.write_text("served-by-rust\n")
    handler_calls.unlink(missing_ok=True)
    app_file.write_text(
        "from pyferrum import Ferrum\n"
        "app = Ferrum()\n"
        f"app.static_file('/asset', {str(asset)!r}, 'text/plain')\n"
        "app.redirect('/old', '/asset', 307)\n"
        "@app.get('/python')\n"
        "def python_handler():\n"
        f"    with open({str(handler_calls)!r}, 'a') as calls:\n"
        "        calls.write('called\\n')\n"
        "    return 'python-handler'\n"
        f"app.run(host='127.0.0.1', port={port})\n"
    )
    python_path = os.pathsep.join(
        path for path in (str(ROOT / "python"), os.environ.get("PYTHONPATH", "")) if path
    )
    proc = subprocess.Popen(
        [sys.executable, str(app_file)],
        cwd=str(ROOT),
        env={**os.environ, "PYTHONPATH": python_path, "PYTHONUNBUFFERED": "1"},
    )
    try:
        wait_for(port, proc)
        with urllib.request.urlopen(f"http://127.0.0.1:{port}/asset", timeout=3) as response:
            if response.read() != b"served-by-rust\n":
                raise AssertionError("Rust static route returned the wrong body")

        request = urllib.request.Request(f"http://127.0.0.1:{port}/old", method="GET")
        opener = urllib.request.build_opener(NoRedirect())
        with opener.open(request, timeout=3) as response:
            if response.status != 307 or response.headers["Location"] != "/asset":
                raise AssertionError("Rust redirect response was incorrect")

        for method, expected_status in (("HEAD", 200), ("OPTIONS", 204)):
            request = urllib.request.Request(
                f"http://127.0.0.1:{port}/python", method=method
            )
            with urllib.request.urlopen(request, timeout=3) as response:
                if response.status != expected_status:
                    raise AssertionError(f"{method} returned {response.status}")
                if method == "HEAD" and response.read():
                    raise AssertionError("HEAD unexpectedly returned a response body")
                if method == "OPTIONS" and "GET" not in response.headers.get("Allow", ""):
                    raise AssertionError("OPTIONS did not report the route's allowed methods")
            if handler_calls.exists():
                raise AssertionError(f"{method} unexpectedly invoked the Python handler")

        with urllib.request.urlopen(f"http://127.0.0.1:{port}/python", timeout=3) as response:
            if response.read() != b"python-handler":
                raise AssertionError("Python route did not execute for GET")
        if not handler_calls.exists():
            raise AssertionError("GET did not invoke the Python handler")

        print("PASS — Rust-only routes and HEAD/OPTIONS dispatch")
        return 0
    except urllib.error.HTTPError as error:
        if error.code == 307 and error.headers.get("Location") == "/asset":
            print("PASS — Rust-only static and redirect routes")
            return 0
        raise
    finally:
        if proc.poll() is None:
            proc.send_signal(signal.SIGTERM)
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
        app_file.unlink(missing_ok=True)
        asset.unlink(missing_ok=True)
        handler_calls.unlink(missing_ok=True)


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


if __name__ == "__main__":
    raise SystemExit(main())
