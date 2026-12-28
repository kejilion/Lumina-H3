//! Generation submission, job execution/archiving, and job status helpers.
use crate::config::*;
use crate::media;
use crate::records::{self, IMAGE_MODES, JOB_ID, UPLOAD_AUDIO_NAME, UPLOAD_VIDEO_NAME};
use crate::render::{
    self, Cancelled, DubRequest, ExtendRequest, H3Request, RenderCtx, RenderError, check_cancelled,
    tela_status,
};
use crate::state::{active_jobs, app};
use crate::upscale::{self, UpscaleRequest};
use crate::util::{BadRequest, now_secs, path_name, path_suffix, strict_int, truthy};
use regex::Regex;
use serde_json::{Map, Value, json};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, LazyLock, Mutex};

type Api = Result<(u16, Value), BadRequest>;

const RATIO_OPTIONS: [&str; 8] = ["source", "16:9", "9:16", "1:1", "4:3", "3:4", "3:2", "2:3"];
const IMAGE_ASPECTS: [&str; 8] = ["16:9", "9:16", "1:1", "4:3", "3:4", "3:2", "2:3", "auto"];

static PICTURE_TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<Picture ([0-9]+)>").unwrap());
static VIDEO_TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<Video ([0-9]+)>").unwrap());
static AUDIO_TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<Audio ([0-9]+)>").unwrap());
static DIALOGUE_TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<d>[^<]+</d>").unwrap());
static SEED_STRING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9]{1,20}$").unwrap());

fn round2(x: f64) -> f64 {
    (x * 100.0).round_ties_even() / 100.0
}

fn round3(x: f64) -> f64 {
    (x * 1000.0).round_ties_even() / 1000.0
}

fn non_null(value: Option<&Value>) -> bool {
    value.map(|v| !v.is_null()).unwrap_or(false)
}

fn message(status: u16, text: impl Into<String>) -> (u16, Value) {
    (status, json!({"message": text.into()}))
}

pub fn parse_seed(value: Option<&Value>) -> Result<u64, BadRequest> {
    let bad = || BadRequest::new("种子应为 0 到 18446744073709551615 的整数。");
    match value {
        None | Some(Value::Null) => Ok(crate::util::random_u64()),
        Some(Value::String(s)) if s.is_empty() => Ok(crate::util::random_u64()),
        Some(Value::String(s)) => {
            if !SEED_STRING.is_match(s) {
                return Err(bad());
            }
            match s.parse::<u128>() {
                Ok(number) if number <= u64::MAX as u128 => Ok(number as u64),
                _ => Err(bad()),
            }
        }
        Some(Value::Number(n)) => {
            if let Some(u) = n.as_u64() {
                Ok(u)
            } else if let Some(i) = n.as_i64()
                && i >= 0
            {
                Ok(i as u64)
            } else {
                Err(bad())
            }
        }
        _ => Err(bad()),
    }
}

pub fn read_prompt_versions(data: &Value, prompt: &str) -> Result<Option<Value>, BadRequest> {
    let Some(versions) = data.get("prompt_versions") else {
        return Ok(None);
    };
    if versions.is_null() {
        return Ok(None);
    }
    let invalid = || BadRequest::new("提示词翻译版本格式无效。");
    let Some(obj) = versions.as_object() else {
        return Err(invalid());
    };
    for field in ["original", "translated", "translatedFrom"] {
        match obj.get(field).and_then(|v| v.as_str()) {
            Some(text) if text.chars().count() <= MAX_PROMPT_CHARS => {}
            _ => return Err(invalid()),
        }
    }
    let showing_original = match obj.get("showingOriginal") {
        Some(Value::Bool(b)) => *b,
        _ => return Err(invalid()),
    };
    let active_key = if showing_original {
        "original"
    } else {
        "translated"
    };
    if obj[active_key].as_str().unwrap_or("").trim() != prompt {
        return Err(BadRequest::new("提示词和当前翻译版本不一致。"));
    }
    Ok(Some(json!({
        "original": obj["original"],
        "translated": obj["translated"],
        "translatedFrom": obj["translatedFrom"],
        "showingOriginal": showing_original,
    })))
}

fn supersample_size(orig_w: u32, orig_h: u32, max_long: Option<u32>) -> (u32, u32) {
    let full_w = orig_w as i64 * 4;
    let full_h = orig_h as i64 * 4;
    match max_long {
        Some(limit) if full_w.max(full_h) > limit as i64 => {
            let ratio = limit as f64 / full_w.max(full_h) as f64;
            let w = ((full_w as f64 * ratio / 2.0).round_ties_even() as i64 * 2).max(64) as u32;
            let h = ((full_h as f64 * ratio / 2.0).round_ties_even() as i64 * 2).max(64) as u32;
            (w, h)
        }
        _ => (full_w as u32, full_h as u32),
    }
}

fn upscale_target_size(orig_w: u32, orig_h: u32, method: &str) -> (u32, u32, i64, Option<u32>) {
    if method == "relayvsr" || method == "relayvsr_x2" {
        return (orig_w * 2, orig_h * 2, 2, None);
    }
    let target_long = match method {
        "relayvsr_1080p" => Some(UPSCALE_1080P_LONG),
        "relayvsr_2k" => Some(UPSCALE_2K_LONG),
        _ => None,
    };
    let (width, height) = supersample_size(orig_w, orig_h, target_long);
    (width, height, 4, target_long)
}

fn fit_h3_video_size(orig_w: u32, orig_h: u32) -> (u32, u32) {
    let max_pixels = 1344i64 * 768;
    let mut w = ((orig_w as f64 / 32.0).round_ties_even() as i64 * 32).clamp(32, 1344);
    let mut h = ((orig_h as f64 / 32.0).round_ties_even() as i64 * 32).clamp(32, 1344);
    if w * h > max_pixels {
        let scale = (max_pixels as f64 / (orig_w as f64 * orig_h as f64)).sqrt();
        w = (((orig_w as f64 * scale) as i64) / 32 * 32).clamp(32, 1344);
        h = (((orig_h as f64 * scale) as i64) / 32 * 32).clamp(32, 1344);
    }
    while w * h > max_pixels && w.max(h) > 32 {
        if w >= h {
            w -= 32;
        } else {
            h -= 32;
        }
    }
    (w as u32, h as u32)
}

fn image_output_size(
    data: &Value,
    image: Option<&image::RgbImage>,
    model: &str,
) -> Result<(i64, i64, Value, String), BadRequest> {
    let resolution = data
        .get("image_resolution")
        .cloned()
        .unwrap_or(json!(H3_IMAGE_HD_SIZE));
    let aspect_value = data.get("image_aspect").cloned().unwrap_or(json!("auto"));
    let native_hd = model == TELA_IMAGE_MODEL;
    let mut max_pixels: i64 = if native_hd {
        H3_IMAGE_HD_SIZE * H3_IMAGE_HD_SIZE
    } else {
        IMAGE_MAX_PIXELS
    };
    let max_side: i64 = if native_hd {
        2 * H3_IMAGE_HD_SIZE
    } else {
        2048
    };
    let aspect = aspect_value
        .as_str()
        .filter(|a| IMAGE_ASPECTS.contains(a))
        .ok_or_else(|| BadRequest::new("请选择可用的图片比例。"))?
        .to_string();
    if resolution.as_str() == Some("custom") {
        let width = data.get("width").and_then(strict_int);
        let height = data.get("height").and_then(strict_int);
        let valid = |size: Option<i64>| {
            size.map(|s| (256..=max_side).contains(&s) && s % 32 == 0)
                .unwrap_or(false)
        };
        if !valid(width) || !valid(height) {
            return Err(BadRequest::new(format!(
                "图片宽高须为 256 至 {max_side} 内的 32 像素倍数。"
            )));
        }
        let (width, height) = (width.unwrap(), height.unwrap());
        if width * height > max_pixels {
            let limit = if native_hd { H3_IMAGE_HD_SIZE } else { 1024 };
            return Err(BadRequest::new(format!(
                "图片总像素不能超过 {limit}×{limit}。"
            )));
        }
        return Ok((width, height, json!("custom"), aspect));
    }
    let resolution_int = strict_int(&resolution)
        .filter(|r| IMAGE_SIZE_PRESETS.contains(r) || (native_hd && *r == H3_IMAGE_HD_SIZE))
        .ok_or_else(|| BadRequest::new("请选择当前模型支持的图片尺寸。"))?;
    if resolution_int != H3_IMAGE_HD_SIZE {
        max_pixels = IMAGE_MAX_PIXELS;
    }
    let ratio = if aspect == "auto" {
        image
            .map(|img| img.width() as f64 / img.height() as f64)
            .unwrap_or(1.0)
    } else {
        let (num, den) = aspect.split_once(':').unwrap_or(("1", "1"));
        let num: f64 = num.parse().unwrap_or(1.0);
        let den: f64 = den.parse().unwrap_or(1.0);
        num / den
    };
    let mut width = ((resolution_int as f64 * ratio.sqrt() / 32.0) + 0.5) as i64 * 32;
    let mut height = ((resolution_int as f64 / ratio.sqrt() / 32.0) + 0.5) as i64 * 32;
    if width * height > max_pixels {
        if width >= height {
            width = (max_pixels / height / 32) * 32;
        } else {
            height = (max_pixels / width / 32) * 32;
        }
    }
    Ok((width, height, resolution, aspect))
}

