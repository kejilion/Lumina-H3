//! Tela engine invocation, progress parsing, and ffmpeg post-processing.
//! Port of render_runtime.py (minus PyAV; probing is done with ffprobe).
use crate::config::*;
use crate::media::{self, CREATE_NO_WINDOW};
use crate::util::{round1, stem_lower, which};
use regex::Regex;
use serde_json::{Value, json};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

pub const TEXT_ENCODER: &str = "qwen3vl_32b_minimax_h3_int4.safetensors";
pub const DWD_CHECKPOINT: &str = "minimax_h3_fl2va_pruned_int8_convrot.safetensors";
pub const DWD_ADAPTER: &str = "pi_h3_1_5_4step_dwd_adapter_int8_convrot.safetensors";
pub const REF2VA_CHECKPOINT: &str = "minimax-h3-ref2va-int4.safetensors";
pub const REF2VA_ADAPTER: &str = "pika_h3_flex_ref2va_v1_bf16.safetensors";
pub const REF2VA_KNOTS: &str = "1.0,0.972973,0.923077,0.8,0.571429,0.333333,0.0";
pub const LONG_WINDOW_THRESHOLD: i64 = 362;
pub const LONG_WINDOW_FRAMES: i64 = 328;
pub const LONG_WINDOW_HD_FRAMES: i64 = 141;
pub const LONG_WINDOW_OVERLAP: i64 = 39;
pub const LONG_WINDOW_BLEND: &str = "pin";
pub const IMAGE_VAE: &str = "minimax_h3_image_vae_fp16.safetensors";
pub const VIDEO_VAE: &str = "minimax_h3_video_vae_int8_convrot.safetensors";
const IMAGE_CHECKPOINT: &str = "minimax-h3-image-int4.safetensors";
const AUDIO_VAE_FILE: &str = "minimax_h3_audio_vae_fp32.safetensors";

pub type Progress<'a> = dyn Fn(Value) + Send + Sync + 'a;
pub type Cancelled<'a> = dyn Fn() -> bool + Sync + 'a;

#[derive(Debug)]
pub enum RenderError {
    Cancelled,
    Msg(String),
}

impl RenderError {
    pub fn msg(message: impl Into<String>) -> Self {
        RenderError::Msg(message.into())
    }
}

impl std::fmt::Display for RenderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RenderError::Cancelled => f.write_str("cancelled"),
            RenderError::Msg(m) => f.write_str(m),
        }
    }
}

pub fn check_cancelled(cancelled: &Cancelled<'_>) -> Result<(), RenderError> {
    if cancelled() {
        Err(RenderError::Cancelled)
    } else {
        Ok(())
    }
}

fn checkpoint(kind: &str) -> &'static str {
    match kind {
        "image" => IMAGE_CHECKPOINT,
        "video" => DWD_CHECKPOINT,
        "reference_video" => REF2VA_CHECKPOINT,
        _ => "",
    }
}

pub fn tela_status() -> Value {
    let c = cfg();
    let installed =
        c.executable.is_file() && c.weights.join("text_encoders").join(TEXT_ENCODER).is_file();
    let video_ready = which("ffmpeg").is_some()
        && which("ffprobe").is_some()
        && c.weights.join("vae").join(VIDEO_VAE).is_file();
    let image_ready = c.weights.join("vae").join(IMAGE_VAE).is_file();
    let ref2va_ready = installed
        && video_ready
        && c.weights
            .join("diffusion_models")
            .join(REF2VA_CHECKPOINT)
            .is_file();
    let image = installed
        && image_ready
        && c.weights
            .join("diffusion_models")
            .join(IMAGE_CHECKPOINT)
            .is_file();
    let dwd = installed
        && video_ready
        && c.weights
            .join("diffusion_models")
            .join(DWD_CHECKPOINT)
            .is_file()
        && c.weights.join("loras").join(DWD_ADAPTER).is_file();
    let ref2va = ref2va_ready && c.weights.join("loras").join(REF2VA_ADAPTER).is_file();
    let extend = dwd;
    let dub = ref2va && c.weights.join("vae").join(AUDIO_VAE_FILE).is_file();
    json!({
        "version": TELA_VERSION,
        "image": image,
        "dwd": dwd,
        "ref2va": ref2va,
        "extend": extend,
        "dub": dub,
    })
}

// ── progress stream parsing ────────────────────────────────────────────────

static ANSI_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x1b\[[0-9;?]*[A-Za-z]").unwrap());
static LOADING_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"loading\s+[█▓▒░·]+\s+(\d+)/(\d+)\s+blocks").unwrap());
static STEP_BAR_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"step\s+(\d+)/(\d+)\s+([█▓▒░·]{6,32})").unwrap());
static ETA_PAIR_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\d+(?:\.\d+)?)\s*s\s*/\s*~\s*(\d+(?:\.\d+)?)\s*s").unwrap());
static ETA_TILDE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"/\s*~\s*(\d+(?:\.\d+)?)\s*s").unwrap());
static DECODE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\bdecod(?:e|ing)\b").unwrap());
static HUD_SKIP_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"▀|░▒▓█|^\s*(?:vram|compute)\s+|^\s*→\s*render\.").unwrap());

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MemoryFault {
    Gpu,
    GpuPreflight,
    Host,
}

// Match device diagnostics before progress filtering. Host/FFmpeg allocation errors are different.
static GPU_OOM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)\b(?:cuda[_ ]?(?:error[_ ]?)?(?:out[_ ]of[_ ]memory|memory[_ ]?allocation)",
        r"|(?:cublas|cudnn)_status_alloc_failed|vk_error_out_of_device_memory",
        r"|(?:cuda|gpu|vram|cudamalloc|cumemalloc)\b.{0,100}\b(?:out of memory|oom|allocation failed)",
        r"|(?:out of|insufficient|not enough|ran out of) +(?:(?:gpu|device|video|cuda) +memory|vram)",
        r"|vram +(?:exhausted|insufficient))\b|显存不足"
    )).unwrap()
});

