# Lumina H3

[简体中文](README.md) · **v1.0.0-rc.1** · Windows x64 · [33-second studio tour](docs/media/demo.mp4) · [Licenses](#licenses)

Create images and videos on a local NVIDIA workstation. Set first and last frames, combine references, extend a clip, replace its audio or upscale it. The library shows queue progress, supports cancellation and restores prompts, settings and source material. The interface is in Simplified Chinese.

![Studio with a first frame and a 30-second shot](docs/media/studio.png)

The package contains the browser UI and the Python service. Install [Tela](https://github.com/sfumato-ai/tela/tree/v0.5.25) and the required weights separately through setup. The screenshots and silent walkthrough use original sample artwork to demonstrate the interface.

## Quick start

1. Extract the complete ZIP to a new writable folder. Double-click **`setup.cmd`**. Press Enter for the full setup or choose `2` for UI only. The first installation requires internet access. Setup uses an existing 64-bit Python 3.13 or downloads one into the project, creates `.venv` and installs the pinned Python dependencies.
2. For generation, prepare a compatible NVIDIA GPU and driver. Check the [license conditions](#licenses) for your location and intended use before agreeing to any downloads. Setup checks for FFmpeg and FFprobe and fetches missing tools and Tela v0.5.25 as needed. Tool archives are checked against pinned SHA-256 values. Setup leaves the system PATH unchanged.
3. In the model menu choose `1` for an existing model directory, `2` to download groups, or `0` to skip. Try `short` first, or `short audio` for sound. The optional desktop shortcut leaves any existing shortcut of the same name intact.
4. Open **`launch.cmd`**. The [studio](http://127.0.0.1:8191/) opens in your browser. The engine menu at the top right shows hardware, storage, memory budgets and the app version. Generation stays disabled in a UI-only installation.
5. Try 视频 → 文生视频 (text to video), select 5 seconds, 低显存 (low VRAM) and 静音 (mute). Enter `A red balloon rises above a grassy hill in a continuous tracking shot.` and click 生成. Follow progress in the [library](http://127.0.0.1:8191/records). Use 退出工坊 in the engine menu to quit.

For upgrades, quit the old instance, back up `data/` and `outputs/`, extract to a fresh folder and reference the existing models. Keep the previous installation for rollback. Avoid sharing a working directory or using the same GPU concurrently.

## Model manager

Double-click **`models.cmd`** or run commands in PowerShell. The [manifest](models.json) lists pinned upstream URLs, sizes and destination paths. File hashes are in [models.sha256](models.sha256).

| Group | Function | Standalone size |
|---|---|---:|
| `short` | DWD4 video, frame conditioning and extension | 37.90 GiB |
| `long` | Ref2VA + Pika, multimodal references and long takes | 29.12 GiB |
| `audio` | Adds sound to video groups. Dubbing needs `long audio` | 0.56 GiB |
| `image` | Image creation and editing | 25.78 GiB |
| `x2` / `x4` | RelayVSR upscaling | 4.93 GiB each |
| `all` | All 13 files, shared components counted once | 73.17 GiB |

```powershell
.\models.cmd --download short audio
.\models.cmd --check --groups short audio
.\models.cmd --verify --groups short audio
```

The downloader checks available space, resumes partial transfers and verifies SHA-256 before enabling a file. Run the same command again after an interruption. Move mismatched files aside manually. Allow additional space for the engine, cache, working files and outputs. Use `--check` for sizes or `--verify` for full hashes. Omitting `--groups` checks all 13 files.

Use `.\models.cmd --use "D:\Models\H3"` for an existing model root with the subdirectories listed in the manifest. Restart after changing directories. External weights use Tela's read-only lookup. Downloads go only to the built-in `engine/tela/models/` folder. Run `.\models.cmd --local` to switch back. The `LUMINA_MODELS` environment variable overrides both the saved `data/models-path.txt` setting and the built-in path.

## Video and memory

- **2–15 seconds** use DWD4 for text and frame inputs. Multimodal references use six-step Pika. The UI accepts up to nine images, three videos and four audio clips.
- **16–120 seconds** use automatic Ref2VA + Pika windowing at 24 fps. Follow the suggested paragraph count for automatic prompt distribution. Separate complete window prompts with `||` for manual control. Recheck the window count when changing resolution.
- Dialogue balancing acts on generated audio with `<d>…</d>` dialogue tags. Speaker identity can drift. Check transitions, repeated lines and the end of dubbed audio, which Tela may round down to a supported frame length.

![Library with eight example illustrations](docs/media/library.png)

| GPU | Rendering | Video upscaling | RC validation |
|---|---:|---:|---|
| RTX 4060 8 GB | 5gb | 3gb | Physical device, CUDA kernel and component detection passed |
| RTX 4090 24 GB | 20gb | 18gb | Simulated budget only |
| RTX 5090 32 GB | 28gb | 26gb | Simulated budget only |

The budget uses the smallest detected GPU capacity. It does not reserve VRAM. Detection failure falls back to 5gb / 3gb. Below 6 GiB, Tela decides the budget. High resolution, many references or long durations can exhaust memory.

**Historical single-run measurements** on an RTX 4060 with 32 GB RAM follow. RC inference performance requires a separate run.

| Previous workload | Elapsed | Peak reported by Tela |
|---|---:|---:|
| v0.5.20 image edit, 512×512, one reference | 25.14 s | 4548 MiB |
| v0.5.20 DWD4, 608×352, 2 s with audio | 45.45 s | 4575 MiB |
| v0.5.20 Pika, 608×352, seven references, 2 s with audio | 38.44 s | 4659 MiB |
| Earlier long take, 800×448, 60 s | ≈19.4 min | — |
| v0.5.25 long take, 800×448, 120 s | ≈39 min | — |

Quit any running instance before changing the port or setting a manual render budget such as `12gb`. Use `auto` to delegate the render budget to Tela. Video upscaling keeps its own budget.

```powershell
$env:LUMINA_PORT = '8192'
$env:LUMINA_VRAM_BUDGET = 'auto'
.\launch.cmd
```

## Data and troubleshooting

The app binds to `127.0.0.1` for one local user. Keep the port private. Prompts, uploads, queue state, records and logs are in `data/`. Exports are in `outputs/`. Browser preferences are stored locally. Rendering runs offline. Optional English translation sends the selected text to [MyMemory](https://mymemory.translated.net/) after confirmation. Review prompts, metadata and logs before sharing files.

Check the [status endpoint](http://127.0.0.1:8191/api/status) and the engine menu, then look at `data/app.log`, `data/tela.log` or `data/upscale.log`. Ready means that components exist for at least one operation. Adjust local URLs for a custom port. Setup also accepts `-TelaSource` pointing to an existing Tela v0.5.25 directory with `bin/tela.exe`, `assets` and the license.

## Verification

```powershell
.\setup.cmd -UiOnly -NonInteractive -NoShortcut
.\.venv\Scripts\python.exe -m pip check
.\.venv\Scripts\python.exe -m unittest -v
```

Offline tests exercise setup, cancellation, window plans for every duration from 2 to 120 seconds, model verification, download recovery, GPU budgets and archiving. Media tests use synthetic input and real FFmpeg processing. They skip when FFmpeg or FFprobe is missing.

With the engine, all models and an idle GPU, run `.\.venv\Scripts\python.exe gpu_check.py --run` to generate real media. It checks one image, an eight-second video with sound, a reference video, extension, dubbing, 2× upscaling and a 16-second long take. Outputs, logs and `results.json` are saved under a new `outputs/gpu-check-*/` folder. Review the images and listen to the clips separately.

## Licenses

The original Lumina frontend and backend are licensed under [Apache-2.0](LICENSE). External programs and weights are separate downloads under their respective terms. See [NOTICE](NOTICE).

- [Tela v0.5.25](https://github.com/sfumato-ai/tela/blob/v0.5.25/LICENSE) uses Business Source License 1.1. Check eligibility, financial thresholds and hosting restrictions for production use.
- The community licenses for [MiniMax H3](https://huggingface.co/MiniMaxAI/MiniMax-H3/blob/main/LICENSE) and [MiniMax-H3-Image](https://huggingface.co/MiniMaxAI/MiniMax-H3-Image/blob/main/LICENSE) exclude the EU, UK, Republic of Korea and United States. Separate authorization may apply. Review commercial use, service, labeling, acceptable-use and user protection requirements before deployment.
- Check the upstream terms for [quantized models](https://huggingface.co/sfumato-ai/MiniMax-H3-INT4), [DWD](https://huggingface.co/Lakonik/pi-H3), [Pika](https://huggingface.co/Comfy-Org/MiniMax-H3) and [RelayVSR](https://huggingface.co/Comfy-Org/RelayVSR).