pub fn enqueue_generation(
    kind: &str,
    request: Value,
    settings: Value,
    metadata: Value,
    filenames: &[String],
    seed: Option<u64>,
    count: usize,
) -> Api {
    let a = app();
    let shutting_down = a.shutdown.lock().unwrap().is_some();
    let jobs = active_jobs();
    if shutting_down || a.engine_paused.load(Ordering::SeqCst) || jobs.is_none() {
        for filename in filenames {
            let _ = std::fs::remove_file(cfg().uploads.join(filename));
        }
        return Ok(message(503, "请先启动本地引擎，再提交生成。"));
    }
    let jobs = jobs.unwrap();
    let mut seeds: Vec<u64> = if count == 1 {
        vec![seed.unwrap_or(0)]
    } else {
        Vec::new()
    };
    while seeds.len() < count {
        let candidate: u64 = crate::util::random_u64();
        if !seeds.contains(&candidate) {
            seeds.push(candidate);
        }
    }
    let image_output = if kind == "upscale" {
        request.get("image").map(truthy).unwrap_or(false)
    } else {
        kind == "h3" && request.get("kind").and_then(|k| k.as_str()) == Some("image")
    };
    let mut entries = Vec::new();
    let mut job_list = Vec::new();
    for job_seed in &seeds {
        let job = crate::util::uuid4_hyphenated();
        let hex12: String = crate::util::uuid4_simple().chars().take(12).collect();
        let stem = format!(
            "lumina_{}{}_00001_",
            if image_output { "image_" } else { "" },
            hex12
        );
        let output = format!("{stem}{}", if image_output { ".png" } else { ".mp4" });
        let mut selection = settings.clone();
        let mut parameters = request.clone();
        if kind != "upscale" {
            if let Value::Object(map) = &mut selection {
                map.insert("seed".into(), json!(job_seed.to_string()));
            }
            if let Value::Object(map) = &mut parameters {
                map.insert("seed".into(), json!(job_seed));
            }
        }
        let mut meta = metadata.clone();
        if let Value::Object(map) = &mut meta {
            map.insert("settings".into(), selection.clone());
        }
        entries.push(json!({
            "id": job,
            "created_at": now_secs(),
            "type": kind,
            "output": output,
            "metadata": meta,
            "request": parameters,
        }));
        job_list.push(json!({"job": job, "seed": job_seed.to_string()}));
    }
    if jobs.submit(entries.clone()).is_err() {
        eprintln!("Could not save the generation queue");
        return Ok(message(503, "队列保存失败，请检查本机存储空间。"));
    }
    let mut response = Map::new();
    response.insert("state".into(), json!("queued"));
    response.insert("job".into(), entries[0]["id"].clone());
    if let Some(settings) = entries[0]["metadata"]
        .get("settings")
        .and_then(|s| s.as_object())
    {
        for (key, value) in settings {
            response.insert(key.clone(), value.clone());
        }
    }
    if count > 1 {
        response.insert("jobs".into(), Value::Array(job_list));
        response.insert("requested_count".into(), json!(count));
    }
    Ok((202, Value::Object(response)))
}

#[allow(clippy::too_many_arguments)]
pub fn enqueue_tela(
    kind: &str,
    settings: &mut Value,
    prompt: &str,
    filenames: &[String],
    seed: Option<u64>,
    count: usize,
    image: &str,
    last_image: &str,
    reference_images: &[String],
    reference_videos: &[String],
    reference_audios: &[String],
    ref_audio_mode: &str,
    prompt_versions: Option<&Value>,
) -> Api {
    let frames = settings
        .get("generation_frames")
        .and_then(|v| v.as_i64())
        .unwrap_or(1);
    let width = settings.get("width").and_then(|v| v.as_i64()).unwrap_or(0);
    let height = settings.get("height").and_then(|v| v.as_i64()).unwrap_or(0);
    let mut render = json!({
        "kind": kind,
        "prompt": prompt,
        "image": image,
        "last_image": last_image,
        "audio": settings.get("audio").and_then(|v| v.as_bool()).unwrap_or(false),
        "width": width,
        "height": height,
        "steps": settings.get("steps").cloned().unwrap_or(json!(4)),
        "sampler": settings.get("sampler").and_then(|v| v.as_str()).unwrap_or("euler"),
        "frames": frames,
        "export_frames": settings.get("frames").cloned().unwrap_or(json!(frames)),
    });
    if kind == "reference_video" && frames > SHORT_MAX_FRAMES {
        let (window, ends) = crate::long_shot::window_plan(frames, width, height);
        render["window_frames"] = json!(window);
        if settings.get("dialogue_balance") == Some(&Value::Bool(true)) {
            render["dialogue_balance"] = json!(true);
        }
        let progressive = crate::long_shot::progressive_prompt(prompt, &ends);
        render["prompt"] = json!(progressive);
        let window_mode = if prompt.contains("||") {
            "manual"
        } else if progressive != prompt {
            "auto"
        } else {
            "original"
        };
        if let Value::Object(map) = settings {
            map.insert("window_frames".into(), json!(window));
            map.insert("window_count".into(), json!(ends.len()));
            map.insert("window_mode".into(), json!(window_mode));
        }
    }
    render["reference_images"] = json!(reference_images);
    if !reference_videos.is_empty() {
        render["reference_videos"] = json!(reference_videos);
    }
    if !reference_audios.is_empty() {
        render["reference_audios"] = json!(reference_audios);
    }
    if !ref_audio_mode.is_empty() && ref_audio_mode != "generate" {
        render["ref_audio_mode"] = json!(ref_audio_mode);
    }
    let metadata = json!({
        "image": if image.is_empty() { Value::Null } else { json!(image) },
        "last_image": if last_image.is_empty() { Value::Null } else { json!(last_image) },
        "reference_images": reference_images,
        "reference_videos": reference_videos,
        "reference_audios": reference_audios,
        "prompt": prompt,
        "prompt_versions": prompt_versions.cloned().unwrap_or(Value::Null),
    });
    enqueue_generation(
        "h3",
        render,
        settings.clone(),
        metadata,
        filenames,
        seed,
        count,
    )
}

fn submit_image(data: &Value, prompt: &str, count: usize, prompt_versions: Option<&Value>) -> Api {
    let Some(mode) = data
        .get("mode")
        .and_then(|v| v.as_str())
        .filter(|m| IMAGE_MODES.contains(m))
    else {
        return Err(BadRequest::new("请选择文生图或图生图。"));
    };
    if !tela_status()
        .get("image")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        return Ok(message(503, "所选图片模型或生成组件还没准备好。"));
    }
    let seed = if count == 1 {
        Some(parse_seed(data.get("seed"))?)
    } else {
        None
    };
    let mut references: Vec<Value> = Vec::new();
    if mode == "edit_image" {
        references = match data.get("reference_images") {
            None => Vec::new(),
            Some(Value::Array(items)) => items.clone(),
            Some(_) => {
                return Err(BadRequest::new(format!(
                    "请添加 1 到 {MAX_REFERENCE_IMAGES} 张参考图。"
                )));
            }
        };
        if references.is_empty() && non_null(data.get("image")) {
            references = vec![data["image"].clone()];
        }
        if references.is_empty() || references.len() > MAX_REFERENCE_IMAGES {
            return Err(BadRequest::new(format!(
                "请添加 1 到 {MAX_REFERENCE_IMAGES} 张参考图。"
            )));
        }
        for capture in PICTURE_TAG.captures_iter(prompt) {
            let index: i64 = capture[1].parse().unwrap_or(0);
            if index < 1 || index as usize > references.len() {
                return Err(BadRequest::new(
                    "提示词引用了不存在的图片，请用 @ 重新选择。",
                ));
            }
        }
    }
    let images: Vec<image::RgbImage> = references
        .iter()
        .map(media::read_image)
        .collect::<Result<_, _>>()?;
    for (index, img) in images.iter().enumerate() {
        let ratio = img.width() as f64 / img.height() as f64;
        if !(0.25..=4.0).contains(&ratio) {
            return Err(BadRequest::new(format!(
                "图 {} 的宽高比须在 1:4 到 4:1 之间。",
                index + 1
            )));
        }
    }
    let (width, height, resolution, aspect) =
        image_output_size(data, images.first(), TELA_IMAGE_MODEL)?;
    let _guard = app().submit_lock.lock().unwrap();
    let mut filenames: Vec<String> = Vec::new();
    let mut failed = false;
    for img in &images {
        match media::save_image(img) {
            Ok(name) => filenames.push(name),
            Err(_) => {
                failed = true;
                break;
            }
        }
    }
    if failed {
        for name in &filenames {
            let _ = std::fs::remove_file(cfg().uploads.join(name));
        }
        return Ok(message(500, "无法保存输入图片，请检查本机存储空间。"));
    }
    let mut settings = json!({
        "model": TELA_IMAGE_MODEL,
        "mode": mode,
        "image_resolution": resolution,
        "image_aspect": aspect,
        "width": width,
        "height": height,
        "steps": 6,
    });
    let image_name = filenames.first().cloned().unwrap_or_default();
    let ref_names: Vec<String> = filenames.iter().skip(1).cloned().collect();
    enqueue_tela(
        "image",
        &mut settings,
        prompt,
        &filenames,
        seed,
        count,
        &image_name,
        "",
        &ref_names,
        &[],
        &[],
        "generate",
        prompt_versions,
    )
}

