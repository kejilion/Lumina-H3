"""Exercise unattended setup in an isolated Windows folder without network or CUDA."""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
import venv


@unittest.skipUnless(os.name == "nt", "Windows installer")
class WindowsSetup(unittest.TestCase):
    def test_local_import_and_repeat(self):
        with tempfile.TemporaryDirectory(prefix="Lumina setup ") as tmp:
            root = Path(tmp)
            for filename in ("setup.cmd", "install.ps1"):
                shutil.copyfile(Path(__file__).with_name(filename), root / filename)
            cmd = ["cmd.exe", "/d", "/c", "setup.cmd", "-NonInteractive", "-NoShortcut"]

            def run(*args):
                return subprocess.run([*cmd, *args], cwd=root, stdin=subprocess.DEVNULL,
                                      env={**os.environ, "PIP_NO_INDEX": "1", "LUMINA_NO_PAUSE": "1"},
                                      stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=45)

            # No download without acceptance, including unattended installs.
            self.assertNotEqual(run().returncode, 0)
            self.assertFalse((root / "engine").exists())
            # Reuse the test runner's pip; empty requirements keep this test offline.
            venv.EnvBuilder(system_site_packages=True).create(root / ".venv")
            (root / "requirements.txt").touch()
            (root / "server.py").touch()
            for name in ("ffmpeg", "ffprobe"):
                app = root / "engine" / "ffmpeg" / "bin" / (name + ".exe")
                app.parent.mkdir(parents=True, exist_ok=True)
                app.touch()
            source = root / "Existing Tela"
            for name in ("bin/tela.exe", "assets/model", "LICENSE", "cache/private"):
                (source / name).parent.mkdir(parents=True, exist_ok=True)
                (source / name).touch()
            for args in (("-TelaSource", str(source)), ()):
                result = run(*args)
                self.assertEqual(result.returncode, 0, result.stdout)
            target = root / "engine" / "tela-v0.5.25"
            self.assertTrue((target / "bin" / "tela.exe").exists())
            self.assertTrue((target / "LICENSE").exists())
            self.assertFalse((target / "cache").exists())
