import os
from pathlib import Path
import subprocess
import unittest
from unittest.mock import patch

import hardware
import native_upscale


class HardwareTests(unittest.TestCase):
    def setUp(self):
        self.enterContext(patch.dict(os.environ))
        os.environ.pop("LUMINA_VRAM_BUDGET", None)
        hardware.gpu_profile.cache_clear()
        self.addCleanup(hardware.gpu_profile.cache_clear)

    def test_budget_by_capacity(self):
        for mib, render, upscale in [
            (4096, "auto", "auto"), (6144, "3gb", "3gb"), (8188, "5gb", "3gb"),
            (12288, "8gb", "6gb"), (16376, "12gb", "10gb"),
            (24564, "20gb", "18gb"), (32607, "28gb", "26gb"), (32768, "28gb", "26gb"),
        ]:
            with self.subTest(mib=mib):
                self.assertEqual(hardware._budgets(mib), (render, upscale))

    def test_smallest_card_and_cache(self):
        rows = "RTX 5090, 621.47, 32768\nRTX 4060, 621.47, 8188\n"
        with patch("hardware.subprocess.check_output", return_value=rows) as probe:
            info = hardware.hardware_info()
            self.assertEqual((info["gpu_name"], info["driver_version"]), ("RTX 4060", "621.47"))
            self.assertEqual(info["vram_budget"], "5gb")
            self.assertEqual(info["budget_source"], "detected")
            hardware.hardware_info()
            probe.assert_called_once()
            self.assertGreater(probe.call_args.kwargs["timeout"], 0)

    def test_unavailable_probes(self):
        for failure in (FileNotFoundError(), subprocess.TimeoutExpired("nvidia-smi", 2),
                        subprocess.CalledProcessError(1, "nvidia-smi")):
            hardware.gpu_profile.cache_clear()
            with patch("hardware.subprocess.check_output", side_effect=failure), \
                    patch("hardware.shutil.disk_usage", side_effect=OSError):
                info = hardware.hardware_info()
                self.assertIsNone(info["disk_free_mib"])
                self.assertEqual(info["budget_source"], "fallback")
                self.assertEqual((info["vram_budget"], info["upscale_vram_budget"]), ("5gb", "3gb"))
        for output in ("", "RTX 4060, 621.47, [N/A]", "0"):
            with patch("hardware.subprocess.check_output", return_value=output):
                self.assertEqual(hardware._gpu(), (None, None, None))

    def test_manual_render_budget(self):
        with patch("hardware._gpu", return_value=("RTX 4090", "test", 24576)):
            for value in ("auto", "6GB", "7230MiB", "16GiB"):
                os.environ["LUMINA_VRAM_BUDGET"] = value
                hardware.gpu_profile.cache_clear()
                profile = hardware.gpu_profile()
                self.assertEqual(profile["budget_source"], "manual")
                self.assertEqual(profile["vram_budget"], value.lower().replace("ib", "b"))
                self.assertEqual(profile["upscale_vram_budget"], "18gb")
            hardware.gpu_profile.cache_clear()
            os.environ["LUMINA_VRAM_BUDGET"] = "-5gb"
            with self.assertRaises(ValueError):
                hardware.gpu_profile()

    def test_upscale_budget_handoff(self):
        with patch("native_upscale.Image.open") as source, \
                patch("native_upscale.gpu_profile", return_value={"upscale_vram_budget": "26gb"}), \
                patch("native_upscale.run", side_effect=RuntimeError("command intercepted")) as run:
            for edge, manual, expected in [(512, None, None), (960, None, "26gb"), (960, "6gb", "6gb")]:
                source.return_value.__enter__.return_value.size = (edge, edge)
                with self.assertRaisesRegex(RuntimeError, "command intercepted"):
                    native_upscale.upscale_media(
                        source=Path("input.png"), image=True, width=edge * 4, height=edge * 4,
                        method="relayvsr_x4", stage=Path("."), log=None, report_progress=lambda _: None,
                        cancelled=None, vram_budget=manual)
                command = run.call_args.args[0]
                if expected:
                    self.assertEqual(command[command.index("--vram-budget") + 1], expected)
                else:
                    self.assertNotIn("--vram-budget", command)
