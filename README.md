# Lumina H3 · 流光工坊

**[下载 Windows 版 ZIP](https://github.com/kejilion/Lumina-H3/archive/refs/heads/main.zip)** · [首次安装](#首次安装) · [AI 导演](#ai-导演) · [创作规范](#创作规范) · [33 秒演示](docs/media/demo.mp4) · [English](README.en.md)

**在自己的电脑上拍一场戏。** 输入一个故事，内置 [AI 导演](#ai-导演)会调用你配置的大模型写剧本、拆分镜、生成 H3 提示词。审阅后选中一镜，交给本机 H3 生成画面和声音。你也可以直接写提示词，独立完成创作。

**Rust 后端 · Windows x64**　支持文生图、图生图、文生视频、首尾帧、多模态参考、2–120 秒视频、续写、重配音和高清放大。作品库可追踪进度、取消任务、恢复提示词与素材。

![创作台中设置 30 秒长镜头](docs/media/studio.png)

截图和无声演示使用自绘示例素材，展示界面操作。

## 首次安装

**双击安装向导，按提示选择模型。** ZIP 内含 Rust 源码和前端。首次安装会联网下载依赖，在本机编译出 `lumina.exe`。安装器优先使用已有 Cargo，缺少时在 `engine/rust/` 准备独立工具链。首次编译需要几分钟，之后直接启动即可。

创作台、AI 导演、作品库和生成队列均由 Rust 程序提供。AI 导演通过 Windows 自带的 curl 请求你指定的兼容接口。独立的模型管理工具沿用 Python 3.13，首次使用模型菜单时自动准备。只安装界面无需 Python。

| 你想做什么 | 需要准备什么 | 在哪里选 |
|---|---|---|
| 先看界面或用 AI 导演写稿 | Windows 64 位，写稿需兼容的对话接口。无需本地显卡或 H3 权重，无法渲染图片和视频 | 安装第一屏选 `2` |
| 拍第一条有声短片 | 兼容 [Tela](https://github.com/sfumato-ai/tela/releases/tag/v0.5.26) 的 NVIDIA 显卡和驱动，模型约 38.47 GiB | 第一屏选 `1`，模型组填 `short audio` |
| 用已有模型 | 同上，准备包含 `diffusion_models`、`vae` 等子目录的模型根目录 | 第一屏选 `1`，模型菜单选 `1`，输入路径 |

显卡和历史耗时见[性能参考](#显卡适配和性能参考)。请给引擎、缓存、临时文件和成片另留空间。全部模型共 73.17 GiB，首次试片只需上表中的组合。下载前先核对[许可与使用范围](#许可与使用范围)。

### 从下载到启动

1. 点页面顶部的**下载 Windows 版 ZIP**，也可在 GitHub 仓库点 **Code → Download ZIP**。右键选择“全部提取”，进入解压后含 `setup.cmd` 的文件夹。请勿直接在压缩包内运行。Windows 隐藏扩展名时，三个脚本显示为 `setup`、`models`、`launch`。
2. 双击 **`setup.cmd`**。第一次安装完整工作台选 `1` 或按回车。安装器会编译 Rust 后端并准备 FFmpeg 和 Tela。只看界面选 `2`，然后跳到第 5 步。
3. 如果出现 **接受 Tela 条款并下载？**，阅读并同意后输入 `y` 再回车。**此处直接回车会改为仅安装界面。**
4. 在**模型菜单**选 `2`，输入 `short audio`，两个英文单词之间留空格。确认有权使用并同意模型条款后，输入完整的 **`YES`**，等待下载和校验结束。已有模型选 `1` 引用目录。选 `0` 可暂时跳过。
5. 提示创建桌面快捷方式时按回车即可。安装结束后双击 **Lumina H3** 或 **`launch.cmd`**。浏览器未自动打开时访问 [创作台](http://127.0.0.1:8191/)。退出请用右上角引擎菜单中的“退出工坊”。

> **如何确认装好了？** “安装完成”也可能只装好了界面。“本地引擎就绪”表示至少一项功能可用。请按下方步骤生成一条能播放、听到声音的短片，确认视频和声音都已配好。

### 第一条有声短片

在创作台选 **视频 → 文生视频 → 8 秒 → 低显存 → 带声音**。默认“首帧”需要图片，试这个例子要先切换到“文生视频”。把下面整段粘贴到提示词框，点击“生成”。

```text
integrated_multimodal_description:
[Shot 1] One continuous medium shot in a small noodle shop at night. A woman in a blue apron reaches toward the light switch with her right hand. Two soft knocks come from the door on her left. Her hand stops just short of the switch. She turns toward the door, smiles and (S1) says gently in a warm, low voice, <d>[Chinese] 进来吧，锅还热着。</d> She lowers her hand. The light stays on.

overall_soundscape:
Quiet rain outside and the steady simmer of a pot. Keep the voice close and clear.

non_diegetic_music:
N/A
```

到[作品库](http://127.0.0.1:8191/records)查看排队、生成和导出进度。完成后点开作品，听敲门声和台词，再点“下载 MP4”。也可回到作品库点“打开输出目录”找到原文件。示例写的是创作目标，实际效果需要回看。

<details>
<summary>打不开、按钮是灰色的，或没有声音？</summary>

| 现象 | 怎么处理 |
|---|---|
| 浏览器无法连接 | 先运行 `setup.cmd`，确认编译成功。安装时需要访问 Rust 下载站、crates.io、GitHub 和 Hugging Face。模型工具缺少 Python 3.13 时还会访问 NuGet |
| 显示“待配置引擎与模型” | 只装了界面就重跑 `setup.cmd` 选完整安装。已有引擎就双击 `models.cmd`，选 `1` 引用模型或 `2` 补下载，然后重启工坊 |
| “生成”不可点 | 没有图片时切到“文生视频”。短片需 `short`，多模态参考或 16 秒以上需 `long`。只装了 `long` 时要补 `short audio` 才能跑上面的有声示例 |
| 只能静音 | 用 `models.cmd` 补装 `audio` 后重启。使用外部模型目录时，先确认该目录也有音频 VAE |
| 模型下载中断 | 再次选择相同的模型组可续传。若提示校验不符，按提示移走对应文件再重试，详见[模型管理](#模型管理) |

</details>

## AI 导演

点击顶部 **AI 导演**，用你选择的大模型把故事梗概或旧剧本编排成一组可以拍的镜头。内置的 [H3 创作规范](src/director_prompt.txt) 会随请求交给模型，涵盖人物、表演、运镜、动作衔接、对白和声音。只安装界面就能使用导演功能，写稿阶段无需本地 H3 权重或显卡。

![AI 导演中的镜头选择、运镜、声音和 H3 提示词](docs/media/director.png)

截图中的分镜来自本机模拟的兼容接口，用于演示操作。

### 接入大模型

1. 展开 **大模型设置**。选择支持 **OpenAI 兼容 Chat Completions** 并能返回 JSON 的模型，按服务商提供的信息填写 **API 地址、模型 ID 和 API Key**。普通网页聊天账号与 API 凭据分开使用。
2. 地址保留服务商要求的版本路径，例如 `https://api.openai.com/v1`。也可填写以 `/chat/completions` 结尾的完整地址。远程服务需要 HTTPS 和 Key。本机服务可用 `http://127.0.0.1:端口/v1`，把端口换成实际数字，服务无需鉴权时 Key 可留空。
3. 点 **填入示例** 试拍打烊的面馆，也可以自己输入故事或已有剧本，最多 12000 字。选 **自动拆分镜头** 可规划 2–600 秒、最多 12 镜，每镜 2–120 秒。选 **一镜到底** 可规划 2–120 秒的单镜头。再选画幅和声音。
4. 点 **生成剧本与分镜**，核对目标地址和模型再确认。每次确认都可能产生服务商的 API 费用，重新生成也会再次调用。

**发送范围**　确认后，Lumina 本机服务会向指定接口发送故事、拍摄参数、内置规范和输出要求，Key 用于鉴权。作品库、上传的图片、视频和音频不会随请求发送。请勿在故事中粘贴密钥或不宜交给服务商的资料。

**配置保存**　可勾选仅在本浏览器记住地址和模型名。Key 只在当前页面使用，修改地址或刷新页面后需重新输入。点 **清除接口设置** 可清除当前配置。

### 从剧本到创作台

1. 在 **剧本与衔接** 中编辑剧本，核对人物、道具、空间关系和验收要点。改稿后可以把它放回故事框再生成，原来的分镜不会自动改写。
2. 在 **分镜与提示词** 中逐镜查看画面动作、景别、运镜、对白与音效，编辑或复制 H3 提示词。分镜合计时长与目标不一致时，面板会提示。关闭面板后本页仍保留工作稿，刷新或替换前请先点 **导出全稿 TXT**。
3. 选中一镜点 **填入创作台**，会切换到文生视频并填入该镜的提示词、时长、画幅、对白短片预设和可用的声音选项。核对后由你点 **生成**。2–15 秒需要 `short`，16–120 秒需要 `long`，有声另加 `audio`。逐镜选片后再剪辑成片。

如提示返回的 JSON 不完整，请缩短故事，按场次分批生成，或换用擅长结构化输出的模型。收到错误后上一版工作稿仍会保留。

<details>
<summary>可选方案 · 不接 API，复制任务到外部对话工具</summary>

```text
请担任我的短剧导演。我要拍一场 8 秒、16:9、有声的戏，使用 Lumina 的“文生视频”，没有参考图。
故事：面馆打烊，店主要关灯，门外响起两声轻敲。她决定再为来客煮一碗面。
希望观众在她开口前，就从手上的停顿看出她改了主意。

先给两种拍法，说明观众最先看到什么、哪一刻发生转折，推荐一种。
为推荐方案写一张分镜表，列出时长、景别、人物动作、机位变化、对白与音效、结束时的人物和道具位置。
只拍一个连续镜头。给出一段可以直接粘贴到 H3 的纯文本，依次写
integrated_multimodal_description、overall_soundscape、non_diegetic_music，字段间空一行。
画面用英文写，只写一个 [Shot 1]。说话者用 (S1)，中文原话放进 <d>[Chinese] …</d>。
把单次音效写在对应动作旁，环境底声单列，无配乐填 N/A。
最后列出三处最容易穿帮的细节，以及各自的返修办法。把这些说明放在提示词之外。
```

替换故事、时长和画幅即可复用。**只复制 AI 输出的 H3 提示词**，分镜表留在旁边供选片和返修使用。想做连续剧时，先让 AI 列人物关系、每集的选择与代价，再逐场拆镜。单次可生成的秒数与单集成片时长分开规划。

内置导演按文生视频编排。手工制作多模态参考镜头时，先列出素材顺序和用途，例如 `<Picture 1>` 定人物、`<Picture 2>` 定面馆。请 AI 改用六个字段，依次为 `subject_definitions`、`summary`、`retention_analysis`、`detailed_description`、`overall_soundscape`、`non_diegetic_music`。在创作台用 `@` 核对素材编号。

</details>

### 把同一场戏拍成 30 秒

点 AI 导演的“填入示例”，选“一镜到底 → 30 秒 → 横屏 → 带声音”。本地渲染前装好 `long audio`，核对创作台的“对白短片”预设。横屏 800×448 时创作台建议写 **3 段动作**。可以把下面的分段交给 AI 导演，让它保留一个 `[Shot 1]`，正文段间空一行。

| 动作段 | 画面与声音 | 接到下一段时要保留什么 |
|---|---|---|
| 收店 | 店主把最后一把椅子倒扣在桌上，走向开关。镜头随她移动，雨声持续 | 蓝围裙，门在左，灯亮着 |
| 改主意 | 右手靠近开关时，门外有人轻敲两下。手停住，目光转向左侧，轻声招呼来客 | 手放下，开关没按，敲门只响两下，台词不重复 |
| 留座 | 她走回刚才的桌边，把椅子放回地面，拉开给来客坐。镜头停在空座上 | 同一把椅子，方向和灯光连续，不重演关灯动作 |

更换时长或分辨率后，按界面重新核对建议段数。自动分窗会分配动作并补充连续性提示，成片仍可能出现动作重演、物品错位或音色漂移。

## 创作规范

| 环节 | 导演和创作者要做什么 |
|---|---|
| 剧本 | 用一个看得见的选择推动剧情。试着拿掉解释性台词，检查观众还能否看懂转折 |
| 人物与场景 | 留存角色定妆、衣着、道具和场景参考。每镜记下谁拿着什么、朝哪走、光从哪来。参考图按上传顺序编号 |
| 分镜与表演 | 先定动作和视线，再决定镜头为什么移动。多拍几条，按表演、节奏和衔接选片。连续几条同处出错，先改动作或参考素材 |
| 对白与声音 | 每个发声者独立编号，台词只写一次。检查口型、敲击次数、底噪和声音远近。对白均衡作用于整条音轨，不能锁定声线 |
| 剪辑与验收 | 相邻镜头先试接。导演按原速看听动作、道具、接缝和台词，再请没读过剧本的人完整看一遍，说出人物做了什么决定。按时间点记录问题，返修后复看最终文件 |
| 连载与投稿 | 动笔前核对目标平台当前入口、集数、时长、画幅和素材授权。剪完后按实际成片核对字幕、声音、标识与交付要求 |

**返修示例**　如果第二声轻敲时灯已经灭了，记录出现问题的秒数，告诉 AI 导演“右手停在开关前，始终没有碰到它，灯光全程保持不变”。从作品库恢复原参数，只改这一段再比较。

## 模型管理

双击 **`models.cmd`** 即可管理模型。下方 PowerShell 命令供需要时选用。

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

无缝续写会为参考段单独预留生成帧数。导出时同步跳过重建的画面和声音，从新动作开始，避免开头回跳或出现闪烁色块。短源片用 5 帧，常规源片用 39 帧。相同时长可能需要更多生成时间。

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

显存预算也可填写 `5gb`、`12gb` 等合法值。修改预算会改变资源调度，长镜头分窗上限保持不变。查看 [Tela 命令行说明](https://github.com/sfumato-ai/tela/blob/v0.5.26/docs/cli.md) 了解支持的取值。

## 数据与网络

从 Python 版升级时，先等队列完成并退出旧版，备份 `data/` 和 `outputs/`，在新目录安装并引用原模型目录。需要保留作品库时，在首次启动前将原来的 `data/` 与 `outputs/` 一起复制到新目录，避免覆盖新数据。保留旧目录便于回退。请勿让两个版本同时占用同一张显卡。

服务仅绑定 `127.0.0.1`，没有多用户登录和权限隔离。请勿把端口转发到公网。任务队列、导入素材、提示词、归档与日志保存在 `data/`，导出文件在 `outputs/`。浏览器会保存界面偏好。不要让两个进程同时使用同一个项目目录。

生成过程调用本机引擎。点击“译成英文”并同意后，浏览器会将待译文本发给 [MyMemory](https://mymemory.translated.net/)，不适合保密内容。发布样片或排查问题前检查导出文件元数据、截图与日志，避免带出提示词、身份信息和私人素材。示例、上传的参考素材和生成内容需自行确认权利与标识要求。

## 开发和验证

使用 Windows x64 Rust 工具链和 Python 3.13 做开发测试。已在 Rust 1.101.0 GNU 工具链上验证构建。`src/main.rs` 是入口，`src/director.rs` 负责 AI 导演，`src/submit.rs` 与 `src/render.rs` 处理生成参数和媒体导出。

```powershell
cargo build --release --locked --bins --examples
cargo test --locked
py -3.13 -m unittest -v
```

离线测试覆盖 2–120 秒分窗、显存预算、模型校验与断点续传、安装、导演接口和任务取消。媒体测试用模拟引擎和真实 FFmpeg 检查转码、续写首帧和音画时长，需要能从 PATH 找到 FFmpeg 和 FFprobe。安装参数 `-TelaSource` 可指定已有的 Tela v0.5.26 目录，需包含 `bin/tela.exe`、`assets` 和许可文件。

**可选真机测试**需要完成安装，备齐模型并确认 GPU 空闲。用开发环境执行 `py -3.13 -m pip install -r requirements.txt` 安装测试用的 PyAV 和 Pillow，然后执行 `py -3.13 gpu_check.py --run`。脚本使用隔离的 Rust 服务运行图片、8 秒有声短片、参考视频、续写、配音、2× 放大和 16 秒长镜头，检查尺寸、帧数和音轨。结果写入独立的 `outputs/gpu-check-*/results.json`，另存素材、日志和样片。媒体规格通过后仍需看片试听。

排查时先看[状态页](http://127.0.0.1:8191/api/status)和右上角引擎菜单，再检查 `data/app.log`、`data/tela.log` 或 `data/upscale.log`。就绪只表示至少一项功能的组件齐备。下载中断请重试，校验不符请核对模型版本。调整了端口时同步替换上述本地链接。

## 许可与使用范围

Lumina 自有前后端源码按 [Apache-2.0](LICENSE) 提供。第三方引擎、权重、FFmpeg、Rust 依赖和辅助工具分别由各自许可约束。仓库不包含这些第三方程序和模型。归属说明见 [NOTICE](NOTICE)。

- [Tela v0.5.26](https://github.com/sfumato-ai/tela/blob/v0.5.26/LICENSE) 使用 Business Source License 1.1。生产使用需核对适用主体、财务门槛和托管限制。
- [MiniMax H3](https://huggingface.co/MiniMaxAI/MiniMax-H3/blob/main/LICENSE) 与 [MiniMax-H3-Image](https://huggingface.co/MiniMaxAI/MiniMax-H3-Image/blob/main/LICENSE) 分别适用社区许可。其许可地域排除欧盟、英国、韩国和美国，另获授权的情形依授权办理。还需核查商用、托管、生成标识、可接受用途及用户保护等条款。提供生成产品或服务前，核查适用的用户条款、技术防护和投诉机制。
- [量化权重](https://huggingface.co/sfumato-ai/MiniMax-H3-INT4#license-modifications--territorial-notice)、[DWD 适配器](https://huggingface.co/Lakonik/pi-H3)、[Pika 适配器](https://huggingface.co/Comfy-Org/MiniMax-H3) 和 [RelayVSR](https://huggingface.co/Comfy-Org/RelayVSR) 的许可与来源见各上游仓库。请在取得适用授权后自行安装。
