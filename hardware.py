"""Local-only hardware summary and per-process Tela memory policy."""
import ctypes
from functools import cache
import os
from pathlib import Path
import re
import shutil
import subprocess


def _gpu():
    try:
        output = subprocess.check_output(
            ["nvidia-smi", "--query-gpu=name,driver_version,memory.total", "--format=csv,noheader,nounits"],
            stderr=subprocess.DEVNULL, timeout=2, encoding="utf-8", errors="replace",
            creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
        )
        # CUDA device ordering can differ from nvidia-smi. Never sum multiple cards.
        rows = [line.rsplit(",", 2) for line in output.splitlines() if line.strip()]
        name, driver, memory = min(rows, key=lambda row: int(row[-1]))
        if name.strip() and int(memory) > 0:
            return name.strip(), driver.strip(), int(memory)
    except (OSError, subprocess.SubprocessError, ValueError):
        pass
    return None, None, None


def _budgets(total_mib):
    if total_mib is None:
        return "5gb", "3gb"
    # Allow for driver reservations (the 8 GiB reference card reports 8188 MiB).
    gib = (total_mib + 256) // 1024
    if gib < 6:
        return "auto", "auto"
    render = gib - (3 if gib <= 8 else 4)
    return f"{render}gb", f"{max(3, render - 2)}gb"


@cache
def gpu_profile():
    name, driver, total = _gpu()
    render, upscale = _budgets(total)
    source = "detected" if total else "fallback"
    manual = os.environ.get("LUMINA_VRAM_BUDGET")
    if manual is not None:
        render = manual.lower()
        if not re.fullmatch(r"auto|[1-9][0-9]*[gm]i?b", render):
            raise ValueError("LUMINA_VRAM_BUDGET must be auto or a positive size such as 5gb.")
        render = render.replace("ib", "b")
        source = "manual"
    return dict(gpu_name=name, driver_version=driver, vram_total_mib=total,
                vram_budget=render, upscale_vram_budget=upscale, budget_source=source)


@cache
def _ram_mib():
    if os.name == "nt":
        kib = ctypes.c_ulonglong()
        if ctypes.windll.kernel32.GetPhysicallyInstalledSystemMemory(ctypes.byref(kib)):
            return kib.value // 1024
    return None


def hardware_info():
    try:
        free = shutil.disk_usage(Path(__file__).resolve().parent).free // (1024 * 1024)
    except OSError:
        free = None
    return {**gpu_profile(), "ram_total_mib": _ram_mib(), "disk_free_mib": free}
