//! RelayVSR upscaling pipeline. Port of native_upscale.py.
use crate::config::*;
use crate::media::{self, CREATE_NO_WINDOW};
use crate::render::{Cancelled, Progress, RenderError, check_cancelled, run};
use crate::util::{as_posix, round1};
use serde_json::{Value, json};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const X2_METHODS: [&str; 2] = ["relayvsr", "relayvsr_x2"];
const X4_METHODS: [&str; 3] = ["relayvsr_1080p", "relayvsr_2k", "relayvsr_x4"];

pub fn is_supported_method(method: &str) -> bool {
    X2_METHODS.contains(&method) || X4_METHODS.contains(&method)
}

fn relayvsr_x2() -> (PathBuf, PathBuf) {
    let w = &cfg().weights;
    (
        w.join("diffusion_models")
            .join("relayvsr_x2_lightx2v_int8_convrot.safetensors"),
        w.join("vae").join("relayvsr_flash_vae_x2_fp32.safetensors"),
    )
}

fn resolve_relayvsr_x4() -> PathBuf {
    let w = &cfg().weights;
    let candidates = [
        w.join("diffusion_models")
            .join("relayvsr_x4_int8_convrot.safetensors"),
        w.join("diffusion_models")
            .join("relayvsr_x4_lightx2v_int8_convrot.safetensors"),
    ];
    candidates
        .iter()
        .find(|p| p.is_file())
        .cloned()
        .unwrap_or_else(|| candidates[0].clone())
}

fn relayvsr_x4() -> (PathBuf, PathBuf) {
    (
        resolve_relayvsr_x4(),
        cfg()
            .weights
            .join("vae")
            .join("relayvsr_flash_vae_x4_fp32.safetensors"),
    )
}

pub fn upscale_available(method: &str) -> bool {
    let (checkpoint, vae) = if X2_METHODS.contains(&method) {
        relayvsr_x2()
    } else if X4_METHODS.contains(&method) {
        relayvsr_x4()
    } else {
        return false;
    };
    checkpoint.is_file()
        && vae.is_file()
        && cfg().executable.is_file()
        && media::probe_command_available()
}

pub struct UpscaleRequest {
    pub source: PathBuf,
    pub image: bool,
    pub width: u32,
    pub height: u32,
    pub method: String,
}

struct UpscaleState {
    pct: f64,
    stage: &'static str,
    step_text: String,
    t_start: Instant,
    t_decode: Option<Instant>,
}

fn emit(
    report: &Progress<'_>,
    state: &Mutex<UpscaleState>,
    percent: f64,
    label: &str,
    detail: &str,
    exporting: bool,
    eta_sec: Option<f64>,
) {
    let p = {
        let mut guard = state.lock().unwrap();
        if guard.stage == "waiting_vram" && !exporting {
            return;
        }
        let p = round1(99.9_f64.min(guard.pct.max(percent)));
        guard.pct = p;
        p
    };
    let mut up = json!({"percent": p, "label": label, "detail": detail});
    if let Some(eta) = eta_sec
        && eta >= 1.0
    {
        up["eta_sec"] = json!(eta.round_ties_even() as i64);
    }
    report(json!({
        "phase": if exporting { "exporting" } else { "upscaling" },
        "exporting": exporting,
        "upscale_progress": up,
    }));
}

