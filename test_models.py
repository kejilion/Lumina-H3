"""Model manager tests use a few bytes of synthetic data and never contact a server."""
import contextlib
import hashlib
import io
import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import manage_models as models


class ModelManager(unittest.TestCase):
    def test_manifest(self):
        rows = models.manifest()
        self.assertEqual(len(rows), 13)
        self.assertEqual(sum(row["size"] for row in rows), 78570607114)
        counts = {"short": 4, "long": 4, "audio": 1, "image": 3, "x2": 2, "x4": 2, "all": 13}
        self.assertEqual(counts.keys(), models.GROUPS.keys())
        for group, count in counts.items():
            self.assertEqual(len(models.selected(rows, [group])), count)
        self.assertEqual(len(models.selected(rows, ["long", "short", "audio"])), 7)


class LocalDownloads(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        self.enterContext(patch.object(models, "ROOT", self.root))
        self.enterContext(patch.dict(os.environ, LUMINA_MODELS=""))
        self.enterContext(contextlib.redirect_stdout(io.StringIO()))
        self.remote = self.enterContext(patch("urllib.request.urlopen"))
        self.data = b"mock-weight"
        self.item = dict(path="vae/test.safetensors", size=len(self.data), groups=["audio"],
                         url="https://example.invalid/weights",
                         sha256=hashlib.sha256(self.data).hexdigest())
        self.enterContext(patch.object(models, "manifest", return_value=[self.item]))
        self.path = models.model_root() / self.item["path"]
        self.part = self.path.with_suffix(".part")

    def response(self, body, start=0):
        result = io.BytesIO(body)
        result.status = 206 if start else 200
        result.headers = {"Content-Range": f"bytes {start}-{len(self.data)-1}/{len(self.data)}"}
        result.geturl = lambda: self.item["url"]
        self.remote.return_value = result

    def test_read_only_external_and_reset(self):
        external = self.root / "已有 模型"
        source = external / self.item["path"]
        source.parent.mkdir(parents=True)
        source.write_bytes(self.data)
        self.assertEqual(models.main(["--use", str(external), "--accept-licenses"]), 0)
        self.assertEqual(models.model_root(), external)
        self.assertEqual(models.main(["--verify", "--groups", "audio"]), 0)
        with self.assertRaises(ValueError):
            models.main(["--download", "audio", "--accept-licenses"])
        self.remote.assert_not_called()
        with patch.dict(os.environ, LUMINA_MODELS=str(self.root)):
            self.assertEqual(models.model_root(), self.root)
        self.assertEqual(models.main(["--local"]), 0)
        self.assertEqual(models.main(["--check"]), 1)
        self.assertEqual(source.read_bytes(), self.data)

    def test_consent_and_disk_preflight(self):
        with patch("builtins.input", return_value="no"):
            self.assertEqual(models.main(["--download", "audio"]), 1)
            self.assertEqual(models.main(["--use", str(self.root)]), 1)
        with patch("shutil.disk_usage") as usage:
            usage.return_value.free = len(self.data) - 1
            with self.assertRaises(ValueError):
                models.main(["--download", "audio", "--accept-licenses"])
        self.remote.assert_not_called()
        self.assertEqual(list(self.root.iterdir()), [])

    def test_resume_and_skip(self):
        self.response(self.data[:4])
        with self.assertRaisesRegex(ValueError, "不完整"):
            models.download([self.item])
        self.assertFalse(self.path.exists())
        self.assertEqual(self.part.read_bytes(), self.data[:4])
        self.response(self.data[4:], 4)
        models.download([self.item])
        self.assertEqual(self.remote.call_args.args[0].get_header("Range"), "bytes=4-")
        self.assertEqual(self.path.read_bytes(), self.data)
        self.assertFalse(self.part.exists())
        models.download([self.item])
        self.assertEqual(self.remote.call_count, 2)

    def test_ignore_invalid_range(self):
        self.path.parent.mkdir(parents=True)
        self.part.write_bytes(self.data[:2])
        for position in (0, 1):
            self.response(self.data[position:], position)
            with self.assertRaisesRegex(ValueError, "续传区间"):
                models.download([self.item])
            self.assertEqual(self.part.read_bytes(), self.data[:2])
        self.assertFalse(self.path.exists())

    def test_bad_digest_and_no_overwrite(self):
        wrong = b"x" * len(self.data)
        self.response(wrong)
        with self.assertRaisesRegex(ValueError, "SHA-256"):
            models.download([self.item])
        self.assertFalse(self.path.exists())
        self.path.write_bytes(wrong)
        self.assertEqual(models.main(["--check"]), 0)
        self.assertEqual(models.main(["--verify"]), 1)
        with self.assertRaisesRegex(ValueError, "未覆盖"):
            models.download([self.item])
        self.assertEqual(self.path.read_bytes(), wrong)
        self.assertEqual(self.remote.call_count, 1)

    def test_restart_empty_transfer(self):
        self.path.parent.mkdir(parents=True)
        self.part.touch()
        self.response(self.data)
        models.download([self.item])
        self.assertEqual(self.path.read_bytes(), self.data)

    def test_resume_completed_file_without_network(self):
        self.path.parent.mkdir(parents=True)
        self.part.write_bytes(self.data)
        models.download([self.item])
        self.remote.assert_not_called()
        self.assertFalse(self.part.exists())
        self.assertEqual(self.path.read_bytes(), self.data)

    def test_resumed_download_counts_only_missing_bytes(self):
        self.path.parent.mkdir(parents=True)
        self.part.write_bytes(self.data[:4])
        self.response(self.data[4:], 4)
        with patch("shutil.disk_usage") as usage:
            usage.return_value.free = len(self.data) - 4
            models.download([self.item])
        self.assertEqual(self.path.read_bytes(), self.data)