fn bar_weight(ch: char) -> f64 {
    match ch {
        '█' => 1.0,
        '▓' => 0.75,
        '▒' => 0.5,
        '░' => 0.25,
        _ => 0.0,
    }
}

struct StreamParser<'a> {
    log: &'a Arc<Mutex<File>>,
    on_progress: &'a Progress<'a>,
    max_sample_pct: f64,
    in_sampling: bool,
    memory_fault: Option<MemoryFault>,
    last_emit: Option<Instant>,
    last_key: Option<(Value, Value, Value, Value)>,
    load_start: Option<Instant>,
    sample_start: Option<Instant>,
}

fn payload_key(payload: &Value) -> (Value, Value, Value, Value) {
    let get = |name: &str| payload.get(name).cloned().unwrap_or(Value::Null);
    (get("phase"), get("step"), get("percent"), get("eta_sec"))
}

impl<'a> StreamParser<'a> {
    fn new(log: &'a Arc<Mutex<File>>, on_progress: &'a Progress<'a>) -> Self {
        StreamParser {
            log,
            on_progress,
            max_sample_pct: 0.0,
            in_sampling: false,
            memory_fault: None,
            last_emit: None,
            last_key: None,
            load_start: None,
            sample_start: None,
        }
    }

    fn emit(&mut self, payload: Value, force: bool) {
        let now = Instant::now();
        let key = payload_key(&payload);
        if !force && self.last_key.as_ref() == Some(&key) {
            return;
        }
        let same_phase = self
            .last_key
            .as_ref()
            .map(|k| k.0 == key.0)
            .unwrap_or(false);
        let phase = payload.get("phase").and_then(|v| v.as_str()).unwrap_or("");
        if !force
            && same_phase
            && (phase == "loading" || phase == "sampling")
            && let Some(last) = self.last_emit
            && now.duration_since(last).as_secs_f64() < 0.22
        {
            return;
        }
        self.last_emit = Some(now);
        self.last_key = Some(key);
        (self.on_progress)(payload);
    }

    fn compute_eta(
        &self,
        clean_line: &str,
        pct: f64,
        started_at: Option<Instant>,
        min_pct: f64,
        min_elapsed: f64,
    ) -> Option<i64> {
        if let Some(c) = ETA_PAIR_RE.captures(clean_line) {
            let elapsed: f64 = c[1].parse().ok()?;
            let total: f64 = c[2].parse().ok()?;
            let rem = total - elapsed;
            return Some(if rem >= 0.5 {
                rem.round_ties_even() as i64
            } else {
                0
            });
        }
        if let Some(c) = ETA_TILDE_RE.captures(clean_line)
            && let Some(start) = started_at
        {
            let est_total: f64 = c[1].parse().ok()?;
            let rem = est_total - Instant::now().duration_since(start).as_secs_f64();
            return Some(if rem >= 0.5 {
                rem.round_ties_even() as i64
            } else {
                0
            });
        }
        if let Some(start) = started_at
            && pct >= min_pct
            && pct < 99.5
        {
            let elapsed = Instant::now().duration_since(start).as_secs_f64();
            if elapsed >= min_elapsed {
                let rem = elapsed * (100.0 - pct) / pct;
                if rem >= 0.5 {
                    return Some(rem.round_ties_even() as i64);
                }
            }
        }
        None
    }

    fn write_log(&self, line: &str) {
        if let Ok(mut file) = self.log.lock() {
            let _ = file.write_all(line.as_bytes());
            let _ = file.write_all(b"\n");
            let _ = file.flush();
        }
    }

    fn handle_segment(&mut self, segment: &str) {
        let clean = ANSI_RE.replace_all(segment, "").trim().to_string();
        if clean.is_empty() {
            return;
        }
        if clean.contains("host RAM") && clean.contains("headroom is available") {
            self.memory_fault = Some(MemoryFault::Host);
            self.write_log(&clean);
            return;
        }
        if GPU_OOM.is_match(&clean) {
            self.memory_fault = Some(if clean.contains("[preflight]") {
                MemoryFault::GpuPreflight
            } else {
                MemoryFault::Gpu
            });
            self.write_log(&clean);
            return;
        }
        if let Some(c) = LOADING_RE.captures(&clean)
            && !self.in_sampling
        {
            let load_start = *self.load_start.get_or_insert_with(Instant::now);
            let done: i64 = c[1].parse().unwrap_or(0);
            let total: i64 = c[2].parse().unwrap_or(0);
            if total > 0 {
                let pct = round1((done as f64 * 100.0 / total as f64).min(100.0));
                let eta_sec = self.compute_eta(&clean, pct, Some(load_start), 5.0, 0.8);
                let mut payload =
                    json!({"phase": "loading", "step": done, "total": total, "percent": pct});
                if let Some(eta) = eta_sec {
                    payload["eta_sec"] = json!(eta);
                }
                self.emit(payload, done == total);
                if done >= total {
                    self.emit(json!({"phase": "encoding"}), true);
                }
            }
            return;
        }
        if let Some(c) = STEP_BAR_RE.captures(&clean) {
            if !self.in_sampling {
                self.in_sampling = true;
                self.sample_start = Some(Instant::now());
            }
            let step: i64 = c[1].parse().unwrap_or(0);
            let total: i64 = c[2].parse().unwrap_or(0);
            let bar = &c[3];
            if total > 0 && !bar.is_empty() {
                let chars: Vec<char> = bar.chars().collect();
                let frac = chars.iter().map(|ch| bar_weight(*ch)).sum::<f64>() / chars.len() as f64;
                let pct = round1((frac * 100.0).clamp(0.0, 100.0).min(100.0));
                if pct > self.max_sample_pct {
                    self.max_sample_pct = pct;
                }
                let eta_sec =
                    self.compute_eta(&clean, self.max_sample_pct, self.sample_start, 3.0, 1.0);
                let mut payload = json!({"phase": "sampling", "step": step, "total": total,
                                         "percent": self.max_sample_pct});
                if let Some(eta) = eta_sec {
                    payload["eta_sec"] = json!(eta);
                }
                self.emit(payload, step == total && self.max_sample_pct >= 99.0);
            }
            return;
        }
        if self.in_sampling && DECODE_RE.is_match(&clean) && !clean.starts_with("render ") {
            self.emit(json!({"phase": "decoding"}), true);
        }
        if !HUD_SKIP_RE.is_match(&clean) {
            self.write_log(&clean);
        }
    }
}