pub fn submit(data: &Value) -> Api {
    if !data.is_object() {
        return Err(BadRequest::new("提交格式无效。"));
    }
    let count_value = data.get("count").cloned().unwrap_or(json!(1));
    let Some(count) = strict_int(&count_value).filter(|c| (1..=MAX_GENERATION_COUNT).contains(c))
    else {
        return Err(BadRequest::new(format!(
            "生成数量请选择 1 到 {MAX_GENERATION_COUNT} 的整数。"
        )));
    };
    let count = count as usize;
    let prompt_raw = data.get("prompt");
    let duration = data.get("duration").cloned().unwrap_or(json!(2));
    let aspect_value = data.get("aspect").cloned().unwrap_or(json!("auto"));
    let resolution_value = data.get("resolution").cloned().unwrap_or(json!("compact"));
    let frames_value = data.get("frames").cloned();
    let seconds_value = data.get("seconds").cloned();
    let model_value = data
        .get("model")
        .cloned()
        .unwrap_or(json!(TELA_VIDEO_MODEL));
    let mode_value = data.get("mode").cloned();
    let audio_value = data.get("audio").cloned().unwrap_or(json!(false));

    let prompt = match prompt_raw.and_then(|v| v.as_str()) {
        Some(text)
            if !text.trim().is_empty() && text.trim().chars().count() <= MAX_PROMPT_CHARS =>
        {
            text.trim().to_string()
        }
        _ => {
            return Err(BadRequest::new(format!(
                "请输入 1 到 {MAX_PROMPT_CHARS} 字的提示词。"
            )));
        }
    };
    let prompt_versions = read_prompt_versions(data, &prompt)?;

    if let Some(model) = model_value.as_str()
        && (model == H3_IMAGE_MODEL || model == TELA_IMAGE_MODEL)
    {
        return submit_image(data, &prompt, count, prompt_versions.as_ref());
    }

    // frames / seconds resolution
    let mut export_frames: Option<i64> = None;
    let mut frames: Option<i64> = frames_value.as_ref().and_then(strict_int);
    if data.get("seconds").is_some() {
        let seconds = strict_int(seconds_value.as_ref().unwrap_or(&Value::Null));
        let Some(seconds) = seconds.filter(|s| (2..=MAX_OUTPUT_SECONDS).contains(s)) else {
            return Err(BadRequest::new(format!(
                "请选择 2 到 {MAX_OUTPUT_SECONDS} 秒之间的整数时长。"
            )));
        };
        let export = seconds * OUTPUT_FPS;
        export_frames = Some(export);
        frames = h3_frame_counts().into_iter().find(|n| *n >= export);
    } else if frames.is_none()
        && let Some(duration) = strict_int(&duration)
    {
        frames = match duration {
            2 => Some(56),
            3 => Some(73),
            5 => Some(124),
            _ => None,
        };
    }
    let Some(frames) = frames.filter(|f| h3_frame_counts().contains(f)) else {
        return Err(BadRequest::new(
            "请选择有效的 H3 帧数，范围为 56–2895 帧，每档相差 17 帧。",
        ));
    };

    let Some(aspect) = aspect_value
        .as_str()
        .filter(|a| ["auto", "wide", "tall", "square"].contains(a))
        .map(str::to_string)
    else {
        return Err(BadRequest::new("请选择可用的画面比例。"));
    };
    if model_value.as_str() != Some(TELA_VIDEO_MODEL) {
        return Err(BadRequest::new(
            "视频生成已切换为 H3 · Tela，请刷新工作台。",
        ));
    }
    let audio = match audio_value {
        Value::Bool(b) => b,
        _ => return Err(BadRequest::new("请选择带声音或静音。")),
    };
    if audio && !cfg().weights.join("vae").join(AUDIO_VAE).is_file() {
        return Err(BadRequest::new("本机的 H3 音频解码模型尚未安装。"));
    }

    let mode = match &mode_value {
        None | Some(Value::Null) => {
            if non_null(data.get("last_image")) {
                "first_last"
            } else {
                "first"
            }
        }
        Some(Value::String(text))
            if ["first", "first_last", "last", "text", "reference"].contains(&text.as_str()) =>
        {
            text.as_str()
        }
        _ => return Err(BadRequest::new("请选择可用的创作模式。")),
    };
    let is_reference = mode == "reference";
    let is_long_window = frames > SHORT_MAX_FRAMES;
    let mut profile = if is_long_window {
        TELA_REF2VA_PROFILE
    } else {
        TELA_DWD_PROFILE
    };
    if is_reference {
        profile = match data.get("profile").and_then(|v| v.as_str()) {
            Some(p) if p == TELA_REF2VA_PROFILE => TELA_REF2VA_PROFILE,
            None if data.get("profile").is_none() => TELA_REF2VA_PROFILE,
            _ => return Err(BadRequest::new("请选择可用的多图视频预设。")),
        };
    }
    let (kind, capability, steps, sampler): (&str, &str, i64, &str) =
        if profile == TELA_REF2VA_PROFILE {
            ("reference_video", "ref2va", 6, "lcm")
        } else {
            ("video", "dwd", 4, "piflow")
        };
    if !tela_status()
        .get(capability)
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        return Ok(message(503, "所选 Tela 视频预设尚未就绪，请检查引擎状态。"));
    }
    let (use_first, use_last) = match mode {
        "first" => (true, false),
        "first_last" => (true, true),
        "last" => (false, true),
        _ => (false, false),
    };
    let mut references: Vec<Value> = Vec::new();
    let mut ref_videos: Vec<Value> = Vec::new();
    let mut ref_audios: Vec<Value> = Vec::new();
    let mut ref_audio_mode = "generate".to_string();
    let mut video_infos: Vec<(u32, u32, bool)> = Vec::new();
    if mode == "reference" {
        references = match data.get("reference_images") {
            None => Vec::new(),
            Some(Value::Array(items)) if items.len() <= MAX_REFERENCE_IMAGES => items.clone(),
            Some(_) => {
                return Err(BadRequest::new(format!(
                    "参考图最多添加 {MAX_REFERENCE_IMAGES} 张。"
                )));
            }
        };
        ref_videos = match data.get("reference_videos") {
            None => Vec::new(),
            Some(Value::Array(items)) if items.len() <= MAX_REFERENCE_VIDEOS => items.clone(),
            Some(_) => {
                return Err(BadRequest::new(format!(
                    "参考视频最多添加 {MAX_REFERENCE_VIDEOS} 段。"
                )));
            }
        };
        ref_audios = match data.get("reference_audios") {
            None => Vec::new(),
            Some(Value::Array(items)) if items.len() <= MAX_REFERENCE_AUDIOS => items.clone(),
            Some(_) => {
                return Err(BadRequest::new(format!(
                    "参考音频最多添加 {MAX_REFERENCE_AUDIOS} 条。"
                )));
            }
        };
        if references.is_empty() && ref_videos.is_empty() && ref_audios.is_empty() {
            return Err(BadRequest::new(
                "请至少添加 1 项参考素材（图片、视频或音频）。",
            ));
        }
        if let Some(value) = data.get("ref_audio_mode") {
            match value.as_str() {
                Some(text) if text == "generate" || text == "forced" => {
                    ref_audio_mode = text.to_string();
                }
                _ => return Err(BadRequest::new("参考视频音轨模式无效。")),
            }
        }
        for vid_name in &ref_videos {
            let name = vid_name.as_str().filter(|name| {
                UPLOAD_VIDEO_NAME.is_match(name) && cfg().uploads.join(name).is_file()
            });
            let Some(name) = name else {
                return Err(BadRequest::new("参考视频不存在或已失效，请重新上传。"));
            };
            let probed = media::probe(&cfg().uploads.join(name))
                .map_err(|_| BadRequest::new("无法读取已上传的参考视频，请重新上传。"))?;
            let video = probed
                .video
                .ok_or_else(|| BadRequest::new("无法读取已上传的参考视频，请重新上传。"))?;
            video_infos.push((video.width, video.height, probed.audio.is_some()));
        }
        for aud_name in &ref_audios {
            let ok = aud_name
                .as_str()
                .map(|name| UPLOAD_AUDIO_NAME.is_match(name) && cfg().uploads.join(name).is_file())
                .unwrap_or(false);
            if !ok {
                return Err(BadRequest::new("参考音频不存在或已失效，请重新上传。"));
            }
        }
        for capture in PICTURE_TAG.captures_iter(&prompt) {
            let index: i64 = capture[1].parse().unwrap_or(0);
            if index < 1 || index as usize > references.len() {
                return Err(BadRequest::new(
                    "提示词引用了不存在的参考图，请用 @ 重新选择。",
                ));
            }
        }
        for capture in VIDEO_TAG.captures_iter(&prompt) {
            let index: i64 = capture[1].parse().unwrap_or(0);
            if index < 1 || index as usize > ref_videos.len() {
                return Err(BadRequest::new(
                    "提示词引用了不存在的参考视频，请用 @ 重新选择。",
                ));
            }
        }
        let max_audio_refs = ref_audios.len()
            + video_infos
                .iter()
                .filter(|(_, _, has_audio)| *has_audio)
                .count();
        for capture in AUDIO_TAG.captures_iter(&prompt) {
            let index: i64 = capture[1].parse().unwrap_or(0);
            if index < 1 || index as usize > max_audio_refs {
                return Err(BadRequest::new(
                    "提示词引用了不存在的参考音频，请用 @ 重新选择。",
                ));
            }
        }
        if ref_audio_mode == "forced" {
            if !audio {
                return Err(BadRequest::new("保留参考视频原声需要开启「带声音」。"));
            }
            if ref_videos.len() != 1 || !video_infos[0].2 || !ref_audios.is_empty() {
                return Err(BadRequest::new(
                    "仅在传入 1 段带音轨参考视频且无独立参考音频时支持保留原声。",
                ));
            }
        }
    }

    let seed = if count == 1 {
        Some(parse_seed(data.get("seed"))?)
    } else {
        None
    };

    let mut selection_resolution = resolution_value.clone();
    let mut selection_aspect = aspect_value.clone();
    let mut width: i64 = 0;
    let mut height: i64 = 0;
    let custom = resolution_value.as_str() == Some("custom");
    if custom {
        let width_value = data.get("width").and_then(strict_int);
        let height_value = data.get("height").and_then(strict_int);
        let valid = |size: Option<i64>| {
            size.map(|s| (32..=1344).contains(&s) && s % 32 == 0)
                .unwrap_or(false)
        };
        if !valid(width_value) || !valid(height_value) {
            return Err(BadRequest::new(
                "宽度和高度须为 32 至 1344 像素内的 32 倍数。",
            ));
        }
        width = width_value.unwrap();
        height = height_value.unwrap();
        if width * height > 1344 * 768 {
            return Err(BadRequest::new(
                "自定义尺寸的总像素不能超过 H3 原生档的 1344×768。",
            ));
        }
    } else {
        let ok = resolution_value
            .as_str()
            .map(|r| RESOLUTION_PRESETS_KEYS.contains(&r))
            .unwrap_or(false);
        if !ok {
            return Err(BadRequest::new("请选择可用的分辨率。"));
        }
    }
    if let Some(output_format) = data.get("output_format")
        && !output_format.is_null()
    {
        if !custom || !output_format.is_object() {
            return Err(BadRequest::new("画面比例配置无效。"));
        }
        let preset = output_format
            .get("resolution")
            .and_then(|v| v.as_str())
            .filter(|p| RESOLUTION_PRESETS_KEYS.contains(p));
        let ratio = output_format
            .get("aspect")
            .and_then(|v| v.as_str())
            .filter(|r| RATIO_OPTIONS.contains(r));
        let (Some(preset), Some(ratio)) = (preset, ratio) else {
            return Err(BadRequest::new("请选择可用的画面比例和分辨率。"));
        };
        let (max_width, max_height) = resolution_preset(preset, "wide").unwrap_or((1344, 768));
        if width * height > (max_width as i64) * (max_height as i64) {
            return Err(BadRequest::new("画面尺寸超出所选分辨率档。"));
        }
        selection_resolution = json!(preset);
        selection_aspect = json!(ratio);
    }

    let _guard = app().submit_lock.lock().unwrap();
    if use_first && !non_null(data.get("image")) {
        return Err(BadRequest::new("请上传首帧。"));
    }
    if use_last && !non_null(data.get("last_image")) {
        return Err(BadRequest::new("请上传尾帧。"));
    }
    let first = if use_first {
        Some(media::read_image(
            data.get("image").unwrap_or(&Value::Null),
        )?)
    } else {
        None
    };
    let last = if use_last {
        Some(media::read_image(
            data.get("last_image").unwrap_or(&Value::Null),
        )?)
    } else {
        None
    };
    let ref_images: Vec<image::RgbImage> = references
        .iter()
        .map(media::read_image)
        .collect::<Result<_, _>>()?;
    let mut aspect = aspect;
    if !custom {
        if aspect == "auto" {
            let ratio = if let Some(img) = ref_images.first() {
                img.width() as f64 / img.height() as f64
            } else if let Some((vw, vh, _)) = video_infos.first() {
                *vw as f64 / *vh as f64
            } else if let Some(img) = &first {
                img.width() as f64 / img.height() as f64
            } else if let Some(img) = &last {
                img.width() as f64 / img.height() as f64
            } else {
                16.0 / 9.0
            };
            aspect = if ratio > 1.15 {
                "wide".into()
            } else if ratio < 0.87 {
                "tall".into()
            } else {
                "square".into()
            };
        }
        let resolution_name = resolution_value.as_str().unwrap_or("compact");
        let (w, h) = resolution_preset(resolution_name, &aspect).unwrap_or((608, 352));
        width = w as i64;
        height = h as i64;
    }
    let mut filenames: Vec<String> = Vec::new();
    let mut first_name = String::new();
    let mut last_name = String::new();
    let mut failed = false;
    if let Some(img) = &first {
        match media::save_image(img) {
            Ok(name) => {
                first_name = name.clone();
                filenames.push(name);
            }
            Err(_) => failed = true,
        }
    }
    if !failed && let Some(img) = &last {
        match media::save_image(img) {
            Ok(name) => {
                last_name = name.clone();
                filenames.push(name);
            }
            Err(_) => failed = true,
        }
    }
    if !failed {
        for img in &ref_images {
            match media::save_image(img) {
                Ok(name) => filenames.push(name),
                Err(_) => {
                    failed = true;
                    break;
                }
            }
        }
    }
    if failed {
        for name in &filenames {
            let _ = std::fs::remove_file(cfg().uploads.join(name));
        }
        return Ok(message(500, "无法保存输入图片，请检查本机存储空间。"));
    }
    let mut settings = json!({
        "resolution": selection_resolution,
        "aspect": selection_aspect,
        "model": TELA_VIDEO_MODEL,
        "mode": mode,
        "profile": profile,
        "width": width,
        "height": height,
        "frames": export_frames.unwrap_or(frames),
        "generation_frames": frames,
        "fps": OUTPUT_FPS,
        "audio": audio,
        "sampler": sampler,
        "steps": steps,
    });
    if frames > SHORT_MAX_FRAMES
        && audio
        && data.get("dialogue_balance") == Some(&Value::Bool(true))
        && ref_audio_mode != "forced"
        && DIALOGUE_TAG.is_match(&prompt)
    {
        settings["dialogue_balance"] = json!(true);
    }
    if is_reference && !ref_videos.is_empty() {
        settings["ref_audio_mode"] = json!(ref_audio_mode);
        settings["ref_video_count"] = json!(ref_videos.len());
    }
    if is_reference && !ref_audios.is_empty() {
        settings["ref_audio_count"] = json!(ref_audios.len());
    }
    let ref_payload: Vec<String> = if is_reference {
        filenames.clone()
    } else {
        Vec::new()
    };
    let vid_payload: Vec<String> = if is_reference {
        ref_videos
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect()
    } else {
        Vec::new()
    };
    let aud_payload: Vec<String> = if is_reference {
        ref_audios
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect()
    } else {
        Vec::new()
    };
    let ref_mode_payload = if is_reference {
        ref_audio_mode.as_str()
    } else {
        "generate"
    };
    enqueue_tela(
        kind,
        &mut settings,
        &prompt,
        &filenames,
        seed,
        count,
        &first_name,
        &last_name,
        &ref_payload,
        &vid_payload,
        &aud_payload,
        ref_mode_payload,
        prompt_versions.as_ref(),
    )
}

