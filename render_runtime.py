from concurrent.futures import CancelledError
import os
import re
import shutil
import subprocess
import tempfile
import threading
import time
from pathlib import Path

import av

from hardware import gpu_profile
from manage_models import model_root


ROOT = Path(__file__).resolve().parent
_ffmpeg = ROOT / "engine" / "ffmpeg" / "bin"
if all((_ffmpeg / name).is_file() for name in ("ffmpeg.exe", "ffprobe.exe")):
    os.environ["PATH"] = str(_ffmpeg) + os.pathsep + os.environ.get("PATH", "")
TELA_VERSION = "0.5.25"
WINDOWS_RUNTIME = ROOT / "engine" / f"tela-v{TELA_VERSION}"
EXECUTABLE = WINDOWS_RUNTIME / "bin" / "tela.exe"
REF2VA_EXECUTABLE = EXECUTABLE
WEIGHTS = model_root()
VRAM_BUDGET = gpu_profile()["vram_budget"]
TEXT_ENCODER = "qwen3vl_32b_minimax_h3_int4.safetensors"
DWD_CHECKPOINT = "minimax_h3_fl2va_pruned_int8_convrot.safetensors"
DWD_ADAPTER = "pi_h3_1_5_4step_dwd_adapter_int8_convrot.safetensors"
REF2VA_CHECKPOINT = "minimax-h3-ref2va-int4.safetensors"
REF2VA_ADAPTER = "pika_h3_flex_ref2va_v1_bf16.safetensors"
REF2VA_KNOTS = "1.0,0.972973,0.923077,0.8,0.571429,0.333333,0.0"
LONG_WINDOW_THRESHOLD = 362
LONG_WINDOW_FRAMES = 328
LONG_WINDOW_HD_FRAMES = 141
LONG_WINDOW_OVERLAP = 39
LONG_WINDOW_BLEND = "pin"
CHECKPOINTS = {
    "image": "minimax-h3-image-int4.safetensors",
    "video": DWD_CHECKPOINT,
    "reference_video": REF2VA_CHECKPOINT,
}
IMAGE_VAE = "minimax_h3_image_vae_fp16.safetensors"
VIDEO_VAE = "minimax_h3_video_vae_int8_convrot.safetensors"
FLAGS = subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0
ANSI_RE = re.compile(r"\x1b\[[0-9;?]*[A-Za-z]")
LOADING_RE = re.compile(r"loading\s+[█▓▒░·]+\s+(\d+)/(\d+)\s+blocks")
STEP_BAR_RE = re.compile(r"step\s+(\d+)/(\d+)\s+([█▓▒░·]{6,32})")
ETA_PAIR_RE = re.compile(r"(\d+(?:\.\d+)?)\s*s\s*/\s*~\s*(\d+(?:\.\d+)?)\s*s")
ETA_TILDE_RE = re.compile(r"/\s*~\s*(\d+(?:\.\d+)?)\s*s")
DECODE_RE = re.compile(r"\bdecod(?:e|ing)\b", re.I)
HUD_SKIP_RE = re.compile(r"▀|░▒▓█|^\s*(?:vram|compute)\s+|^\s*→\s*render\.")
BAR_WEIGHTS = {"█": 1.0, "▓": 0.75, "▒": 0.5, "░": 0.25, "·": 0.0}


def check_cancelled(cancelled):
    if cancelled is not None and cancelled():
        raise CancelledError()


def tela_environment(stage):
    # Tela may write to TELA_MODELS. Keep imports behind its read-only fallback.
    cache = WINDOWS_RUNTIME / "cache"
    return {**os.environ, "TELA_MODELS": str(stage / "models"), "COMFYUI_MODELS": str(WEIGHTS),
            "TELA_CACHE": str(cache), "TELA_SPILL_DIR": str(cache / "spill"), "TELA_OUTPUT_DIR": str(stage),
            "HF_HUB_CACHE": "off", "TELA_OFFLINE": "1"}


