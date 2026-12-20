"""Lumina model selection and resumable, verified downloads. Python standard library only."""
import argparse
import hashlib
import http.client
import json
import os
import re
import shutil
import sys
import tempfile
import time
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent
GROUPS = {
    "short": "短视频 DWD4（静音）",
    "long": "多模态与长镜头 Pika（静音）",
    "audio": "音频 VAE（为视频添加声音）",
    "image": "图片",
    "x2": "2× 超分",
    "x4": "4× 超分",
    "all": "全部",
}
GIB = 1024 ** 3


def model_root():
    configured = os.environ.get("LUMINA_MODELS")
    setting = ROOT / "data/models-path.txt"
    if not configured and setting.is_file():
        configured = setting.read_text("utf-8-sig").strip()
    if configured:
        return Path(configured).expanduser().resolve()
    return ROOT / "engine/tela/models"


def manifest():
    checksums = {}
    for line in (ROOT / "models.sha256").read_text("utf-8").splitlines():
        digest, name = line.split("  ")
        if not re.fullmatch("[a-f0-9]{64}", digest) or name in checksums:
            raise ValueError("models.sha256 内容无效。")
        checksums[name] = digest

    rows = json.loads((ROOT / "models.json").read_text("utf-8"))
    for item in rows:
        name = item["path"]
        if not (re.fullmatch(r"(diffusion_models|text_encoders|loras|vae)/[\w.-]+\.safetensors", name)
                and item["size"] > 0 and name in checksums
                and item["groups"] and set(item["groups"]) <= GROUPS.keys() - {"all"}
                and re.fullmatch(r"https://huggingface\.co/[\w-]+/[\w.-]+/resolve/[a-f0-9]{40}/"
                                 r"(?:\w+/)?" + re.escape(Path(name).name), item["url"])):
            raise ValueError(f"模型清单条目无效 {name}")
        item["sha256"] = checksums.pop(name)
    if checksums or not rows:
        raise ValueError("模型清单和 SHA-256 文件不匹配。")
    return rows


def selected(rows, groups):
    return [row for row in rows if "all" in groups or set(groups).intersection(row["groups"])]


def matches(path, item, verify):
    if not path.is_file() or path.stat().st_size != item["size"]:
        return False
    if not verify:
        return True
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest() == item["sha256"]


def inspect(root, items, verify=False):
    print("模型目录", root, "·", "完整 SHA-256 校验" if verify else "仅检查文件大小")
    good = 0
    for item in items:
        path = root / item["path"]
        ok = matches(path, item, verify)
        good += ok
        print("符合" if ok else "不符" if path.exists() else "缺少", item["path"], flush=True)
    print(f"符合 {good}/{len(items)} 项")
    return good


def set_source(value):
    setting = ROOT / "data/models-path.txt"
    if value is None:
        setting.unlink(missing_ok=True)
    else:
        path = Path(value.strip().strip('"')).expanduser().resolve(strict=True)
        if not path.is_dir() or not inspect(path, manifest()):
            raise ValueError("请选含 diffusion_models、vae 等子目录且至少有一个匹配文件的模型根目录。")
        setting.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.NamedTemporaryFile("w", encoding="utf-8", dir=setting.parent,
                                         delete_on_close=False) as out:
            out.write(str(path))
            out.close()
            Path(out.name).replace(setting)
    print("已更新目录。请重启工坊。")
    if os.environ.get("LUMINA_MODELS"):
        print("注意，当前 LUMINA_MODELS 环境变量优先于保存的路径。")


def transfer(item, partial, offset):
    size = item["size"]
    if offset == size:
        return
    headers = {"Accept-Encoding": "identity"}
    if offset:
        headers["Range"] = f"bytes={offset}-"
    req = urllib.request.Request(item["url"], headers=headers)
    with urllib.request.urlopen(req, timeout=60) as response:
        if not response.geturl().startswith("https://"):
            raise ValueError("下载地址须使用 HTTPS。")
        if offset or response.status == 206:
            if response.status != 206 or response.headers.get("Content-Range") != f"bytes {offset}-{size-1}/{size}":
                raise ValueError("服务器未返回请求的续传区间。保留临时文件，请稍后重试。")
        elif response.status != 200:
            raise ValueError(f"下载失败 HTTP {response.status}")
        length = response.headers.get("Content-Length")
        if length is not None and int(length) != size - offset:
            raise ValueError("响应长度与模型清单不匹配。")
        last_print = 0
        with partial.open("ab" if partial.exists() else "xb") as out:
            if out.tell() != offset or os.fstat(out.fileno()).st_nlink != 1:
                raise ValueError("临时文件已变化，请勿同时运行多个下载。")
            while block := response.read(1024 * 1024):
                if offset + len(block) > size:
                    raise ValueError("响应超过模型大小。")
                out.write(block)
                offset += len(block)
                now = time.monotonic()
                if now - last_print >= 2 or offset == size:
                    print(f"\r  {offset / size:6.2%}  {offset / GIB:.2f}/{size / GIB:.2f} GiB", end="", flush=True)
                    last_print = now
    print()
    if offset != size:
        raise ValueError("下载不完整。再次执行相同命令可续传。")


