"""Integration tests for authentication and request/response hooks."""

import base64
import os
import signal
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
import uuid
from contextlib import contextmanager
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def pick_port() -> int:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


@contextmanager
def running_app(source: str, extra_env: dict[str, str] | None = None, run_options: str = ""):
    port = pick_port()
    with tempfile.TemporaryDirectory() as directory:
        app_file = Path(directory) / "app.py"
        app_file.write_text(
            source + f"\napp.run(host='127.0.0.1', port={port}, workers=1{run_options})\n",
            encoding="utf-8",
        )
        python_path = os.pathsep.join(
            path for path in (str(ROOT / "python"), os.environ.get("PYTHONPATH", "")) if path
        )
        environment = {
            **os.environ,
            **(extra_env or {}),
            "PYTHONPATH": python_path,
            "PYTHONUNBUFFERED": "1",
        }
        process = subprocess.Popen(
            [sys.executable, str(app_file)],
            cwd=str(ROOT),
            env=environment,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
        )
        try:
            deadline = time.time() + 10
            while time.time() < deadline:
                if process.poll() is not None:
                    output, _ = process.communicate()
                    raise AssertionError(f"server exited during startup:\n{output}")
                try:
                    with socket.create_connection(("127.0.0.1", port), timeout=0.2):
                        break
                except OSError:
                    time.sleep(0.05)
            else:
                raise TimeoutError(f"server on :{port} did not start")
            yield port
        finally:
            if process.poll() is None:
                process.send_signal(signal.SIGTERM)
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait(timeout=5)


def get(port: int, path: str, headers: dict[str, str] | None = None):
    request = urllib.request.Request(
        f"http://127.0.0.1:{port}{path}",
        headers=headers or {},
    )
    try:
        with urllib.request.urlopen(request, timeout=3) as response:
            return response.status, response.read(), dict(response.headers)
    except urllib.error.HTTPError as error:
        return error.code, error.read(), dict(error.headers)


def header(headers: dict[str, str], name: str) -> str:
    return next(
        (value for key, value in headers.items() if key.lower() == name.lower()),
        "",
    )


def test_native_api_key_auth_and_public_route() -> None:
    source = """
from pyferrum import Ferrum, Identity, Request
from pyferrum.auth import ApiKeyAuth

app = Ferrum()
app.use_auth(ApiKeyAuth.from_env(
    "TEST_API_KEY", identity=Identity("123e4567-e89b-42d3-a456-426614174000"),
    public_paths=["/health"],
))

@app.get("/health")
def health(request: Request):
    return {"ok": True}

@app.get("/private")
def private(request: Request):
    return {"identity": request.identity}
"""
    with running_app(source, {"TEST_API_KEY": "secret-test-key"}) as port:
        assert get(port, "/health")[0] == 200
        assert get(port, "/private")[0] == 401
        assert get(port, "/private", {"X-API-Key": "wrong"})[0] == 401
        status, body, _ = get(port, "/private", {"X-API-Key": "secret-test-key"})
        assert status == 200
        assert b'"id": "123e4567-e89b-42d3-a456-426614174000"' in body


def test_basic_auth_verifier_identity_and_response_hook() -> None:
    source = """
from pyferrum import Ferrum, Identity, Request
from pyferrum.auth import BasicAuth

app = Ferrum()

def verify(username, password):
    if username == "alice" and password == "correct":
        return Identity("123e4567-e89b-42d3-a456-426614174000", {"role": "reader"})
    return None

app.use_auth(BasicAuth(verify, public_paths=["/health"]))

@app.on_response
async def add_response_header(request, response):
    response.headers["X-Hook-Path"] = request.path

@app.get("/health")
def health(request: Request):
    return {"ok": True}

@app.get("/private")
def private(request: Request):
    return {"identity": request.identity}
"""
    credentials = base64.b64encode(b"alice:correct").decode("ascii")
    with running_app(source) as port:
        assert get(port, "/health")[0] == 200
        status, body, headers = get(port, "/private")
        assert status == 401
        assert header(headers, "WWW-Authenticate").startswith("Basic ")
        assert header(headers, "X-Hook-Path") == "/private"
        status, body, headers = get(
            port,
            "/private",
            {"Authorization": f"Basic {credentials}"},
        )
        assert status == 200
        assert b'"id": "123e4567-e89b-42d3-a456-426614174000"' in body
        assert b'"role": "reader"' in body
        assert header(headers, "X-Hook-Path") == "/private"


