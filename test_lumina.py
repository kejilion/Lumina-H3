"""HTTP and persistent queue checks for the Windows Rust executable."""
import json
import shutil
import tempfile
import unittest
from pathlib import Path

from qa_server import ROOT, fake_engine, running


class LocalApp(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory(prefix="Lumina test ")))
        shutil.copyfile(ROOT / "index.html", self.root / "index.html")

    def test_empty_install(self):
        with running(self.root, LUMINA_VRAM_BUDGET="12GiB") as client:
            status, info = client.request("/api/status")
            self.assertEqual(status, 200)
            self.assertEqual(info["state"], "unconfigured")
            self.assertEqual(info["hardware"]["vram_budget"], "12gb")
            self.assertEqual(info["hardware"]["budget_source"], "manual")
            self.assertIn("rust", info["app_version"])
            self.assertIn(b"director-open", client.request("/")[1])
            self.assertEqual(client.request("/api/records"), (200, []))
            self.assertEqual(client.request("/api/status", headers={"Host": "invalid.test"})[0], 403)
            self.assertEqual(client.request("/api/generate", {}, {"Origin": "https://invalid.test"})[0], 403)
            self.assertEqual(client.request("/api/generate", {})[0], 503)
            self.assertEqual(client.request("/api/engine/stop", {})[1]["state"], "stopped")
            self.assertEqual(client.request("/api/engine/start", {})[1]["state"], "unconfigured")

    def test_imported_models_and_library(self):
        fake_engine(self.root)
        weights = self.root / "外部模型"
        (self.root / "engine/tela/models").rename(weights)
        data = self.root / "data"
        (data / "records").mkdir(parents=True)
        (data / "models-path.txt").write_text(str(weights), encoding="utf-8-sig")
        (self.root / "outputs").mkdir()
        old = "lumina_001122334455_00001_.mp4"
        (self.root / "outputs" / old).touch()
        job = "a1234567-b123-4123-a123-000000000000"
        record = dict(id=job, video=old, state="done", created_at=1, mode="text", prompt="old", settings={})
        (data / "records" / (job + ".json")).write_text(json.dumps(record))
        with running(self.root) as client:
            info = client.request("/api/status")[1]
            self.assertTrue(info["tela_image_available"])
            self.assertEqual(client.request("/api/records")[1][0]["video"], "/media/" + old)
        with running(self.root, LUMINA_MODELS=str(self.root / "missing")) as client:
            self.assertFalse(client.request("/api/status")[1]["tela_image_available"])

    @unittest.skipUnless(shutil.which("ffprobe") and shutil.which("ffmpeg"), "FFmpeg required")
    def test_queued_cancellation_and_routing(self):
        fake_engine(self.root)
        with running(self.root, FAKE_TELA_DELAY_MS="1000") as client:
            def submit(seconds):
                return client.request("/api/generate", dict(mode="text", prompt="Blue", seconds=seconds))
            for seconds in (1, 121):
                self.assertEqual(submit(seconds)[0], 400)
            first = submit(2)[1]["job"]
            for seconds in (15, 16, 120):
                status, job = submit(seconds)
                self.assertEqual(status, 202)
                self.assertEqual(job["frames"], 24*seconds)
                self.assertEqual(job["profile"], "tela_dwd" if seconds <= 15 else "tela_ref2va")
                self.assertEqual(client.request("/api/engine/restart", {})[0], 409)
                self.assertEqual(client.request("/api/jobs/" + job["job"] + "/cancel", {})[1]["state"], "cancelled")
            client.request("/api/jobs/" + first + "/cancel", {})
            self.assertEqual(client.finish(first)["state"], "cancelled")