def download(items):
    base = ROOT / "engine/tela/models"
    if model_root() != base:
        raise ValueError("外部目录只读。下载前请用 --local 切回内置目录并取消 LUMINA_MODELS 覆盖。")
    pending = []
    needed = 0
    for item in items:
        path = base / item["path"]
        partial = path.with_suffix(".part")
        if path.resolve() != path or partial.resolve() != partial:
            raise ValueError(f"下载目标不能重定向到其他路径 {path}")
        if path.exists():
            if not matches(path, item, True):
                raise ValueError(f"已存在的模型不匹配，请手动移走后重试。未覆盖 {path}")
            print("校验通过，跳过", item["path"])
            continue
        offset = 0
        if partial.exists():
            offset = partial.stat().st_size
            if not partial.is_file() or partial.stat().st_nlink != 1 or offset > item["size"]:
                raise ValueError(f"临时文件异常，请检查 {partial}")
        pending.append((item, path, partial, offset))
        needed += item["size"] - offset
    free = shutil.disk_usage(ROOT).free
    print(f"待下载 {needed / GIB:.2f} GiB，当前可用 {free / GIB:.2f} GiB。")
    if free < needed:
        raise ValueError("磁盘空间不足，请减少所选组或改用已有模型目录。")
    for item, path, partial, offset in pending:
        path.parent.mkdir(parents=True, exist_ok=True)
        print("准备下载或续传", item["path"], flush=True)
        transfer(item, partial, offset)
        if not matches(partial, item, True):
            raise ValueError(f"SHA-256 校验未通过，未启用该模型。请移走 {partial} 后重试。")
        if os.name == "nt":
            partial.rename(path)  # On Windows an existing destination is never replaced.
        else:
            os.link(partial, path)
            partial.unlink()
        print("校验通过", item["path"])


def consent():
    print("请先阅读 README.md 和 NOTICE 中所选模型的许可、地域及用途限制。")
    return input("若确认已取得适用授权并同意相关条款，请输入 YES，其他输入取消 > ").strip().upper() == "YES"


def main(argv=None):
    parser = argparse.ArgumentParser(description="Lumina 模型管理器")
    actions = parser.add_mutually_exclusive_group()
    actions.add_argument("--check", action="store_true", help="只读检查名称和大小")
    actions.add_argument("--verify", action="store_true", help="完整校验 SHA-256")
    actions.add_argument("--use", metavar="DIR", help="只读引用已有模型目录")
    actions.add_argument("--local", action="store_true", help="切回内置模型目录")
    actions.add_argument("--download", nargs="+", choices=GROUPS, help="下载所选模型组到内置目录")
    parser.add_argument("--groups", nargs="+", choices=GROUPS, help="指定 --check 或 --verify 的模型组")
    parser.add_argument("--accept-licenses", action="store_true", help="确认已有授权并接受对应模型的条款")
    args = parser.parse_args(argv)
    check = args.check or args.verify
    if (args.groups and not check) or (args.accept_licenses and not (args.use or args.download)):
        parser.error("请搭配相符的操作参数。")
    if check:
        files = selected(manifest(), args.groups or ["all"])
        return int(inspect(model_root(), files, args.verify) != len(files))
    if not (args.local or args.download or args.use):
        print("当前模型目录", model_root())
        print("1  引用已有模型（只读）\n2  选择模型下载\n3  快速检查\n4  完整校验\n5  切回内置目录\n0  跳过")
        choice = input("选择操作，回车跳过 > ").strip()
        if choice in ("", "0"):
            return 0
        if choice == "1":
            args.use = input("输入模型根目录 > ").strip()
            if not args.use:
                return 0
        elif choice == "2":
            rows = manifest()
            for key, label in GROUPS.items():
                size = sum(row["size"] for row in selected(rows, [key]))
                print(f"  {key:<6} {size / GIB:6.2f} GiB  {label}")
            args.download = input("输入组名，空格分隔，例如 short audio，回车取消 > ").split()
            if not args.download:
                return 0
            if not set(args.download) <= GROUPS.keys():
                raise ValueError("模型组名无效。")
        elif choice in ("3", "4"):
            return main(["--check" if choice == "3" else "--verify"])
        elif choice == "5":
            args.local = True
        else:
            raise ValueError("操作无效。")
    if args.local:
        set_source(None)
    elif not args.accept_licenses and not consent():
        print("已取消。")
        return 1
    elif args.use:
        set_source(args.use)
    else:
        download(selected(manifest(), args.download))
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (EOFError, KeyboardInterrupt):
        sys.exit("已中止。再次执行相同下载命令可续传。")
    except (ValueError, OSError, http.client.HTTPException) as error:
        sys.exit(f"模型管理失败，{error}")