fn split_segments(buffer: &mut String, out: &mut Vec<String>) {
    let mut rest = std::mem::take(buffer);
    loop {
        let mut best: Option<(usize, usize)> = None;
        for pat in ["\x1b[K", "\r", "\n"] {
            if let Some(pos) = rest.find(pat)
                && best.is_none_or(|(p, _)| pos < p)
            {
                best = Some((pos, pat.len()));
            }
        }
        match best {
            Some((pos, len)) => {
                out.push(rest[..pos].to_string());
                rest = rest[pos + len..].to_string();
            }
            None => {
                *buffer = rest;
                break;
            }
        }
    }
}

fn stream_output(
    mut pipe: impl Read,
    log: &Arc<Mutex<File>>,
    on_progress: &Progress<'_>,
) -> Option<MemoryFault> {
    let mut parser = StreamParser::new(log, on_progress);
    let mut buf = String::new();
    let mut chunk = [0u8; 4096];
    let mut segments = Vec::new();
    loop {
        match pipe.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                buf.push_str(&String::from_utf8_lossy(&chunk[..n]));
                segments.clear();
                split_segments(&mut buf, &mut segments);
                for part in &segments {
                    parser.handle_segment(part);
                }
            }
        }
    }
    if !buf.is_empty() {
        parser.handle_segment(&buf);
    }
    // Sampling anywhere in this attempt rules out a safe preflight retry.
    match parser.memory_fault {
        Some(MemoryFault::GpuPreflight) if parser.in_sampling => Some(MemoryFault::Gpu),
        fault => fault,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_device_errors_even_in_hud_or_before_a_long_tail() {
        for line in [
            "CUDA_ERROR_OUT_OF_MEMORY",
            "cudaErrorMemoryAllocation",
            "CUDA error: out of memory",
            "not enough VRAM",
            "CUBLAS_STATUS_ALLOC_FAILED",
        ] {
            assert!(GPU_OOM.is_match(line), "{line}");
        }
        for line in [
            "CPU out of memory",
            "CUDA unavailable",
            "vram 4.8 GB",
            "std::bad_alloc",
        ] {
            assert!(!GPU_OOM.is_match(line), "{line}");
        }
        let path = std::env::temp_dir().join(crate::util::uuid4_simple());
        let log = Arc::new(Mutex::new(File::create_new(&path).unwrap()));
        let output = format!(
            "vram \x1b[31mCUDA_ERROR_OUT_OF_MEMORY\x1b[0m\r{}",
            "trace\n".repeat(4000)
        );
        let parse = |s: &str| stream_output(s.as_bytes(), &log, &|_| {});
        assert_eq!(parse(&output), Some(MemoryFault::Gpu));
        assert_eq!(parse("invalid input\n"), None);
        let preflight =
            "tela: GPU 0 (RTX 4060) out of memory: 1.3 / 8.0 GiB free (6.4 GiB used) [preflight]";
        assert_eq!(parse(preflight), Some(MemoryFault::GpuPreflight));
        let step = "step 1/2 ████░░░░░░░░";
        assert_eq!(
            parse(&format!("{step}\r{preflight}")),
            Some(MemoryFault::Gpu)
        );
        assert_eq!(
            parse(&format!("{preflight}\r{step}")),
            Some(MemoryFault::Gpu)
        );
        assert_eq!(
            parse(
                "tela: h3 decoded video frames: needs 1.64 GiB host RAM, but only 0.63 GiB headroom is available"
            ),
            Some(MemoryFault::Host)
        );
        drop(log);
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .starts_with("vram CUDA_ERROR_OUT_OF_MEMORY\n")
        );
        std::fs::remove_file(path).unwrap();
    }
}