fn read_record(job: &str) -> Option<Value> {
    if !JOB_ID.is_match(job) {
        return None;
    }
    let text = std::fs::read_to_string(cfg().records.join(format!("{job}.json"))).ok()?;
    serde_json::from_str::<Value>(&text).ok()
}

pub fn submit_extend(job: &str, data: &Value) -> Api {
    let Some(_) = data.as_object() else {
        return Err(BadRequest::new("提交格式无效。"));
    };
    if !tela_status()
        .get("extend")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        return Ok(message(503, "Tela 无缝续写引擎尚未就绪。"));
    }
    let Some(record) = read_record(job) else {
        return Ok(message(404, "找不到这条生成记录。"));
    };
    let filename = record
        .get("video")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if records::media_type(Some(&filename)) != Some("video")
        || !cfg().outputs.join(&filename).is_file()
    {
        return Ok(message(404, "找不到可续写的视频成品。"));
    }
    let prompt_text = match data.get("prompt").and_then(|v| v.as_str()) {
        Some(text)
            if !text.trim().is_empty() && text.trim().chars().count() <= MAX_PROMPT_CHARS =>
        {
            text.trim().to_string()
        }
        _ => {
            return Err(BadRequest::new(format!(
                "请输入 1 到 {MAX_PROMPT_CHARS} 字的续写提示词。"
            )));
        }
    };
    let prompt_versions = read_prompt_versions(data, &prompt_text)?;
    let seconds =
        strict_int(data.get("seconds").unwrap_or(&json!(8))).filter(|s| (3..=15).contains(s));
    let Some(seconds) = seconds else {
        return Err(BadRequest::new("无缝续写时长请选择 3 到 15 秒之间的整数。"));
    };
    let audio = match data.get("audio").cloned().unwrap_or(json!(true)) {
        Value::Bool(b) => b,
        _ => return Err(BadRequest::new("请选择带声音或静音。")),
    };
    if audio && !cfg().weights.join("vae").join(AUDIO_VAE).is_file() {
        return Err(BadRequest::new("本机的 H3 音频解码模型尚未安装。"));
    }
    let seed = parse_seed(data.get("seed"))?;
    let source_path = cfg().outputs.join(&filename);
    let Ok(probed) = media::probe(&source_path) else {
        return Ok(message(422, "无法读取原视频参数。"));
    };
    let duration_us = probed.duration_us();
    let Some(video) = probed.video else {
        return Ok(message(422, "无法读取原视频参数。"));
    };
    let orig_w = video.width;
    let orig_h = video.height;
    let orig_fps = video.fps.unwrap_or(24.0);
    let orig_frames = if video.frames != 0 {
        video.frames as i64
    } else if let Some(us) = duration_us {
        ((us / 1_000_000.0) * orig_fps).round_ties_even() as i64
    } else {
        0
    };
    if orig_frames < 5 {
        return Ok(message(400, "原视频帧数不足，无法进行多帧续写。"));
    }
    let export_frames = seconds * OUTPUT_FPS;
    let anchor_frames = if orig_frames >= 39 { 39 } else { 5 };
    let frames = render::extend_frame_count(export_frames, anchor_frames);
    let (width, height) = fit_h3_video_size(orig_w, orig_h);
    let settings = json!({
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
    });
    let metadata = json!({
        "image": Value::Null,
        "prompt": prompt_text,
        "prompt_versions": prompt_versions.unwrap_or(Value::Null),
    });
    let request = json!({
        "source": filename,
        "prompt": prompt_text,
        "width": width,
        "height": height,
        "frames": frames,
        "export_frames": export_frames,
        "anchor_frames": anchor_frames,
        "audio": audio,
    });
    let _guard = app().submit_lock.lock().unwrap();
    enqueue_generation("extend", request, settings, metadata, &[], Some(seed), 1)
}

