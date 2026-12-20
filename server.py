import base64
import binascii
import errno
import io
import json
import logging
import os
import re
import secrets
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
import uuid
import webbrowser
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from ipaddress import IPv4Address
from pathlib import Path
from urllib.error import URLError
from urllib.parse import parse_qs, unquote, urlsplit
from urllib.request import ProxyHandler, build_opener

import av
from PIL import Image, ImageOps, UnidentifiedImageError


ROOT = Path(__file__).resolve().parent
sys.path.insert(0, str(ROOT))
from director import create_plan
from director_api import DirectorAPIError
from hardware import hardware_info
from job_queue import JobQueue
from long_shot import action_windows, window_plan, progressive_prompt
from native_upscale import upscale_available, upscale_media
from render_runtime import TELA_VERSION, WEIGHTS, check_cancelled, render_dub, render_extend, render_h3, tela_status


DATA = ROOT / "data"
UPLOADS = DATA / "uploads"
RECORDS = DATA / "records"
OUTPUTS = ROOT / "outputs"
APP_VERSION = "1.0.0-rc.1+director"
APP_PORT = int(os.environ.get("LUMINA_PORT", "8191"))
if not 1 <= APP_PORT <= 65535:
    raise ValueError("LUMINA_PORT must be between 1 and 65535.")
