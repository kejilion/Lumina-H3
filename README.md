# Lumina · 流光工坊

在 Windows 上用浏览器编排本机的 AI 图像与视频任务。创作台支持文生视频、首尾帧、多模态参考、文生图、图生图、续写、重配音和高清放大。作品库能查看队列、取消任务、恢复提示词及参考素材。

本仓库提供单页前端和 Python 服务。计算由另行安装的 [Tela](https://github.com/sfumato-ai/tela/tree/v0.5.25) 和对应权重执行。无需 Node 构建、ComfyUI 或云端推理账号。仅支持本机单用户使用。

## 启动工作台

安装 [Python 3.13 x64](https://www.python.org/downloads/windows/) 和 Windows Python 启动器。把项目放在有写入权限的独立目录中。在该目录打开 PowerShell，依次执行以下命令，也可以双击这两个文件。

```powershell
.\setup.cmd
.\launch.cmd
```

首次安装使用 pip 在项目的 `.venv` 中安装 PyAV 与 Pillow。启动后打开 [创作台](http://127.0.0.1:8191/) 或 [作品库](http://127.0.0.1:8191/records)。仅启动界面时无需 GPU 和模型，此时顶部显示“待配置引擎与模型”，生成按钮禁用。使用右上角引擎菜单退出工坊。

## 让第一条视频跑起来

1. 确认 [第三方条款](#许可与使用范围) 适用于你的地区和用途。准备与所选 Tela 包匹配的 NVIDIA 显卡和驱动。将 [FFmpeg](https://ffmpeg.org/download.html) 的 `bin` 目录加到 PATH，重新打开终端，用 `ffmpeg -version` 和 `ffprobe -version` 检查。
2. 从 [Tela v0.5.25 发布页](https://github.com/sfumato-ai/tela/releases/tag/v0.5.25) 选用匹配驱动的 Windows x86_64 包。按发布页的 SHA256SUMS 核验，保留压缩包中的 DLL、资源、许可和目录结构，确保程序位于 `engine/tela-v0.5.25/bin/tela.exe`。
3. 在项目内创建 `engine/tela/models/`，按下表放入需要的权重。**先试 5 秒静音文生视频**，只需文本编码器、两个 DWD4 文件及视频 VAE。安装完整模型约需 73.2 GiB，另留引擎、缓存、工作文件与成片空间。
4. 启动工作台，在创作台选“视频 → 文生视频”，选 5 秒、480p、静音，输入一段简单动作，例如 `A red kite rises above a grassy hill in a continuous tracking shot.` 点击生成。打开作品库查看排队、采样和导出。确认短镜头成功后再加声音、切换高分辨率或扩展时长。

## 选择模型

下表的文件路径相对于 `engine/tela/models/`。点击路径打开固定版本的上游文件页。下载后按**表中目标路径**放置，尤其注意上游的 `dit/` 要放进 `diffusion_models/`，DWD 适配器放进 `loras/`。安装程序不会自动下载模型。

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

- **按需安装**。图片需要文本编码器和两项图片文件。视频需要文本编码器、视频 VAE 和对应的 DWD4 或 Pika 组合。有声输出再加音频 VAE。重配音需要 Pika 和音频 VAE。超分使用独立的同倍率权重与 VAE。
- **核对版本**。同名权重可能更新。[models.sha256](models.sha256) 记录表中版本的上游 SHA-256。安装后可在项目根目录按下列命令核对已下载文件。缺件会单独列出，未安装的可选功能可以跳过。工作台的就绪探测只核对必要文件是否存在，实际推理还取决于驱动、硬件和模型兼容性。

```powershell
Get-Content .\models.sha256 | ForEach-Object {
    $expected, $relative = $_ -split '  ', 2
    $file = Join-Path '.\engine\tela\models' $relative
    if (-not (Test-Path -LiteralPath $file -PathType Leaf)) {
        Write-Output "Missing  $relative"
    } elseif ((Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash -ne $expected) {
        Write-Warning "Mismatch  $relative"
    } else {
        Write-Output "OK  $relative"
    }
}
```

## 镜头与显存

| 场景 | 工作台行为 |
|---|---|
| 2–15 秒 | 文生视频和首尾帧使用 DWD4。多模态参考使用 Pika 6 步 |
| 16–120 秒 | 自动切到 Ref2VA + Pika，按画幅和总帧数分窗。可在高级参数下方勾选长镜头对白均衡，仍需回看接缝、复读和声线 |
| 手工分窗 | 用两个竖线 `\|\|` 分隔各窗的完整提示词。界面建议的动作段数针对自动分窗，手工模式按实际窗数填写。切换分辨率后重新核对 |
| 多模态参考 | 最多 9 张图片、3 段视频、4 段音频。低显存先用单个参考素材 |

默认视频输出为 24 fps。时长范围是软件接受的请求范围，显存、内存、参考素材和分辨率都会影响能否跑完。生成、续写与配音默认给 Tela 的显存预算为 `5gb`，视频超分另用 `3gb`。如需使用 Tela 自动预算或更换端口，可在**同一 PowerShell 窗口**运行以下命令，关闭已运行的同目录实例后生效。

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

`index.html` 包含界面、样式和交互逻辑。`server.py` 提供本地接口，`job_queue.py` 负责串行任务与持久化，`long_shot.py` 规划长镜头，`render_runtime.py` 和 `native_upscale.py` 分别调用生成和超分引擎。

```powershell
.\.venv\Scripts\python.exe -m unittest -v
.\.venv\Scripts\python.exe -m pip check
```

测试使用临时目录、模拟的引擎能力和独立回环端口，覆盖首次启动、任务取消、分窗和请求校验。实际出片需另外安装引擎和模型。排查时先访问 [状态页](http://127.0.0.1:8191/api/status)，再检查 `data/app.log`、`data/tela.log` 或 `data/upscale.log`。自定义了端口时同步替换链接中的端口号。

## 许可与使用范围

Lumina 自有前后端源码按 [Apache-2.0](LICENSE) 提供。第三方引擎、权重、FFmpeg 和 Python 依赖分别由各自许可约束。仓库不包含这些第三方程序和模型。归属说明见 [NOTICE](NOTICE)。

- [Tela v0.5.25](https://github.com/sfumato-ai/tela/blob/v0.5.25/LICENSE) 使用 Business Source License 1.1。生产使用需核对适用主体、财务门槛和托管限制。
- [MiniMax H3](https://huggingface.co/MiniMaxAI/MiniMax-H3/blob/main/LICENSE) 与 [MiniMax-H3-Image](https://huggingface.co/MiniMaxAI/MiniMax-H3-Image/blob/main/LICENSE) 分别适用社区许可。其许可地域排除欧盟、英国、韩国和美国，另获授权的情形依授权办理。还需核查商用、托管、生成标识、可接受用途及用户保护等条款。提供生成产品或服务前，核查适用的用户条款、技术防护和投诉机制。
- [量化权重](https://huggingface.co/sfumato-ai/MiniMax-H3-INT4#license-modifications--territorial-notice)、[DWD 适配器](https://huggingface.co/Lakonik/pi-H3)、[Pika 适配器](https://huggingface.co/Comfy-Org/MiniMax-H3) 和 [RelayVSR](https://huggingface.co/Comfy-Org/RelayVSR) 的许可与来源见各上游仓库。请在取得适用授权后自行安装。
