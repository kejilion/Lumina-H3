"""Exercise unattended setup in an isolated Windows folder without network or CUDA."""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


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
                                      env={**os.environ, "CARGO_NET_OFFLINE": "true", "LUMINA_NO_PAUSE": "1"},
                                      stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=45)

            # No download without acceptance, including unattended installs.
            self.assertNotEqual(run().returncode, 0)
            self.assertFalse((root / "engine").exists())
            # A tiny dependency-free Rust program exercises the real Cargo path offline.
            (root / "Cargo.toml").write_text('[package]\nname="lumina"\nversion="1.0.0"\nedition="2024"\n')
            (root / "src").mkdir()
            (root / "src/main.rs").write_text("fn main() {}")
            subprocess.run(["cargo", "generate-lockfile", "--offline"], cwd=root, check=True)
            ui = run("-UiOnly")
            self.assertEqual(ui.returncode, 0, ui.stdout)
            self.assertTrue((root / "lumina.exe").is_file())
            self.assertFalse((root / ".venv").exists())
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
            target = root / "engine" / "tela-v0.5.26"
            self.assertTrue((target / "bin" / "tela.exe").exists())
            self.assertTrue((target / "LICENSE").exists())
            self.assertFalse((target / "cache").exists())
