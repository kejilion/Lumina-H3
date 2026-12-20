import math
import os
import shutil
import subprocess
import threading
import time
from pathlib import Path

import av
from PIL import Image

from render_runtime import EXECUTABLE, FLAGS, WEIGHTS, WINDOWS_RUNTIME, check_cancelled, run


RELAYVSR_X2 = WEIGHTS / "diffusion_models" / "relayvsr_x2_lightx2v_int8_convrot.safetensors"
RELAYVSR_X2_VAE = WEIGHTS / "vae" / "relayvsr_flash_vae_x2_fp32.safetensors"
RELAYVSR_X4_CANDIDATES = (
    WEIGHTS / "diffusion_models" / "relayvsr_x4_int8_convrot.safetensors",
    WEIGHTS / "diffusion_models" / "relayvsr_x4_lightx2v_int8_convrot.safetensors",
)
RELAYVSR_X4_VAE = WEIGHTS / "vae" / "relayvsr_flash_vae_x4_fp32.safetensors"
X2_METHODS = ("relayvsr", "relayvsr_x2")
X4_METHODS = ("relayvsr_1080p", "relayvsr_2k", "relayvsr_x4")
SUPPORTED_METHODS = (*X2_METHODS, *X4_METHODS)


def _resolve_relayvsr_x4():
    for candidate in RELAYVSR_X4_CANDIDATES:
        if candidate.is_file():
            return candidate
    return RELAYVSR_X4_CANDIDATES[0]


def upscale_available(method="relayvsr_x4"):
    if method in X2_METHODS:
        checkpoint, vae = RELAYVSR_X2, RELAYVSR_X2_VAE
    elif method in X4_METHODS:
        checkpoint, vae = _resolve_relayvsr_x4(), RELAYVSR_X4_VAE
    else:
        return False
    return all(path.is_file() for path in (checkpoint, vae, EXECUTABLE)) and bool(
        shutil.which("ffmpeg") and shutil.which("ffprobe"))


def _run_ffmpeg_with_progress(command, log, total_frames, on_frame, cancelled):
    check_cancelled(cancelled)
    cmd = [command[0], "-progress", "pipe:1", "-nostats", *command[1:]]
    with subprocess.Popen(
        cmd, stdout=subprocess.PIPE, stderr=log, stdin=subprocess.DEVNULL, creationflags=FLAGS
    ) as child:
        def reader():
            try:
                for raw in child.stdout:
                    line = raw.decode("utf-8", "replace").strip()
                    if line.startswith("frame="):
                        val = line[6:].strip()
                        if val.isdigit():
                            on_frame(int(val), total_frames)
            except OSError:
                pass

        th = threading.Thread(target=reader, daemon=True)
        th.start()
        try:
            while True:
                check_cancelled(cancelled)
                try:
                    rc = child.wait(timeout=0.25)
                    break
                except subprocess.TimeoutExpired:
                    continue
            th.join(timeout=3)
            if rc:
                raise RuntimeError(f"ffmpeg exited with code {rc}.")
        finally:
            if child.poll() is None:
                if os.name == "nt":
                    subprocess.run(["taskkill", "/PID", str(child.pid), "/T", "/F"],
                                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, creationflags=FLAGS)
                if child.poll() is None:
                    child.kill()
                child.wait()
            th.join(timeout=2)
    check_cancelled(cancelled)