def tela_status():
    installed = EXECUTABLE.is_file() and (WEIGHTS / "text_encoders" / TEXT_ENCODER).is_file()
    video_ready = bool(shutil.which("ffmpeg") and shutil.which("ffprobe") and
                       (WEIGHTS / "vae" / VIDEO_VAE).is_file())
    image_ready = bool((WEIGHTS / "vae" / IMAGE_VAE).is_file())
    ref2va_ready = installed and video_ready and (WEIGHTS / "diffusion_models" / REF2VA_CHECKPOINT).is_file()
    available = {
        "version": TELA_VERSION,
        "image": bool(installed and image_ready
                      and (WEIGHTS / "diffusion_models" / CHECKPOINTS["image"]).is_file()),
        "dwd": bool(installed and video_ready
                    and (WEIGHTS / "diffusion_models" / DWD_CHECKPOINT).is_file()
                    and (WEIGHTS / "loras" / DWD_ADAPTER).is_file()),
        "ref2va": bool(ref2va_ready and (WEIGHTS / "loras" / REF2VA_ADAPTER).is_file()),
    }
    available["extend"] = available["dwd"]
    available["dub"] = bool(available["ref2va"] and (WEIGHTS / "vae" / "minimax_h3_audio_vae_fp32.safetensors").is_file())
    return available


def _stream_tela_output(pipe, log, on_progress):
    buf = ""
    max_sample_pct = 0.0
    in_sampling = False
    last_emit = 0.0
    last_key = None
    load_start = None
    sample_start = None

    def compute_eta(clean_line, pct, started_at, min_pct, min_elapsed):
        m_pair = ETA_PAIR_RE.search(clean_line)
        if m_pair:
            rem = float(m_pair.group(2)) - float(m_pair.group(1))
            if rem >= 0.5:
                return round(rem)
            return 0
        m_tilde = ETA_TILDE_RE.search(clean_line)
        if m_tilde and started_at is not None:
            est_total = float(m_tilde.group(1))
            rem = est_total - (time.monotonic() - started_at)
            if rem >= 0.5:
                return round(rem)
            return 0
        if started_at is not None and pct >= min_pct and pct < 99.5:
            elapsed = time.monotonic() - started_at
            if elapsed >= min_elapsed:
                rem = elapsed * (100.0 - pct) / pct
                if rem >= 0.5:
                    return round(rem)
        return None

    def emit(payload, force=False):
        nonlocal last_emit, last_key
        now = time.monotonic()
        key = (payload.get("phase"), payload.get("step"), payload.get("percent"), payload.get("eta_sec"))
        if not force and key == last_key:
            return
        same_phase = last_key is not None and last_key[0] == payload.get("phase")
        if not force and same_phase and (now - last_emit) < 0.22 and payload.get("phase") in ("loading", "sampling"):
            return
        last_emit = now
        last_key = key
        try:
            on_progress(payload)
        except Exception:
            pass

    def handle_segment(segment):
        nonlocal max_sample_pct, in_sampling, load_start, sample_start
        clean = ANSI_RE.sub("", segment).strip()
        if not clean:
            return
        m_load = LOADING_RE.search(clean)
        if m_load and not in_sampling:
            if load_start is None:
                load_start = time.monotonic()
            done, total = int(m_load.group(1)), int(m_load.group(2))
            if total > 0:
                pct = round(min(100.0, done * 100.0 / total), 1)
                eta_sec = compute_eta(clean, pct, load_start, 5.0, 0.8)
                payload = {"phase": "loading", "step": done, "total": total, "percent": pct}
                if eta_sec is not None:
                    payload["eta_sec"] = eta_sec
                emit(payload, force=(done == total))
                if done >= total:
                    emit({"phase": "encoding"}, force=True)
            return
        m_step = STEP_BAR_RE.search(clean)
        if m_step:
            if not in_sampling:
                in_sampling = True
                sample_start = time.monotonic()
            step, total, bar = int(m_step.group(1)), int(m_step.group(2)), m_step.group(3)
            if total > 0 and bar:
                frac = sum(BAR_WEIGHTS.get(ch, 0.0) for ch in bar) / len(bar)
                pct = round(min(100.0, max(0.0, frac * 100.0)), 1)
                if pct > max_sample_pct:
                    max_sample_pct = pct
                eta_sec = compute_eta(clean, max_sample_pct, sample_start, 3.0, 1.0)
                payload = {"phase": "sampling", "step": step, "total": total, "percent": max_sample_pct}
                if eta_sec is not None:
                    payload["eta_sec"] = eta_sec
                emit(payload, force=(step == total and max_sample_pct >= 99.0))
            return
        if in_sampling and DECODE_RE.search(clean) and not clean.startswith("render "):
            emit({"phase": "decoding"}, force=True)
        if not HUD_SKIP_RE.search(clean):
            try:
                log.write((clean + "\n").encode("utf-8", "replace"))
                log.flush()
            except OSError:
                pass

    try:
        while True:
            chunk = pipe.read1(4096)
            if not chunk:
                break
            buf += chunk.decode("utf-8", "replace")
            parts = re.split(r"\x1b\[K|\r|\n", buf)
            buf = parts.pop()
            for part in parts:
                handle_segment(part)
        if buf:
            handle_segment(buf)
    finally:
        try:
            pipe.close()
        except OSError:
            pass


