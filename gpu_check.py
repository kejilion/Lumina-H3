"""Opt-in GPU validation. Only run on an idle GPU with the required models installed."""
import argparse
import base64
import json
from pathlib import Path
import shutil
import tempfile
import time

import av
from PIL import Image

from qa_server import ROOT, running


def inspect_output(path, size, seconds, audio):
    if not seconds:
        with Image.open(path) as image:
            actual = image.size
            image.verify()
        if actual != size:
            raise ValueError(f"Unexpected image dimensions {actual}")
        return {"size": size}
    with av.open(str(path)) as container:
        video, = container.streams.video
        info = {"size": (video.width, video.height), "frames": video.frames, "fps": float(video.average_rate)}
        if info["size"] != size or video.frames != 24 * seconds or video.average_rate != 24:
            raise ValueError(f"Unexpected video format {info}")
        if len(container.streams.audio) != int(audio):
            raise ValueError("Unexpected audio stream count")
        if audio:
            track = container.streams.audio[0]
            info.update(channels=track.channels, rate=track.sample_rate,
                        audio_seconds=round(float(track.duration * track.time_base), 3))
            if track.channels != 2 or track.sample_rate != 32000 or abs(info["audio_seconds"] - seconds) > .08:
                raise ValueError(f"Unexpected audio format {info}")
        next(container.decode(video=0))
    return info


def run_checks(root, client):
    info = client.request("/api/status")[1]
    report = dict(version=info["app_version"], tela=info["tela_version"], hardware=info["hardware"], checks=[])
    results = root / "results.json"

    def save(state):
        report["state"] = state
        tmp = results.with_suffix(".tmp")
        tmp.write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding="utf-8")
        tmp.replace(results)

    def finish(name, submit, size, seconds=0, audio=False):
        print(name, flush=True)
        save(name)
        start = time.monotonic()
        code, result = submit()
        if code != 202:
            raise RuntimeError(result["message"])
        job = result["job"]
        try:
            status = client.finish(job, timeout=24*60*60)
        except KeyboardInterrupt:
            client.request("/api/jobs/" + job + "/cancel", {})
            client.finish(job, timeout=30)
            raise
        log = root / "data" / ("upscale.log" if name == "upscale" else "tela.log")
        if log.exists():
            shutil.copyfile(log, root / (name + "-engine.log"))
        if status["state"] != "done":
            raise RuntimeError(status["message"])
        path = root / "outputs" / Path(status["video" if seconds else "output_image"]).name
        info = inspect_output(path, size, seconds, audio)
        report["checks"].append(dict(name=name, output=path.name,
                                     elapsed_seconds=round(time.monotonic() - start, 2), **info))
        save(name)
        return job, path

    seed = "202612"
    prompt = "A red hot air balloon drifts above a blue lake at dawn. Soft wind and distant birds."
    try:
        _, png = finish("image", lambda: client.request("/api/generate", dict(mode="text_image", image_resolution=512,
                        model="minimax-h3-image-tela", seed=seed, prompt=prompt)), (512, 512))
        job, _ = finish("short", lambda: client.request("/api/generate", dict(mode="text", seconds=8, resolution="compact",
                        audio=True, seed=seed, prompt=prompt)), (608, 352), 8, True)
        reference = base64.b64encode(png.read_bytes()).decode("ascii")
        finish("reference", lambda: client.request("/api/generate", dict(mode="reference", seconds=2, resolution="compact",
               reference_images=[reference], seed=seed, prompt="<Picture 1> " + prompt)), (448, 448), 2)
        finish("extend", lambda: client.request(f"/api/records/{job}/extend", dict(seconds=3, audio=True, seed=seed,
               prompt="The balloon climbs slowly. Wind rustles in the reeds.")), (608, 352), 3, True)
        # 192 frames is an exact 17k+5 length for Tela's dub audio.
        finish("dub", lambda: client.request(f"/api/records/{job}/dub", dict(seed=seed,
               prompt="Quiet lake ambience, light wind and distant birds.")), (608, 352), 8, True)
        finish("upscale", lambda: client.request(f"/api/records/{job}/upscale", {"method":"relayvsr_x2"}), (1216, 704), 8, True)
        finish("long", lambda: client.request("/api/generate", dict(mode="text", seconds=16, resolution="dialogue", audio=True,
               dialogue_balance=True, seed=seed, prompt=prompt + "\n\nThe balloon recedes into the clouds.")),
               (800, 448), 16, True)
    except BaseException as exc:
        report["error"] = str(exc) or type(exc).__name__
        save("failed")
        raise
    save("passed")
    print(results)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--run", action="store_true", required=True, help="Start seven real GPU jobs")
    parser.parse_args()
    outputs = ROOT / "outputs"
    outputs.mkdir(exist_ok=True)
    directory = Path(tempfile.mkdtemp(prefix="gpu-check-", dir=outputs))
    print(directory, flush=True)
    with running(directory, gpu=True) as session:
        run_checks(directory, session)
