"""Offline smoke tests. No pretrained weights, CUDA or existing queue needed."""
import http.client
import json
import tempfile
import threading
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

import server
import render_runtime as runtime
from job_queue import JobQueue


class LocalApp(unittest.TestCase):
    def test_empty_install(self):
        with tempfile.TemporaryDirectory() as tmp, server.AppHTTPServer(
            ("127.0.0.1", 0), server.LocalHandler
        ) as httpd:
            port = httpd.server_port
            root = Path(tmp)
            queue = Mock()
            queue.active.return_value = []
            with patch.multiple(server, HOSTS={f"127.0.0.1:{port}"}, JOBS=queue,
                                RECORDS=root, WEIGHTS=root), \
                    patch.object(runtime, "EXECUTABLE", root / "missing"), \
                    patch.object(server, "upscale_available", return_value=False):
                worker = threading.Thread(target=httpd.serve_forever, daemon=True)
                worker.start()
                try:
                    def call(path, headers=None, method="GET"):
                        conn = http.client.HTTPConnection("127.0.0.1", port, timeout=3)
                        try:
                            conn.request(method, path, headers=headers or {})
                            response = conn.getresponse()
                            return response.status, response.read()
                        finally:
                            conn.close()
                    for path in ("/", "/records", "/favicon.ico", "/lumina-logo.png"):
                        status, body = call(path)
                        self.assertEqual(status, 200)
                        self.assertTrue(body)
                    status, body = call("/api/status")
                    self.assertEqual(status, 200)
                    self.assertEqual(json.loads(body)["state"], "unconfigured")
                    self.assertEqual(call("/api/records"), (200, b"[]"))
                    self.assertEqual(call("/api/status", {"Host": "invalid.test"})[0], 403)
                    self.assertEqual(call("/api/generate", {"Origin": "https://invalid.test"}, "POST")[0], 403)
                    self.assertEqual(call("/api/generate", {"Content-Type": "application/json"}, "POST")[0], 503)
                    queue.submit.assert_not_called()
                finally:
                    httpd.shutdown()
                    worker.join(timeout=3)

    def test_video_routing_and_windows(self):
        queue = Mock()
        prompt = "A hand opens a drawer. (S1) <d>[Chinese] 在这里。</d> She holds up a key."
        with patch.object(server, "JOBS", queue), patch.object(
            server, "tela_status", return_value={"dwd": True, "ref2va": True}
        ):
            for preset in ("dialogue", "native"):
                for seconds in range(2, 121):
                    code, meta = server.submit(dict(prompt=prompt, mode="text",
                                                    resolution=preset, seconds=seconds))
                    self.assertEqual(code, 202)
                    entry = queue.submit.call_args.args[0][0]
                    self.assertEqual(server.media_type(entry["output"]), "video")
                    req = entry["request"]
                    self.assertEqual(req["export_frames"], seconds * 24)
                    self.assertTrue(0 <= req["frames"] - seconds * 24 < 17)
                    self.assertEqual(req["prompt"].count("在这里。"), 1)
                    if seconds <= 15:
                        self.assertEqual(req["kind"], "video")
                        self.assertNotIn("window_frames", req)
                    else:
                        self.assertEqual(req["kind"], "reference_video")
                        self.assertLessEqual(req["window_frames"], 328 if preset == "dialogue" else 141)
                        self.assertEqual((req["window_frames"] - 39) % 17, 0)
                        self.assertEqual(len(req["prompt"].split(" || ")), meta["window_count"])
            for seconds in (1, 121):
                with self.assertRaises(ValueError):
                    server.submit(dict(prompt=prompt, mode="text", seconds=seconds))

    def test_image_detection_without_private_marker(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            exe = root / "bin" / "tela.exe"
            with patch.multiple(runtime, WEIGHTS=root, EXECUTABLE=exe):
                for path in (exe, root / "text_encoders" / runtime.TEXT_ENCODER,
                             root / "vae" / runtime.IMAGE_VAE,
                             root / "diffusion_models" / runtime.CHECKPOINTS["image"]):
                    self.assertFalse(runtime.tela_status()["image"])
                    path.parent.mkdir(exist_ok=True)
                    path.touch()
                self.assertTrue(runtime.tela_status()["image"])
                self.assertFalse(runtime.tela_status()["dwd"])

    def test_queued_cancellation(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "queue.json"
            execute, archive = Mock(), Mock()
            queue = JobQueue(path, execute, archive, lambda item: False)
            queue.pause(True)
            item = {"id": "pending"}
            queue.submit([item])
            self.assertEqual(json.loads(path.read_text()), [item])
            self.assertEqual(queue.cancel("pending"), "cancelled")
            archive.assert_called_once_with(item, None)
            execute.assert_not_called()
            self.assertEqual(json.loads(path.read_text()), [])


if __name__ == "__main__":
    unittest.main()