def run(command, log, env=None, on_progress=None, cancelled=None, cancel_file=None):
    check_cancelled(cancelled)
    stdout_target = subprocess.PIPE if on_progress is not None else log
    with subprocess.Popen(command, stdout=stdout_target, stderr=subprocess.STDOUT,
                          stdin=subprocess.DEVNULL, env=env, creationflags=FLAGS) as child:
        reader = None
        if on_progress is not None and child.stdout is not None:
            reader = threading.Thread(target=_stream_tela_output, args=(child.stdout, log, on_progress), daemon=True)
            reader.start()
        try:
            while True:
                check_cancelled(cancelled)
                try:
                    returncode = child.wait(timeout=0.25)
                    break
                except subprocess.TimeoutExpired:
                    continue
            if reader is not None:
                reader.join(timeout=5)
            if returncode:
                if Path(command[0]).stem.lower() in ("tela", "wsl"):
                    end = log.seek(0, os.SEEK_END)
                    log.seek(max(0, end - 16384))
                    tail = log.read().lower()
                    if b"out of memory" in tail or b"cuda_error_out_of_memory" in tail:
                        raise RuntimeError("Tela GPU out of memory.")
                raise RuntimeError(f"{Path(command[0]).name} exited with code {returncode}.")
        finally:
            if child.poll() is None:
                # Tela starts FFmpeg while decoding references and writing the MP4.
                if cancel_file is not None:
                    cancel_file.touch()
                    try:
                        child.wait(timeout=10)
                    except subprocess.TimeoutExpired:
                        pass
                if child.poll() is None and os.name == "nt":
                    subprocess.run(["taskkill", "/PID", str(child.pid), "/T", "/F"],
                                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, creationflags=FLAGS)
                if child.poll() is None:
                    child.kill()
                child.wait()
            if reader is not None:
                reader.join(timeout=2)
    check_cancelled(cancelled)


def _dialogue_filter(source, tempo, log, cancelled):
    # Measure after compression. A single capped gain keeps quiet gaps quiet.
    comp = "acompressor=threshold=0.18:ratio=2.2:attack=8:release=220:knee=2:detection=rms:link=maximum"
    with tempfile.TemporaryFile() as meter:
        run(["ffmpeg", "-hide_banner", "-nostdin", "-nostats", "-i", str(source), "-vn",
             "-af", tempo + comp + ",ebur128=framelog=verbose", "-f", "null", "-"],
            meter, cancelled=cancelled)
        meter.seek(0)
        values = re.findall(rb"\bI:\s*(-?[\d.]+) LUFS", meter.read())
    if not values or float(values[-1]) < -40:
        return ""
    loudness = float(values[-1])
    gain = max(-8, min(5, -16 - loudness))
    log.write(f"Dialogue balance: {loudness:.1f} LUFS after compression, {gain:+.1f} dB gain\n".encode())
    return (comp + f",volume={gain:.2f}dB,aresample=96000,"
            "alimiter=limit=0.73:attack=5:release=100:level=0:latency=1,aresample=32000,")