fn run_ffmpeg_with_progress(
    command: &[String],
    log: &Arc<Mutex<File>>,
    total_frames: i64,
    on_frame: &(dyn Fn(i64, i64) + Sync),
    cancelled: &Cancelled<'_>,
) -> Result<(), RenderError> {
    check_cancelled(cancelled)?;
    let mut cmd = Command::new(&command[0]);
    cmd.args(["-progress", "pipe:1", "-nostats"]);
    cmd.args(&command[1..]);
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::piped());
    let log_handle = log
        .lock()
        .map_err(|_| RenderError::msg("log lock poisoned"))?
        .try_clone()
        .map_err(|e| RenderError::msg(e.to_string()))?;
    cmd.stderr(Stdio::from(log_handle));
    cmd.creation_flags(CREATE_NO_WINDOW);
    let mut child = cmd.spawn().map_err(|e| RenderError::msg(e.to_string()))?;
    let stdout = child.stdout.take();

    let result: Result<(), RenderError> = std::thread::scope(|scope| {
        let reader = stdout.map(|pipe| {
            scope.spawn(move || {
                let buf = BufReader::new(pipe);
                for line in buf.lines().map_while(Result::ok) {
                    let line = line.trim().to_string();
                    if let Some(val) = line.strip_prefix("frame=") {
                        let val = val.trim();
                        if !val.is_empty()
                            && val.bytes().all(|b| b.is_ascii_digit())
                            && let Ok(frame) = val.parse::<i64>()
                        {
                            on_frame(frame, total_frames);
                        }
                    }
                }
            })
        });
        let mut rc = None;
        loop {
            if cancelled() {
                break;
            }
            match child.try_wait() {
                Ok(Some(status)) => {
                    rc = Some(status);
                    break;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(25)),
                Err(e) => {
                    kill(&mut child);
                    return Err(RenderError::msg(e.to_string()));
                }
            }
        }
        if rc.is_none() {
            kill(&mut child);
        }
        if let Some(reader) = reader {
            let _ = reader.join();
        }
        if let Some(status) = rc
            && !status.success()
        {
            return Err(RenderError::msg(format!(
                "ffmpeg exited with code {}.",
                status.code().unwrap_or(-1)
            )));
        }
        Ok(())
    });
    result?;
    check_cancelled(cancelled)?;
    Ok(())
}