pub fn submit_dub(job: &str, data: &Value) -> Api {
    let Some(_) = data.as_object() else {
        return Err(BadRequest::new("提交格式无效。"));
    };
    if !tela_status()
        .get("dub")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        return Ok(message(503, "Tela 无损配音引擎尚未就绪。"));
    }
    let Some(record) = read_record(job) else {
        return Ok(message(404, "找不到这条生成记录。"));
    };
    let filename = record
        .get("video")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if records::media_type(Some(&filename)) != Some("video")
        || !cfg().outputs.join(&filename).is_file()
    {
        return Ok(message(404, "找不到可配音的视频成品。"));
    }
    let prompt_text = match data.get("prompt").and_then(|v| v.as_str()) {
        Some(text)
            if !text.trim().is_empty() && text.trim().chars().count() <= MAX_PROMPT_CHARS =>
        {
            text.trim().to_string()
        }
        _ => {
            return Err(BadRequest::new(format!(
                "请输入 1 到 {MAX_PROMPT_CHARS} 字的配音或音效提示词。"
            )));
        }
    };
    let prompt_versions = read_prompt_versions(data, &prompt_text)?;
    let seed = parse_seed(data.get("seed"))?;
    let source_path = cfg().outputs.join(&filename);
    let Ok(probed) = media::probe(&source_path) else {
        return Ok(message(422, "无法读取原视频参数。"));
    };
    let duration_us = probed.duration_us();
    let Some(video) = probed.video else {
        return Ok(message(422, "无法读取原视频参数。"));
    };
    let orig_w = video.width;
    let orig_h = video.height;
    let orig_fps = video.fps.map(round3).unwrap_or(OUTPUT_FPS as f64);
    let orig_frames = if video.frames != 0 {
        video.frames as i64
    } else if let Some(us) = duration_us {
        ((us / 1_000_000.0) * orig_fps).round_ties_even() as i64
    } else {
        0
    };
    if orig_frames < 5 {
        return Ok(message(400, "原视频帧数不足 5 帧，无法进行无损配音。"));
    }
    let settings = json!({
        "model": TELA_VIDEO_MODEL,
        "mode": "dub",
        "profile": TELA_REF2VA_PROFILE,
        "width": orig_w,
        "height": orig_h,
        "frames": orig_frames,
        "fps": orig_fps,
        "audio": true,
        "sampler": "lcm",
        "steps": 6,
        "dub_source": filename,
        "dub_parent": job,
    });
    let metadata = json!({
        "image": Value::Null,
        "prompt": prompt_text,
        "prompt_versions": prompt_versions.unwrap_or(Value::Null),
    });
    let request = json!({"source": filename, "prompt": prompt_text});
    let _guard = app().submit_lock.lock().unwrap();
    enqueue_generation("dub", request, settings, metadata, &[], Some(seed), 1)
}

fn normalize_method(method: Option<&str>) -> Option<&str> {
    match method {
        Some("relayvsr") => Some("relayvsr_x2"),
        other => other,
    }
}

fn upscale_method_invalid(method: Option<&str>) -> bool {
    !matches!(
        method,
        None | Some("relayvsr_x2" | "relayvsr_1080p" | "relayvsr_2k" | "relayvsr_x4")
    )
}

pub fn submit_upscale(job: &str, method: Option<&str>) -> Api {
    let method = normalize_method(method);
    if upscale_method_invalid(method) {
        return Ok(message(400, "请选择可用的 RelayVSR 放大模式。"));
    }
    let Some(record) = read_record(job) else {
        return Ok(message(404, "找不到这条生成记录。"));
    };
    let filename = ["output_image", "video"]
        .iter()
        .find_map(|key| {
            record
                .get(*key)
                .filter(|v| truthy(v))
                .and_then(|v| v.as_str())
                .map(str::to_string)
        })
        .unwrap_or_default();
    let media = records::media_type(Some(&filename));
    if media.is_none() || !cfg().outputs.join(&filename).is_file() {
        return Ok(message(404, "找不到可放大的成品。"));
    }
    let mut settings = record
        .get("settings")
        .and_then(|s| s.as_object())
        .cloned()
        .unwrap_or_default();
    let image = media == Some("output_image");
    let method: String = match method {
        Some(m) => m.to_string(),
        None => {
            if !image && upscale::upscale_available("relayvsr_x2") {
                "relayvsr_x2".into()
            } else {
                "relayvsr_2k".into()
            }
        }
    };
    if !upscale::upscale_available(&method) {
        return Ok(message(503, "所选 RelayVSR 模型尚未就绪，请稍后查看。"));
    }
    let source = cfg().outputs.join(&filename);
    let dims: Result<(u32, u32), ()> = if image {
        image::image_dimensions(&source).map_err(|_| ())
    } else {
        media::probe(&source)
            .ok()
            .and_then(|p| p.video.map(|v| (v.width, v.height)))
            .ok_or(())
    };
    let Ok((orig_w, orig_h)) = dims else {
        return Ok(message(422, "无法读取成品的尺寸。"));
    };
    let (width, height, scale, target_long) = upscale_target_size(orig_w, orig_h, &method);
    let mode = record
        .get("mode")
        .and_then(|v| v.as_str())
        .filter(|m| !m.is_empty())
        .or_else(|| {
            settings
                .get("mode")
                .and_then(|v| v.as_str())
                .filter(|m| !m.is_empty())
        })
        .unwrap_or(if image { "text_image" } else { "text" })
        .to_string();
    settings.remove("elapsed_ms");
    settings.remove("upscale_target");
    settings.remove("upscale_scale");
    settings.insert("mode".into(), json!(mode));
    settings.insert("upscale_source".into(), json!(filename));
    settings.insert("upscale_parent".into(), json!(job));
    settings.insert("upscale_method".into(), json!(method));
    settings.insert("upscale_scale".into(), json!(scale));
    settings.insert("upscaled_width".into(), json!(width));
    settings.insert("upscaled_height".into(), json!(height));
    if let Some(target) = target_long {
        settings.insert("upscale_target".into(), json!(target));
    }
    let mut metadata = Map::new();
    for field in [
        "image",
        "last_image",
        "prompt",
        "reference_images",
        "prompt_versions",
    ] {
        if let Some(value) = record.get(field) {
            metadata.insert(field.into(), value.clone());
        }
    }
    metadata.entry("image").or_insert(Value::Null);
    let request = json!({
        "source": filename,
        "image": image,
        "width": width,
        "height": height,
        "method": method,
    });
    let _guard = app().submit_lock.lock().unwrap();
    enqueue_generation(
        "upscale",
        request,
        Value::Object(settings),
        Value::Object(metadata),
        &[],
        Some(0),
        1,
    )
}