def test_bearer_auth_supports_async_verifier() -> None:
    source = """
import asyncio
from pyferrum import Ferrum, Identity, Request
from pyferrum.auth import BearerAuth

app = Ferrum()

async def verify(token):
    await asyncio.sleep(0)
    return Identity("123e4567-e89b-42d3-a456-426614174000") if token == "valid" else None

app.use_auth(BearerAuth(verify))

@app.get("/private")
def private(request: Request):
    return {"identity": request.identity}
"""
    with running_app(source) as port:
        assert get(port, "/private", {"Authorization": "Bearer invalid"})[0] == 401
        status, body, _ = get(port, "/private", {"Authorization": "Bearer valid"})
        assert status == 200
        assert b'"id": "123e4567-e89b-42d3-a456-426614174000"' in body


def test_on_request_can_attach_identity_and_response_hook_change_status() -> None:
    source = """
from pyferrum import Ferrum, JsonResponse, Identity, Request

app = Ferrum()

@app.on_request
def identify(request):
    if request.path == "/private":
        return Identity("123e4567-e89b-42d3-a456-426614174000", {"role": "admin"})

@app.on_response
def adjust_response(request, response):
    response.status_code = 202
    response.headers["X-Processed"] = "yes"

@app.get("/private")
def private(request: Request):
    return {"identity": request.identity}
"""
    with running_app(source) as port:
        status, body, headers = get(port, "/private")
        assert status == 202
        assert b'"id": "123e4567-e89b-42d3-a456-426614174000"' in body
        assert b'"role": "admin"' in body
        assert header(headers, "X-Processed") == "yes"


def test_hooks_run_for_unmatched_paths() -> None:
    source = """
from pyferrum import Ferrum, Identity

app = Ferrum()

@app.on_request
def identify(request):
    if request.path == "/missing":
        return Identity("123e4567-e89b-42d3-a456-426614174000")

@app.on_response
def add_identity_header(request, response):
    if request.identity is not None:
        response.headers["X-Hook-Identity"] = request.identity["id"]

@app.get("/exists")
def exists(request):
    return {"ok": True}
"""
    with running_app(source) as port:
        status, _, headers = get(port, "/missing")
        assert status == 404
        assert header(headers, "X-Hook-Identity") == "123e4567-e89b-42d3-a456-426614174000"


def test_bearer_auth_protects_metrics_and_public_paths_match_exactly() -> None:
    source = """
from pyferrum import Ferrum, Identity
from pyferrum.auth import BearerAuth

app = Ferrum()
app.use_auth(BearerAuth(lambda token: Identity("123e4567-e89b-42d3-a456-426614174000") if token == "valid" else None,
                        public_paths=["/health", "/users/{id}", "/docs/*"]))

@app.get("/health")
@app.get("/health/")
@app.get("/users/{id}")
@app.get("/docs/{page}")
def route(request):
    return {"ok": True}
"""
    with running_app(source, run_options=", metrics_enabled=True") as port:
        assert get(port, "/metrics")[0] == 401
        assert get(port, "/metrics", {"Authorization": "Bearer valid"})[0] == 200
        assert get(port, "/health")[0] == 200
        assert get(port, "/health/")[0] == 401
        assert get(port, "/users/42")[0] == 200
        assert get(port, "/docs/page")[0] == 200


def test_short_circuit_preserves_identity_and_hook_errors_are_visible() -> None:
    source = """
from pyferrum import Ferrum, JsonResponse, Identity
app = Ferrum()

@app.on_request
def identify(request):
    return Identity("123e4567-e89b-42d3-a456-426614174000")

@app.on_request
def stop(request):
    if request.path == "/stop":
        return JsonResponse({"stopped": True}, status_code=403)
    if request.path == "/error":
        raise ValueError("hook failure")

@app.on_response
def add_identity(request, response):
    if request.identity:
        response.headers["X-Identity"] = request.identity["id"]

@app.get("/ok")
def ok(request):
    return {"ok": True}
"""
    with running_app(source) as port:
        status, _, headers = get(port, "/stop")
        assert status == 403
        assert header(headers, "X-Identity") == "123e4567-e89b-42d3-a456-426614174000"
        assert get(port, "/error")[0] == 500