fn kill_child(child: &mut Child) {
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

enum RunStatus {
    Complete,
    VramBusy(i32),
}

pub fn run(
    command: &[String],
    log: &Arc<Mutex<File>>,
    env: Option<&[(String, String)]>,
    on_progress: Option<&Progress<'_>>,
    cancelled: &Cancelled<'_>,
) -> Result<(), RenderError> {
    // Only Tela's explicit preflight rejection is safe to retry. Never replay a render.
    let deadline = Instant::now() + Duration::from_secs(3600);
    while let RunStatus::VramBusy(code) = run_once(command, log, env, on_progress, cancelled)? {
        if let Some(report) = on_progress {
            report(json!({"phase": "waiting_vram"}));
        }
        let retry_at = Instant::now() + Duration::from_secs(30);
        if retry_at < deadline
            && let Ok(mut writer) = log.lock()
        {
            let _ = writeln!(
                writer,
                "Tela preflight exited with code {code}. Retrying in 30 s."
            );
        }
        while Instant::now() < retry_at.min(deadline) {
            check_cancelled(cancelled)?;
            std::thread::sleep(Duration::from_millis(200));
        }
        check_cancelled(cancelled)?;
        if Instant::now() >= deadline {
            return Err(RenderError::msg(format!(
                "GPU out of memory: Tela preflight timed out (exit code {code})."
            )));
        }
        if let Some(report) = on_progress {
            report(json!({"phase": "retrying_vram"}));
        }
    }
    check_cancelled(cancelled)
}

fn run_once(
    command: &[String],
    log: &Arc<Mutex<File>>,
    env: Option<&[(String, String)]>,
    on_progress: Option<&Progress<'_>>,
    cancelled: &Cancelled<'_>,
) -> Result<RunStatus, RenderError> {
    check_cancelled(cancelled)?;
    let mut pipe_reader = None;
    // The Command owns any Stdio handles until dropped; scope it so the parent's
    // write ends close right after spawning (otherwise the reader never sees EOF).
    let mut child = {
        let mut cmd = Command::new(&command[0]);
        cmd.args(&command[1..]);
        cmd.stdin(Stdio::null());
        if let Some(vars) = env {
            for (key, value) in vars {
                cmd.env(key, value);
            }
        }
        cmd.creation_flags(CREATE_NO_WINDOW);
        if on_progress.is_some() {
            let (reader, writer, writer2) =
                crate::util::pipe().map_err(|e| RenderError::msg(e.to_string()))?;
            cmd.stdout(Stdio::from(writer));
            cmd.stderr(Stdio::from(writer2));
            pipe_reader = Some(reader);
        } else {
            let handle = log
                .lock()
                .map_err(|_| RenderError::msg("log lock poisoned"))?
                .try_clone()
                .map_err(|e| RenderError::msg(e.to_string()))?;
            let handle2 = handle
                .try_clone()
                .map_err(|e| RenderError::msg(e.to_string()))?;
            cmd.stdout(Stdio::from(handle));
            cmd.stderr(Stdio::from(handle2));
        }
        cmd.spawn().map_err(|e| RenderError::msg(e.to_string()))?
    };

    std::thread::scope(|scope| {
        let reader = match (pipe_reader.take(), on_progress) {
            (Some(pipe), Some(callback)) => {
                Some(scope.spawn(move || stream_output(pipe, log, callback)))
            }
            _ => None,
        };
        let mut status = None;
        loop {
            if cancelled() {
                break;
            }
            match child.try_wait() {
                Ok(Some(st)) => {
                    status = Some(st);
                    break;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(25)),
                Err(e) => {
                    kill_child(&mut child);
                    return Err(RenderError::msg(e.to_string()));
                }
            }
        }
        if status.is_none() {
            // cancelled: Tela may have started FFmpeg children; kill the tree.
            kill_child(&mut child);
        }
        let fault = reader.and_then(|reader| reader.join().ok().flatten());
        if let Some(st) = status
            && !st.success()
        {
            let code = st.code().unwrap_or(-1);
            let program = Path::new(&command[0]);
            let name = program
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| command[0].clone());
            let reason = match (stem_lower(program).as_str(), fault) {
                ("tela" | "wsl", Some(MemoryFault::GpuPreflight)) => {
                    return Ok(RunStatus::VramBusy(code));
                }
                ("tela" | "wsl", Some(MemoryFault::Gpu)) => "GPU out of memory: ",
                ("tela" | "wsl", Some(MemoryFault::Host)) => "Host RAM insufficient: ",
                _ => "",
            };
            return Err(RenderError::msg(format!(
                "{reason}{name} exited with code {code}."
            )));
        }
        Ok(RunStatus::Complete)
    })
}

fn dialogue_filter(
    source: &Path,
    tempo: &str,
    log: &Arc<Mutex<File>>,
    cancelled: &Cancelled<'_>,
) -> Result<String, RenderError> {
    // Measure after compression. A single capped gain keeps quiet gaps quiet.
    let comp = "acompressor=threshold=0.18:ratio=2.2:attack=8:release=220:knee=2:detection=rms:link=maximum";
    let meter_path =
        std::env::temp_dir().join(format!(".lumina-meter-{}.log", crate::util::uuid4_simple()));
    let meter = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&meter_path)
        .map_err(|e| RenderError::msg(e.to_string()))?;
    let meter = Arc::new(Mutex::new(meter));
    let filter = format!("{tempo}{comp},ebur128=framelog=verbose");
    let command: Vec<String> = vec![
        "ffmpeg".into(),
        "-hide_banner".into(),
        "-nostdin".into(),
        "-nostats".into(),
        "-i".into(),
        source.to_string_lossy().into_owned(),
        "-vn".into(),
        "-af".into(),
        filter,
        "-f".into(),
        "null".into(),
        "-".into(),
    ];
    let run_result = run(&command, &meter, None, None, cancelled);
    let text = std::fs::read(&meter_path).unwrap_or_default();
    let _ = std::fs::remove_file(&meter_path);
    if run_result.is_err()
        && let Ok(mut file) = log.lock()
    {
        let _ = file.write_all(&text);
    }
    run_result?;
    let text = String::from_utf8_lossy(&text).into_owned();
    let lufs_re = Regex::new(r"\bI:\s*(-?[\d.]+) LUFS").unwrap();
    let values: Vec<f64> = lufs_re
        .captures_iter(&text)
        .filter_map(|c| c[1].parse().ok())
        .collect();
    let Some(&loudness) = values.last() else {
        return Ok(String::new());
    };
    if loudness < -40.0 {
        return Ok(String::new());
    }
    let gain = (-16.0 - loudness).clamp(-8.0, 5.0);
    if let Ok(mut file) = log.lock() {
        let _ = writeln!(
            file,
            "Dialogue balance: {loudness:.1} LUFS after compression, {gain:+.1} dB gain"
        );
    }
    Ok(format!(
        "{comp},volume={gain:.2}dB,aresample=96000,alimiter=limit=0.73:attack=5:release=100:level=0:latency=1,aresample=32000,"
    ))
}

pub struct RenderCtx<'a> {
    pub stage: &'a Path,
    pub log: Arc<Mutex<File>>,
    pub cancelled: &'a Cancelled<'a>,
}

pub struct H3Request {
    pub kind: String,
    pub prompt: String,
    pub width: u32,
    pub height: u32,
    pub frames: i64,
    pub export_frames: i64,
    pub steps: i64,
    pub sampler: String,
    pub seed: u64,
    pub audio: bool,
    pub image: Option<String>,
    pub last_image: Option<String>,
    pub reference_images: Vec<String>,
    pub reference_videos: Vec<String>,
    pub reference_audios: Vec<String>,
    pub ref_audio_mode: String,
    pub window_frames: Option<i64>,
    pub dialogue_balance: bool,
    pub inputs: PathBuf,
}