fn clean_upload_name(original_name: &str, fallback: &str) -> String {
    let raw = if original_name.is_empty() {
        fallback
    } else {
        original_name
    };
    let name: String = path_name(raw).chars().take(120).collect();
    if name.is_empty() {
        fallback.to_string()
    } else {
        name
    }
}

pub fn submit_upscale_upload(temp_path: &Path, original_name: &str, method: Option<&str>) -> Api {
    let cleanup = || {
        let _ = std::fs::remove_file(temp_path);
    };
    let method = normalize_method(method);
    if upscale_method_invalid(method) {
        cleanup();
        return Ok(message(400, "请选择可用的 RelayVSR 放大模式。"));
    }
    let method: String = match method {
        Some(m) => m.to_string(),
        None => {
            if upscale::upscale_available("relayvsr_x2") {
                "relayvsr_x2".into()
            } else {
                "relayvsr_2k".into()
            }
        }
    };
    if !upscale::upscale_available(&method) {
        cleanup();
        return Ok(message(503, "所选 RelayVSR 模型尚未就绪，请稍后查看。"));
    }
    let clean_name = clean_upload_name(original_name, "本地文件");
    let ext = path_suffix(&clean_name).to_lowercase();
    let uploads = &cfg().uploads;
    let result: Result<(u16, Value), BadRequest> = (|| {
        let mut is_image = false;
        let mut saved_name: Option<String> = None;
        let mut orig_w = 0u32;
        let mut orig_h = 0u32;
        let mut vid_frames: Option<i64> = None;
        let mut vid_fps: Option<f64> = None;
        let mut has_audio: Option<bool> = None;

        if let Ok(reader) =
            image::ImageReader::open(temp_path).and_then(|r| r.with_guessed_format())
            && let Some(format) = reader.format()
            && UPSCALE_IMAGE_FORMATS.contains(&crate::media::format_name(format))
            && let Ok((w, h)) = reader.into_dimensions()
        {
            if w as u64 * h as u64 > 48_000_000 {
                return Ok((
                    400,
                    json!({"message": "图片像素过大，请上传 4800 万像素以内的图片。"}),
                ));
            }
            if let Ok(img) = media::decode_image_file(temp_path) {
                let rgb = img.to_rgb8();
                let name = format!("{}.png", crate::util::uuid4_simple());
                if media::save_png(&rgb, &uploads.join(&name)).is_ok() {
                    orig_w = rgb.width();
                    orig_h = rgb.height();
                    saved_name = Some(name);
                    is_image = true;
                } else {
                    let _ = std::fs::remove_file(uploads.join(&name));
                }
            }
        }
        if !is_image {
            let probed = match media::probe(temp_path) {
                Ok(probe) => probe,
                Err(_) => {
                    return Ok((
                        400,
                        json!({"message": "无法识别该文件，请上传常见图片（JPG/PNG/WebP）或视频（MP4/MOV/MKV/WebM）。"}),
                    ));
                }
            };
            let Some(video) = probed.video else {
                return Ok((
                    400,
                    json!({"message": "请上传有效的图片（JPG/PNG/WebP）或视频（MP4/MOV/MKV/WebM）。"}),
                ));
            };
            orig_w = video.width;
            orig_h = video.height;
            if orig_w == 0 || orig_h == 0 {
                return Ok((400, json!({"message": "无法读取视频分辨率。"})));
            }
            if video.frames != 0 {
                vid_frames = Some(video.frames as i64);
            }
            vid_fps = video.fps.map(round3);
            has_audio = Some(probed.audio.is_some());
            let vid_ext = if UPSCALE_VIDEO_EXTS.contains(&ext.as_str()) {
                ext.as_str()
            } else {
                ".mp4"
            };
            let name = format!("{}{}", crate::util::uuid4_simple(), vid_ext);
            if std::fs::rename(temp_path, uploads.join(&name)).is_err() {
                return Ok((
                    500,
                    json!({"message": "保存上传文件失败，请检查磁盘空间。"}),
                ));
            }
            saved_name = Some(name);
        }
        let Some(saved_name) = saved_name else {
            return Ok((
                400,
                json!({"message": "无法识别该文件，请上传常见图片（JPG/PNG/WebP）或视频（MP4/MOV/MKV/WebM）。"}),
            ));
        };
        let (width, height, scale, target_long) = upscale_target_size(orig_w, orig_h, &method);
        let mut settings = json!({
            "mode": if is_image { "edit_image" } else { "first" },
            "model": method,
            "width": orig_w,
            "height": orig_h,
            "upscale_source": saved_name,
            "upscale_source_url": format!("/uploads/{saved_name}"),
            "upscale_upload": true,
            "source_name": clean_name,
            "upscale_method": method,
            "upscale_scale": scale,
            "upscaled_width": width,
            "upscaled_height": height,
        });
        if let Some(target) = target_long {
            settings["upscale_target"] = json!(target);
        }
        if !is_image {
            if let Some(frames) = vid_frames {
                settings["frames"] = json!(frames);
            }
            if let Some(fps) = vid_fps {
                settings["fps"] = json!(fps);
            }
            if let Some(audio) = has_audio {
                settings["audio"] = json!(audio);
            }
        }
        let metadata = json!({
            "image": if is_image { json!(saved_name) } else { Value::Null },
            "prompt": format!("本地导入放大 · {clean_name}"),
        });
        let request = json!({
            "source": saved_name,
            "image": is_image,
            "width": width,
            "height": height,
            "method": method,
            "from_input": true,
        });
        let _guard = app().submit_lock.lock().unwrap();
        enqueue_generation(
            "upscale",
            request,
            settings,
            metadata,
            std::slice::from_ref(&saved_name),
            Some(0),
            1,
        )
    })();
    cleanup();
    result
}

pub fn upload_reference_media(temp_path: &Path, original_name: &str) -> (u16, Value) {
    let clean_name = clean_upload_name(original_name, "参考素材");
    let ext = path_suffix(&clean_name).to_lowercase();
    let file_size = std::fs::metadata(temp_path).map(|m| m.len()).unwrap_or(0);
    let outcome: Result<(String, Value), (u16, Value)> = (|| {
        let probed = media::probe(temp_path)
            .map_err(|_| message(400, "无法解析该音视频文件，请换一个常见格式重试。"))?;
        let has_video = probed.video.is_some() && !REF_AUDIO_EXTS.contains(&ext.as_str());
        let has_audio = probed.audio.is_some();
        if has_video {
            let video = probed.video.clone().unwrap();
            if video.width == 0 || video.height == 0 {
                return Err(message(400, "无法读取参考视频的分辨率。"));
            }
            if file_size > MAX_REFERENCE_VIDEO_BYTES {
                return Err(message(413, "单个参考视频最大支持 200 MB。"));
            }
            let fps = round3(video.fps.unwrap_or(24.0));
            let duration_us = probed.duration_us();
            let mut frames = video.frames as i64;
            if frames == 0
                && let Some(us) = duration_us
            {
                frames = ((us / 1_000_000.0) * fps).round_ties_even() as i64;
            }
            let duration = match duration_us {
                Some(us) if us != 0.0 => round2(us / 1_000_000.0),
                _ if frames != 0 => round2(frames as f64 / fps.max(1.0)),
                _ => 0.0,
            };
            if frames < 1 {
                return Err(message(400, "参考视频内容无效或不含有效帧。"));
            }
            let target_ext = if UPSCALE_VIDEO_EXTS.contains(&ext.as_str()) {
                ext.clone()
            } else {
                ".mp4".to_string()
            };
            let payload = json!({
                "kind": "video", "name": clean_name, "width": video.width, "height": video.height,
                "frames": frames, "fps": fps, "duration": duration,
                "has_audio": has_audio, "size": file_size,
            });
            Ok((target_ext, payload))
        } else if has_audio {
            if file_size > MAX_REFERENCE_AUDIO_BYTES {
                return Err(message(413, "单个参考音频最大支持 50 MB。"));
            }
            let aud = probed.audio.clone().unwrap();
            let duration = probed
                .duration_us()
                .filter(|us| *us != 0.0)
                .map(|us| round2(us / 1_000_000.0))
                .unwrap_or(0.0);
            let target_ext = if REF_AUDIO_EXTS.contains(&ext.as_str()) {
                ext.clone()
            } else {
                ".wav".to_string()
            };
            let payload = json!({
                "kind": "audio", "name": clean_name, "duration": duration,
                "sample_rate": aud.rate, "channels": aud.channels, "size": file_size,
            });
            Ok((target_ext, payload))
        } else {
            Err(message(
                400,
                "无法识别该文件，请上传常见视频（MP4/MOV/MKV/WebM）或音频（WAV/MP3/FLAC/M4A/OGG）。",
            ))
        }
    })();
    let reply = match outcome {
        Ok((target_ext, mut payload)) => {
            let saved_name = format!("{}{}", crate::util::uuid4_simple(), target_ext);
            match std::fs::rename(temp_path, cfg().uploads.join(&saved_name)) {
                Ok(()) => {
                    if let Some(map) = payload.as_object_mut() {
                        map.insert("id".into(), json!(saved_name));
                        map.insert("url".into(), json!(format!("/uploads/{saved_name}")));
                    }
                    (200, payload)
                }
                Err(_) => message(500, "保存上传文件失败，请检查磁盘空间。"),
            }
        }
        Err(reply) => reply,
    };
    let _ = std::fs::remove_file(temp_path);
    reply
}

