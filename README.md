# Lumina H3 · 流光工坊

[English](README.en.md) · **v1.0.0-rc.1** · Windows x64 · [33 秒界面演示](docs/media/demo.mp4) · [许可与使用范围](#许可与使用范围)

在浏览器里编排本机的图片和视频任务。创作台支持文生视频、首尾帧、多模态参考、文生图、图生图、续写、重配音和高清放大。作品库显示排队与生成进度，支持取消任务、检索记录和恢复参数。

![创作台中设置 30 秒长镜头](docs/media/studio.png)

本仓库包含单页前端和 Python 服务。计算由另行安装的 [Tela](https://github.com/sfumato-ai/tela/tree/v0.5.25) 和对应模型执行。截图和无声演示使用自绘示例素材，仅展示软件操作。

## 首次安装

1. 将完整 ZIP 解压到可写的新目录。双击 **`setup.cmd`**，按回车选择完整安装，或输入 `2` 只体验界面。首次安装需要联网。安装器优先使用本机 Python 3.13 x64，也可在项目内下载 Python，创建 `.venv` 并安装依赖。
2. 完整安装需要适配的 NVIDIA 显卡和驱动。先查阅下方[许可与使用范围](#许可与使用范围)，确认适用后再接受相应条款。安装器会检查 FFmpeg 和 FFprobe，按需获取 FFmpeg 及 Tela v0.5.25，校验下载包。下载的工具保存在项目内，不改系统 PATH。
3. 模型菜单选 `1` 引用已有模型根目录，或选 `2` 输入组名。建议首次选 `short`，需要声音就选 `short audio`。可用 `0` 跳过，稍后双击 **`models.cmd`** 继续。安装结束时可选择创建桌面快捷方式，已存在的同名快捷方式会保留。
4. 双击 **`launch.cmd`** 打开 [创作台](http://127.0.0.1:8191/)。右上角引擎菜单显示显卡、驱动、显存预算、内存、可用磁盘和版本，也可从这里退出。仅安装界面时，生成按钮保持禁用。
5. 先试“视频 → 文生视频 → 5 秒 → 低显存 → 静音”，输入 `A red balloon rises above a grassy hill in a continuous tracking shot.`，点击生成，到[作品库](http://127.0.0.1:8191/records)查看进度。确认正常后再增加时长、分辨率或参考素材。

更新时先退出旧版，备份 `data/` 和 `outputs/`，在新目录安装并引用原模型目录。两个版本不要共用队列或同时占用同一张显卡。保留旧目录可以随时切回。

## 模型管理

| 组名 | 用途 | 单独安装 |
|---|---|---:|
| `short` | DWD4 短视频、首尾帧和续写 | 37.90 GiB |
| `long` | Ref2VA + Pika 多模态参考、长镜头 | 29.12 GiB |
| `audio` | 给视频组增加音轨，重配音需 `long audio` | 0.56 GiB |
| `image` | 文生图和图生图 | 25.78 GiB |
| `x2` / `x4` | RelayVSR 2× / 4× 超分 | 各 4.93 GiB |
| `all` | 全部 13 个文件，共用文件只下载一次 | 73.17 GiB |

请为引擎、缓存、临时文件和成片另留空间。下载时会先检查磁盘余量，断网后可重复同一命令续传。通过 SHA-256 校验后才启用新文件。如果已有文件不匹配，程序会提示手动移走并保留原件。

```powershell
.\models.cmd --download short audio
.\models.cmd --check --groups short audio
.\models.cmd --verify --groups short audio
```

`--check` 检查文件大小，`--verify` 逐个计算完整 SHA-256。省略 `--groups` 会检查全部 13 项。指定目录可运行 `.\models.cmd --use "D:\Models\H3"`，切回内置目录用 `.\models.cmd --local`。更改后重启工坊。环境变量 `LUMINA_MODELS` 优先于 `data/models-path.txt` 和默认路径。外部模型目录只读，下载仅写到内置目录。文件名、大小及固定版本链接见 [models.json](models.json)，哈希见 [models.sha256](models.sha256)。

<details>
<summary>手动安装路径和上游文件</summary>

以下路径相对于 `engine/tela/models/` 或所选模型根目录。请保留表中的文件名和子目录。

| 用途 | 文件与上游来源 | GiB |
|---|---|---:|
| 文图与视频共用 | [`text_encoders/qwen3vl_32b_minimax_h3_int4.safetensors`](https://huggingface.co/sfumato-ai/MiniMax-H3-INT4/blob/7b3aca37f1a8447cf60e64108a0e6ae12a5cec2b/text_encoders/qwen3vl_32b_minimax_h3_int4.safetensors) | 13.71 |
| DWD4 | [`diffusion_models/minimax_h3_fl2va_pruned_int8_convrot.safetensors`](https://huggingface.co/Comfy-Org/MiniMax-H3/blob/4b53a35191437de05370da548e59aeabe2a5a09a/diffusion_models/minimax_h3_fl2va_pruned_int8_convrot.safetensors) | 19.53 |
| DWD4 | [`loras/pi_h3_1_5_4step_dwd_adapter_int8_convrot.safetensors`](https://huggingface.co/Lakonik/pi-H3/blob/dc5e89e06d898f014f705e6b1108fa5b25f3b396/pi_h3_1_5_4step_dwd_adapter_int8_convrot.safetensors) | 2.04 |
| Pika | [`diffusion_models/minimax-h3-ref2va-int4.safetensors`](https://huggingface.co/sfumato-ai/MiniMax-H3-INT4/blob/7b3aca37f1a8447cf60e64108a0e6ae12a5cec2b/dit/minimax-h3-ref2va-int4.safetensors) | 10.97 |
| Pika | [`loras/pika_h3_flex_ref2va_v1_bf16.safetensors`](https://huggingface.co/Comfy-Org/MiniMax-H3/blob/4b53a35191437de05370da548e59aeabe2a5a09a/loras/pika_h3_flex_ref2va_v1_bf16.safetensors) | 1.82 |
| 视频共用 | [`vae/minimax_h3_video_vae_int8_convrot.safetensors`](https://huggingface.co/Comfy-Org/MiniMax-H3/blob/4b53a35191437de05370da548e59aeabe2a5a09a/vae/minimax_h3_video_vae_int8_convrot.safetensors) | 2.62 |
| 有声视频及配音 | [`vae/minimax_h3_audio_vae_fp32.safetensors`](https://huggingface.co/Comfy-Org/MiniMax-H3/blob/4b53a35191437de05370da548e59aeabe2a5a09a/vae/minimax_h3_audio_vae_fp32.safetensors) | 0.56 |
| 图片 | [`diffusion_models/minimax-h3-image-int4.safetensors`](https://huggingface.co/sfumato-ai/MiniMax-H3-INT4/blob/7b3aca37f1a8447cf60e64108a0e6ae12a5cec2b/dit/minimax-h3-image-int4.safetensors) | 10.98 |
| 图片 | [`vae/minimax_h3_image_vae_fp16.safetensors`](https://huggingface.co/Comfy-Org/MiniMax-H3-Image/blob/bacff39403ac8e4a4cb6e34d5a130455b3da3bf2/vae/minimax_h3_image_vae_fp16.safetensors) | 1.09 |
| 2× 超分 | [`diffusion_models/relayvsr_x2_lightx2v_int8_convrot.safetensors`](https://huggingface.co/Comfy-Org/RelayVSR/blob/202c35eb0a5bb64b7017d5a09ea9acea87b7a081/diffusion_models/relayvsr_x2_lightx2v_int8_convrot.safetensors) | 4.81 |
| 2× 超分 | [`vae/relayvsr_flash_vae_x2_fp32.safetensors`](https://huggingface.co/Comfy-Org/RelayVSR/blob/202c35eb0a5bb64b7017d5a09ea9acea87b7a081/vae/relayvsr_flash_vae_x2_fp32.safetensors) | 0.12 |
| 4× 超分 | [`diffusion_models/relayvsr_x4_int8_convrot.safetensors`](https://huggingface.co/Comfy-Org/RelayVSR/blob/202c35eb0a5bb64b7017d5a09ea9acea87b7a081/diffusion_models/relayvsr_x4_int8_convrot.safetensors) | 4.81 |
| 4× 超分 | [`vae/relayvsr_flash_vae_x4_fp32.safetensors`](https://huggingface.co/Comfy-Org/RelayVSR/blob/202c35eb0a5bb64b7017d5a09ea9acea87b7a081/vae/relayvsr_flash_vae_x4_fp32.safetensors) | 0.12 |

</details>

## 镜头与显存

| 场景 | 工作台行为 |
|---|---|
| 2–15 秒 | 文生视频和首尾帧使用 DWD4。多模态参考使用 Pika 6 步 |
| 16–120 秒 | 自动切到 Ref2VA + Pika，按画幅和总帧数分窗。可在高级参数下方勾选长镜头对白均衡，仍需回看接缝、复读和声线 |
| 手工分窗 | 用两个竖线 `\|\|` 分隔各窗的完整提示词。界面建议的动作段数针对自动分窗，手工模式按实际窗数填写。切换分辨率后重新核对 |
| 多模态参考 | 最多 9 张图片、3 段视频、4 段音频。低显存先用单个参考素材 |

默认视频输出为 24 fps。长镜头对白均衡只在有生成音轨且提示词包含 `<d>…</d>` 时生效。它用于调整响度，不能锁定人物声线。重配音的音轨可能按模型支持的帧数向下取整，请复听尾部。时长范围表示可提交的请求，画质、接缝、音画同步和可用内存都需要实测。

![作品库的八张示例图](docs/media/library.png)

### 显卡适配和性能参考

| 显卡 | 生成预算 | 视频超分预算 | 本版验证范围 |
|---|---:|---:|---|
| RTX 4060 8 GB | 5gb | 3gb | 实机识别、Tela CUDA 内核与组件检查通过 |
| RTX 4090 24 GB | 20gb | 18gb | 模拟容量通过，未做真机推理 |
| RTX 5090 32 GB | 28gb | 26gb | 模拟容量通过，未做真机推理 |

按显存容量选择预算，多卡以最小可见容量为准。预算不会预留显存。检测失败时使用 5gb / 3gb，小于 6 GiB 时交由引擎决定，均不保证模型可运行。下表是同一台 RTX 4060、32 GB 内存的**历史单次样本**，供估算工作量。候选版速度仍需单独复测。

| 历史用例 | 总耗时 | Tela 日志峰值 |
|---|---:|---:|
| v0.5.20 图生图，512×512，1 张参考 | 25.14 秒 | 4548 MiB |
| v0.5.20 DWD4，608×352，2 秒有声 | 45.45 秒 | 4575 MiB |
| v0.5.20 Pika，608×352，7 张参考，2 秒有声 | 38.44 秒 | 4659 MiB |
| 旧版长镜头，800×448，60 秒 | 约 19.4 分钟 | 未列 |
| v0.5.25 长镜头，800×448，120 秒 | 约 39 分钟 | 未列 |

如需让 Tela 自行设置生成预算，或更换端口，请先退出当前实例，再在同一 PowerShell 窗口执行以下命令。

```powershell
$env:LUMINA_VRAM_BUDGET = 'auto'
$env:LUMINA_PORT = '8192'
.\launch.cmd
```

显存预算也可填写 `5gb`、`12gb` 等合法值。修改预算会改变资源调度，长镜头分窗上限保持不变。查看 [Tela 命令行说明](https://github.com/sfumato-ai/tela/blob/v0.5.25/docs/cli.md) 了解支持的取值。

## 数据与网络

服务仅绑定 `127.0.0.1`，没有多用户登录和权限隔离。请勿把端口转发到公网。任务队列、导入素材、提示词、归档与日志保存在 `data/`，导出文件在 `outputs/`。浏览器会保存界面偏好。不要让两个进程同时使用同一个项目目录。

生成过程调用本机引擎。点击“译成英文”并同意后，浏览器会将待译文本发给 [MyMemory](https://mymemory.translated.net/)，不适合保密内容。发布样片或排查问题前检查导出文件元数据、截图与日志，避免带出提示词、身份信息和私人素材。示例、上传的参考素材和生成内容需自行确认权利与标识要求。

## 开发和验证

`index.html` 包含界面、样式和交互，`server.py` 提供本地接口，`job_queue.py` 负责串行队列，`long_shot.py` 规划长镜头，`render_runtime.py` 和 `native_upscale.py` 调用引擎。

```powershell
.\setup.cmd -UiOnly -NonInteractive -NoShortcut
.\.venv\Scripts\python.exe -m pip check
.\.venv\Scripts\python.exe -m unittest -v
```

离线测试覆盖初始化、取消、2–120 秒逐秒分窗、模型校验与断点续传、显存预算和归档。安装 FFmpeg 与 FFprobe 后还会用合成图像和声音测试实际转码，缺失工具时媒体测试跳过。用于开发的 `-TelaSource` 参数接受已有的 Tela v0.5.25 目录，目录内需有 `bin/tela.exe`、`assets` 和许可文件。

**真机验证**需先安装完整引擎和模型，确认 GPU 空闲，再执行 `.\.venv\Scripts\python.exe gpu_check.py --run`。它会实际运行图片、8 秒有声短片、参考视频、续写、配音、2× 放大和 16 秒长镜头，检查尺寸、帧数和音轨。结果写入独立的 `outputs/gpu-check-*/results.json`，另存本次素材、日志和样片。媒体规格通过后仍需看片试听。

排查时先看[状态页](http://127.0.0.1:8191/api/status)和右上角引擎菜单，再检查 `data/app.log`、`data/tela.log` 或 `data/upscale.log`。就绪只表示至少一项功能的组件齐备。下载中断请重试，校验不符请核对模型版本。调整了端口时同步替换上述本地链接。

## 许可与使用范围

Lumina 自有前后端源码按 [Apache-2.0](LICENSE) 提供。第三方引擎、权重、FFmpeg 和 Python 依赖分别由各自许可约束。仓库不包含这些第三方程序和模型。归属说明见 [NOTICE](NOTICE)。

- [Tela v0.5.25](https://github.com/sfumato-ai/tela/blob/v0.5.25/LICENSE) 使用 Business Source License 1.1。生产使用需核对适用主体、财务门槛和托管限制。
- [MiniMax H3](https://huggingface.co/MiniMaxAI/MiniMax-H3/blob/main/LICENSE) 与 [MiniMax-H3-Image](https://huggingface.co/MiniMaxAI/MiniMax-H3-Image/blob/main/LICENSE) 分别适用社区许可。其许可地域排除欧盟、英国、韩国和美国，另获授权的情形依授权办理。还需核查商用、托管、生成标识、可接受用途及用户保护等条款。提供生成产品或服务前，核查适用的用户条款、技术防护和投诉机制。
- [量化权重](https://huggingface.co/sfumato-ai/MiniMax-H3-INT4#license-modifications--territorial-notice)、[DWD 适配器](https://huggingface.co/Lakonik/pi-H3)、[Pika 适配器](https://huggingface.co/Comfy-Org/MiniMax-H3) 和 [RelayVSR](https://huggingface.co/Comfy-Org/RelayVSR) 的许可与来源见各上游仓库。请在取得适用授权后自行安装。