fn kill(child: &mut std::process::Child) {
    let pid = child.id().to_string();
    let _ = Command::new("taskkill")
        .args(["/PID", &pid, "/T", "/F"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status();
    if let Ok(None) = child.try_wait() {
        let _ = child.kill();
    }
    let _ = child.wait();
}

pub fn upscale_media(
    req: &UpscaleRequest,
    stage: &Path,
    log: &Arc<Mutex<File>>,
    report: &Progress<'_>,
    cancelled: &Cancelled<'_>,
) -> Result<PathBuf, RenderError> {
    let c = cfg();
    if !is_supported_method(&req.method) {
        return Err(RenderError::msg("Unsupported upscale method."));
    }
    let is_x2 = X2_METHODS.contains(&req.method.as_str());
    let native_scale: u32 = if is_x2 { 2 } else { 4 };
    let tag = if is_x2 {
        "RelayVSR 2×"
    } else {
        "RelayVSR 4×"
    };
    let (checkpoint, vae) = if is_x2 { relayvsr_x2() } else { relayvsr_x4() };

    let (orig_w, orig_h, original_frames, src_audio_codec) = if req.image {
        let dims =
            image::image_dimensions(&req.source).map_err(|e| RenderError::msg(e.to_string()))?;
        (dims.0, dims.1, 0i64, None)
    } else {
        let probed =
            media::probe(&req.source).map_err(|_| RenderError::msg("无法读取原视频参数。"))?;
        let video = probed
            .video
            .ok_or_else(|| RenderError::msg("源视频不包含有效画面轨。"))?;
        let mut frames = video.frames as i64;
        let rate = video.fps;
        if frames == 0
            && let (Some(duration), Some(fps)) = (probed.duration, rate)
        {
            frames = (duration * fps).round_ties_even().max(1.0) as i64;
        }
        (
            video.width,
            video.height,
            frames,
            probed.audio.map(|a| a.codec),
        )
    };

    let full_w = orig_w * native_scale;
    let full_h = orig_h * native_scale;
    let needs_downsample = (req.width, req.height) != (full_w, full_h);
    let tela_cap: f64 = if !req.image && needs_downsample {
        84.0
    } else {
        94.0
    };

    // Empirical RTX 4060 throughput (~0.049 s/(frame*MP) for 2x, ~0.056 s/(frame*MP) for 4x + ~6s init)
    let mp = (full_w as f64 * full_h as f64) / 1_000_000.0;
    let per_frame_mp = if is_x2 { 0.049 } else { 0.056 };
    let est_total_sec = if req.image {
        2.2 + 0.16 * mp
    } else {
        (5.5 + (original_frames.max(1) as f64) * mp * per_frame_mp).max(3.5)
    };
    let est_decode_sec = (est_total_sec * 0.65).max(1.5);

    let state = Mutex::new(UpscaleState {
        pct: 1.0,
        stage: "init",
        step_text: String::new(),
        t_start: Instant::now(),
        t_decode: None,
    });

    emit(
        report,
        &state,
        1.0,
        &format!("准备 {tag}"),
        &format!("{orig_w}×{orig_h} → {full_w}×{full_h}"),
        false,
        None,
    );

    let rendered = stage.join(if req.image {
        "render.png"
    } else {
        "render.mp4"
    });
    let model = format!(
        "{}:x{native_scale}:vae={}:seed=0",
        as_posix(&checkpoint),
        as_posix(&vae)
    );
    let env = crate::render::tela_env(stage, &c.executable);
    // Tela 0.5.26 can skip the penultimate frame on interleaved A/V input.
    // Keep every video packet and remux the original audio only at export.
    let video_only;
    let input = if src_audio_codec.is_some() {
        video_only = stage.join("video-only").with_extension(
            req.source
                .extension()
                .unwrap_or_else(|| std::ffi::OsStr::new("mp4")),
        );
        let demux = [
            "ffmpeg".into(),
            "-v".into(),
            "error".into(),
            "-nostdin".into(),
            "-i".into(),
            req.source.to_string_lossy().into_owned(),
            "-map".into(),
            "0:v:0".into(),
            "-c:v".into(),
            "copy".into(),
            video_only.to_string_lossy().into_owned(),
        ];
        run(&demux, log, None, None, cancelled)?;
        &video_only
    } else {
        &req.source
    };
    let mut command: Vec<String> = vec![
        c.executable.to_string_lossy().into_owned(),
        "render".into(),
        "--offline".into(),
        "-i".into(),
        input.to_string_lossy().into_owned(),
        "--preview".into(),
        "linear".into(),
        "--upscaler".into(),
        model,
        "-o".into(),
        rendered.to_string_lossy().into_owned(),
    ];
    let full_long = full_w.max(full_h);
    let budget: Option<&str> = if !req.image || full_long >= 3840 {
        Some(crate::hardware::profile().upscale.as_str())
    } else {
        None
    };
    if let Some(budget) = budget
        && budget != "auto"
    {
        command.extend(["--vram-budget".to_string(), budget.to_string()]);
    }

    let on_tela_event = |ev: Value| {
        let phase = ev.get("phase").and_then(|v| v.as_str()).unwrap_or("");
        let eta_sec = ev.get("eta_sec").and_then(|v| v.as_f64());
        match phase {
            "waiting_vram" => {
                state.lock().unwrap().stage = "waiting_vram";
                report(ev);
            }
            "retrying_vram" => {
                let mut s = state.lock().unwrap();
                s.stage = "init";
                s.t_start = Instant::now();
                s.t_decode = None;
                s.pct = 1.0;
                drop(s);
                report(ev);
            }
            "loading" => {
                let done = ev.get("step").and_then(|v| v.as_i64()).unwrap_or(0);
                let total = ev.get("total").and_then(|v| v.as_i64()).unwrap_or(0);
                let pct = ev.get("percent").and_then(|v| v.as_f64()).unwrap_or(0.0);
                state.lock().unwrap().stage = "loading";
                let mapped = 2.0 + 10.0 * (pct / 100.0);
                let detail = if total != 0 {
                    format!("{done} / {total} 层")
                } else {
                    String::new()
                };
                emit(
                    report,
                    &state,
                    mapped,
                    &format!("加载 {tag} 模型"),
                    &detail,
                    false,
                    eta_sec,
                );
            }
            "encoding" => {
                state.lock().unwrap().stage = "dit";
                emit(
                    report,
                    &state,
                    13.0,
                    &format!("{tag} 特征重建"),
                    &format!("{full_w}×{full_h}"),
                    false,
                    None,
                );
            }
            "sampling" => {
                let step = ev.get("step").and_then(|v| v.as_i64()).unwrap_or(0);
                let total = ev.get("total").and_then(|v| v.as_i64()).unwrap_or(0);
                let pct = ev.get("percent").and_then(|v| v.as_f64()).unwrap_or(0.0);
                {
                    let mut s = state.lock().unwrap();
                    s.stage = "dit";
                    s.step_text = if total != 0 {
                        format!("第 {step} / {total} 步")
                    } else {
                        String::new()
                    };
                }
                let dit_top = if req.image { 68.0 } else { 42.0 };
                let mapped = 13.0 + (dit_top - 13.0) * (pct / 100.0);
                let step_text = state.lock().unwrap().step_text.clone();
                emit(
                    report,
                    &state,
                    mapped,
                    &format!("{tag} 特征重建"),
                    &step_text,
                    false,
                    eta_sec,
                );
            }
            "decoding" => {
                {
                    let mut s = state.lock().unwrap();
                    s.stage = "decoding";
                    if s.t_decode.is_none() {
                        s.t_decode = Some(Instant::now());
                    }
                }
                let dec_base = if req.image { 68.0 } else { 43.0 };
                emit(
                    report,
                    &state,
                    dec_base,
                    &format!("Flash VAE {native_scale}× 解码"),
                    &format!("{full_w}×{full_h}"),
                    false,
                    Some(est_decode_sec),
                );
            }
            _ => {}
        }
    };

    let stop = (Mutex::new(false), Condvar::new());
    let run_result: Result<(), RenderError> = std::thread::scope(|scope| {
        let heartbeat = scope.spawn(|| {
            loop {
                let guard = stop.0.lock().unwrap();
                if *guard {
                    break;
                }
                let (guard, _) = stop
                    .1
                    .wait_timeout(guard, Duration::from_millis(800))
                    .unwrap();
                if *guard {
                    break;
                }
                drop(guard);
                let now = Instant::now();
                let (elapsed, stg, pct, t_decode) = {
                    let s = state.lock().unwrap();
                    (
                        now.duration_since(s.t_start).as_secs_f64(),
                        s.stage,
                        s.pct,
                        s.t_decode,
                    )
                };
                let file_mb = rendered
                    .metadata()
                    .map(|m| m.len() as f64 / (1024.0 * 1024.0))
                    .unwrap_or(0.0);
                let dec_base = if req.image { 68.0 } else { 43.0 };
                if stg == "decoding"
                    || (matches!(stg, "init" | "dit") && elapsed > 4.0 && pct >= 12.0)
                {
                    let t_decode = match t_decode {
                        Some(t) => t,
                        None => {
                            let mut s = state.lock().unwrap();

                            *s.t_decode.get_or_insert(now)
                        }
                    };
                    let dt = now.duration_since(t_decode).as_secs_f64();
                    let base = pct.max(dec_base);
                    let span = ((tela_cap - 1.5) - dec_base).max(1.0);
                    let ratio = 1.0 - (-1.8 * dt / est_decode_sec.max(1.0)).exp();
                    let target = dec_base + span * ratio;
                    let rem = (est_decode_sec - dt).max(0.0);
                    let mut parts = vec![format!("{full_w}×{full_h}")];
                    if file_mb >= 0.1 {
                        parts.push(format!("已写 {file_mb:.1} MB"));
                    }
                    let eta = if rem >= 1.5 { Some(rem) } else { None };
                    emit(
                        report,
                        &state,
                        base.max(target),
                        &format!("Flash VAE {native_scale}× 解码"),
                        &parts.join(" · "),
                        false,
                        eta,
                    );
                } else if stg == "init" && elapsed >= 1.5 {
                    let span = (tela_cap - 2.0) - 2.0;
                    let ratio = 1.0 - (-1.7 * elapsed / est_total_sec.max(2.0)).exp();
                    let target = 2.0 + span * ratio;
                    let rem = (est_total_sec - elapsed).max(0.0);
                    let eta = if rem >= 1.5 { Some(rem) } else { None };
                    emit(
                        report,
                        &state,
                        target,
                        &format!("{tag} 超分处理"),
                        &format!("{full_w}×{full_h}"),
                        false,
                        eta,
                    );
                }
            }
        });
        let res = run(
            &command,
            log,
            Some(&env),
            Some(&on_tela_event as &Progress<'_>),
            cancelled,
        );
        *stop.0.lock().unwrap() = true;
        stop.1.notify_all();
        let _ = heartbeat.join();
        res
    });
    run_result?;
    check_cancelled(cancelled)?;

    if req.image {
        let upscaled =
            media::decode_image_file(&rendered).map_err(|e| RenderError::msg(e.to_string()))?;
        if upscaled.width() == req.width && upscaled.height() == req.height {
            emit(
                report,
                &state,
                99.5,
                "保存高清图片",
                &format!("{}×{}", req.width, req.height),
                true,
                None,
            );
            return Ok(rendered);
        }
        emit(
            report,
            &state,
            95.0,
            "Lanczos 超采导出",
            &format!(
                "{}×{} → {}×{}",
                upscaled.width(),
                upscaled.height(),
                req.width,
                req.height
            ),
            true,
            None,
        );
        let output = stage.join("export.png");
        let resized =
            upscaled.resize_exact(req.width, req.height, image::imageops::FilterType::Lanczos3);
        media::save_dynamic_png(&resized, &output).map_err(|e| RenderError::msg(e.to_string()))?;
        emit(
            report,
            &state,
            99.5,
            "保存高清图片",
            &format!("{}×{}", req.width, req.height),
            true,
            None,
        );
        return Ok(output);
    }

    emit(
        report,
        &state,
        tela_cap,
        if needs_downsample {
            "封装与超采导出"
        } else {
            "封装原声音轨"
        },
        &if needs_downsample {
            format!("{full_w}×{full_h} → {}×{}", req.width, req.height)
        } else {
            format!("{}×{}", req.width, req.height)
        },
        true,
        None,
    );
    let rendered_probe =
        media::probe(&rendered).map_err(|_| RenderError::msg("无法读取输出视频参数。"))?;
    let video = rendered_probe
        .video
        .ok_or_else(|| RenderError::msg("Upscaled video contains no frames."))?;
    let render_size = (video.width, video.height);
    let total_out_frames = if video.frames != 0 {
        video.frames as i64
    } else {
        original_frames
    };
    if video.frames == 0 {
        return Err(RenderError::msg("Upscaled video contains no frames."));
    }
    if original_frames != 0
        && (video.frames as i64 - original_frames).abs()
            > 3.max((original_frames as f64 * 0.05) as i64)
    {
        return Err(RenderError::msg(
            "Upscaling changed the video frame count significantly.",
        ));
    }
    let output = stage.join("export.mp4");
    let video_args: Vec<String> = if render_size == (req.width, req.height) {
        vec!["-c:v".into(), "copy".into()]
    } else {
        vec![
            "-vf".into(),
            format!("scale={}:{}:flags=lanczos", req.width, req.height),
            "-c:v".into(),
            "libx264".into(),
            "-crf".into(),
            "16".into(),
            "-pix_fmt".into(),
            "yuv420p".into(),
            "-colorspace".into(),
            "bt709".into(),
            "-color_primaries".into(),
            "bt709".into(),
            "-color_trc".into(),
            "bt709".into(),
        ]
    };
    let audio_args: Vec<String> = match src_audio_codec.as_deref() {
        Some("aac") | Some("mp3") => vec!["-c:a".into(), "copy".into()],
        Some(_) => vec!["-c:a".into(), "aac".into(), "-b:a".into(), "192k".into()],
        None => vec!["-an".into()],
    };
    let mut export_cmd: Vec<String> = vec![
        "ffmpeg".into(),
        "-v".into(),
        "error".into(),
        "-nostdin".into(),
        "-y".into(),
        "-i".into(),
        rendered.to_string_lossy().into_owned(),
        "-i".into(),
        req.source.to_string_lossy().into_owned(),
        "-map".into(),
        "0:v:0".into(),
        "-map".into(),
        "1:a?".into(),
    ];
    export_cmd.extend(video_args);
    export_cmd.extend(audio_args);
    export_cmd.extend([
        "-movflags".into(),
        "+faststart".into(),
        output.to_string_lossy().into_owned(),
    ]);
    let export_started = Instant::now();
    let on_frame = |frame_idx: i64, total_f: i64| {
        if total_f > 0 {
            let frac = (frame_idx as f64 / total_f as f64).min(1.0);
            let pct = tela_cap + (99.5 - tela_cap) * frac;
            let label = if needs_downsample {
                "超采下采编码"
            } else {
                "封装原声音轨"
            };
            let elapsed_exp = export_started.elapsed().as_secs_f64();
            let rem = if frame_idx > 0 && frame_idx < total_f && elapsed_exp >= 0.5 {
                Some(elapsed_exp * (total_f - frame_idx) as f64 / frame_idx as f64)
            } else {
                None
            };
            emit(
                report,
                &state,
                pct,
                label,
                &format!("第 {frame_idx} / {total_f} 帧"),
                true,
                rem,
            );
        }
    };
    run_ffmpeg_with_progress(&export_cmd, log, total_out_frames, &on_frame, cancelled)?;
    emit(
        report,
        &state,
        99.8,
        "完成保存",
        &format!("{}×{}", req.width, req.height),
        true,
        None,
    );
    Ok(output)
}