def test_hook_timeout_and_invalid_response_header() -> None:
    source = """
import asyncio
from pyferrum import Ferrum
app = Ferrum()

@app.on_request
async def slow_request(request):
    if request.path == "/slow":
        await asyncio.sleep(1)

@app.on_response
def invalid_header(request, response):
    if request.path == "/invalid":
        response.headers["X-Test"] = "bad\\nvalue"

@app.get("/{name}")
def route(request):
    return {"ok": True}
"""
    with running_app(source, run_options=", request_timeout_seconds=0.1") as port:
        assert get(port, "/slow")[0] == 504
        assert get(port, "/invalid")[0] == 500
        assert get(port, "/ok")[0] == 200


def test_native_auth_failures_are_rate_limited() -> None:
    source = """
from pyferrum import Ferrum, Identity
from pyferrum.auth import ApiKeyAuth
app = Ferrum()
app.use_auth(ApiKeyAuth("secret", identity=Identity("123e4567-e89b-42d3-a456-426614174000")))

@app.get("/")
def route(request):
    return {"ok": True}
"""
    with running_app(
        source, run_options=", rate_limit_requests=2, rate_limit_window_seconds=60"
    ) as port:
        assert get(port, "/")[0] == 401
        assert get(port, "/")[0] == 401
        assert get(port, "/")[0] == 429


def test_identity_requires_valid_uuid_and_preserves_claims() -> None:
    import pytest
    from pyferrum import Identity
    from pyferrum.auth import ApiKeyAuth

    identity_id = uuid.UUID("123e4567-e89b-42d3-a456-426614174000")
    identity = Identity(identity_id, {"role": "reader", "id": "untrusted"})
    assert identity.id == str(identity_id)
    assert identity.to_dict() == {"id": str(identity_id), "role": "reader"}
    assert Identity(str(identity_id).upper()).id == str(identity_id)
    for invalid in ("", "alice", "123e4567-e89b-42d3-a456-42661417400z"):
        with pytest.raises(ValueError):
            Identity(invalid)
    with pytest.raises(TypeError):
        Identity(123)
    with pytest.raises(TypeError):
        ApiKeyAuth("secret")
    with pytest.raises(TypeError):
        ApiKeyAuth("secret", identity="not an Identity")
    with pytest.raises(TypeError):
        ApiKeyAuth.from_env("TEST_API_KEY")


def test_example_app_optional_api_key_identity() -> None:
    source = f"""
import sys
sys.path.insert(0, {str(ROOT / "example-app")!r})
from app import app
"""
    with running_app(source, {"EXAMPLE_API_KEY": "", "EXAMPLE_IDENTITY_UUID": ""}) as port:
        status, body, _ = get(port, "/whoami")
        assert status == 200
        assert b'"identity": null' in body

    identity_id = "123e4567-e89b-42d3-a456-426614174000"
    with running_app(
        source, {"EXAMPLE_API_KEY": "example-secret", "EXAMPLE_IDENTITY_UUID": identity_id}
    ) as port:
        assert get(port, "/")[0] == 200
        assert get(port, "/whoami")[0] == 401
        status, body, _ = get(port, "/whoami", {"X-API-Key": "example-secret"})
        assert status == 200
        assert identity_id.encode() in body
        assert b'"role": "reader"' in body


def test_example_app_rejects_missing_or_invalid_identity_configuration() -> None:
    python_path = os.pathsep.join(
        (str(ROOT / "python"), str(ROOT / "example-app"), os.environ.get("PYTHONPATH", ""))
    )
    for identity_id, error in (
        ("", "EXAMPLE_API_KEY and EXAMPLE_IDENTITY_UUID must both be set"),
        ("invalid", "invalid identity UUID"),
    ):
        result = subprocess.run(
            [sys.executable, "-c", "import app"],
            cwd=str(ROOT),
            env={
                **os.environ,
                "PYTHONPATH": python_path,
                "EXAMPLE_API_KEY": "example-secret",
                "EXAMPLE_IDENTITY_UUID": identity_id,
            },
            capture_output=True,
            text=True,
            check=False,
        )
        assert result.returncode != 0
        assert error in result.stderr


if __name__ == "__main__":
    for test in (
        test_native_api_key_auth_and_public_route,
        test_basic_auth_verifier_identity_and_response_hook,
        test_bearer_auth_supports_async_verifier,
        test_on_request_can_attach_identity_and_response_hook_change_status,
        test_hooks_run_for_unmatched_paths,
        test_bearer_auth_protects_metrics_and_public_paths_match_exactly,
        test_short_circuit_preserves_identity_and_hook_errors_are_visible,
        test_hook_timeout_and_invalid_response_header,
        test_native_auth_failures_are_rate_limited,
    ):
        test()
    print("PASS — authentication modes and request/response hooks")