pub fn tela_env(stage: &Path, executable: &Path) -> Vec<(String, String)> {
    vec![
        // Keep model imports read-only. Tela may write to its primary root.
        (
            "TELA_MODELS".into(),
            stage.join("models").to_string_lossy().into_owned(),
        ),
        (
            "COMFYUI_MODELS".into(),
            cfg().weights.to_string_lossy().into_owned(),
        ),
        ("TELA_OFFLINE".into(), "1".into()),
        ("HF_HUB_CACHE".into(), "off".into()),
        (
            "TELA_SPILL_DIR".into(),
            cfg()
                .windows_runtime
                .join("cache/spill")
                .to_string_lossy()
                .into_owned(),
        ),
        ("TELA_CACHE".into(), media::tela_cache_dir(executable)),
        (
            "TELA_OUTPUT_DIR".into(),
            stage.to_string_lossy().into_owned(),
        ),
    ]
}

pub fn render_h3(
    req: &H3Request,
    ctx: &RenderCtx,
    report: Option<&Progress<'_>>,
) -> Result<PathBuf, RenderError> {
    let c = cfg();
    let is_image = req.kind == "image";
    let is_reference = req.kind == "reference_video";
    let is_long_window = !is_image && req.frames > LONG_WINDOW_THRESHOLD;
    let preset: Option<(i64, &str)> = match req.kind.as_str() {
        "image" => Some((6, "euler")),
        "video" => Some((4, "piflow")),
        "reference_video" => Some((6, "lcm")),
        _ => None,
    };
    if preset != Some((req.steps, req.sampler.as_str())) {
        return Err(RenderError::msg(
            "Invalid Tela preset for this generation mode.",
        ));
    }
    if is_long_window && !is_reference {
        return Err(RenderError::msg(
            "Long windowed generation (>15s) requires Tela Ref2VA (Pika) preset.",
        ));
    }
    let extra_images = &req.reference_images;
    let extra_videos = &req.reference_videos;
    let extra_audios = &req.reference_audios;
    if is_reference {
        let has_refs =
            !extra_images.is_empty() || !extra_videos.is_empty() || !extra_audios.is_empty();
        if (req.image.is_some() || req.last_image.is_some()) && has_refs {
            return Err(RenderError::msg(
                "Tela Ref2VA cannot combine first/last frames with reference inputs.",
            ));
        }
        if extra_images.len() > 9 || extra_videos.len() > 3 || extra_audios.len() > 4 {
            return Err(RenderError::msg(
                "Too many reference items for Tela Ref2VA.",
            ));
        }
        if !has_refs && !is_long_window {
            return Err(RenderError::msg(
                "Tela Ref2VA requires at least one reference image, video, or audio.",
            ));
        }
    } else if !extra_videos.is_empty() || !extra_audios.is_empty() {
        return Err(RenderError::msg(
            "Reference videos and audios are only supported in Ref2VA mode.",
        ));
    } else if !extra_images.is_empty() && (!is_image || req.image.is_none()) {
        return Err(RenderError::msg("Invalid Tela reference images."));
    }

    let image_re = Regex::new(r"^[0-9a-f]{32}\.png$").unwrap();
    let video_re = Regex::new(r"(?i)^[0-9a-f]{32}\.(?:mp4|mov|mkv|webm|avi|m4v)$").unwrap();
    let audio_re = Regex::new(r"(?i)^[0-9a-f]{32}\.(?:wav|mp3|flac|m4a|ogg|aac)$").unwrap();
    let mut names: Vec<&String> = Vec::new();
    if let Some(name) = &req.image {
        names.push(name);
    }
    if let Some(name) = &req.last_image {
        names.push(name);
    }
    names.extend(extra_images.iter());
    if names
        .iter()
        .any(|name| !image_re.is_match(name) || !req.inputs.join(name.as_str()).is_file())
    {
        return Err(RenderError::msg("Invalid Tela reference image."));
    }
    if extra_videos
        .iter()
        .any(|name| !video_re.is_match(name) || !req.inputs.join(name.as_str()).is_file())
    {
        return Err(RenderError::msg("Invalid Tela reference video."));
    }
    if extra_audios
        .iter()
        .any(|name| !audio_re.is_match(name) || !req.inputs.join(name.as_str()).is_file())
    {
        return Err(RenderError::msg("Invalid Tela reference audio."));
    }

    let mut prompt = req.prompt.clone();
    let raw = ctx
        .stage
        .join(if is_image { "render.png" } else { "render.mp4" });
    let prompt_file = ctx.stage.join("prompt.txt");
    if is_image && req.image.is_some() && !prompt.contains("<Picture 1>") {
        prompt = format!("<Picture 1>\n{prompt}");
    }
    std::fs::write(&prompt_file, prompt.as_bytes()).map_err(|e| RenderError::msg(e.to_string()))?;

    let executable = &c.executable;
    let env = tela_env(ctx.stage, executable);
    let checkpoint_path = c
        .weights
        .join("diffusion_models")
        .join(checkpoint(&req.kind));
    let audio_arg = if req.audio {
        if is_reference
            && req.ref_audio_mode == "forced"
            && extra_videos.len() == 1
            && extra_audios.is_empty()
        {
            "forced"
        } else {
            "generate"
        }
    } else {
        "none"
    };
    let mut command: Vec<String> = vec![
        executable.to_string_lossy().into_owned(),
        "render".into(),
        "--offline".into(),
        "--checkpoint".into(),
        checkpoint_path.to_string_lossy().into_owned(),
        "--text-encoder".into(),
        TEXT_ENCODER.into(),
        "--quant".into(),
        if req.kind == "video" {
            "dit=int8".into()
        } else {
            "dit=w4a8".into()
        },
        "--quant".into(),
        "text=w4a8".into(),
        "--vram-budget".into(),
        crate::hardware::profile().render.clone(),
        "--preview".into(),
        "linear".into(),
        "--metadata".into(),
        "embed".into(),
        "--lora".into(),
        "none".into(),
        "--sampler".into(),
        req.sampler.clone(),
        "--size".into(),
        format!("{}x{}", req.width, req.height),
        "--seed".into(),
        req.seed.to_string(),
        "--audio".into(),
        audio_arg.into(),
        "--frames".into(),
        req.frames.to_string(),
        "--prompt".into(),
        format!("@{}", prompt_file.to_string_lossy()),
        "-o".into(),
        raw.to_string_lossy().into_owned(),
    ];
    if is_long_window {
        let limit = if (req.width as i64) * (req.height as i64) <= 864 * 480 {
            LONG_WINDOW_FRAMES
        } else {
            LONG_WINDOW_HD_FRAMES
        };
        let win_frames = req.window_frames.unwrap_or(limit);
        if win_frames <= LONG_WINDOW_OVERLAP
            || win_frames > limit
            || (win_frames - LONG_WINDOW_OVERLAP) % 17 != 0
        {
            return Err(RenderError::msg("Invalid H3 window size."));
        }
        command.extend([
            "--window-frames".to_string(),
            win_frames.to_string(),
            "--window-overlap".to_string(),
            LONG_WINDOW_OVERLAP.to_string(),
            "--window-blend".to_string(),
            LONG_WINDOW_BLEND.to_string(),
            "--window-rope".to_string(),
            "local".to_string(),
        ]);
    } else if !is_image && extra_videos.is_empty() {
        // DWD refuses windowed rendering; video refs allow auto-windowing if VRAM is tight.
        command.extend(["--window-frames".to_string(), req.frames.to_string()]);
    }
    if is_image {
        command.extend([
            "--image-vae".to_string(),
            c.weights
                .join("vae")
                .join(IMAGE_VAE)
                .to_string_lossy()
                .into_owned(),
        ]);
        for name in &names {
            command.extend([
                "--ref".to_string(),
                req.inputs
                    .join(name.as_str())
                    .to_string_lossy()
                    .into_owned(),
            ]);
        }
    } else if is_reference {
        let lora_index = command.iter().position(|a| a == "--lora").map(|i| i + 1);
        if let Some(idx) = lora_index {
            command[idx] = format!(
                "{}:1.0:branch",
                c.weights
                    .join("loras")
                    .join(REF2VA_ADAPTER)
                    .to_string_lossy()
            );
        }
        let ref_cache = if !extra_videos.is_empty() && !is_long_window {
            "auto"
        } else {
            "off"
        };
        command.extend([
            "--quant".to_string(),
            "vae-video-enc=int8".to_string(),
            "--quant".to_string(),
            "vae-video-dec=int8".to_string(),
            "--steps".to_string(),
            req.steps.to_string(),
            "--shift".to_string(),
            "12/3".to_string(),
            "--cfg".to_string(),
            "1.0".to_string(),
            "--spark".to_string(),
            "on".to_string(),
            "--knots".to_string(),
            REF2VA_KNOTS.to_string(),
            "--ref-cache".to_string(),
            ref_cache.to_string(),
        ]);
        for name in extra_images {
            command.extend([
                "--ref".to_string(),
                format!(
                    "{}:0.10mp",
                    req.inputs.join(name.as_str()).to_string_lossy()
                ),
            ]);
        }
        for name in extra_videos {
            command.extend([
                "--ref".to_string(),
                format!(
                    "{}:0.23mp",
                    req.inputs.join(name.as_str()).to_string_lossy()
                ),
            ]);
        }
        for name in extra_audios {
            command.extend([
                "--ref".to_string(),
                req.inputs
                    .join(name.as_str())
                    .to_string_lossy()
                    .into_owned(),
            ]);
        }
        for (option, name) in [
            ("--first-frame", &req.image),
            ("--last-frame", &req.last_image),
        ] {
            if let Some(name) = name {
                command.extend([
                    option.to_string(),
                    req.inputs
                        .join(name.as_str())
                        .to_string_lossy()
                        .into_owned(),
                ]);
            }
        }
    } else {
        command.extend([
            "--dwd-adapter".to_string(),
            c.weights
                .join("loras")
                .join(DWD_ADAPTER)
                .to_string_lossy()
                .into_owned(),
            "--steps".to_string(),
            req.steps.to_string(),
            "--shift".to_string(),
            "12/3".to_string(),
            "--cfg".to_string(),
            "1.0".to_string(),
            "--spark".to_string(),
            "off".to_string(),
        ]);
        for (option, name) in [
            ("--first-frame", &req.image),
            ("--last-frame", &req.last_image),
        ] {
            if let Some(name) = name {
                command.extend([
                    option.to_string(),
                    req.inputs
                        .join(name.as_str())
                        .to_string_lossy()
                        .into_owned(),
                ]);
            }
        }
    }
    run(&command, &ctx.log, Some(&env), report, ctx.cancelled)?;

    let balance = is_long_window && req.dialogue_balance && audio_arg == "generate";
    let mut raw_path = raw;
    if !is_image && (req.frames != req.export_frames || balance) {
        if let Some(cb) = report {
            cb(json!({"phase": "exporting"}));
        }
        let final_path = ctx.stage.join("export.mp4");
        let mut retime: Vec<String> = vec![
            "ffmpeg".into(),
            "-v".into(),
            "error".into(),
            "-nostdin".into(),
            "-i".into(),
            raw_path.to_string_lossy().into_owned(),
            "-map_metadata".into(),
            "0".into(),
            "-map".into(),
            "0:v:0".into(),
        ];
        let mut tempo = String::new();
        if req.frames != req.export_frames {
            let scale = (req.export_frames - 1) as f64 / (req.frames - 1) as f64;
            tempo = format!(
                "atempo={:.10},",
                req.frames as f64 / req.export_frames as f64
            );
            retime.extend([
                "-vf".to_string(),
                format!("setpts={scale:.12}*PTS,fps=24"),
                "-t".to_string(),
                format!("{:.8}", req.export_frames as f64 / 24.0),
                "-c:v".to_string(),
                "libx264".to_string(),
                "-pix_fmt".to_string(),
                "yuv420p".to_string(),
                "-crf".to_string(),
                "16".to_string(),
                "-colorspace".to_string(),
                "bt709".to_string(),
                "-color_primaries".to_string(),
                "bt709".to_string(),
                "-color_trc".to_string(),
                "bt709".to_string(),
            ]);
        } else {
            retime.extend([
                "-c:v".to_string(),
                "copy".to_string(),
                "-t".to_string(),
                format!("{:.8}", req.export_frames as f64 / 24.0),
            ]);
        }
        retime.extend(["-movflags".to_string(), "+faststart".to_string()]);
        if req.audio {
            let effect = if balance {
                dialogue_filter(&raw_path, &tempo, &ctx.log, ctx.cancelled)?
            } else {
                String::new()
            };
            retime.extend([
                "-map".to_string(),
                "0:a:0".to_string(),
                "-af".to_string(),
                format!("{tempo}{effect}apad"),
                "-c:a".to_string(),
                "aac".to_string(),
                "-b:a".to_string(),
                "192k".to_string(),
            ]);
        }
        retime.push(final_path.to_string_lossy().into_owned());
        run(&retime, &ctx.log, None, None, ctx.cancelled)?;
        raw_path = final_path;
    }
    Ok(raw_path)
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct ClipInfo {
    pub width: u32,
    pub height: u32,
    pub frames: i64,
    pub fps: f64,
    pub duration: f64,
    pub has_audio: bool,
}

pub fn probe_video_clip(source: &Path) -> Result<ClipInfo, RenderError> {
    let probed = media::probe(source).map_err(|_| RenderError::msg("无法读取视频参数。"))?;
    let duration_us = probed.duration_us();
    let has_audio = probed.audio.is_some();
    let video = probed
        .video
        .ok_or_else(|| RenderError::msg("源视频不包含有效画面轨。"))?;
    let fps = video.fps.unwrap_or(24.0);
    let mut total_frames = video.frames as i64;
    if total_frames == 0
        && let Some(us) = duration_us
    {
        total_frames = ((us / 1_000_000.0) * fps).round_ties_even().max(1.0) as i64;
    }
    let duration = match duration_us {
        Some(us) if us > 0.0 => us / 1_000_000.0,
        _ => total_frames as f64 / fps.max(1.0),
    };
    Ok(ClipInfo {
        width: video.width,
        height: video.height,
        frames: total_frames,
        fps,
        duration,
        has_audio,
    })
}

// Tela includes the reconstructed anchor in --frames, before any new content.
pub fn extend_frame_count(export_frames: i64, anchor_frames: i64) -> i64 {
    let required = export_frames + anchor_frames;
    h3_frame_counts()
        .into_iter()
        .find(|&n| n >= required)
        .unwrap_or(required)
}

#[test]
fn extension_reserves_the_anchor_before_rounding_to_h3_frames() {
    for anchor in [5, 39] {
        for seconds in 3..=15 {
            let output = seconds * OUTPUT_FPS;
            let frames = extend_frame_count(output, anchor);
            assert!(h3_frame_counts().contains(&frames));
            assert!((output..output + 17).contains(&(frames - anchor)));
        }
    }
}

pub struct ExtendRequest {
    pub source: PathBuf,
    pub prompt: String,
    pub width: u32,
    pub height: u32,
    pub frames: i64,
    pub export_frames: i64,
    pub anchor_frames: i64,
    pub audio: bool,
    pub seed: u64,
}

pub fn render_extend(
    req: &ExtendRequest,
    ctx: &RenderCtx,
    report: Option<&Progress<'_>>,
) -> Result<PathBuf, RenderError> {
    let c = cfg();
    let info = probe_video_clip(&req.source)?;
    if info.frames < 5 {
        return Err(RenderError::msg(
            "源视频帧数不足 5 帧，无法进行多帧无缝续写。",
        ));
    }
    let use_audio = req.audio;
    let keep_source_audio = use_audio && info.has_audio;
    let tail_sec = req.anchor_frames as f64 / OUTPUT_FPS as f64;
    let start_sec = (info.duration - tail_sec).max(0.0);
    let tail_clip = ctx.stage.join("extend_tail.mp4");
    let mut slice_cmd: Vec<String> = vec![
        "ffmpeg".into(),
        "-v".into(),
        "error".into(),
        "-nostdin".into(),
        "-y".into(),
        "-ss".into(),
        format!("{start_sec:.6}"),
        "-i".into(),
        req.source.to_string_lossy().into_owned(),
        "-frames:v".into(),
        req.anchor_frames.to_string(),
        "-vf".into(),
        format!("fps={OUTPUT_FPS}"),
        "-c:v".into(),
        "libx264".into(),
        "-crf".into(),
        "14".into(),
        "-pix_fmt".into(),
        "yuv420p".into(),
        "-colorspace".into(),
        "bt709".into(),
        "-color_primaries".into(),
        "bt709".into(),
        "-color_trc".into(),
        "bt709".into(),
    ];
    if keep_source_audio {
        slice_cmd.extend([
            "-map".to_string(),
            "0:v:0".to_string(),
            "-map".to_string(),
            "0:a:0".to_string(),
            "-c:a".to_string(),
            "aac".to_string(),
            "-b:a".to_string(),
            "192k".to_string(),
            "-t".to_string(),
            format!("{tail_sec:.6}"),
        ]);
    } else {
        slice_cmd.push("-an".to_string());
    }
    slice_cmd.push(tail_clip.to_string_lossy().into_owned());
    run(&slice_cmd, &ctx.log, None, None, ctx.cancelled)?;

    let raw = ctx.stage.join("render.mp4");
    let prompt_file = ctx.stage.join("prompt.txt");
    std::fs::write(&prompt_file, req.prompt.as_bytes())
        .map_err(|e| RenderError::msg(e.to_string()))?;
    let extend_spec = format!(
        "{}:{}{}",
        tail_clip.to_string_lossy(),
        req.anchor_frames,
        if keep_source_audio { "" } else { ":no-audio" }
    );
    // Queued jobs from older builds only budgeted for the output itself.
    let frames = req
        .frames
        .max(extend_frame_count(req.export_frames, req.anchor_frames));
    let env = tela_env(ctx.stage, &c.executable);
    let command: Vec<String> = vec![
        c.executable.to_string_lossy().into_owned(),
        "render".into(),
        "--offline".into(),
        "--checkpoint".into(),
        c.weights
            .join("diffusion_models")
            .join(DWD_CHECKPOINT)
            .to_string_lossy()
            .into_owned(),
        "--text-encoder".into(),
        TEXT_ENCODER.into(),
        "--quant".into(),
        "dit=int8".into(),
        "--quant".into(),
        "text=w4a8".into(),
        "--vram-budget".into(),
        crate::hardware::profile().render.clone(),
        "--preview".into(),
        "linear".into(),
        "--metadata".into(),
        "embed".into(),
        "--lora".into(),
        "none".into(),
        "--dwd-adapter".into(),
        c.weights
            .join("loras")
            .join(DWD_ADAPTER)
            .to_string_lossy()
            .into_owned(),
        "--sampler".into(),
        "piflow".into(),
        "--steps".into(),
        "4".into(),
        "--shift".into(),
        "12/3".into(),
        "--cfg".into(),
        "1.0".into(),
        "--spark".into(),
        "off".into(),
        "--size".into(),
        format!("{}x{}", req.width, req.height),
        "--frames".into(),
        frames.to_string(),
        "--window-frames".into(),
        frames.to_string(),
        "--seed".into(),
        req.seed.to_string(),
        "--audio".into(),
        if use_audio {
            "generate".into()
        } else {
            "none".into()
        },
        "--extend".into(),
        extend_spec,
        "--prompt".into(),
        format!("@{}", prompt_file.to_string_lossy()),
        "-o".into(),
        raw.to_string_lossy().into_owned(),
    ];
    run(&command, &ctx.log, Some(&env), report, ctx.cancelled)?;
    if let Some(cb) = report {
        cb(json!({"phase": "exporting"}));
    }
    let final_path = ctx.stage.join("export.mp4");
    // Accurate seek while transcoding drops the same anchor from video and audio.
    let mut export: Vec<String> = vec![
        "ffmpeg".into(),
        "-v".into(),
        "error".into(),
        "-nostdin".into(),
        "-ss".into(),
        format!("{tail_sec:.8}"),
        "-i".into(),
        raw.to_string_lossy().into_owned(),
        "-map_metadata".into(),
        "0".into(),
        "-map".into(),
        "0:v:0".into(),
        "-t".into(),
        format!("{:.8}", req.export_frames as f64 / OUTPUT_FPS as f64),
        "-c:v".into(),
        "libx264".into(),
        "-pix_fmt".into(),
        "yuv420p".into(),
        "-crf".into(),
        "16".into(),
        "-colorspace".into(),
        "bt709".into(),
        "-color_primaries".into(),
        "bt709".into(),
        "-color_trc".into(),
        "bt709".into(),
        "-movflags".into(),
        "+faststart".into(),
    ];
    if use_audio {
        export.extend([
            "-map".to_string(),
            "0:a:0".to_string(),
            "-af".to_string(),
            "apad".to_string(),
            "-c:a".to_string(),
            "aac".to_string(),
            "-b:a".to_string(),
            "192k".to_string(),
        ]);
    }
    export.push(final_path.to_string_lossy().into_owned());
    run(&export, &ctx.log, None, None, ctx.cancelled)?;
    Ok(final_path)
}

pub struct DubRequest {
    pub source: PathBuf,
    pub prompt: String,
    pub seed: u64,
}

pub fn render_dub(
    req: &DubRequest,
    ctx: &RenderCtx,
    report: Option<&Progress<'_>>,
) -> Result<PathBuf, RenderError> {
    let c = cfg();
    let raw = ctx.stage.join("render.mp4");
    let prompt_file = ctx.stage.join("prompt.txt");
    std::fs::write(&prompt_file, req.prompt.as_bytes())
        .map_err(|e| RenderError::msg(e.to_string()))?;
    let env = tela_env(ctx.stage, &c.executable);
    let command: Vec<String> = vec![
        c.executable.to_string_lossy().into_owned(),
        "render".into(),
        "--offline".into(),
        "--checkpoint".into(),
        c.weights
            .join("diffusion_models")
            .join(REF2VA_CHECKPOINT)
            .to_string_lossy()
            .into_owned(),
        "--text-encoder".into(),
        TEXT_ENCODER.into(),
        "--quant".into(),
        "dit=w4a8".into(),
        "--quant".into(),
        "text=w4a8".into(),
        "--vram-budget".into(),
        crate::hardware::profile().render.clone(),
        "--preview".into(),
        "linear".into(),
        "--metadata".into(),
        "embed".into(),
        "--lora".into(),
        format!(
            "{}:1.0:branch",
            c.weights
                .join("loras")
                .join(REF2VA_ADAPTER)
                .to_string_lossy()
        ),
        "--sampler".into(),
        "lcm".into(),
        "--steps".into(),
        "6".into(),
        "--shift".into(),
        "12/3".into(),
        "--cfg".into(),
        "1.0".into(),
        "--spark".into(),
        "on".into(),
        "--knots".into(),
        REF2VA_KNOTS.into(),
        "--dub".into(),
        req.source.to_string_lossy().into_owned(),
        "--seed".into(),
        req.seed.to_string(),
        "--prompt".into(),
        format!("@{}", prompt_file.to_string_lossy()),
        "-o".into(),
        raw.to_string_lossy().into_owned(),
    ];
    run(&command, &ctx.log, Some(&env), report, ctx.cancelled)?;
    Ok(raw)
}