def render_h3(*, kind, prompt, width, height, frames, export_frames, steps, sampler, seed, audio,
              image, last_image, reference_images, inputs, stage, log, report_progress, cancelled,
              reference_videos=(), reference_audios=(), ref_audio_mode="generate", window_frames=None,
              dialogue_balance=False):
    is_image = kind == "image"
    is_reference = kind == "reference_video"
    is_long_window = (not is_image) and frames > LONG_WINDOW_THRESHOLD
    presets = {"image": (6, "euler"), "video": (4, "piflow"),
               "reference_video": (6, "lcm")}
    if (steps, sampler) != presets.get(kind):
        raise ValueError("Invalid Tela preset for this generation mode.")
    if is_long_window and not is_reference:
        raise ValueError("Long windowed generation (>15s) requires Tela Ref2VA (Pika) preset.")
    extra_images = list(reference_images or ())
    extra_videos = list(reference_videos or ())
    extra_audios = list(reference_audios or ())
    if is_reference:
        has_refs = bool(extra_images or extra_videos or extra_audios)
        if (image or last_image) and has_refs:
            raise ValueError("Tela Ref2VA cannot combine first/last frames with reference inputs.")
        if len(extra_images) > 9 or len(extra_videos) > 3 or len(extra_audios) > 4:
            raise ValueError("Too many reference items for Tela Ref2VA.")
        if not has_refs and not is_long_window:
            raise ValueError("Tela Ref2VA requires at least one reference image, video, or audio.")
    elif extra_videos or extra_audios:
        raise ValueError("Reference videos and audios are only supported in Ref2VA mode.")
    elif extra_images and (not is_image or not image):
        raise ValueError("Invalid Tela reference images.")
    names = [name for name in (image, last_image) if name] + extra_images
    if any(not isinstance(name, str) or not re.fullmatch(r"[0-9a-f]{32}\.png", name)
           or not (inputs / name).is_file() for name in names):
        raise ValueError("Invalid Tela reference image.")
    if any(not isinstance(name, str) or not re.fullmatch(r"[0-9a-f]{32}\.(?:mp4|mov|mkv|webm|avi|m4v)", name, re.I)
           or not (inputs / name).is_file() for name in extra_videos):
        raise ValueError("Invalid Tela reference video.")
    if any(not isinstance(name, str) or not re.fullmatch(r"[0-9a-f]{32}\.(?:wav|mp3|flac|m4a|ogg|aac)", name, re.I)
           or not (inputs / name).is_file() for name in extra_audios):
        raise ValueError("Invalid Tela reference audio.")

    raw = stage / ("render.png" if is_image else "render.mp4")
    prompt_file = stage / "prompt.txt"
    if is_image and image and "<Picture 1>" not in prompt:
        prompt = "<Picture 1>\n" + prompt
    prompt_file.write_text(prompt, encoding="utf-8")
    executable = REF2VA_EXECUTABLE if is_reference and REF2VA_EXECUTABLE.is_file() else EXECUTABLE
    env = tela_environment(stage)
    checkpoint = str(WEIGHTS / "diffusion_models" / CHECKPOINTS[kind])
    audio_arg = "none"
    if audio:
        audio_arg = "forced" if (is_reference and ref_audio_mode == "forced" and len(extra_videos) == 1 and not extra_audios) else "generate"
    command = [
        str(executable), "render", "--offline", "--checkpoint", checkpoint, "--text-encoder", TEXT_ENCODER,
        "--quant", "dit=int8" if kind == "video" else "dit=w4a8", "--quant", "text=w4a8", "--vram-budget", VRAM_BUDGET,
        "--preview", "linear", "--metadata", "embed", "--lora", "none",
        "--sampler", sampler, "--size", f"{width}x{height}",
        "--seed", str(seed), "--audio", audio_arg, "--frames", str(frames),
        "--prompt", f"@{prompt_file}", "-o", str(raw),
    ]
    if is_long_window:
        limit = LONG_WINDOW_FRAMES if width * height <= 864 * 480 else LONG_WINDOW_HD_FRAMES
        win_frames = window_frames or limit
        if not LONG_WINDOW_OVERLAP < win_frames <= limit or (win_frames - LONG_WINDOW_OVERLAP) % 17:
            raise ValueError("Invalid H3 window size.")
        command.extend(("--window-frames", str(win_frames),
                        "--window-overlap", str(LONG_WINDOW_OVERLAP),
                        "--window-blend", LONG_WINDOW_BLEND,
                        "--window-rope", "local"))
    elif not is_image and not extra_videos:  # DWD refuses windowed rendering; video refs allow auto-windowing if VRAM is tight
        command.extend(("--window-frames", str(frames)))
    if is_image:
        command.extend(("--image-vae", str(WEIGHTS / "vae" / IMAGE_VAE)))
        for name in names:
            command.extend(("--ref", str(inputs / name)))
    elif is_reference:
        command[command.index("--lora") + 1] = f"{WEIGHTS / 'loras' / REF2VA_ADAPTER}:1.0:branch"
        ref_cache = "auto" if (extra_videos and not is_long_window) else "off"
        command.extend(("--quant", "vae-video-enc=int8", "--quant", "vae-video-dec=int8",
                        "--steps", str(steps), "--shift", "12/3", "--cfg", "1.0",
                        "--spark", "on", "--knots", REF2VA_KNOTS, "--ref-cache", ref_cache))
        for name in extra_images:
            command.extend(("--ref", f"{inputs / name}:0.10mp"))
        for name in extra_videos:
            command.extend(("--ref", f"{inputs / name}:0.23mp"))
        for name in extra_audios:
            command.extend(("--ref", str(inputs / name)))
        for option, name in (("--first-frame", image), ("--last-frame", last_image)):
            if name:
                command.extend((option, str(inputs / name)))
    else:
        command.extend(("--dwd-adapter", str(WEIGHTS / "loras" / DWD_ADAPTER),
                        "--steps", str(steps), "--shift", "12/3", "--cfg", "1.0", "--spark", "off"))
        for option, name in (("--first-frame", image), ("--last-frame", last_image)):
            if name:
                command.extend((option, str(inputs / name)))
    run(command, log, env, on_progress=report_progress, cancelled=cancelled)
    balance = is_long_window and dialogue_balance and audio_arg == "generate"
    if not is_image and (frames != export_frames or balance):
        report_progress({"phase": "exporting"})
        final = stage / "export.mp4"
        retime = ["ffmpeg", "-v", "error", "-nostdin", "-i", str(raw), "-map_metadata", "0", "-map", "0:v:0"]
        tempo = ""
        if frames != export_frames:
            scale = (export_frames - 1) / (frames - 1)
            tempo = f"atempo={frames / export_frames:.10f},"
            retime.extend(("-vf", f"setpts={scale:.12f}*PTS,fps=24", "-t", f"{export_frames / 24:.8f}",
                           "-c:v", "libx264", "-pix_fmt", "yuv420p", "-crf", "16",
                           "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709"))
        else:
            retime.extend(("-c:v", "copy", "-t", f"{export_frames / 24:.8f}"))
        retime.extend(("-movflags", "+faststart"))
        if audio:
            effect = _dialogue_filter(raw, tempo, log, cancelled) if balance else ""
            retime.extend(("-map", "0:a:0", "-af", tempo + effect + "apad",
                           "-c:a", "aac", "-b:a", "192k"))
        run([*retime, str(final)], log, cancelled=cancelled)
        raw = final
    return raw


