//! Runtime paths, constants, and process-wide configuration (mirrors the
//! module-level constants of the Python server).
use std::path::PathBuf;
use std::sync::OnceLock;

pub const TELA_VERSION: &str = "0.5.26";

pub const AUDIO_VAE: &str = "minimax_h3_audio_vae_fp32.safetensors";
pub const H3_IMAGE_MODEL: &str = "minimax-h3-image";
pub const TELA_IMAGE_MODEL: &str = "minimax-h3-image-tela";
pub const TELA_VIDEO_MODEL: &str = "h3-tela";
pub const TELA_DWD_PROFILE: &str = "tela_dwd";
pub const TELA_REF2VA_PROFILE: &str = "tela_ref2va";
pub const IMAGE_SIZE: i64 = 768;
pub const IMAGE_SIZE_PRESETS: [i64; 3] = [512, IMAGE_SIZE, 1024];
pub const IMAGE_MAX_PIXELS: i64 = 1024 * 1024;
pub const H3_IMAGE_HD_SIZE: i64 = 2048;
pub const UPSCALE_1080P_LONG: u32 = 1920;
pub const UPSCALE_2K_LONG: u32 = 2560;
pub const MAX_IMAGE_BYTES: usize = 15 * 1024 * 1024;
pub const MAX_PROMPT_CHARS: usize = 12000;
pub const MAX_REFERENCE_IMAGES: usize = 9;
pub const MAX_REFERENCE_VIDEOS: usize = 3;
pub const MAX_REFERENCE_AUDIOS: usize = 4;
pub const MAX_REFERENCE_VIDEO_BYTES: u64 = 200 * 1024 * 1024;
pub const MAX_REFERENCE_AUDIO_BYTES: u64 = 50 * 1024 * 1024;
pub const MAX_GENERATION_COUNT: i64 = 10;
pub const MAX_REQUEST_BYTES: usize = (MAX_REFERENCE_IMAGES * 4 * MAX_IMAGE_BYTES / 3) + 1024 * 1024;
pub const MAX_UPSCALE_UPLOAD_BYTES: u64 = 2 * 1024 * 1024 * 1024;
pub const SHORT_MAX_FRAMES: i64 = 362;
pub const OUTPUT_FPS: i64 = 24;
pub const MAX_OUTPUT_SECONDS: i64 = 120;

pub const THUMB_MAX_DIM: u32 = 480;
pub const IMMUTABLE_CACHE: &str = "public, max-age=31536000, immutable";

pub const IMAGE_FORMATS: &[&str] = &["jpeg", "png", "webp"];
pub const UPSCALE_IMAGE_FORMATS: &[&str] = &["jpeg", "png", "webp", "bmp", "tiff"];
pub const UPSCALE_VIDEO_EXTS: &[&str] = &[".mp4", ".mov", ".mkv", ".webm", ".avi", ".m4v"];
pub const REF_AUDIO_EXTS: &[&str] = &[".wav", ".mp3", ".flac", ".m4a", ".ogg", ".aac"];

pub const RESOLUTION_PRESETS_KEYS: [&str; 4] = ["compact", "draft", "dialogue", "native"];

pub fn resolution_preset(name: &str, aspect: &str) -> Option<(u32, u32)> {
    let (wide, tall, square) = match name {
        "compact" => ((608, 352), (352, 608), (448, 448)),
        "draft" => ((864, 480), (480, 864), (640, 640)),
        "dialogue" => ((800, 448), (448, 800), (576, 576)),
        "native" => ((1344, 768), (768, 1344), (992, 992)),
        _ => return None,
    };
    match aspect {
        "wide" => Some(wide),
        "tall" => Some(tall),
        "square" => Some(square),
        _ => None,
    }
}

pub fn h3_frame_counts() -> Vec<i64> {
    (56..2896).step_by(17).collect()
}

pub fn audio_content_type(ext: &str) -> &'static str {
    match ext {
        ".wav" => "audio/wav",
        ".mp3" => "audio/mpeg",
        ".flac" => "audio/flac",
        ".m4a" => "audio/mp4",
        ".ogg" => "audio/ogg",
        ".aac" => "audio/aac",
        _ => "application/octet-stream",
    }
}

pub struct Config {
    pub root: PathBuf,
    pub data: PathBuf,
    pub uploads: PathBuf,
    pub records: PathBuf,
    pub thumbs: PathBuf,
    pub outputs: PathBuf,
    pub app_port: u16,
    pub app_url: String,
    pub hosts: Vec<String>,
    pub windows_runtime: PathBuf,
    pub executable: PathBuf,
    pub weights: PathBuf,
}

static CFG: OnceLock<Config> = OnceLock::new();

pub fn cfg() -> &'static Config {
    CFG.get().expect("config not initialised")
}

pub fn init() {
    let root = if let Ok(value) = std::env::var("LUMINA_ROOT") {
        PathBuf::from(value)
    } else {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|p| p.to_path_buf()));
        match exe_dir {
            Some(dir) if dir.join("index.html").is_file() => dir,
            _ => std::env::current_dir().expect("Cannot determine the application directory"),
        }
    };
    let port = std::env::var("LUMINA_PORT")
        .unwrap_or_else(|_| "8191".into())
        .parse::<u16>()
        .ok()
        .filter(|&p| p != 0)
        .expect("LUMINA_PORT must be between 1 and 65535.");
    let data = root.join("data");
    let engine = std::env::var_os("LUMINA_ENGINE")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("engine"));
    let weights = std::env::var("LUMINA_MODELS")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            std::fs::read_to_string(data.join("models-path.txt"))
                .ok()
                .map(|s| s.trim_start_matches('\u{feff}').trim().to_owned())
                .filter(|s| !s.is_empty())
        })
        .map(|s| root.join(s))
        .unwrap_or_else(|| engine.join("tela/models"));
    let portable = engine.join("ffmpeg/bin");
    if portable.join("ffmpeg.exe").is_file() && portable.join("ffprobe.exe").is_file() {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let paths = std::iter::once(portable).chain(std::env::split_paths(&path));
        // SAFETY: startup runs before any worker thread is created.
        unsafe {
            std::env::set_var(
                "PATH",
                std::env::join_paths(paths).expect("Invalid FFmpeg path"),
            )
        };
    }
    let windows_runtime = engine.join(format!("tela-v{TELA_VERSION}"));
    let config = Config {
        uploads: data.join("uploads"),
        records: data.join("records"),
        thumbs: data.join("thumbs"),
        outputs: root.join("outputs"),
        app_port: port,
        app_url: format!("http://127.0.0.1:{port}"),
        hosts: vec![format!("127.0.0.1:{port}"), format!("localhost:{port}")],
        executable: windows_runtime.join("bin").join("tela.exe"),
        weights,
        windows_runtime,
        data,
        root,
    };
    let _ = CFG.set(config);
    crate::hardware::profile();
}