def upscale_media(*, source, image, width, height, method, stage, log, report_progress, cancelled,
                  vram_budget=None, detail=None, interval=None):
    if method not in SUPPORTED_METHODS:
        raise ValueError("Unsupported upscale method.")
    is_x2 = method in X2_METHODS
    native_scale = 2 if is_x2 else 4
    tag = "RelayVSR 2×" if is_x2 else "RelayVSR 4×"
    checkpoint, vae = (RELAYVSR_X2, RELAYVSR_X2_VAE) if is_x2 else (_resolve_relayvsr_x4(), RELAYVSR_X4_VAE)

    ffmpeg = ["ffmpeg", "-v", "error", "-nostdin", "-y"]
    if image:
        with Image.open(source) as original:
            orig_w, orig_h = original.size
        original_frames = 1
        original_rate = None
    else:
        with av.open(str(source)) as container:
            original = container.streams.video[0]
            orig_w, orig_h = original.width, original.height
            original_frames = original.frames or 0
            original_rate = original.average_rate
            if not original_frames and container.duration and original_rate:
                original_frames = max(1, int(round((container.duration / 1_000_000) * float(original_rate))))

    full_w, full_h = orig_w * native_scale, orig_h * native_scale
    needs_downsample = (width, height) != (full_w, full_h)
    tela_cap = 84.0 if (not image and needs_downsample) else 94.0

    # Empirical RTX 4060 throughput (~0.049 s/(frame*MP) for 2x, ~0.056 s/(frame*MP) for 4x + ~6s init)
    mp = (full_w * full_h) / 1_000_000.0
    per_frame_mp = 0.049 if is_x2 else 0.056
    est_total_sec = (2.2 + 0.16 * mp) if image else max(3.5, 5.5 + max(1, original_frames) * mp * per_frame_mp)
    est_decode_sec = max(1.5, est_total_sec * 0.65)

    state = {
        "pct": 1.0,
        "stage": "init",
        "step_text": "",
        "t_start": time.monotonic(),
        "t_decode": None,
        "lock": threading.Lock(),
    }

    def emit(percent, label, detail_text="", exporting=False, eta_sec=None):
        with state["lock"]:
            p = round(min(99.9, max(state["pct"], float(percent))), 1)
            state["pct"] = p
        up_payload = {
            "percent": p,
            "label": label,
            "detail": detail_text,
        }
        if isinstance(eta_sec, (int, float)) and eta_sec >= 1:
            up_payload["eta_sec"] = round(eta_sec)
        report_progress({
            "phase": "exporting" if exporting else "upscaling",
            "exporting": exporting,
            "upscale_progress": up_payload,
        })

    emit(1.0, f"准备 {tag}", f"{orig_w}×{orig_h} → {full_w}×{full_h}")

    rendered = stage / ("render.png" if image else "render.mp4")
    opts = [f"vae={vae.as_posix()}", "seed=0"]
    if detail is not None:
        opts.append(f"detail={detail}")
    if interval is not None:
        opts.append(f"interval={interval}")
    model = f"{checkpoint.as_posix()}:x{native_scale}:" + ":".join(opts)

    env = {**os.environ, "TELA_MODELS": str(WEIGHTS), "COMFYUI_MODELS": "off",
           "TELA_CACHE": str(WINDOWS_RUNTIME / "cache")}
    command = [str(EXECUTABLE), "render", "-i", str(source), "--preview", "linear",
               "--upscaler", model, "-o", str(rendered)]
    full_long = max(full_w, full_h)
    budget = vram_budget if vram_budget is not None else ("3gb" if not image or full_long >= 3840 else None)
    if budget and budget != "auto":
        command.extend(("--vram-budget", str(budget)))

    def on_tela_event(ev):
        phase = ev.get("phase")
        eta_sec = ev.get("eta_sec")
        if phase == "loading":
            done, total, pct = ev.get("step", 0), ev.get("total", 0), ev.get("percent", 0.0)
            state["stage"] = "loading"
            mapped = 2.0 + 10.0 * (pct / 100.0)
            emit(mapped, f"加载 {tag} 模型", f"{done} / {total} 层" if total else "", eta_sec=eta_sec)
        elif phase == "encoding":
            state["stage"] = "dit"
            emit(13.0, f"{tag} 特征重建", f"{full_w}×{full_h}")
        elif phase == "sampling":
            step, total, pct = ev.get("step", 0), ev.get("total", 0), ev.get("percent", 0.0)
            state["stage"] = "dit"
            state["step_text"] = f"第 {step} / {total} 步" if total else ""
            dit_top = 68.0 if image else 42.0
            mapped = 13.0 + (dit_top - 13.0) * (pct / 100.0)
            emit(mapped, f"{tag} 特征重建", state["step_text"], eta_sec=eta_sec)
        elif phase == "decoding":
            state["stage"] = "decoding"
            if state["t_decode"] is None:
                state["t_decode"] = time.monotonic()
            dec_base = 68.0 if image else 43.0
            emit(dec_base, f"Flash VAE {native_scale}× 解码", f"{full_w}×{full_h}", eta_sec=est_decode_sec)

    stop_hb = threading.Event()

    def heartbeat():
        while not stop_hb.wait(0.8):
            now = time.monotonic()
            elapsed = now - state["t_start"]
            stg = state["stage"]
            file_mb = 0.0
            try:
                if rendered.is_file():
                    file_mb = rendered.stat().st_size / (1024 * 1024)
            except OSError:
                pass
            if stg == "decoding" or (stg in ("init", "dit") and elapsed > 4.0 and state["pct"] >= 12.0):
                if state["t_decode"] is None:
                    state["t_decode"] = now
                dt = now - state["t_decode"]
                base = max(state["pct"], 43.0 if not image else 68.0)
                span = max(1.0, (tela_cap - 1.5) - (43.0 if not image else 68.0))
                ratio = 1.0 - math.exp(-1.8 * dt / max(1.0, est_decode_sec))
                target = (43.0 if not image else 68.0) + span * ratio
                rem = max(0.0, est_decode_sec - dt)
                parts = [f"{full_w}×{full_h}"]
                if file_mb >= 0.1:
                    parts.append(f"已写 {file_mb:.1f} MB")
                emit(max(base, target), f"Flash VAE {native_scale}× 解码", " · ".join(parts), eta_sec=rem if rem >= 1.5 else None)
            elif stg == "init" and elapsed >= 1.5:
                span = (tela_cap - 2.0) - 2.0
                ratio = 1.0 - math.exp(-1.7 * elapsed / max(2.0, est_total_sec))
                target = 2.0 + span * ratio
                rem = max(0.0, est_total_sec - elapsed)
                emit(target, f"{tag} 超分处理", f"{full_w}×{full_h}", eta_sec=rem if rem >= 1.5 else None)

    hb_thread = threading.Thread(target=heartbeat, daemon=True)
    hb_thread.start()
    try:
        run(command, log, env, on_progress=on_tela_event, cancelled=cancelled)
    finally:
        stop_hb.set()
        hb_thread.join(timeout=2)
    check_cancelled(cancelled)

    if image:
        with Image.open(rendered) as upscaled:
            if upscaled.size == (width, height):
                emit(99.5, "保存高清图片", f"{width}×{height}", exporting=True)
                return rendered
            emit(95.0, "Lanczos 超采导出", f"{upscaled.width}×{upscaled.height} → {width}×{height}", exporting=True)
            output = stage / "export.png"
            upscaled.resize((width, height), Image.Resampling.LANCZOS).save(output)
        emit(99.5, "保存高清图片", f"{width}×{height}", exporting=True)
        return output

    emit(tela_cap, "封装与超采导出" if needs_downsample else "封装原声音轨",
         f"{full_w}×{full_h} → {width}×{height}" if needs_downsample else f"{width}×{height}",
         exporting=True)
    with av.open(str(source)) as src_container:
        src_audio = src_container.streams.audio[0] if src_container.streams.audio else None
        src_audio_codec = (src_audio.codec_context.name or "").lower() if src_audio else None
    with av.open(str(rendered)) as container:
        video = container.streams.video[0]
        render_size = (video.width, video.height)
        total_out_frames = video.frames or original_frames
        if video.frames == 0:
            raise ValueError("Upscaled video contains no frames.")
        if original_frames and abs(video.frames - original_frames) > max(3, int(original_frames * 0.05)):
            raise ValueError("Upscaling changed the video frame count significantly.")
    output = stage / "export.mp4"
    video_args = ["-c:v", "copy"] if render_size == (width, height) else [
        "-vf", f"scale={width}:{height}:flags=lanczos", "-c:v", "libx264", "-crf", "16", "-pix_fmt", "yuv420p",
        "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709",
    ]
    audio_args = (
        ["-c:a", "copy"] if src_audio_codec in ("aac", "mp3")
        else ["-c:a", "aac", "-b:a", "192k"]
    ) if src_audio_codec else ["-an"]
    export_cmd = [*ffmpeg, "-i", str(rendered), "-i", str(source), "-map", "0:v:0", "-map", "1:a?",
                  *video_args, *audio_args, "-movflags", "+faststart", str(output)]
    export_started = time.monotonic()

    def on_export_frame(frame_idx, total_f):
        if total_f and total_f > 0:
            frac = min(1.0, frame_idx / total_f)
            pct = tela_cap + (99.5 - tela_cap) * frac
            label = "超采下采编码" if needs_downsample else "封装原声音轨"
            rem = None
            elapsed_exp = time.monotonic() - export_started
            if frame_idx > 0 and frame_idx < total_f and elapsed_exp >= 0.5:
                rem = elapsed_exp * (total_f - frame_idx) / frame_idx
            emit(pct, label, f"第 {frame_idx} / {total_f} 帧", exporting=True, eta_sec=rem)

    _run_ffmpeg_with_progress(export_cmd, log, total_out_frames, on_export_frame, cancelled)
    emit(99.8, "完成保存", f"{width}×{height}", exporting=True)
    return output