def _probe_video_clip(source):
    with av.open(str(source)) as container:
        if not container.streams.video:
            raise ValueError("源视频不包含有效画面轨。")
        stream = container.streams.video[0]
        fps = float(stream.average_rate) if stream.average_rate else 24.0
        total_frames = stream.frames or 0
        if not total_frames and container.duration:
            total_frames = max(1, int(round((container.duration / 1_000_000) * fps)))
        duration = (container.duration / 1_000_000) if container.duration else (total_frames / max(fps, 1.0))
        return {
            "width": stream.width,
            "height": stream.height,
            "frames": total_frames,
            "fps": fps,
            "duration": duration,
            "has_audio": bool(container.streams.audio),
        }


def render_extend(*, source, prompt, width, height, frames, export_frames, anchor_frames, audio, seed,
                  stage, log, report_progress, cancelled):
    info = _probe_video_clip(source)
    if info["frames"] < 5:
        raise ValueError("源视频帧数不足 5 帧，无法进行多帧无缝续写。")
    use_audio = bool(audio)
    keep_source_audio = bool(use_audio and info["has_audio"])
    tail_sec = anchor_frames / 24.0
    start_sec = max(0.0, info["duration"] - tail_sec)
    tail_clip = stage / "extend_tail.mp4"
    slice_cmd = [
        "ffmpeg", "-v", "error", "-nostdin", "-y",
        "-ss", f"{start_sec:.6f}", "-i", str(source),
        "-frames:v", str(anchor_frames),
        "-vf", "fps=24", "-c:v", "libx264", "-crf", "14", "-pix_fmt", "yuv420p",
        "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709",
    ]
    if keep_source_audio:
        slice_cmd.extend(("-map", "0:v:0", "-map", "0:a:0", "-c:a", "aac", "-b:a", "192k", "-t", f"{tail_sec:.6f}"))
    else:
        slice_cmd.append("-an")
    run([*slice_cmd, str(tail_clip)], log, cancelled=cancelled)

    raw = stage / "render.mp4"
    prompt_file = stage / "prompt.txt"
    prompt_file.write_text(prompt, encoding="utf-8")
    extend_spec = f"{tail_clip}:{anchor_frames}" + ("" if keep_source_audio else ":no-audio")
    env = tela_environment(stage)
    command = [
        str(EXECUTABLE), "render", "--offline",
        "--checkpoint", str(WEIGHTS / "diffusion_models" / DWD_CHECKPOINT),
        "--text-encoder", TEXT_ENCODER,
        "--quant", "dit=int8", "--quant", "text=w4a8", "--vram-budget", VRAM_BUDGET,
        "--preview", "linear", "--metadata", "embed", "--lora", "none",
        "--dwd-adapter", str(WEIGHTS / "loras" / DWD_ADAPTER),
        "--sampler", "piflow", "--steps", "4", "--shift", "12/3", "--cfg", "1.0", "--spark", "off",
        "--size", f"{width}x{height}", "--frames", str(frames), "--window-frames", str(frames),
        "--seed", str(seed), "--audio", "generate" if use_audio else "none",
        "--extend", extend_spec,
        "--prompt", f"@{prompt_file}", "-o", str(raw),
    ]
    run(command, log, env, on_progress=report_progress, cancelled=cancelled)
    if frames != export_frames:
        report_progress({"phase": "exporting"})
        final = stage / "export.mp4"
        scale = (export_frames - 1) / (frames - 1)
        retime = ["ffmpeg", "-v", "error", "-nostdin", "-i", str(raw), "-map_metadata", "0", "-map", "0:v:0",
                  "-vf", f"setpts={scale:.12f}*PTS,fps=24", "-t", f"{export_frames / 24:.8f}",
                  "-c:v", "libx264", "-pix_fmt", "yuv420p", "-crf", "16",
                  "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709",
                  "-movflags", "+faststart"]
        if use_audio:
            retime.extend(("-map", "0:a:0", "-af", f"atempo={frames / export_frames:.10f},apad",
                           "-c:a", "aac", "-b:a", "192k"))
        run([*retime, str(final)], log, cancelled=cancelled)
        raw = final
    return raw


def render_dub(*, source, prompt, seed, stage, log, report_progress, cancelled):
    raw = stage / "render.mp4"
    prompt_file = stage / "prompt.txt"
    prompt_file.write_text(prompt, encoding="utf-8")
    env = tela_environment(stage)
    command = [
        str(EXECUTABLE), "render", "--offline",
        "--checkpoint", str(WEIGHTS / "diffusion_models" / REF2VA_CHECKPOINT),
        "--text-encoder", TEXT_ENCODER,
        "--quant", "dit=w4a8", "--quant", "text=w4a8", "--vram-budget", VRAM_BUDGET,
        "--preview", "linear", "--metadata", "embed",
        "--lora", f"{WEIGHTS / 'loras' / REF2VA_ADAPTER}:1.0:branch",
        "--sampler", "lcm", "--steps", "6", "--shift", "12/3", "--cfg", "1.0", "--spark", "on",
        "--knots", REF2VA_KNOTS,
        "--dub", str(source), "--seed", str(seed),
        "--prompt", f"@{prompt_file}", "-o", str(raw),
    ]
    run(command, log, env, on_progress=report_progress, cancelled=cancelled)
    return raw