pub fn submit_frame_refine(data: &Value) -> Api {
    if !data.is_object() {
        return Err(BadRequest::new("提交格式无效。"));
    }
    if !upscale::upscale_available("relayvsr_2k") {
        return Ok(message(503, "RelayVSR 4× 精修模型尚未就绪。"));
    }
    let image = media::read_image(data.get("image").unwrap_or(&Value::Null))?;
    let orig_w = image.width();
    let orig_h = image.height();
    let (width, height) = supersample_size(orig_w, orig_h, Some(UPSCALE_2K_LONG));
    let prompt_text = match data.get("prompt").and_then(|v| v.as_str()) {
        Some(text) if !text.trim().is_empty() => {
            text.trim().chars().take(MAX_PROMPT_CHARS).collect()
        }
        _ => "视频帧 RelayVSR 4× 超采精修".to_string(),
    };
    let prompt_versions = read_prompt_versions(data, &prompt_text)?;
    let _guard = app().submit_lock.lock().unwrap();
    let filename = match media::save_image(&image) {
        Ok(name) => name,
        Err(_) => return Ok(message(500, "无法保存截取的视频帧，请检查本机存储空间。")),
    };
    let settings = json!({
        "mode": "edit_image",
        "model": "relayvsr_2k",
        "width": orig_w,
        "height": orig_h,
        "upscale_method": "relayvsr_2k",
        "upscale_scale": 4,
        "upscale_target": UPSCALE_2K_LONG,
        "upscaled_width": width,
        "upscaled_height": height,
        "frame_refine": true,
    });
    let metadata = json!({
        "image": filename,
        "prompt": prompt_text,
        "prompt_versions": prompt_versions.unwrap_or(Value::Null),
    });
    let request = json!({
        "source": filename,
        "image": true,
        "width": width,
        "height": height,
        "method": "relayvsr_2k",
        "from_input": true,
    });
    enqueue_generation(
        "upscale",
        request,
        settings,
        metadata,
        std::slice::from_ref(&filename),
        Some(0),
        1,
    )
}

// ── job execution / archiving ──────────────────────────────────────────────

pub fn output_exists(entry: &Value) -> bool {
    entry
        .get("output")
        .and_then(|o| o.as_str())
        .map(|name| cfg().outputs.join(name).is_file())
        .unwrap_or(false)
}

fn string_list(map: &Map<String, Value>, key: &str) -> Vec<Value> {
    map.get(key)
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
}

fn job_log(data: &Path, job: &str) -> PathBuf {
    data.join("logs").join(format!("{job}.log"))
}

fn finish_log(
    data: &Path,
    job: &str,
    upscale: bool,
    elapsed: i64,
    error: Option<&str>,
) -> Option<String> {
    let path = job_log(data, job);
    let latest = data.join(if upscale { "upscale.log" } else { "tela.log" });
    // Keep the legacy latest log, but a later job must never overwrite a failure.
    let Some(err) = error else {
        if path.exists()
            && let Err(e) = std::fs::rename(&path, &latest)
        {
            eprintln!("Cannot update latest log for {job}: {e}");
        }
        return None;
    };
    let reason = if err.starts_with("GPU out of memory:") {
        "可用显存不足。请释放显存后重试。"
    } else if err.starts_with("Host RAM insufficient:") {
        "系统内存不足。请释放内存后重试。"
    } else if upscale {
        "高清放大失败。"
    } else {
        "Tela 生成失败。"
    };
    let saved = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .and_then(|mut f| writeln!(f, "\nJob {job} failed after {elapsed} ms: {err}"));
    if let Err(e) = saved {
        eprintln!("Cannot save error log for {job}: {e}");
        return Some(format!("{reason}错误日志写入失败。"));
    }
    if let Err(e) = std::fs::copy(&path, &latest) {
        eprintln!("Cannot update latest log for {job}: {e}");
    }
    Some(format!("{reason}日志：data/logs/{job}.log"))
}

#[test]
fn next_job_preserves_failure_log_and_does_not_inherit_oom() {
    let data = std::env::temp_dir().join(crate::util::uuid4_simple());
    std::fs::create_dir_all(data.join("logs")).unwrap();
    let first = job_log(&data, "first");
    std::fs::write(&first, "diagnostic").unwrap();
    let msg = finish_log(
        &data,
        "first",
        false,
        10,
        Some("GPU out of memory: tela.exe exited with code 1."),
    )
    .unwrap();
    assert!(msg.contains("显存不足") && msg.contains("data/logs/first.log"));
    let other = finish_log(
        &data,
        "other",
        false,
        20,
        Some("ffmpeg exited with code 1."),
    )
    .unwrap();
    assert!(!other.contains("显存不足"));
    std::fs::write(job_log(&data, "ok"), "saved").unwrap();
    assert!(finish_log(&data, "ok", false, 30, None).is_none());
    assert_eq!(
        std::fs::read_to_string(data.join("tela.log")).unwrap(),
        "saved"
    );
    let log = std::fs::read_to_string(first).unwrap();
    assert!(log.contains("diagnostic") && log.contains("code 1"));
    for name in ["logs/first.log", "logs/other.log", "tela.log"] {
        std::fs::remove_file(data.join(name)).unwrap();
    }
    std::fs::remove_dir(data.join("logs")).unwrap();
    std::fs::remove_dir(data).unwrap();
}

pub fn archive_entry(
    entry: &Value,
    elapsed: Option<i64>,
    error: Option<String>,
) -> std::io::Result<()> {
    let c = cfg();
    let job = entry
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if c.records.join(format!("{job}.json")).is_file() {
        return Ok(());
    }
    let mut metadata = entry.get("metadata").cloned().unwrap_or(json!({}));
    if let Some(elapsed) = elapsed
        && let Value::Object(map) = &mut metadata
    {
        let mut settings = map
            .get("settings")
            .and_then(|s| s.as_object())
            .cloned()
            .unwrap_or_default();
        settings.insert("elapsed_ms".into(), json!(elapsed));
        map.insert("settings".into(), Value::Object(settings));
    }
    let output_name = entry.get("output").and_then(|v| v.as_str()).unwrap_or("");
    let output = if c.outputs.join(output_name).is_file() {
        Some(output_name)
    } else {
        None
    };
    let error = elapsed.and_then(|ms| {
        let upscale = entry.get("type").and_then(Value::as_str) == Some("upscale");
        finish_log(&c.data, &job, upscale, ms, error.as_deref())
    });
    let meta = metadata.as_object().cloned().unwrap_or_default();
    let reference_images = string_list(&meta, "reference_images");
    let reference_videos = string_list(&meta, "reference_videos");
    let reference_audios = string_list(&meta, "reference_audios");
    records::save_record(records::RecordInput {
        job: &job,
        output_name: output,
        image: meta.get("image").and_then(|v| v.as_str()),
        last_image: meta.get("last_image").and_then(|v| v.as_str()),
        prompt: meta.get("prompt").and_then(|v| v.as_str()).unwrap_or(""),
        settings: meta.get("settings"),
        reference_images: &reference_images,
        reference_videos: &reference_videos,
        reference_audios: &reference_audios,
        error: error.as_deref(),
        created_at: entry.get("created_at").and_then(|v| v.as_f64()),
        prompt_versions: meta.get("prompt_versions"),
    })?;
    if !c.records.join(format!("{job}.json")).is_file() {
        return Err(std::io::Error::other(
            "The generation record could not be archived.",
        ));
    }
    Ok(())
}

struct StageGuard(PathBuf);

impl Drop for StageGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn create_stage() -> Result<StageGuard, RenderError> {
    let c = cfg();
    let _ = std::fs::create_dir_all(&c.outputs);
    let nonce: String = crate::util::uuid4_simple().chars().take(8).collect();
    let path = c.outputs.join(format!(".lumina-{nonce}"));
    std::fs::create_dir(&path).map_err(|e| RenderError::msg(e.to_string()))?;
    Ok(StageGuard(path))
}

