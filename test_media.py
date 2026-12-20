"""Offline media integration: only Tela rendering and model availability are simulated."""
import base64
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import av
from PIL import Image

import native_upscale
import render_runtime as runtime
import server


run = runtime.run


def synthetic_render(command, log, *args, **kwargs):
    if command[0] == "ffmpeg":
        return run(command, log, *args, **kwargs)
    if command[:3] != [str(runtime.EXECUTABLE), "render", "--offline"]:
        raise AssertionError(command[:2])

    def option(name):
        return command[command.index(name) + 1]

    output = option("-o")
    env = args[0] if args else kwargs["env"]
    if (Path(env["TELA_MODELS"]) != Path(output).parent / "models"
            or Path(env["COMFYUI_MODELS"]) != runtime.WEIGHTS):
        raise AssertionError("Expected read-only model lookup and per-job write directory")
    if output.endswith(".png"):
        Image.new("RGB", tuple(map(int, option("--size").split("x"))), "blue").save(output)
        return

    ffmpeg = ["ffmpeg", "-v", "error", "-nostdin"]
    tone = ["-f", "lavfi", "-i", "sine=frequency=440:sample_rate=32000", "-ac", "2", "-c:a", "aac"]
    if "--upscaler" in command:
        # Remove audio here so only the real export stage can restore it.
        ffmpeg += ["-i", option("-i"), "-an", "-vf", "scale=2*iw:2*ih", "-c:v", "libx264"]
    elif "--dub" in command:
        ffmpeg += ["-i", option("--dub"), *tone, "-map", "0:v", "-map", "1:a", "-shortest", "-c:v", "copy"]
    else:
        ffmpeg += ["-f", "lavfi", "-i", f"color=c=blue:s={option('--size')}:r=24"]
        if option("--audio") == "generate":
            ffmpeg += tone
        ffmpeg += ["-t", str(int(option("--frames")) / 24), "-c:v", "libx264"]
    subprocess.run([*ffmpeg, "-threads", "2", output], check=True, timeout=30, creationflags=runtime.FLAGS)


@unittest.skipUnless(shutil.which("ffmpeg") and shutil.which("ffprobe"), "FFmpeg tools required")
class MediaPipeline(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        root = Path(cls.enterClassContext(tempfile.TemporaryDirectory()))
        for folder in ("uploads", "records", "outputs", "vae"):
            (root / folder).mkdir()
        (root / "vae" / server.AUDIO_VAE).touch()
        queue = server.JobQueue(root / "queue.json", server.execute_entry, server.archive_entry,
                                lambda entry: (root / "outputs" / entry["output"]).is_file())
        ready = dict(image=True, dwd=True, ref2va=True, extend=True, dub=True)
        cls.enterClassContext(patch.multiple(server, DATA=root, UPLOADS=root / "uploads",
                                            RECORDS=root / "records", OUTPUTS=root / "outputs",
                                            JOBS=queue, WEIGHTS=root, tela_status=lambda: ready,
                                            upscale_available=lambda method: True))
        exe = root / "bin" / "tela.exe"
        cls.enterClassContext(patch.multiple(runtime, run=synthetic_render, WEIGHTS=root,
                                            EXECUTABLE=exe, REF2VA_EXECUTABLE=exe))
        cls.enterClassContext(patch.multiple(native_upscale, run=synthetic_render, EXECUTABLE=exe))

    def finish(self, response, seconds=None, audio=True):
        code, result = response
        self.assertEqual(code, 202, result)
        queue = server.JOBS
        with queue.changed:
            self.assertTrue(queue.changed.wait_for(lambda: not queue.entries, timeout=60))
        job = result["job"]
        status = server.job_status(job)
        self.assertEqual(status["state"], "done", status)
        record, = [item for item in server.generation_records() if item["id"] == job]
        media = "video" if seconds else "output_image"
        self.assertEqual(record[media], status[media])
        self.assertTrue(record[media].startswith("/media/lumina_"))
        path = server.OUTPUTS / Path(record[media]).name
        if seconds:
            with av.open(str(path)) as container:
                video, = container.streams.video
                self.assertEqual((video.frames, video.average_rate), (seconds * 24, 24))
                self.assertEqual(len(container.streams.audio), int(audio))
                if audio:
                    track, = container.streams.audio
                    self.assertEqual((track.channels, track.sample_rate), (2, 32000))
                    self.assertAlmostEqual(float(track.duration * track.time_base), seconds, delta=0.05)
        return job, path

    def test_short_and_derivatives(self):
        job, original = self.finish(server.submit(dict(mode="text", prompt="Blue", seconds=2, audio=True)), 2)
        self.finish(server.submit_extend(job, dict(prompt="Fade", seconds=3)), 3)
        self.finish(server.submit_dub(job, dict(prompt="Tone")), 2)
        _, upscaled = self.finish(server.submit_upscale(job, "relayvsr_x2"), 2)
        with av.open(str(upscaled)) as container:
            video = container.streams.video[0]
            self.assertEqual((video.width, video.height), (1216, 704))
        self.assertTrue(original.is_file())

    def test_long_dialogue_export(self):
        self.finish(server.submit(dict(mode="text", seconds=16, resolution="dialogue", audio=True,
                                       dialogue_balance=True, prompt="(S1) <d>[Chinese] 起风了。</d>")), 16)
        self.assertIn(b"Dialogue balance:", (server.DATA / "tela.log").read_bytes())

    def test_image_to_silent_reference_video(self):
        _, path = self.finish(server.submit(dict(mode="text_image", model=server.TELA_IMAGE_MODEL,
                                                prompt="Blue", image_resolution=512)))
        with Image.open(path) as image:
            self.assertEqual(image.size, (512, 512))
        encoded = base64.b64encode(path.read_bytes()).decode("ascii")
        job, _ = self.finish(server.submit(dict(mode="reference", prompt="<Picture 1> blue",
                                               reference_images=[encoded], seconds=2)), 2, audio=False)
        record = next(item for item in server.generation_records() if item["id"] == job)
        self.assertTrue(record["reference_images"][0].startswith("/images/"))


if __name__ == "__main__":
    unittest.main()
