# Lumina H3

**[Download ZIP for Windows](https://github.com/kejilion/Lumina-H3/archive/refs/heads/main.zip)** · [Installation](#installation) · [AI director](#ai-director) · [Production checklist](#production-checklist) · [33-second tour](docs/media/demo.mp4) · [简体中文](README.md)

**Turn a story into a shootable scene.** Connect the built-in [AI director](#ai-director) to a chat model of your choice to draft a script, plan shots and write H3 prompts. Review each shot before rendering video and sound locally. You can also write prompts yourself without a chat API.

**Rust backend · Windows x64**　Create and edit images, make 2–120 second videos, set first and last frames, combine references, extend shots, replace audio and upscale results. The library tracks progress, cancels jobs and restores inputs and settings. The interface is in Simplified Chinese.

![Studio with a first frame and a 30-second shot](docs/media/studio.png)

The studio and library screenshots and silent tour use original sample artwork.

## Installation

**Double-click the setup wizard and choose your models.** The ZIP includes the UI, Rust source and setup scripts. Setup builds `lumina.exe` locally with an existing Cargo installation or a private toolchain under `engine/rust/`. Allow several minutes and an internet connection for the first build. After setup, use the desktop shortcut or `launch.cmd`.

The local server, director, render queue and library run in Rust. The director uses Windows curl to reach the provider you choose. The standalone model manager uses Python 3.13, provisioned automatically when you open its menu. The UI-only installation does not require Python.

| Goal | Requirements | Choices |
|---|---|---|
| Explore the UI or plan a scene | 64-bit Windows. AI planning needs a compatible chat service. No local GPU or H3 weights required. Image and video rendering disabled | Choose `2` on the first screen |
| Make a short clip with sound | NVIDIA GPU and driver compatible with [Tela](https://github.com/sfumato-ai/tela/releases/tag/v0.5.26). About 38.47 GiB for weights | Choose `1` on the first screen, then download `short audio` |
| Reuse existing weights | Same hardware. Locate the parent folder of `diffusion_models`, `vae` and related folders | Choose `1` on the first screen, then `1` in the model menu and enter the path |

See [GPU budgets and past timings](#video-and-memory). Leave extra space for the engine, cache, temporary files and exports. All groups together use 73.17 GiB. Check the [license conditions](#licenses) before downloading.

### From download to launch

1. Click **Download ZIP for Windows** above or **Code → Download ZIP** on GitHub. Right-click the ZIP, select **Extract All**, then open the extracted folder containing `setup.cmd`. If Windows hides file extensions, the scripts appear as `setup`, `models` and `launch`.
2. Double-click **`setup.cmd`**. Choose `1` or press Enter for full setup. The installer compiles the Rust service and sets up FFmpeg and Tela. For UI only, choose `2` and skip to step 5.
3. At **Agree to Tela terms and download?**, type `y` and press Enter if you have reviewed and accept the terms. **Pressing Enter alone switches to UI only.**
4. In the **model menu**, choose `2` and enter `short audio` with a space. If authorized and in agreement with the model terms, type the full word **`YES`**. Wait for downloads and verification. Choose `1` to point to existing models or `0` to skip.
5. Press Enter to create the optional desktop shortcut. Once setup finishes, double-click **Lumina H3** or **`launch.cmd`**. If the browser does not open, visit the [studio](http://127.0.0.1:8191/). To quit, choose 退出工坊 in the engine menu at the top right.

> “Setup complete” can mean that only the UI is installed. 本地引擎就绪 means at least one feature has its components. Try the clip below to check both video and sound.

### Your first clip with sound

Choose **视频 (video) → 文生视频 (text to video) → 8 秒 (8 seconds) → 低显存 (low VRAM) → 带声音 (sound on)**. The default 首帧 mode needs an image. Switch to text to video before pasting this entire block. Click 生成 (generate).

```text
integrated_multimodal_description:
[Shot 1] One continuous medium shot in a small noodle shop at night. A woman in a blue apron reaches toward the light switch with her right hand. Two soft knocks come from the door on her left. Her hand stops just short of the switch. She turns toward the door, smiles and (S1) says gently in a warm, low voice, <d>[English] Come in. The pot is still hot.</d> She lowers her hand. The light stays on.

overall_soundscape:
Quiet rain outside and the steady simmer of a pot. Keep the voice close and clear.

non_diegetic_music:
N/A
```

Open [作品库 (library)](http://127.0.0.1:8191/records) to follow progress. Click the finished clip, listen for the knocks and spoken line, then click 下载 MP4 (download MP4). You can also use 打开输出目录 in the library to open the output folder. The prompt describes the intended result. Review the actual take.

<details>
<summary>Can't connect, generate or hear sound?</summary>

| Symptom | What to do |
|---|---|
| Browser won't connect | Run `setup.cmd` and check that the build succeeded. Downloads need access to the Rust distribution site, crates.io, GitHub, Hugging Face and, for the model manager without an existing Python 3.13 installation, NuGet |
| 待配置引擎与模型 (setup required) | Rerun full setup if you chose UI only. With Tela already installed, open `models.cmd`, choose `1` to reuse weights or `2` to download, then restart Lumina |
| Generate is disabled | Without an input image, switch to 文生视频. The first example needs `short audio`. Multimodal references and videos from 16 seconds onward need `long` |
| Only 静音 (mute) is available | Add `audio` through `models.cmd` and restart. If using an external directory, check for the audio VAE there |
| Download interrupted | Select the same groups again to resume. If a file fails verification, follow the instructions to move it aside. See [Model manager](#model-manager) |

</details>

## AI director

Open **AI 导演** in the top navigation. The UI-only installation is enough to write and revise a script with a compatible chat service. Lumina includes H3 directing guidelines for staging, continuity, pacing, dialogue and sound. You supply the language model.

![AI director with an example shot plan and H3 prompt](docs/media/director.png)

The screenshot shows sample output from a simulated Chat Completions service.

### Connect a model and plan a scene

1. In **大模型设置** (model settings), enter your provider's **Base URL**, exact **model ID** and **API Key**. Choose a model that supports OpenAI-compatible Chat Completions and can return JSON. Include the provider's version path, such as `/v1`. Lumina appends `/chat/completions` unless already present. Remote services require HTTPS and a key. A service on this computer can use HTTP and an empty key if it accepts unauthenticated requests.
2. Click **填入示例** for the noodle shop scene or paste your own brief or script (up to 12,000 characters). Choose **自动拆分镜头** for a target of 2–600 seconds across up to 12 shots, or **一镜到底** for one continuous 2–120 second take. Choose the aspect ratio and sound setting.
3. Click **生成剧本与分镜** (generate script and shots). Check the destination and model before confirming. Each confirmed run can incur an API charge, including revisions.

**What leaves your computer?** After confirmation, Lumina's local server sends the brief, shot settings, built-in rules and output instructions to the selected service. It uses your key for authentication. The library and uploaded media stay local. Only share text the provider may process. The optional remember setting saves the URL and model ID in this browser. The key lasts only for the current page. Changing the URL clears the key. **清除接口设置** clears the connection settings.

### Review, export and render

1. Under **剧本与衔接**, edit the script and review continuity notes and viewing checks. The script and shot notes are requested in Chinese. H3 visual descriptions are in English and dialogue keeps its original language. To replan, move the revised script back to the brief and submit again.
2. Under **分镜与提示词**, compare the planned total with your target. Select a shot to review its action, camera and sound. Edit or copy its H3 prompt. Use **导出全稿 TXT** to save the draft and prompts before refreshing the page or replacing the plan.
3. Click **填入创作台** to transfer **one shot** to the studio in text-to-video mode. Check its duration, aspect ratio, dialogue preset and sound. Install `short` for 2–15 seconds or `long` for 16–120 seconds, plus `audio` for sound. Click **生成** yourself to queue the render. Repeat for each shot and edit the clips together separately.

If the model returns incomplete JSON, try a shorter scene or a model that handles structured output. Always check the actual clip for timing, prop continuity and voices.

<details>
<summary>Optional workflow with a separate chat tool</summary>

To plan without configuring an API in Lumina, send this brief to your preferred chat tool. Copy only the resulting H3 prompt into the studio.

```text
Plan an 8-second, 16:9 continuous shot with sound. A noodle shop owner reaches
for the light switch. Two quiet knocks make her pause and welcome one more guest.
Give me a separate H3 text-to-video prompt with one [Shot 1] and three fields
in order — integrated_multimodal_description, overall_soundscape, non_diegetic_music.
Mark the speaker (S1), put the line in <d>[English] …</d> and use N/A for no score.
```

The built-in director plans text-to-video shots. To use **multimodal references** manually, list assets in upload order, such as `<Picture 1>` for the actor and `<Picture 2>` for the shop. Ask your separate chat tool for six fields in order, `subject_definitions`, `summary`, `retention_analysis`, `detailed_description`, `overall_soundscape` and `non_diegetic_music`. Check reference numbers with `@` in the studio.

</details>

### Extend the scene to 30 seconds

With `long audio` installed, select 文生视频 (text to video), 30 秒, 对白短片 (dialogue preset) and 带声音 (sound on). At 800×448 the studio suggests **three action paragraphs**. Ask the director to keep a single `[Shot 1]` and separate these beats with blank lines.

| Beat | Picture and sound | Continuity |
|---|---|---|
| Close up shop | She turns the last chair upside down on a table. Follow her toward the switch. Rain continues | Blue apron, door on her left, light on |
| Change her mind | Two knocks as her right hand approaches the switch. She pauses, looks left and welcomes the guest | Hand lowers, switch untouched. Two knocks and one line only |
| Make room | She returns to the table, sets the chair upright and pulls it out. Hold on the empty seat | Same chair and lighting. Continue the action without replaying the reach |

Recheck the suggested paragraph count after changing duration or resolution. Automatic windowing distributes action and adds continuity cues. Watch for repeated movement, misplaced props and voice drift.

## Production checklist

| Stage | What to check |
|---|---|
| Script | Build the scene around a visible choice. Can a viewer follow the turning point without an explanation? |
| Cast and set | Save references for faces, wardrobe, props and locations. Track occupied hands, travel direction and light direction |
| Staging | Motivate each camera move with an action or glance. Compare takes for performance, pace and continuity. If a fault repeats, change the blocking or references |
| Sound | Give each speaker an ID. Write each line once. Check lip sync, cue counts, room tone and distance. Dialogue balancing affects the whole soundtrack and cannot lock a voice |
| Edit and review | Join adjacent shots early. Watch and listen at normal speed. Ask a fresh viewer what the character decided. Log problem timestamps, revise and replay the final export |
| Series and delivery | Check the destination's current format, duration, rights and submission requirements. Review subtitles, sound, labeling and delivery files against the finished cut |

**Example revision**　If the light goes out on the second knock, note the timestamp. Tell the director “Her right hand stops before it touches the switch. The room stays lit throughout.” Restore the original settings from the library and change just that action to compare results.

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

Extensions budget extra frames for the source tail (normally 39 frames, or 5 for short clips). Export skips this reconstructed section in both video and audio. This avoids replay and color flicker at the join and may increase rendering time.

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

For upgrades from the Python backend, finish the queue, quit the old instance, back up `data/` and `outputs/`, install in a new directory and point to your existing models. To migrate the library, copy both folders together before the first launch, taking care to preserve any new data. Keep the old folder for rollback. Avoid running two versions on the same GPU at once.

The app binds to `127.0.0.1` for one local user. Keep the port private. Render prompts, uploads, queue state, records and logs are in `data/`. Render exports are in `outputs/`. Browser preferences are stored locally. Rendering runs offline. The [AI director](#ai-director) sends text to your configured chat service after confirmation. Optional English translation sends the selected text to [MyMemory](https://mymemory.translated.net/) after confirmation. Review prompts, metadata and logs before sharing files.

Check the [status endpoint](http://127.0.0.1:8191/api/status) and the engine menu, then look at `data/app.log`, `data/tela.log` or `data/upscale.log`. Ready means that components exist for at least one operation. Adjust local URLs for a custom port. Setup also accepts `-TelaSource` pointing to an existing Tela v0.5.26 directory with `bin/tela.exe`, `assets` and the license.

## Verification

Use a Windows x64 Rust toolchain and Python 3.13 for development tests. The build has been tested with Rust 1.101.0 GNU.

```powershell
cargo build --release --locked --bins --examples
cargo test --locked
py -3.13 -m unittest -v
```

Offline tests exercise setup, cancellation, window plans for every duration from 2 to 120 seconds, model verification, download recovery, GPU budgets and archiving. Media tests use synthetic input and real FFmpeg processing. They skip when FFmpeg or FFprobe is missing.

With the engine, all models and an idle GPU, install the optional test dependencies with `py -3.13 -m pip install -r requirements.txt` and run `py -3.13 gpu_check.py --run` to generate real media. It checks one image, an eight-second video with sound, a reference video, extension, dubbing, 2× upscaling and a 16-second long take. Outputs, logs and `results.json` are saved under a new `outputs/gpu-check-*/` folder. Review the images and listen to the clips separately.

## Licenses

The original Lumina frontend and backend are licensed under [Apache-2.0](LICENSE). External programs and weights are separate downloads under their respective terms. See [NOTICE](NOTICE).

- [Tela v0.5.26](https://github.com/sfumato-ai/tela/blob/v0.5.26/LICENSE) uses Business Source License 1.1. Check eligibility, financial thresholds and hosting restrictions for production use.
- The community licenses for [MiniMax H3](https://huggingface.co/MiniMaxAI/MiniMax-H3/blob/main/LICENSE) and [MiniMax-H3-Image](https://huggingface.co/MiniMaxAI/MiniMax-H3-Image/blob/main/LICENSE) exclude the EU, UK, Republic of Korea and United States. Separate authorization may apply. Review commercial use, service, labeling, acceptable-use and user protection requirements before deployment.
- Check the upstream terms for [quantized models](https://huggingface.co/sfumato-ai/MiniMax-H3-INT4), [DWD](https://huggingface.co/Lakonik/pi-H3), [Pika](https://huggingface.co/Comfy-Org/MiniMax-H3) and [RelayVSR](https://huggingface.co/Comfy-Org/RelayVSR).