APP_URL = f"http://127.0.0.1:{APP_PORT}"
HOSTS = {f"127.0.0.1:{APP_PORT}", f"localhost:{APP_PORT}"}
LOCAL_HTTP = build_opener(ProxyHandler({}))
SUBMIT_LOCK = threading.Lock()
RECORD_LOCK = threading.Lock()
AUDIO_VAE = "minimax_h3_audio_vae_fp32.safetensors"
H3_IMAGE_MODEL = "minimax-h3-image"
TELA_IMAGE_MODEL = "minimax-h3-image-tela"
TELA_VIDEO_MODEL = "h3-tela"
TELA_DWD_PROFILE = "tela_dwd"
TELA_REF2VA_PROFILE = "tela_ref2va"
VIDEO_PROFILES = {
    TELA_DWD_PROFILE: ("video", "dwd", 4, "piflow"),
    TELA_REF2VA_PROFILE: ("reference_video", "ref2va", 6, "lcm"),
}
IMAGE_MODELS = {H3_IMAGE_MODEL, TELA_IMAGE_MODEL}
IMAGE_MODES = ("text_image", "edit_image")
IMAGE_SIZE = 768
IMAGE_SIZE_PRESETS = (512, IMAGE_SIZE, 1024)
IMAGE_MAX_PIXELS = 1024 * 1024
H3_IMAGE_HD_SIZE = 2048
UPSCALE_1080P_LONG = 1920
UPSCALE_2K_LONG = 2560
H3_IMAGE_HD_MODELS = (TELA_IMAGE_MODEL,)
MAX_IMAGE_BYTES = 15 * 1024 * 1024
MAX_PROMPT_CHARS = 12000
MAX_REFERENCE_IMAGES = 9
MAX_REFERENCE_VIDEOS = 3
MAX_REFERENCE_AUDIOS = 4
MAX_REFERENCE_VIDEO_BYTES = 200 * 1024 * 1024
MAX_REFERENCE_AUDIO_BYTES = 50 * 1024 * 1024
MAX_GENERATION_COUNT = 10
MAX_REQUEST_BYTES = (MAX_REFERENCE_IMAGES * 4 * MAX_IMAGE_BYTES // 3) + 1024 * 1024
MAX_UPSCALE_UPLOAD_BYTES = 2 * 1024 * 1024 * 1024
IMAGE_FORMATS = {"JPEG", "PNG", "WEBP"}
UPSCALE_IMAGE_FORMATS = {"JPEG", "PNG", "WEBP", "BMP", "TIFF"}
UPSCALE_VIDEO_EXTS = {".mp4", ".mov", ".mkv", ".webm", ".avi", ".m4v"}
REF_AUDIO_EXTS = {".wav", ".mp3", ".flac", ".m4a", ".ogg", ".aac"}
AUDIO_CONTENT_TYPES = {
    ".wav": "audio/wav", ".mp3": "audio/mpeg", ".flac": "audio/flac",
    ".m4a": "audio/mp4", ".ogg": "audio/ogg", ".aac": "audio/aac",
}
RESOLUTION_PRESETS = {
    "compact": {"wide": (608, 352), "tall": (352, 608), "square": (448, 448)},
    "draft": {"wide": (864, 480), "tall": (480, 864), "square": (640, 640)},
    "dialogue": {"wide": (800, 448), "tall": (448, 800), "square": (576, 576)},
    "native": {"wide": (1344, 768), "tall": (768, 1344), "square": (992, 992)},
}
RATIO_OPTIONS = {"source", "16:9", "9:16", "1:1", "4:3", "3:4", "3:2", "2:3"}
IMAGE_ASPECTS = (RATIO_OPTIONS - {"source"}) | {"auto"}
LEGACY_DURATIONS = {2: 56, 3: 73, 5: 124}
SHORT_MAX_FRAMES = 362
H3_FRAME_COUNTS = range(56, 2896, 17)
OUTPUT_FPS = 24
MAX_OUTPUT_SECONDS = 120
OUTPUT_SECONDS = range(2, MAX_OUTPUT_SECONDS + 1)
H3_MODES = {
    "first": (True, False),
    "first_last": (True, True),
    "last": (False, True),
    "text": (False, False),
    "reference": (False, False),
}
MAX_SEED = (1 << 64) - 1
JOB_ID = re.compile(r"[a-f0-9-]{36}")
MP4_NAME = re.compile(r"lumina_[a-f0-9]{12}_\d+_?\.mp4", re.IGNORECASE)
PNG_NAME = re.compile(r"lumina_image_[a-f0-9]{12}_\d+_?\.png", re.IGNORECASE)
IMAGE_NAME = re.compile(r"[a-f0-9]{32}\.png")
UPLOAD_VIDEO_NAME = re.compile(r"[a-f0-9]{32}\.(?:mp4|mov|mkv|webm|avi|m4v)", re.IGNORECASE)
UPLOAD_AUDIO_NAME = re.compile(r"[a-f0-9]{32}\.(?:wav|mp3|flac|m4a|ogg|aac)", re.IGNORECASE)
APP_INSTANCE = uuid.uuid4().hex
APP_SHUTDOWN = None
JOBS = None
ENGINE_PAUSED = False


# Suggest one paragraph per usable window, from the actual render planner.
LONG_PARAGRAPHS = {
    preset: [action_windows(window_plan(next(n for n in H3_FRAME_COUNTS if n >= sec * OUTPUT_FPS),
                                        *RESOLUTION_PRESETS[preset]["wide"])[1])
             for sec in range(16, MAX_OUTPUT_SECONDS + 1)]
    for preset in ("draft", "native")
}


def engine_status():
    if APP_SHUTDOWN == "restart":
        return {"state": "restarting", "message": "流光工坊重启中…"}
    if APP_SHUTDOWN == "exit":
        return {"state": "exited", "message": "流光工坊已退出，请从桌面重新打开。"}
    if ENGINE_PAUSED:
        return {"state": "stopped", "message": "本地引擎已关闭", "queue_remaining": 0}

    if JOBS is None:
        return {"state": "starting", "message": "正在启动本地引擎…"}
    queue_remaining = len(JOBS.active())
    tela = tela_status()
    relayvsr_x2_ready = upscale_available("relayvsr_x2")
    relayvsr_x4_ready = upscale_available("relayvsr_x4")
    any_upscale = relayvsr_x2_ready or relayvsr_x4_ready
    available = any_upscale or tela["image"] or tela["dwd"] or tela["ref2va"]
    return {
        "state": "ready" if available else "unconfigured",
        "message": "本地引擎就绪" if available else "待配置引擎与模型",
        "audio_available": (WEIGHTS / "vae" / AUDIO_VAE).is_file(),
        "h3_image_available": False,
        "tela_image_available": tela.get("image", False),
        "image_hd_models": H3_IMAGE_HD_MODELS,
        "tela_version": TELA_VERSION,
        "tela_video_available": tela.get("dwd", False),
        "tela_dwd_available": tela.get("dwd", False),
        "tela_ref2va_available": tela.get("ref2va", False),
        "tela_extend_available": tela.get("extend", False),
        "tela_dub_available": tela.get("dub", False),
        "image_upscale_available": any_upscale,
        "relayvsr_available": relayvsr_x2_ready,
        "relayvsr_x2_available": relayvsr_x2_ready,
        "relayvsr_x4_available": relayvsr_x4_ready,
        "relayvsr_1080p_available": relayvsr_x4_ready,
        "relayvsr_2k_available": relayvsr_x4_ready,
        "video_upscale_available": any_upscale,
        "queue_remaining": queue_remaining,
        "reference_images_max": MAX_REFERENCE_IMAGES,
        "reference_videos_max": MAX_REFERENCE_VIDEOS,
        "reference_audios_max": MAX_REFERENCE_AUDIOS,
        "image_reference_images_max": MAX_REFERENCE_IMAGES,
        "max_video_seconds": MAX_OUTPUT_SECONDS,
        "long_paragraphs": LONG_PARAGRAPHS,
        "job_cancellation": True,
    }


def read_image(encoded):
    if not isinstance(encoded, str):
        raise ValueError("请先上传一张图片。")
    try:
        raw = base64.b64decode(encoded, validate=True)
        if len(raw) > MAX_IMAGE_BYTES:
            raise ValueError("每张图片最大支持 15 MB。")
        with Image.open(io.BytesIO(raw)) as source:
            if source.format not in IMAGE_FORMATS:
                raise ValueError("请选择 JPG、PNG 或 WebP 图片。")
            if source.width * source.height > 24_000_000:
                raise ValueError("图片像素太多，请缩小到 2400 万像素以内。")
            image = ImageOps.exif_transpose(source).convert("RGB")
            image.thumbnail((2048, 2048))
    except (binascii.Error, UnidentifiedImageError, OSError, Image.DecompressionBombError) as error:
        raise ValueError("无法读取图片，请换一张 JPG、PNG 或 WebP。") from error
    return image


def save_image(image):
    filename = f"{uuid.uuid4().hex}.png"
    image.save(UPLOADS / filename)
    return filename


def parse_seed(value):
    if value is None or value == "":
        return secrets.randbits(64)
    if isinstance(value, str) and re.fullmatch(r"[0-9]{1,20}", value):
        value = int(value)
    if type(value) is not int or not 0 <= value <= MAX_SEED:
        raise ValueError("种子应为 0 到 18446744073709551615 的整数。")
    return value


def generation_mode(first, last, references=(), ref_videos=(), ref_audios=()):
    if references or ref_videos or ref_audios:
        return "reference"
    if first:
        return "first_last" if last else "first"
    return "last" if last else "text"


def media_type(filename):
    if isinstance(filename, str):
        if MP4_NAME.fullmatch(filename):
            return "video"
        if PNG_NAME.fullmatch(filename):
            return "output_image"
    return None


def save_record(job, output_name, image, last_image=None, prompt="", settings=None, reference_images=(),
                reference_videos=(), reference_audios=(), error=None, created_at=None, prompt_versions=None):
    media = media_type(output_name)
    if not JOB_ID.fullmatch(job) or (output_name is not None and not media):
        return
    output = OUTPUTS / output_name if media else None
    if output is not None and not output.is_file():
        return
    if any(name is not None and (not IMAGE_NAME.fullmatch(name) or not (UPLOADS / name).is_file())
           for name in (image, last_image, *reference_images)):
        return
    if any(not isinstance(name, str) or not UPLOAD_VIDEO_NAME.fullmatch(name) or not (UPLOADS / name).is_file()
           for name in reference_videos):
        return
    if any(not isinstance(name, str) or not UPLOAD_AUDIO_NAME.fullmatch(name) or not (UPLOADS / name).is_file()
           for name in reference_audios):
        return
    with RECORD_LOCK:
        RECORDS.mkdir(exist_ok=True)
        target = RECORDS / f"{job}.json"
        if target.is_file():
            elapsed = (settings or {}).get("elapsed_ms")
            if elapsed is None:
                return
            record = json.loads(target.read_text(encoding="utf-8"))
            original_settings = record.get("settings") or {}
            if "elapsed_ms" in original_settings:
                return
            record["settings"] = {**original_settings, "elapsed_ms": elapsed}
        else:
            record = {
                "id": job, "created_at": output.stat().st_mtime if output is not None else created_at or time.time(),
                "video": None, "image": image, "last_image": last_image,
                "reference_images": list(reference_images),
                "reference_videos": list(reference_videos),
                "reference_audios": list(reference_audios),
                "prompt": prompt, "settings": settings,
                "mode": (settings or {}).get("mode") or generation_mode(image, last_image, reference_images, reference_videos, reference_audios),
                "state": "done" if output is not None else "error" if error else "cancelled",
            }
            if prompt_versions is not None:
                record["prompt_versions"] = prompt_versions
            if media:
                record[media] = output_name
            if error:
                record["message"] = error
        temporary = target.with_suffix(".tmp")
        temporary.write_text(json.dumps(record, ensure_ascii=False), encoding="utf-8")
        temporary.replace(target)


def active_records():
    return {
        entry["id"]: {"id": entry["id"], "created_at": entry["created_at"], "video": None,
                      "mode": entry["metadata"]["settings"]["mode"], **entry["metadata"], **status}
        for entry, status in JOBS.active()
    } if JOBS is not None else {}


def image_url(filename):
    if isinstance(filename, str) and IMAGE_NAME.fullmatch(filename) and (UPLOADS / filename).is_file():
        return f"/images/{filename}"
    return None


def upload_media_url(filename, pattern):
    if isinstance(filename, str) and pattern.fullmatch(filename) and (UPLOADS / filename).is_file():
        return f"/uploads/{filename}"
    return None


def generation_records():
    active = active_records()
    completed = []
    for path in RECORDS.glob("*.json"):
        try:
            record = json.loads(path.read_text(encoding="utf-8"))
            output = record.get("output_image") or record.get("video")
            if record.get("state") not in ("cancelled", "error") or output is not None:
                media = media_type(output)
                if not media or not (OUTPUTS / output).is_file():
                    continue
                record[media] = f"/media/{output}"
                record["state"] = "done"
            completed.append(record)
            active.pop(record["id"], None)
        except (OSError, ValueError, KeyError, TypeError):
            continue
    records = list(active.values())
    records.extend(sorted(completed, key=lambda item: item.get("created_at", 0), reverse=True))
    for record in records:
        references = record.get("reference_images") or []
        ref_videos = record.get("reference_videos") or []
        ref_audios = record.get("reference_audios") or []
        if record.get("mode") not in (*IMAGE_MODES, "extend", "dub"):
            record["mode"] = generation_mode(record.get("image"), record.get("last_image"), references, ref_videos, ref_audios)
        record["image"] = image_url(record.get("image"))
        record["last_image"] = image_url(record.get("last_image"))
        record["reference_images"] = [image_url(filename) for filename in references]
        record["reference_videos"] = [
            {"id": filename, "url": upload_media_url(filename, UPLOAD_VIDEO_NAME)}
            for filename in ref_videos if upload_media_url(filename, UPLOAD_VIDEO_NAME)
        ]
        record["reference_audios"] = [
            {"id": filename, "url": upload_media_url(filename, UPLOAD_AUDIO_NAME)}
            for filename in ref_audios if upload_media_url(filename, UPLOAD_AUDIO_NAME)
        ]
    return records


def archive_entry(entry, elapsed, error=None):
    job = entry["id"]
    if (RECORDS / f"{job}.json").is_file():
        return
    metadata = entry["metadata"]
    if elapsed is not None:
        metadata = {**metadata, "settings": {**metadata["settings"], "elapsed_ms": elapsed}}
    output = entry["output"] if (OUTPUTS / entry["output"]).is_file() else None
    if error is not None:
        error = ("可用显存不足。释放显存后可重新提交。" if "out of memory" in error.lower()
                 else "任务失败。可在 data/upscale.log 查看原因。" if entry["type"] == "upscale"
                 else "Tela 生成失败。可在 data/tela.log 查看原因。")
    save_record(job, output, **metadata, error=error, created_at=entry["created_at"])
    if not (RECORDS / f"{job}.json").is_file():
        raise OSError("The generation record could not be archived.")


def execute_entry(entry, update, cancelled):
    if (RECORDS / f'{entry["id"]}.json').is_file():
        return
    request = dict(entry["request"])
    upscale = entry["type"] == "upscale"
    with tempfile.TemporaryDirectory(prefix=".lumina-", dir=OUTPUTS, ignore_cleanup_errors=True) as temporary:
        stage = Path(temporary)
        with (DATA / ("upscale.log" if upscale else "tela.log")).open("w+b") as log:
            if upscale:
                folder = UPLOADS if request.pop("from_input", False) else OUTPUTS
                request["source"] = folder / request["source"]
                render = upscale_media
                report_progress = update
            else:
                if entry["type"] in ("extend", "dub"):
                    request["source"] = OUTPUTS / request["source"]
                    render = render_extend if entry["type"] == "extend" else render_dub
                else:
                    request["inputs"] = UPLOADS
                    render = render_h3

                def report_progress(event):
                    phase = event["phase"]
                    payload = {"phase": phase}
                    if phase in ("loading", "sampling"):
                        payload[phase] = {key: event[key] for key in ("step", "total", "percent", "eta_sec") if key in event}
                    elif phase in ("decoding", "exporting"):
                        payload["exporting"] = True
                    update(payload)

            output = render(**request, log=log, stage=stage, report_progress=report_progress, cancelled=cancelled)
        check_cancelled(cancelled)
        if not output.is_file() or not output.stat().st_size:
            raise OSError("The engine did not write a complete output.")
        output.replace(OUTPUTS / entry["output"])


def enqueue_generation(kind, request, settings, metadata, filenames, seed, count):
    if APP_SHUTDOWN or ENGINE_PAUSED or JOBS is None:
        for filename in filenames:
            (UPLOADS / filename).unlink(missing_ok=True)
        return 503, {"message": "请先启动本地引擎，再提交生成。"}
    seeds = [seed] if count == 1 else []
    while len(seeds) < count:
        candidate = secrets.randbits(64)
        if candidate not in seeds:
            seeds.append(candidate)
    entries = []
    jobs = []
    image = request["image"] if kind == "upscale" else (kind == "h3" and request["kind"] == "image")
    for job_seed in seeds:
        job = str(uuid.uuid4())
        stem = f"lumina_{'image_' if image else ''}{uuid.uuid4().hex[:12]}_00001_"
        output = stem + (".png" if image else ".mp4")
        selection = settings if kind == "upscale" else {**settings, "seed": str(job_seed)}
        parameters = request if kind == "upscale" else {**request, "seed": job_seed}
        entries.append({"id": job, "created_at": time.time(), "type": kind, "output": output,
                        "metadata": {**metadata, "settings": selection}, "request": parameters})
        jobs.append({"job": job, "seed": str(job_seed)})
    try:
        JOBS.submit(entries)
    except OSError:
        logging.exception("Could not save the generation queue")
        return 503, {"message": "队列保存失败，请检查本机存储空间。"}
    response = {"state": "queued", "job": jobs[0]["job"], **entries[0]["metadata"]["settings"]}
    if count > 1:
        response.update(jobs=jobs, requested_count=count)
    return 202, response


def _supersample_size(orig_w, orig_h, max_long=None):
    full_w, full_h = orig_w * 4, orig_h * 4
    if not max_long or max(full_w, full_h) <= max_long:
        return full_w, full_h
    ratio = max_long / max(full_w, full_h)
    return max(64, round(full_w * ratio / 2) * 2), max(64, round(full_h * ratio / 2) * 2)


def _upscale_target_size(orig_w, orig_h, method):
    if method in ("relayvsr", "relayvsr_x2"):
        return orig_w * 2, orig_h * 2, 2, None
    target_long = (
        UPSCALE_1080P_LONG if method == "relayvsr_1080p"
        else UPSCALE_2K_LONG if method == "relayvsr_2k"
        else None
    )
    width, height = _supersample_size(orig_w, orig_h, target_long)
    return width, height, 4, target_long


def _fit_h3_video_size(orig_w, orig_h):
    max_pixels = 1344 * 768
    w = max(32, min(1344, round(orig_w / 32) * 32))
    h = max(32, min(1344, round(orig_h / 32) * 32))
    if w * h > max_pixels:
        scale = (max_pixels / (orig_w * orig_h)) ** 0.5
        w = max(32, min(1344, int(orig_w * scale) // 32 * 32))
        h = max(32, min(1344, int(orig_h * scale) // 32 * 32))
    while w * h > max_pixels and max(w, h) > 32:
        if w >= h:
            w -= 32
        else:
            h -= 32
    return w, h


def submit_extend(job, data):
    if not isinstance(data, dict):
        raise ValueError("提交格式无效。")
    if not tela_status().get("extend"):
        return 503, {"message": "Tela 无缝续写引擎尚未就绪。"}
    try:
        record = json.loads((RECORDS / f"{job}.json").read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return 404, {"message": "找不到这条生成记录。"}
    filename = record.get("video")
    if media_type(filename) != "video" or not (OUTPUTS / filename).is_file():
        return 404, {"message": "找不到可续写的视频成品。"}
    prompt = data.get("prompt")
    if not isinstance(prompt, str) or not 1 <= len(prompt.strip()) <= MAX_PROMPT_CHARS:
        raise ValueError(f"请输入 1 到 {MAX_PROMPT_CHARS} 字的续写提示词。")
    prompt_text = prompt.strip()
    prompt_versions = read_prompt_versions(data, prompt_text)
    seconds = data.get("seconds", 8)
    if type(seconds) is not int or not 3 <= seconds <= 15:
        raise ValueError("无缝续写时长请选择 3 到 15 秒之间的整数。")
    audio = data.get("audio", True)
    if type(audio) is not bool:
        raise ValueError("请选择带声音或静音。")
    if audio and not (WEIGHTS / "vae" / AUDIO_VAE).is_file():
        raise ValueError("本机的 H3 音频解码模型尚未安装。")
    seed = parse_seed(data.get("seed"))
    try:
        with av.open(str(OUTPUTS / filename)) as container:
            stream = container.streams.video[0]
            orig_w, orig_h = stream.width, stream.height
            orig_fps = float(stream.average_rate) if stream.average_rate else 24.0
            orig_frames = stream.frames or (int(round((container.duration / 1_000_000) * orig_fps)) if container.duration else 0)
    except (OSError, ValueError, IndexError, av.FFmpegError):
        return 422, {"message": "无法读取原视频参数。"}
    if orig_frames < 5:
        return 400, {"message": "原视频帧数不足，无法进行多帧续写。"}
    export_frames = seconds * OUTPUT_FPS
    frames = next(count for count in H3_FRAME_COUNTS if count >= export_frames)
    anchor_frames = 39 if orig_frames >= 39 and frames > 39 else 5
    width, height = _fit_h3_video_size(orig_w, orig_h)
    settings = {
        "model": TELA_VIDEO_MODEL,
        "mode": "extend",
        "profile": TELA_DWD_PROFILE,
        "width": width,
        "height": height,
        "frames": export_frames,
        "generation_frames": frames,
        "fps": OUTPUT_FPS,
        "audio": audio,
        "sampler": "piflow",
        "steps": 4,
        "extend_source": filename,
        "extend_parent": job,
        "anchor_frames": anchor_frames,
    }
    metadata = {"image": None, "prompt": prompt_text, "prompt_versions": prompt_versions}
    request = {
        "source": filename,
        "prompt": prompt_text,
        "width": width,
        "height": height,
        "frames": frames,
        "export_frames": export_frames,
        "anchor_frames": anchor_frames,
        "audio": audio,
    }
    with SUBMIT_LOCK:
        return enqueue_generation("extend", request, settings, metadata, (), seed, 1)


def submit_dub(job, data):
    if not isinstance(data, dict):
        raise ValueError("提交格式无效。")
    if not tela_status().get("dub"):
        return 503, {"message": "Tela 无损配音引擎尚未就绪。"}
    try:
        record = json.loads((RECORDS / f"{job}.json").read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return 404, {"message": "找不到这条生成记录。"}
    filename = record.get("video")
    if media_type(filename) != "video" or not (OUTPUTS / filename).is_file():
        return 404, {"message": "找不到可配音的视频成品。"}
    prompt = data.get("prompt")
    if not isinstance(prompt, str) or not 1 <= len(prompt.strip()) <= MAX_PROMPT_CHARS:
        raise ValueError(f"请输入 1 到 {MAX_PROMPT_CHARS} 字的配音或音效提示词。")
    prompt_text = prompt.strip()
    prompt_versions = read_prompt_versions(data, prompt_text)
    seed = parse_seed(data.get("seed"))
    try:
        with av.open(str(OUTPUTS / filename)) as container:
            stream = container.streams.video[0]
            orig_w, orig_h = stream.width, stream.height
            orig_fps = round(float(stream.average_rate), 3) if stream.average_rate else OUTPUT_FPS
            orig_frames = stream.frames or (int(round((container.duration / 1_000_000) * orig_fps)) if container.duration else 0)
    except (OSError, ValueError, IndexError, av.FFmpegError):
        return 422, {"message": "无法读取原视频参数。"}
    if orig_frames < 5:
        return 400, {"message": "原视频帧数不足 5 帧，无法进行无损配音。"}
    settings = {
        "model": TELA_VIDEO_MODEL,
        "mode": "dub",
        "profile": TELA_REF2VA_PROFILE,
        "width": orig_w,
        "height": orig_h,
        "frames": orig_frames,
        "fps": orig_fps,
        "audio": True,
        "sampler": "lcm",
        "steps": 6,
        "dub_source": filename,
        "dub_parent": job,
    }
    metadata = {"image": None, "prompt": prompt_text, "prompt_versions": prompt_versions}
    request = {"source": filename, "prompt": prompt_text}
    with SUBMIT_LOCK:
        return enqueue_generation("dub", request, settings, metadata, (), seed, 1)


def submit_upscale(job, method=None):
    if method == "relayvsr":
        method = "relayvsr_x2"
    if method not in (None, "relayvsr_x2", "relayvsr_1080p", "relayvsr_2k", "relayvsr_x4"):
        return 400, {"message": "请选择可用的 RelayVSR 放大模式。"}
    try:
        record = json.loads((RECORDS / f"{job}.json").read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return 404, {"message": "找不到这条生成记录。"}
    filename = record.get("output_image") or record.get("video")
    media = media_type(filename)
    if not media or not (OUTPUTS / filename).is_file():
        return 404, {"message": "找不到可放大的成品。"}
    settings = dict(record.get("settings") or {})
    image = media == "output_image"
    if method is None:
        method = "relayvsr_x2" if (not image and upscale_available("relayvsr_x2")) else "relayvsr_2k"
    if not upscale_available(method):
        return 503, {"message": "所选 RelayVSR 模型尚未就绪，请稍后查看。"}
    try:
        if image:
            with Image.open(OUTPUTS / filename) as original:
                orig_w, orig_h = original.size
        else:
            with av.open(str(OUTPUTS / filename)) as original:
                stream = original.streams.video[0]
                orig_w, orig_h = stream.width, stream.height
        width, height, scale, target_long = _upscale_target_size(orig_w, orig_h, method)
    except (OSError, ValueError, IndexError, av.FFmpegError):
        return 422, {"message": "无法读取成品的尺寸。"}
    mode = record.get("mode") or settings.get("mode") or ("text_image" if image else "text")
    settings.pop("elapsed_ms", None)
    settings.pop("upscale_target", None)
    settings.pop("upscale_scale", None)
    settings.update(mode=mode, upscale_source=filename, upscale_parent=job,
                    upscale_method=method, upscale_scale=scale,
                    upscaled_width=width, upscaled_height=height)
    if target_long:
        settings["upscale_target"] = target_long
    metadata = {field: record[field]
                for field in ("image", "last_image", "prompt", "reference_images", "prompt_versions")
                if field in record}
    metadata.setdefault("image", None)
    request = {"source": filename, "image": image, "width": width, "height": height, "method": method}
    with SUBMIT_LOCK:
        return enqueue_generation("upscale", request, settings, metadata, (), 0, 1)


def submit_upscale_upload(temp_path, original_name, method=None):
    if method == "relayvsr":
        method = "relayvsr_x2"
    if method not in (None, "relayvsr_x2", "relayvsr_1080p", "relayvsr_2k", "relayvsr_x4"):
        return 400, {"message": "请选择可用的 RelayVSR 放大模式。"}
    if method is None:
        method = "relayvsr_x2" if upscale_available("relayvsr_x2") else "relayvsr_2k"
    if not upscale_available(method):
        return 503, {"message": "所选 RelayVSR 模型尚未就绪，请稍后查看。"}
    clean_name = Path(original_name or "本地文件").name[:120] or "本地文件"
    ext = Path(clean_name).suffix.lower()
    is_image = False
    orig_w = orig_h = 0
    vid_frames = None
    vid_fps = None
    has_audio = None
    saved_name = None

    try:
        try:
            with Image.open(temp_path) as source:
                if source.format in UPSCALE_IMAGE_FORMATS:
                    if source.width * source.height > 48_000_000:
                        return 400, {"message": "图片像素过大，请上传 4800 万像素以内的图片。"}
                    img = ImageOps.exif_transpose(source).convert("RGB")
                    orig_w, orig_h = img.size
                    saved_name = f"{uuid.uuid4().hex}.png"
                    img.save(UPLOADS / saved_name)
                    is_image = True
        except (UnidentifiedImageError, OSError, Image.DecompressionBombError):
            is_image = False

        if not is_image:
            try:
                with av.open(str(temp_path)) as container:
                    if not container.streams.video:
                        return 400, {"message": "请上传有效的图片（JPG/PNG/WebP）或视频（MP4/MOV/MKV/WebM）。"}
                    stream = container.streams.video[0]
                    orig_w, orig_h = stream.width, stream.height
                    if not orig_w or not orig_h:
                        return 400, {"message": "无法读取视频分辨率。"}
                    vid_frames = stream.frames or None
                    vid_fps = round(float(stream.average_rate), 3) if stream.average_rate else None
                    has_audio = bool(container.streams.audio)
            except (av.FFmpegError, OSError, ValueError):
                return 400, {"message": "无法识别该文件，请上传常见图片（JPG/PNG/WebP）或视频（MP4/MOV/MKV/WebM）。"}
            vid_ext = ext if ext in UPSCALE_VIDEO_EXTS else ".mp4"
            saved_name = f"{uuid.uuid4().hex}{vid_ext}"
            shutil.move(str(temp_path), str(UPLOADS / saved_name))
    finally:
        temp_path.unlink(missing_ok=True)

    width, height, scale, target_long = _upscale_target_size(orig_w, orig_h, method)
    settings = {
        "mode": "edit_image" if is_image else "first",
        "model": method,
        "width": orig_w,
        "height": orig_h,
        "upscale_source": saved_name,
        "upscale_source_url": f"/uploads/{saved_name}",
        "upscale_upload": True,
        "source_name": clean_name,
        "upscale_method": method,
        "upscale_scale": scale,
        "upscaled_width": width,
        "upscaled_height": height,
    }
    if target_long:
        settings["upscale_target"] = target_long
    if not is_image:
        if vid_frames:
            settings["frames"] = vid_frames
        if vid_fps:
            settings["fps"] = vid_fps
        if has_audio is not None:
            settings["audio"] = has_audio
    metadata = {
        "image": saved_name if is_image else None,
        "prompt": f"本地导入放大 · {clean_name}",
    }
    request = {
        "source": saved_name,
        "image": is_image,
        "width": width,
        "height": height,
        "method": method,
        "from_input": True,
    }
    with SUBMIT_LOCK:
        return enqueue_generation("upscale", request, settings, metadata, [saved_name], 0, 1)


def read_prompt_versions(data, prompt):
    versions = data.get("prompt_versions")
    if versions is None:
        return None
    fields = ("original", "translated", "translatedFrom")
    if not isinstance(versions, dict) or any(
        not isinstance(versions.get(field), str) or len(versions[field]) > MAX_PROMPT_CHARS for field in fields
    ) or type(versions.get("showingOriginal")) is not bool:
        raise ValueError("提示词翻译版本格式无效。")
    showing_original = versions["showingOriginal"]
    active = "original" if showing_original else "translated"
    if versions[active].strip() != prompt:
        raise ValueError("提示词和当前翻译版本不一致。")
    return {**{field: versions[field] for field in fields}, "showingOriginal": showing_original}


def submit_frame_refine(data):
    if not isinstance(data, dict):
        raise ValueError("提交格式无效。")
    if not upscale_available("relayvsr_2k"):
        return 503, {"message": "RelayVSR 4× 精修模型尚未就绪。"}
    image = read_image(data.get("image"))
    orig_w, orig_h = image.size
    width, height = _supersample_size(orig_w, orig_h, UPSCALE_2K_LONG)
    raw_prompt = data.get("prompt")
    prompt_text = raw_prompt.strip()[:MAX_PROMPT_CHARS] if isinstance(raw_prompt, str) and raw_prompt.strip() else "视频帧 RelayVSR 4× 超采精修"
    prompt_versions = read_prompt_versions(data, prompt_text)
    with SUBMIT_LOCK:
        try:
            filename = save_image(image)
        except OSError:
            return 500, {"message": "无法保存截取的视频帧，请检查本机存储空间。"}
        settings = {
            "mode": "edit_image",
            "model": "relayvsr_2k",
            "width": orig_w,
            "height": orig_h,
            "upscale_method": "relayvsr_2k",
            "upscale_scale": 4,
            "upscale_target": UPSCALE_2K_LONG,
            "upscaled_width": width,
            "upscaled_height": height,
            "frame_refine": True,
        }
        metadata = {"image": filename, "prompt": prompt_text, "prompt_versions": prompt_versions}
        request = {"source": filename, "image": True, "width": width, "height": height,
                   "method": "relayvsr_2k", "from_input": True}
        return enqueue_generation("upscale", request, settings, metadata, [filename], 0, 1)


def upload_reference_media(temp_path, original_name):
    clean_name = Path(original_name or "参考素材").name[:120] or "参考素材"
    ext = Path(clean_name).suffix.lower()
    file_size = temp_path.stat().st_size if temp_path.is_file() else 0
    try:
        kind = None
        payload = None
        target_ext = None
        try:
            with av.open(str(temp_path)) as container:
                has_video = bool(container.streams.video) and ext not in REF_AUDIO_EXTS
                has_audio = bool(container.streams.audio)
                if has_video:
                    stream = container.streams.video[0]
                    width, height = stream.width, stream.height
                    if not width or not height:
                        return 400, {"message": "无法读取参考视频的分辨率。"}
                    if file_size > MAX_REFERENCE_VIDEO_BYTES:
                        return 413, {"message": "单个参考视频最大支持 200 MB。"}
                    fps = round(float(stream.average_rate), 3) if stream.average_rate else 24.0
                    frames = stream.frames or (int(round((container.duration / 1_000_000) * fps)) if container.duration else 0)
                    duration = round((container.duration / 1_000_000), 2) if container.duration else (round(frames / max(fps, 1.0), 2) if frames else 0)
                    if frames < 1:
                        return 400, {"message": "参考视频内容无效或不含有效帧。"}
                    kind = "video"
                    target_ext = ext if ext in UPSCALE_VIDEO_EXTS else ".mp4"
                    payload = {
                        "kind": "video", "name": clean_name, "width": width, "height": height,
                        "frames": frames, "fps": fps, "duration": duration,
                        "has_audio": has_audio, "size": file_size,
                    }
                elif has_audio:
                    if file_size > MAX_REFERENCE_AUDIO_BYTES:
                        return 413, {"message": "单个参考音频最大支持 50 MB。"}
                    aud = container.streams.audio[0]
                    duration = round((container.duration / 1_000_000), 2) if container.duration else 0
                    kind = "audio"
                    target_ext = ext if ext in REF_AUDIO_EXTS else ".wav"
                    payload = {
                        "kind": "audio", "name": clean_name, "duration": duration,
                        "sample_rate": aud.rate or 0, "channels": aud.channels or 0, "size": file_size,
                    }
                else:
                    return 400, {"message": "无法识别该文件，请上传常见视频（MP4/MOV/MKV/WebM）或音频（WAV/MP3/FLAC/M4A/OGG）。"}
        except (av.FFmpegError, OSError, ValueError):
            return 400, {"message": "无法解析该音视频文件，请换一个常见格式重试。"}
        saved_name = f"{uuid.uuid4().hex}{target_ext}"
        shutil.move(str(temp_path), str(UPLOADS / saved_name))
        return 200, {**payload, "id": saved_name, "url": f"/uploads/{saved_name}"}
    finally:
        temp_path.unlink(missing_ok=True)


def enqueue_tela(kind, settings, prompt, filenames, seed, count, image="", last_image="",
                 reference_images=(), reference_videos=(), reference_audios=(),
                 ref_audio_mode="generate", prompt_versions=None):
    frames = settings.get("generation_frames", 1)
    render = {
        "kind": kind, "prompt": prompt, "image": image, "last_image": last_image,
        "audio": settings.get("audio", False),
        "width": settings["width"], "height": settings["height"], "steps": settings["steps"],
        "sampler": settings.get("sampler", "euler"), "frames": frames,
        "export_frames": settings.get("frames", frames),
    }
    if kind == "reference_video" and frames > SHORT_MAX_FRAMES:
        window, ends = window_plan(frames, settings["width"], settings["height"])
        render["window_frames"] = window
        if settings.get("dialogue_balance"):
            render["dialogue_balance"] = True
        render["prompt"] = progressive_prompt(prompt, ends)
        settings.update(window_frames=window, window_count=len(ends),
                        window_mode="manual" if "||" in prompt else ("auto" if render["prompt"] != prompt else "original"))
    render["reference_images"] = list(reference_images)
    if reference_videos:
        render["reference_videos"] = list(reference_videos)
    if reference_audios:
        render["reference_audios"] = list(reference_audios)
    if ref_audio_mode and ref_audio_mode != "generate":
        render["ref_audio_mode"] = ref_audio_mode
    metadata = {
        "image": image or None, "last_image": last_image or None,
        "reference_images": list(reference_images),
        "reference_videos": list(reference_videos),
        "reference_audios": list(reference_audios),
        "prompt": prompt, "prompt_versions": prompt_versions,
    }
    return enqueue_generation("h3", render, settings, metadata, filenames, seed, count)


def image_output_size(data, image, model):
    resolution = data.get("image_resolution", H3_IMAGE_HD_SIZE)
    aspect = data.get("image_aspect", "auto")
    native_hd = model in H3_IMAGE_HD_MODELS
    max_pixels = H3_IMAGE_HD_SIZE ** 2 if native_hd else IMAGE_MAX_PIXELS
    max_side = 2 * H3_IMAGE_HD_SIZE if native_hd else 2048
    if not isinstance(aspect, str) or aspect not in IMAGE_ASPECTS:
        raise ValueError("请选择可用的图片比例。")
    if resolution == "custom":
        width, height = data.get("width"), data.get("height")
        if any(type(size) is not int or not 256 <= size <= max_side or size % 32 for size in (width, height)):
            raise ValueError(f"图片宽高须为 256 至 {max_side} 内的 32 像素倍数。")
        if width * height > max_pixels:
            limit = H3_IMAGE_HD_SIZE if native_hd else 1024
            raise ValueError(f"图片总像素不能超过 {limit}×{limit}。")
        return width, height, resolution, aspect

    if type(resolution) is not int or (resolution not in IMAGE_SIZE_PRESETS
                                       and not (native_hd and resolution == H3_IMAGE_HD_SIZE)):
        raise ValueError("请选择当前模型支持的图片尺寸。")
    if resolution != H3_IMAGE_HD_SIZE:
        max_pixels = IMAGE_MAX_PIXELS
    if aspect == "auto":
        ratio = image.width / image.height if image is not None else 1
    else:
        numerator, denominator = map(int, aspect.split(":"))
        ratio = numerator / denominator
    width = int(resolution * ratio ** 0.5 / 32 + 0.5) * 32
    height = int(resolution / ratio ** 0.5 / 32 + 0.5) * 32
    if width * height > max_pixels:
        if width >= height:
            width = max_pixels // height // 32 * 32
        else:
            height = max_pixels // width // 32 * 32
    return width, height, resolution, aspect


def submit_image(data, prompt, count, prompt_versions):
    mode = data.get("mode")
    if mode not in IMAGE_MODES:
        raise ValueError("请选择文生图或图生图。")
    if not tela_status().get("image"):
        return 503, {"message": "所选图片模型或生成组件还没准备好。"}
    seed = parse_seed(data.get("seed")) if count == 1 else None
    references = []
    if mode == "edit_image":
        references = data.get("reference_images", [])
        if references == [] and data.get("image") is not None:
            references = [data["image"]]
        if not isinstance(references, list) or not 1 <= len(references) <= MAX_REFERENCE_IMAGES:
            raise ValueError(f"请添加 1 到 {MAX_REFERENCE_IMAGES} 张参考图。")
        if any(not 1 <= int(index) <= len(references)
               for index in re.findall(r"<Picture ([0-9]+)>", prompt)):
            raise ValueError("提示词引用了不存在的图片，请用 @ 重新选择。")
    images = [read_image(reference) for reference in references]
    for index, image in enumerate(images, 1):
        if not 1 / 4 <= image.width / image.height <= 4:
            raise ValueError(f"图 {index} 的宽高比须在 1:4 到 4:1 之间。")
    width, height, resolution, aspect = image_output_size(data, images[0] if images else None, TELA_IMAGE_MODEL)
    with SUBMIT_LOCK:
        filenames = []
        try:
            for image in images:
                filenames.append(save_image(image))
        except OSError:
            for filename in filenames:
                (UPLOADS / filename).unlink(missing_ok=True)
            return 500, {"message": "无法保存输入图片，请检查本机存储空间。"}
        settings = {
            "model": TELA_IMAGE_MODEL, "mode": mode, "image_resolution": resolution, "image_aspect": aspect,
            "width": width, "height": height, "steps": 6,
        }
        return enqueue_tela("image", settings, prompt, filenames, seed, count,
                            image=filenames[0] if filenames else "", reference_images=filenames[1:],
                            prompt_versions=prompt_versions)


def submit(data):
    if not isinstance(data, dict):
        raise ValueError("提交格式无效。")
    count = data.get("count", 1)
    if type(count) is not int or not 1 <= count <= MAX_GENERATION_COUNT:
        raise ValueError(f"生成数量请选择 1 到 {MAX_GENERATION_COUNT} 的整数。")
    prompt = data.get("prompt")
    duration = data.get("duration", 2)
    aspect = data.get("aspect", "auto")
    resolution = data.get("resolution", "compact")
    frames = data.get("frames")
    seconds = data.get("seconds")
    model = data.get("model", TELA_VIDEO_MODEL)
    mode = data.get("mode")
    audio = data.get("audio", False)
    if not isinstance(prompt, str) or not 1 <= len(prompt.strip()) <= MAX_PROMPT_CHARS:
        raise ValueError(f"请输入 1 到 {MAX_PROMPT_CHARS} 字的提示词。")
    prompt_versions = read_prompt_versions(data, prompt.strip())
    if isinstance(model, str) and model in IMAGE_MODELS:
        return submit_image(data, prompt.strip(), count, prompt_versions)
    export_frames = None
    if "seconds" in data:
        if type(seconds) is not int or seconds not in OUTPUT_SECONDS:
            raise ValueError(f"请选择 2 到 {MAX_OUTPUT_SECONDS} 秒之间的整数时长。")
        export_frames = seconds * OUTPUT_FPS
        frames = next(count for count in H3_FRAME_COUNTS if count >= export_frames)
    elif frames is None and type(duration) is int:
        frames = LEGACY_DURATIONS.get(duration)
    if type(frames) is not int or frames not in H3_FRAME_COUNTS:
        raise ValueError("请选择有效的 H3 帧数，范围为 56–2895 帧，每档相差 17 帧。")
    if aspect not in ("auto", "wide", "tall", "square"):
        raise ValueError("请选择可用的画面比例。")
    if model != TELA_VIDEO_MODEL:
        raise ValueError("视频生成已切换为 H3 · Tela，请刷新工作台。")
    if type(audio) is not bool:
        raise ValueError("请选择带声音或静音。")
    if audio and not (WEIGHTS / "vae" / AUDIO_VAE).is_file():
        raise ValueError("本机的 H3 音频解码模型尚未安装。")
    if mode is None:
        mode = "first_last" if data.get("last_image") is not None else "first"
    if not isinstance(mode, str) or mode not in H3_MODES:
        raise ValueError("请选择可用的创作模式。")
    is_reference = mode == "reference"
    is_long_window = frames > SHORT_MAX_FRAMES
    profile = TELA_REF2VA_PROFILE if is_long_window else TELA_DWD_PROFILE
    if is_reference:
        profile = data.get("profile", TELA_REF2VA_PROFILE)
        if profile != TELA_REF2VA_PROFILE:
            raise ValueError("请选择可用的多图视频预设。")
    kind, capability, steps, sampler = VIDEO_PROFILES[profile]
    if not tela_status().get(capability):
        return 503, {"message": "所选 Tela 视频预设尚未就绪，请检查引擎状态。"}
    use_first, use_last = H3_MODES[mode]
    references = data.get("reference_images", []) if mode == "reference" else []
    ref_videos = data.get("reference_videos", []) if mode == "reference" else []
    ref_audios = data.get("reference_audios", []) if mode == "reference" else []
    ref_audio_mode = data.get("ref_audio_mode", "generate") if mode == "reference" else "generate"
    video_infos = []
    if mode == "reference":
        if not isinstance(references, list) or len(references) > MAX_REFERENCE_IMAGES:
            raise ValueError(f"参考图最多添加 {MAX_REFERENCE_IMAGES} 张。")
        if not isinstance(ref_videos, list) or len(ref_videos) > MAX_REFERENCE_VIDEOS:
            raise ValueError(f"参考视频最多添加 {MAX_REFERENCE_VIDEOS} 段。")
        if not isinstance(ref_audios, list) or len(ref_audios) > MAX_REFERENCE_AUDIOS:
            raise ValueError(f"参考音频最多添加 {MAX_REFERENCE_AUDIOS} 条。")
        if not (references or ref_videos or ref_audios):
            raise ValueError("请至少添加 1 项参考素材（图片、视频或音频）。")
        if ref_audio_mode not in ("generate", "forced"):
            raise ValueError("参考视频音轨模式无效。")
        for vid_name in ref_videos:
            if not isinstance(vid_name, str) or not UPLOAD_VIDEO_NAME.fullmatch(vid_name) or not (UPLOADS / vid_name).is_file():
                raise ValueError("参考视频不存在或已失效，请重新上传。")
            try:
                with av.open(str(UPLOADS / vid_name)) as container:
                    stream = container.streams.video[0]
                    video_infos.append({"width": stream.width, "height": stream.height, "has_audio": bool(container.streams.audio)})
            except (av.FFmpegError, OSError, IndexError):
                raise ValueError("无法读取已上传的参考视频，请重新上传。")
        for aud_name in ref_audios:
            if not isinstance(aud_name, str) or not UPLOAD_AUDIO_NAME.fullmatch(aud_name) or not (UPLOADS / aud_name).is_file():
                raise ValueError("参考音频不存在或已失效，请重新上传。")
        if any(not 1 <= int(index) <= len(references)
               for index in re.findall(r"<Picture ([0-9]+)>", prompt)):
            raise ValueError("提示词引用了不存在的参考图，请用 @ 重新选择。")
        if any(not 1 <= int(index) <= len(ref_videos)
               for index in re.findall(r"<Video ([0-9]+)>", prompt)):
            raise ValueError("提示词引用了不存在的参考视频，请用 @ 重新选择。")
        max_audio_refs = len(ref_audios) + sum(1 for info in video_infos if info["has_audio"])
        if any(not 1 <= int(index) <= max_audio_refs
               for index in re.findall(r"<Audio ([0-9]+)>", prompt)):
            raise ValueError("提示词引用了不存在的参考音频，请用 @ 重新选择。")
        if ref_audio_mode == "forced":
            if not audio:
                raise ValueError("保留参考视频原声需要开启「带声音」。")
            if len(ref_videos) != 1 or not video_infos[0]["has_audio"] or ref_audios:
                raise ValueError("仅在传入 1 段带音轨参考视频且无独立参考音频时支持保留原声。")
    seed = parse_seed(data.get("seed")) if count == 1 else None
    if resolution == "custom":
        width, height = data.get("width"), data.get("height")
        if any(type(size) is not int or not 32 <= size <= 1344 or size % 32 for size in (width, height)):
            raise ValueError("宽度和高度须为 32 至 1344 像素内的 32 倍数。")
        if width * height > 1344 * 768:
            raise ValueError("自定义尺寸的总像素不能超过 H3 原生档的 1344×768。")
    elif not isinstance(resolution, str) or resolution not in RESOLUTION_PRESETS:
        raise ValueError("请选择可用的分辨率。")
    selection = {"resolution": resolution, "aspect": aspect}
    output_format = data.get("output_format")
    if output_format is not None:
        if resolution != "custom" or not isinstance(output_format, dict):
            raise ValueError("画面比例配置无效。")
        preset = output_format.get("resolution")
        ratio = output_format.get("aspect")
        if (not isinstance(preset, str) or preset not in RESOLUTION_PRESETS
                or not isinstance(ratio, str) or ratio not in RATIO_OPTIONS):
            raise ValueError("请选择可用的画面比例和分辨率。")
        max_width, max_height = RESOLUTION_PRESETS[preset]["wide"]
        if width * height > max_width * max_height:
            raise ValueError("画面尺寸超出所选分辨率档。")
        selection.update(resolution=preset, aspect=ratio)

    with SUBMIT_LOCK:
        if use_first and data.get("image") is None:
            raise ValueError("请上传首帧。")
        if use_last and data.get("last_image") is None:
            raise ValueError("请上传尾帧。")
        first = read_image(data.get("image")) if use_first else None
        last = read_image(data.get("last_image")) if use_last else None
        ref_images = [read_image(reference) for reference in references]
        if resolution != "custom":
            if aspect == "auto":
                if ref_images:
                    ratio = ref_images[0].width / ref_images[0].height
                elif video_infos:
                    ratio = video_infos[0]["width"] / video_infos[0]["height"]
                elif first is not None:
                    ratio = first.width / first.height
                elif last is not None:
                    ratio = last.width / last.height
                else:
                    ratio = 16 / 9
                aspect = "wide" if ratio > 1.15 else "tall" if ratio < 0.87 else "square"
            width, height = RESOLUTION_PRESETS[resolution][aspect]
        filenames = []
        try:
            first_name = save_image(first) if first is not None else ""
            if first_name:
                filenames.append(first_name)
            last_name = save_image(last) if last is not None else ""
            if last_name:
                filenames.append(last_name)
            for reference in ref_images:
                filenames.append(save_image(reference))
        except OSError:
            for filename in filenames:
                (UPLOADS / filename).unlink(missing_ok=True)
            return 500, {"message": "无法保存输入图片，请检查本机存储空间。"}
        settings = {
            **selection, "model": TELA_VIDEO_MODEL, "mode": mode, "profile": profile, "width": width, "height": height,
            "frames": export_frames if export_frames is not None else frames, "generation_frames": frames,
            "fps": OUTPUT_FPS, "audio": audio, "sampler": sampler, "steps": steps,
        }
        if (frames > SHORT_MAX_FRAMES and audio and data.get("dialogue_balance") is True
                and ref_audio_mode != "forced" and re.search(r"<d>[^<]+</d>", prompt)):
            settings["dialogue_balance"] = True
        if is_reference and ref_videos:
            settings["ref_audio_mode"] = ref_audio_mode
            settings["ref_video_count"] = len(ref_videos)
        if is_reference and ref_audios:
            settings["ref_audio_count"] = len(ref_audios)
        return enqueue_tela(kind, settings, prompt.strip(),
                            filenames, seed, count, image=first_name, last_image=last_name,
                            reference_images=filenames if is_reference else (),
                            reference_videos=ref_videos if is_reference else (),
                            reference_audios=ref_audios if is_reference else (),
                            ref_audio_mode=ref_audio_mode if is_reference else "generate",
                            prompt_versions=prompt_versions)


def archived_job_status(job):
    try:
        record = json.loads((RECORDS / f"{job}.json").read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None
    if record.get("state") == "cancelled":
        return {"state": "cancelled", "message": "任务已取消，可以调整参数后重新生成。"}
    if record.get("state") == "error":
        return {"state": "error", "message": record.get("message") or "生成失败，可重新生成。"}
    output = record.get("output_image") or record.get("video")
    if media_type(output) and (OUTPUTS / output).is_file():
        return completed_job_status(output, record.get("settings"))
    return None


def completed_job_status(output, settings):
    media = media_type(output)
    if settings and settings.get("frame_refine"):
        message = "当前帧 RelayVSR 精修完成。"
    elif settings and settings.get("extend_source"):
        message = "视频无缝续写完成，原件已保留。"
    elif settings and settings.get("dub_source"):
        message = "视频无损配音完成，画面未重新编码。"
    elif settings and settings.get("upscale_source"):
        message = "高清放大完成，原件已保留。"
    else:
        message = "图片已生成。" if media == "output_image" else "视频已生成。"
    return {"state": "done", "message": message, media: f"/media/{output}", "settings": settings}


def cancel_job(job):
    state = JOBS.cancel(job) if JOBS is not None else None
    if state == "stopping":
        return 202, {"state": state, "message": "已请求停止，正在等待引擎结束任务。"}
    if state == "cancelled":
        return 200, {"state": state, "message": "已取消排队。"}
    archived = archived_job_status(job)
    if archived and archived["state"] == "cancelled":
        return 200, archived
    return 409, {"message": "这条任务已离开队列，正在更新记录。"}


def job_status(job):
    if JOBS is not None:
        for item, status in JOBS.active():
            if item["id"] == job:
                return status
    return archived_job_status(job) or {"state": "missing", "message": "找不到这条任务。"}


class LocalHandler(BaseHTTPRequestHandler):
    def log_message(self, fmt, *args):
        if args and " 5" in fmt % args:
            super().log_message(fmt, *args)

    def reply(self, status, body, content_type):
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("X-Content-Type-Options", "nosniff")
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(body)

    def json_reply(self, status, value):
        self.reply(status, json.dumps(value, ensure_ascii=False).encode("utf-8"), "application/json; charset=utf-8")

    def allowed(self):
        if self.can_control_engine():
            return True
        self.json_reply(403, {"message": "请使用本机地址访问。"})
        return False

    def can_control_engine(self):
        return self.headers.get("Host") in HOSTS and IPv4Address(self.client_address[0]).is_loopback

    def do_GET(self):
        if not self.allowed():
            return
        path = self.path.split("?", 1)[0]
        if path in ("/", "/records"):
            self.reply(200, (ROOT / "index.html").read_bytes(), "text/html; charset=utf-8")
        elif path == "/favicon.ico" and (ROOT / "lumina.ico").is_file():
            self.reply(200, (ROOT / "lumina.ico").read_bytes(), "image/x-icon")
        elif path == "/lumina-logo.png" and (ROOT / "lumina-logo.png").is_file():
            self.reply(200, (ROOT / "lumina-logo.png").read_bytes(), "image/png")
        elif path == "/api/status":
            self.json_reply(200, {
                **engine_status(),
                "engine_control": self.can_control_engine(),
                "engine_running": JOBS is not None and not ENGINE_PAUSED,
                "app_instance": APP_INSTANCE,
                "app_version": APP_VERSION,
                "hardware": hardware_info(),
            })
        elif path == "/api/records":
            self.json_reply(200, generation_records())
        elif path.startswith("/api/jobs/") and JOB_ID.fullmatch(path[10:]):
            try:
                self.json_reply(200, job_status(path[10:]))
            except (URLError, TimeoutError):
                archived = archived_job_status(path[10:])
                self.json_reply(200 if archived else 503, archived or {"message": "生成引擎暂时没有响应。"})
        elif path.startswith("/media/") and MP4_NAME.fullmatch(path[7:]):
            self.serve_video(OUTPUTS / path[7:])
        elif path.startswith("/media/") and PNG_NAME.fullmatch(path[7:]):
            output = OUTPUTS / path[7:]
            if output.is_file():
                self.reply(200, output.read_bytes(), "image/png")
            else:
                self.json_reply(404, {"message": "生成的图片文件不存在。"})
        elif path.startswith("/images/") and IMAGE_NAME.fullmatch(path[8:]):
            image = UPLOADS / path[8:]
            if image.is_file():
                self.reply(200, image.read_bytes(), "image/png")
            else:
                self.json_reply(404, {"message": "源图文件不存在。"})
        elif path.startswith("/uploads/") and IMAGE_NAME.fullmatch(path[9:]):
            image = UPLOADS / path[9:]
            if image.is_file():
                self.reply(200, image.read_bytes(), "image/png")
            else:
                self.json_reply(404, {"message": "原图文件不存在。"})
        elif path.startswith("/uploads/") and UPLOAD_VIDEO_NAME.fullmatch(path[9:]):
            self.serve_video(UPLOADS / path[9:])
        elif path.startswith("/uploads/") and UPLOAD_AUDIO_NAME.fullmatch(path[9:]):
            audio_path = UPLOADS / path[9:]
            self.serve_video(audio_path, AUDIO_CONTENT_TYPES.get(audio_path.suffix.lower(), "application/octet-stream"))
        else:
            self.json_reply(404, {"message": "页面不存在。"})

    def do_POST(self):
        if not self.allowed():
            return
        host = self.headers["Host"]
        origin = self.headers.get("Origin")
        expected_origin = f"http://{host}"
        if self.path == "/api/director":
            if not origin or origin != expected_origin:
                self.json_reply(403, {"message": "请在本机流光工坊内使用 AI 导演。"})
                return
            if self.headers.get_content_type() != "application/json":
                self.json_reply(415, {"message": "请使用 JSON 请求。"})
                return
            try:
                size = int(self.headers.get("Content-Length", "0"))
                if not 0 < size <= 128 * 1024:
                    self.json_reply(413, {"message": "导演请求体积不合适，请缩短故事。"})
                    return
                data = json.loads(self.rfile.read(size))
            except (ValueError, RecursionError):
                self.json_reply(400, {"message": "导演请求格式无效。"})
                return
            try:
                plan = create_plan(data, LONG_PARAGRAPHS["draft"])
            except DirectorAPIError as exc:
                self.json_reply(exc.status, {"message": str(exc)})
                return
            self.json_reply(200, plan)
            return
        control = re.fullmatch(r"/api/engine/(start|stop|restart|exit)", self.path)
        if control:
            if not self.can_control_engine() or origin != expected_origin:
                self.json_reply(403, {"message": "请从这台电脑上的 Lumina 页面操作引擎。"})
                return
            status, result = control_engine(control[1])
            try:
                self.json_reply(status, result)
            finally:
                if status == 202:
                    self.server.shutdown()
            return
        if self.path == "/api/records/open-folder":
            if host not in HOSTS or origin != expected_origin:
                self.json_reply(403, {"message": "请在运行 Lumina 的电脑上打开生成目录。"})
                return
            try:
                OUTPUTS.mkdir(exist_ok=True)
                os.startfile(OUTPUTS)
            except OSError as error:
                print(f"Could not open the output folder: {error}", file=sys.stderr, flush=True)
                self.json_reply(500, {"message": "无法打开生成目录。"})
                return
            self.json_reply(200, {"message": "已打开生成目录。"})
            return
        match = re.fullmatch(r"/api/jobs/([a-f0-9-]{36})/cancel", self.path)
        if match:
            if origin != expected_origin:
                self.json_reply(403, {"message": "请从 Lumina 页面操作。"})
                return
            try:
                self.json_reply(*cancel_job(match[1]))
            except (OSError, ValueError, KeyError):
                self.json_reply(503, {"message": "暂时无法取消任务，请查看当前进度后再试。"})
            return
        match = re.fullmatch(r"/api/records/([a-f0-9-]{36})/(extend|dub)", self.path)
        if match:
            if origin is not None and origin != expected_origin:
                self.json_reply(403, {"message": "请从 Lumina 页面操作。"})
                return
            if self.headers.get_content_type() != "application/json":
                self.json_reply(415, {"message": "上传格式无效。"})
                return
            if engine_status()["state"] != "ready":
                self.json_reply(503, {"message": "本地引擎还没准备好。"})
                return
            try:
                size = int(self.headers.get("Content-Length", "0"))
                if not 0 < size <= 1024 * 1024:
                    self.json_reply(413, {"message": "请求体积过大。"})
                    return
                payload = json.loads(self.rfile.read(size))
                handler = submit_extend if match[2] == "extend" else submit_dub
                self.json_reply(*handler(match[1], payload))
            except (UnicodeError, ValueError) as error:
                self.json_reply(400, {"message": str(error)})
            except (URLError, TimeoutError):
                self.json_reply(503, {"message": "生成引擎响应超时，请稍后再试。"})
            return
        match = re.fullmatch(r"/api/records/([a-f0-9-]{36})/upscale", self.path)
        if match:
            if origin != expected_origin:
                self.json_reply(403, {"message": "请从 Lumina 页面操作。"})
                return
            if engine_status()["state"] != "ready":
                self.json_reply(503, {"message": "高清放大引擎还没准备好。"})
                return
            method = None
            try:
                size = int(self.headers.get("Content-Length", "0"))
                if 0 < size <= 4096:
                    payload = json.loads(self.rfile.read(size))
                    if isinstance(payload, dict) and isinstance(payload.get("method"), str):
                        method = payload["method"]
            except (UnicodeError, ValueError):
                self.json_reply(400, {"message": "放大参数格式无效。"})
                return
            self.json_reply(*submit_upscale(match[1], method))
            return
        split_req = urlsplit(self.path)
        if split_req.path == "/api/reference-media":
            if origin is not None and origin != expected_origin:
                self.json_reply(403, {"message": "请从 Lumina 页面上传。"})
                return
            if engine_status()["state"] != "ready":
                self.json_reply(503, {"message": "本地引擎还没准备好。"})
                return
            qs = parse_qs(split_req.query)
            raw_name = unquote((qs.get("filename") or ["参考素材"])[0])
            try:
                size = int(self.headers.get("Content-Length", "0"))
            except ValueError:
                self.json_reply(400, {"message": "上传大小无效。"})
                return
            if not 0 < size <= MAX_REFERENCE_VIDEO_BYTES:
                self.json_reply(413, {"message": "文件不能为空，且单个参考视频最大 200 MB（音频最大 50 MB）。"})
                return
            UPLOADS.mkdir(exist_ok=True)
            temp_path = UPLOADS / f".refmedia_{uuid.uuid4().hex}.tmp"
            try:
                remaining = size
                with temp_path.open("wb") as out:
                    while remaining > 0:
                        chunk = self.rfile.read(min(1024 * 1024, remaining))
                        if not chunk:
                            break
                        out.write(chunk)
                        remaining -= len(chunk)
                if remaining > 0:
                    temp_path.unlink(missing_ok=True)
                    self.json_reply(400, {"message": "文件上传未完整接收，请重试。"})
                    return
                status, value = upload_reference_media(temp_path, raw_name)
                self.json_reply(status, value)
            except OSError:
                temp_path.unlink(missing_ok=True)
                self.json_reply(500, {"message": "保存上传文件失败，请检查磁盘空间。"})
            return
        if split_req.path == "/api/upscale-upload":
            if origin != expected_origin:
                self.json_reply(403, {"message": "请从 Lumina 页面上传。"})
                return
            if engine_status()["state"] != "ready":
                self.json_reply(503, {"message": "高清放大引擎还没准备好。"})
                return
            qs = parse_qs(split_req.query)
            method = (qs.get("method") or [None])[0]
            raw_name = unquote((qs.get("filename") or ["本地文件"])[0])
            try:
                size = int(self.headers.get("Content-Length", "0"))
            except ValueError:
                self.json_reply(400, {"message": "上传大小无效。"})
                return
            if not 0 < size <= MAX_UPSCALE_UPLOAD_BYTES:
                self.json_reply(413, {"message": "文件不能为空，且单个文件最大支持 2 GB。"})
                return
            UPLOADS.mkdir(exist_ok=True)
            temp_path = UPLOADS / f".upload_{uuid.uuid4().hex}.tmp"
            try:
                remaining = size
                with temp_path.open("wb") as out:
                    while remaining > 0:
                        chunk = self.rfile.read(min(1024 * 1024, remaining))
                        if not chunk:
                            break
                        out.write(chunk)
                        remaining -= len(chunk)
                if remaining > 0:
                    temp_path.unlink(missing_ok=True)
                    self.json_reply(400, {"message": "文件上传未完整接收，请重试。"})
                    return
                status, value = submit_upscale_upload(temp_path, raw_name, method)
                self.json_reply(status, value)
            except OSError:
                temp_path.unlink(missing_ok=True)
                self.json_reply(500, {"message": "保存上传文件失败，请检查磁盘空间。"})
            return
        if self.path == "/api/frames/refine":
            if origin != expected_origin:
                self.json_reply(403, {"message": "请从 Lumina 页面操作。"})
                return
            if self.headers.get_content_type() != "application/json":
                self.json_reply(415, {"message": "上传格式无效。"})
                return
            if engine_status()["state"] != "ready":
                self.json_reply(503, {"message": "高清精修引擎还没准备好。"})
                return
            try:
                size = int(self.headers.get("Content-Length", "0"))
                if not 0 < size <= MAX_REQUEST_BYTES:
                    self.json_reply(413, {"message": "截取画面体积过大。"})
                    return
                status, value = submit_frame_refine(json.loads(self.rfile.read(size)))
                self.json_reply(status, value)
            except (UnicodeError, ValueError) as error:
                self.json_reply(400, {"message": str(error)})
            except (URLError, TimeoutError):
                self.json_reply(503, {"message": "生成引擎响应超时，请稍后再试。"})
            return
        if self.path != "/api/generate":
            self.json_reply(404, {"message": "地址不存在。"})
            return
        if origin is not None and origin != expected_origin:
            self.json_reply(403, {"message": "请从 Lumina 页面提交。"})
            return
        if self.headers.get_content_type() != "application/json":
            self.json_reply(415, {"message": "上传格式无效。"})
            return
        if engine_status()["state"] != "ready":
            self.json_reply(503, {"message": "生成引擎还没准备好。"})
            return
        try:
            size = int(self.headers.get("Content-Length", "0"))
            if not 0 < size <= MAX_REQUEST_BYTES:
                self.json_reply(413, {"message": "图片太大，请使用小于 15 MB 的图片。"})
                return
            status, value = submit(json.loads(self.rfile.read(size)))
            self.json_reply(status, value)
        except (UnicodeError, ValueError) as error:
            self.json_reply(400, {"message": str(error)})
        except (URLError, TimeoutError):
            self.json_reply(503, {"message": "生成引擎响应超时，请查看当前任务后再试。"})

    def serve_video(self, path, content_type="video/mp4"):
        if not path.is_file():
            self.json_reply(404, {"message": "媒体文件不存在。"})
            return
        size = path.stat().st_size
        start, end = 0, size - 1
        requested = self.headers.get("Range")
        if requested:
            match = re.fullmatch(r"bytes=(\d+)-(\d*)", requested)
            if not match or int(match[1]) >= size or (match[2] and int(match[2]) < int(match[1])):
                self.send_response(416)
                self.send_header("Content-Range", f"bytes */{size}")
                self.end_headers()
                return
            start = int(match[1])
            end = min(int(match[2]), end) if match[2] else end
        self.send_response(206 if requested else 200)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(end - start + 1))
        self.send_header("Accept-Ranges", "bytes")
        if requested:
            self.send_header("Content-Range", f"bytes {start}-{end}/{size}")
        self.end_headers()
        with path.open("rb") as video:
            video.seek(start)
            remaining = end - start + 1
            try:
                if requested:
                    while remaining and (chunk := video.read(min(1024 * 1024, remaining))):
                        self.wfile.write(chunk)
                        remaining -= len(chunk)
                else:
                    shutil.copyfileobj(video, self.wfile)
            except (BrokenPipeError, ConnectionResetError):
                pass


class AppHTTPServer(ThreadingHTTPServer):
    allow_reuse_address = os.name != "nt"

    def server_bind(self):
        if os.name == "nt":
            # Windows address reuse can let a second process take over a live listener.
            self.socket.setsockopt(socket.SOL_SOCKET, socket.SO_EXCLUSIVEADDRUSE, 1)
        super().server_bind()


def control_engine(action):
    global APP_SHUTDOWN, ENGINE_PAUSED
    with SUBMIT_LOCK:
        if APP_SHUTDOWN:
            return 409, {"message": "流光工坊正在关闭。"}
        if action != "start" and JOBS.active():
            return 409, {"message": "队列还有任务，请等待生成完成后再关闭或重启。"}
        ENGINE_PAUSED = action != "start"
        JOBS.pause(ENGINE_PAUSED)
        if action in ("restart", "exit"):
            APP_SHUTDOWN = action
            return 202, engine_status()
        return 200, engine_status()


def bind_local_server():
    deadline = time.monotonic() + 8
    while True:
        try:
            return AppHTTPServer(("127.0.0.1", APP_PORT), LocalHandler)
        except OSError as error:
            if error.errno != errno.EADDRINUSE and getattr(error, "winerror", None) not in (10048, 10013):
                raise
            try:
                with LOCAL_HTTP.open(APP_URL + "/api/status", timeout=3) as response:
                    if "app_instance" not in json.load(response):
                        raise RuntimeError("Local application port is used by another program.")
            except (URLError, TimeoutError):
                if "--restart" not in sys.argv or time.monotonic() >= deadline:
                    raise
                time.sleep(0.25)
                continue
            if "--open" in sys.argv:
                webbrowser.open(APP_URL)
            return None


def main():
    global JOBS
    DATA.mkdir(exist_ok=True)
    UPLOADS.mkdir(exist_ok=True)
    RECORDS.mkdir(exist_ok=True)
    OUTPUTS.mkdir(exist_ok=True)

    server = bind_local_server()
    if server is None:
        return

    with server, (DATA / "app.log").open("a", encoding="utf-8", buffering=1) as app_log:
        original_stderr = sys.stderr
        sys.stderr = app_log
        logging.basicConfig(stream=app_log, level=logging.INFO)
        JOBS = JobQueue(DATA / "queue.json", execute_entry, archive_entry,
                        lambda entry: (OUTPUTS / entry["output"]).is_file())
        if "--open" in sys.argv:
            threading.Thread(target=webbrowser.open, args=(APP_URL,), daemon=True).start()
        try:
            server.serve_forever()
        finally:
            sys.stderr = original_stderr

    if APP_SHUTDOWN == "restart":
        args = [arg for arg in sys.argv if arg not in ("--open", "--restart")]
        flags = subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0
        subprocess.Popen([sys.executable, *args, "--restart"], creationflags=flags)


if __name__ == "__main__":
    main()
