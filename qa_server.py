"""Run the Rust application in an isolated directory for HTTP and GPU checks."""
import contextlib
import http.client
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import time

ROOT = Path(__file__).resolve().parent


def fake_engine(root):
    exe = root / "engine/tela-v0.5.26/bin/tela.exe"
    exe.parent.mkdir(parents=True)
    shutil.copyfile(ROOT / "target/release/examples/fake_tela.exe", exe)
    models = root / "engine/tela/models"
    for item in json.loads((ROOT / "models.json").read_text(encoding="utf-8")):
        model = models / item["path"]
        model.parent.mkdir(parents=True, exist_ok=True)
        model.touch()


class Client:
    def __init__(self, port):
        self.port = port
        self.url = f"http://127.0.0.1:{port}"

    def request(self, path, payload=None, headers=None):
        post = payload is not None
        if headers is None:
            headers = {"Origin": self.url, "Content-Type": "application/json"} if post else {}
        body = payload if isinstance(payload, bytes) else json.dumps(payload).encode() if post else None
        with contextlib.closing(http.client.HTTPConnection("127.0.0.1", self.port, timeout=30)) as conn:
            conn.request("POST" if post else "GET", path, body, headers)
            response = conn.getresponse()
            data = response.read()
            if response.getheader("Content-Type", "").startswith("application/json"):
                data = json.loads(data)
            return response.status, data

    def finish(self, job, timeout=120):
        end = time.monotonic() + timeout
        while time.monotonic() < end:
            status, data = self.request("/api/jobs/" + job)
            if status != 200 or data["state"] not in ("running", "queued"):
                return data
            time.sleep(.1)
        raise TimeoutError(job)


@contextlib.contextmanager
def running(root, *, gpu=False, **extra):
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        client = Client(sock.getsockname()[1])
    env = dict(os.environ, LUMINA_ROOT=str(root), LUMINA_ENGINE=str(root / "engine"),
               LUMINA_PORT=str(client.port), FAKE_TELA_DELAY_MS="80")
    env.pop("LUMINA_MODELS", None)
    exe = ROOT / "target/release/lumina.exe"
    if gpu:
        from manage_models import model_root
        exe = ROOT / "lumina.exe"
        env.update(LUMINA_MODELS=str(model_root()), LUMINA_ENGINE=str(ROOT / "engine"))
    env.update(extra)
    proc = subprocess.Popen([exe], cwd=root, env=env)
    try:
        for _ in range(120):
            if proc.poll() is not None:
                raise RuntimeError("Rust server exited during startup")
            try:
                if client.request("/api/status")[0] == 200:
                    break
            except OSError:
                pass
            time.sleep(.1)
        else:
            raise TimeoutError("Server did not start")
        yield client
    finally:
        if proc.poll() is None:
            try:
                client.request("/api/engine/exit", {})
                proc.wait(timeout=5)
            except (OSError, subprocess.TimeoutExpired):
                proc.terminate()
                proc.wait()