fn build_h3_request(request: &Value) -> Result<H3Request, RenderError> {
    let get_str = |key: &str| {
        request
            .get(key)
            .and_then(|v| v.as_str())
            .map(str::to_string)
    };
    let opt_name = |key: &str| {
        request
            .get(key)
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let names = |key: &str| -> Vec<String> {
        request
            .get(key)
            .and_then(|v| v.as_array())
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    };
    Ok(H3Request {
        kind: get_str("kind").unwrap_or_default(),
        prompt: get_str("prompt").unwrap_or_default(),
        width: request.get("width").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
        height: request.get("height").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
        frames: request.get("frames").and_then(|v| v.as_i64()).unwrap_or(1),
        export_frames: request
            .get("export_frames")
            .and_then(|v| v.as_i64())
            .unwrap_or_else(|| request.get("frames").and_then(|v| v.as_i64()).unwrap_or(1)),
        steps: request.get("steps").and_then(|v| v.as_i64()).unwrap_or(0),
        sampler: get_str("sampler").unwrap_or_default(),
        seed: request.get("seed").and_then(|v| v.as_u64()).unwrap_or(0),
        audio: request
            .get("audio")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        image: opt_name("image"),
        last_image: opt_name("last_image"),
        reference_images: names("reference_images"),
        reference_videos: names("reference_videos"),
        reference_audios: names("reference_audios"),
        ref_audio_mode: get_str("ref_audio_mode").unwrap_or_else(|| "generate".into()),
        window_frames: request.get("window_frames").and_then(|v| v.as_i64()),
        dialogue_balance: request
            .get("dialogue_balance")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        inputs: PathBuf::from(get_str("inputs").unwrap_or_default()),
    })
}

/// Wrap render events the way server.py's `execute_entry` did: `loading` and
/// `sampling` payloads are nested under their phase key (the frontend reads
/// `result.loading.percent` / `result.sampling.eta_sec`); decode/export events
/// only set `exporting: true`.
fn wrap_progress(event: Value) -> Value {
    if event.get("upscale_progress").is_some() {
        return event;
    }
    let phase = event
        .get("phase")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let mut payload = json!({"phase": phase});
    if phase == "waiting_vram" {
        payload["message"] = json!("显存不足，任务保留在队首。每 30 秒自动重试，最多等待 1 小时。");
    } else if phase == "retrying_vram" {
        return json!({"phase": "loading", "message": "正在重新检查可用显存。"});
    } else if phase == "loading" || phase == "sampling" {
        let mut nested = Map::new();
        if let Value::Object(map) = &event {
            for key in ["step", "total", "percent", "eta_sec"] {
                if let Some(value) = map.get(key) {
                    nested.insert(key.to_string(), value.clone());
                }
            }
        }
        payload[phase.as_str()] = Value::Object(nested);
    } else if phase == "decoding" || phase == "exporting" {
        payload["exporting"] = json!(true);
    }
    payload
}

pub fn execute_entry(
    entry: &Value,
    update: &(dyn Fn(Value) + Send + Sync),
    cancelled: &Cancelled<'_>,
) -> Result<(), RenderError> {
    let c = cfg();
    let id = entry.get("id").and_then(|v| v.as_str()).unwrap_or("");
    if c.records.join(format!("{id}.json")).is_file() {
        return Ok(());
    }
    let mut request = entry.get("request").cloned().unwrap_or(json!({}));
    let kind = entry
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("h3")
        .to_string();
    let upscale_job = kind == "upscale";
    let log_path = job_log(&c.data, id);
    std::fs::create_dir_all(c.data.join("logs")).map_err(|e| RenderError::msg(e.to_string()))?;
    let mut log_file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
        .map_err(|e| RenderError::msg(e.to_string()))?;
    writeln!(log_file, "Job {id} ({kind}) started at {}", now_secs())
        .map_err(|e| RenderError::msg(e.to_string()))?;
    let stage = create_stage()?;
    let log = Arc::new(Mutex::new(log_file));
    let ctx = RenderCtx {
        stage: &stage.0,
        log: Arc::clone(&log),
        cancelled,
    };

    let report = |event: Value| update(wrap_progress(event));
    let output: Result<PathBuf, RenderError> = if upscale_job {
        let from_input = request.get("from_input").map(truthy).unwrap_or(false);
        if let Value::Object(map) = &mut request {
            map.remove("from_input");
        }
        let source_name = request.get("source").and_then(|v| v.as_str()).unwrap_or("");
        let folder = if from_input { &c.uploads } else { &c.outputs };
        let source = folder.join(source_name);
        let req = UpscaleRequest {
            source,
            image: request
                .get("image")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            width: request.get("width").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
            height: request.get("height").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
            method: request
                .get("method")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
        };
        upscale::upscale_media(&req, &stage.0, &log, &report, cancelled)
    } else if kind == "extend" || kind == "dub" {
        let source_name = request.get("source").and_then(|v| v.as_str()).unwrap_or("");
        let source = c.outputs.join(source_name);
        let prompt = request
            .get("prompt")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let seed = request.get("seed").and_then(|v| v.as_u64()).unwrap_or(0);
        if kind == "extend" {
            let req = ExtendRequest {
                source,
                prompt,
                width: request.get("width").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
                height: request.get("height").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
                frames: request.get("frames").and_then(|v| v.as_i64()).unwrap_or(0),
                export_frames: request
                    .get("export_frames")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0),
                anchor_frames: request
                    .get("anchor_frames")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(5),
                audio: request
                    .get("audio")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                seed,
            };
            render::render_extend(&req, &ctx, Some(&report))
        } else {
            let req = DubRequest {
                source,
                prompt,
                seed,
            };
            render::render_dub(&req, &ctx, Some(&report))
        }
    } else {
        if let Value::Object(map) = &mut request {
            map.insert("inputs".into(), json!(c.uploads.to_string_lossy()));
        }
        let h3 = build_h3_request(&request)?;
        render::render_h3(&h3, &ctx, Some(&report))
    };
    let path = output?;
    check_cancelled(cancelled)?;
    let size = path.metadata().map(|m| m.len()).unwrap_or(0);
    if !path.is_file() || size == 0 {
        return Err(RenderError::msg(
            "The engine did not write a complete output.",
        ));
    }
    let destination = c
        .outputs
        .join(entry.get("output").and_then(|v| v.as_str()).unwrap_or(""));
    std::fs::rename(&path, &destination).map_err(|e| RenderError::msg(e.to_string()))?;
    Ok(())
}

// ── job status helpers ─────────────────────────────────────────────────────

pub fn completed_job_status(output: &str, settings: &Value) -> Value {
    let media = records::media_type(Some(output)).unwrap_or("video");
    let has = |key: &str| settings.get(key).map(truthy).unwrap_or(false);
    let message = if has("frame_refine") {
        "当前帧 RelayVSR 精修完成。"
    } else if has("extend_source") {
        "视频无缝续写完成，原件已保留。"
    } else if has("dub_source") {
        "视频无损配音完成，画面未重新编码。"
    } else if has("upscale_source") {
        "高清放大完成，原件已保留。"
    } else if media == "output_image" {
        "图片已生成。"
    } else {
        "视频已生成。"
    };
    json!({
        "state": "done",
        "message": message,
        media: format!("/media/{output}"),
        "settings": settings,
    })
}

pub fn archived_job_status(job: &str) -> Option<Value> {
    let record = read_record(job)?;
    match record.get("state").and_then(|v| v.as_str()) {
        Some("cancelled") => {
            return Some(
                json!({"state": "cancelled", "message": "任务已取消，可以调整参数后重新生成。"}),
            );
        }
        Some("error") => {
            let text = record
                .get("message")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("生成失败，可重新生成。");
            return Some(json!({"state": "error", "message": text}));
        }
        _ => {}
    }
    let output = ["output_image", "video"].iter().find_map(|key| {
        record
            .get(*key)
            .filter(|v| truthy(v))
            .and_then(|v| v.as_str())
            .map(str::to_string)
    })?;
    if records::media_type(Some(&output)).is_some() && cfg().outputs.join(&output).is_file() {
        let settings = record.get("settings").cloned().unwrap_or(Value::Null);
        return Some(completed_job_status(&output, &settings));
    }
    None
}

pub fn cancel_job(job: &str) -> std::io::Result<(u16, Value)> {
    let state = match active_jobs() {
        Some(queue) => queue.cancel(job)?,
        None => None,
    };
    if state == Some("stopping") {
        return Ok((
            202,
            json!({"state": "stopping", "message": "已请求停止，正在等待引擎结束任务。"}),
        ));
    }
    if state == Some("cancelled") {
        return Ok((
            200,
            json!({"state": "cancelled", "message": "已取消排队。"}),
        ));
    }
    if let Some(archived) = archived_job_status(job)
        && archived.get("state").and_then(|v| v.as_str()) == Some("cancelled")
    {
        return Ok((200, archived));
    }
    Ok((
        409,
        json!({"message": "这条任务已离开队列，正在更新记录。"}),
    ))
}

pub fn job_status(job: &str) -> Value {
    if let Some(queue) = active_jobs() {
        for (item, status) in queue.active() {
            if item.get("id").and_then(|v| v.as_str()) == Some(job) {
                return status;
            }
        }
    }
    archived_job_status(job).unwrap_or(json!({"state": "missing", "message": "找不到这条任务。"}))
}
