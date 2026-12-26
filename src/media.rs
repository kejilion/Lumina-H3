//! Image decoding/saving and media probing (replaces Pillow + PyAV usage).
use crate::config::*;
use crate::util::{BadRequest, as_posix, which};
use base64::Engine as _;
use image::metadata::Orientation;
use image::{DynamicImage, ImageFormat, RgbImage};
use image::{ImageDecoder as _, ImageEncoder as _};
use serde_json::Value;
use std::io::Cursor;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn format_name(format: ImageFormat) -> &'static str {
    match format {
        ImageFormat::Jpeg => "jpeg",
        ImageFormat::Png => "png",
        ImageFormat::WebP => "webp",
        ImageFormat::Bmp => "bmp",
        ImageFormat::Tiff => "tiff",
        _ => "other",
    }
}

fn decode_with_orientation(bytes: &[u8]) -> Result<DynamicImage, image::ImageError> {
    let reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut decoder = reader.into_decoder()?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(decoder)?;
    img.apply_orientation(orientation);
    Ok(img)
}

pub fn decode_image_file(path: &Path) -> Result<DynamicImage, image::ImageError> {
    let reader = image::ImageReader::open(path)?.with_guessed_format()?;
    let mut decoder = reader.into_decoder()?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(decoder)?;
    img.apply_orientation(orientation);
    Ok(img)
}

/// Pillow `thumbnail((max_dim, max_dim))` target size (aspect-preserving shrink only).
pub fn fit_thumbnail_size(width: u32, height: u32, max_dim: u32) -> (u32, u32) {
    let (mut x, mut y) = (width as f64, height as f64);
    let limit = max_dim as f64;
    if x > limit {
        y = (y * limit / x).max(1.0);
        x = limit;
    }
    if y > limit {
        x = (x * limit / y).max(1.0);
        y = limit;
    }
    (
        (x.round_ties_even() as u32).max(1),
        (y.round_ties_even() as u32).max(1),
    )
}

pub fn shrink_to_fit(img: &DynamicImage, max_dim: u32) -> DynamicImage {
    let (w, h) = (img.width(), img.height());
    if w <= max_dim && h <= max_dim {
        return img.clone();
    }
    let (tw, th) = fit_thumbnail_size(w, h, max_dim);
    img.resize_exact(tw, th, image::imageops::FilterType::Lanczos3)
}

/// `server.read_image`: base64 PNG/JPEG/WebP -> RGB, EXIF-transposed, <= 2048 px.
pub fn read_image(encoded: &Value) -> Result<RgbImage, BadRequest> {
    let encoded = match encoded.as_str() {
        Some(s) => s,
        None => return Err(BadRequest::new("请先上传一张图片。")),
    };
    let raw = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|_| BadRequest::new("无法读取图片，请换一张 JPG、PNG 或 WebP。"))?;
    if raw.len() > MAX_IMAGE_BYTES {
        return Err(BadRequest::new("每张图片最大支持 15 MB。"));
    }
    let format = match image::guess_format(&raw) {
        Ok(format) => format,
        Err(_) => return Err(BadRequest::new("无法读取图片，请换一张 JPG、PNG 或 WebP。")),
    };
    if !IMAGE_FORMATS.contains(&format_name(format)) {
        return Err(BadRequest::new("请选择 JPG、PNG 或 WebP 图片。"));
    }
    let reader = image::ImageReader::new(Cursor::new(&raw))
        .with_guessed_format()
        .map_err(|_| BadRequest::new("无法读取图片，请换一张 JPG、PNG 或 WebP。"))?;
    let (width, height) = reader
        .into_dimensions()
        .map_err(|_| BadRequest::new("无法读取图片，请换一张 JPG、PNG 或 WebP。"))?;
    if width as u64 * height as u64 > 24_000_000 {
        return Err(BadRequest::new("图片像素太多，请缩小到 2400 万像素以内。"));
    }
    let image = decode_with_orientation(&raw)
        .map_err(|_| BadRequest::new("无法读取图片，请换一张 JPG、PNG 或 WebP。"))?;
    let rgb = image.to_rgb8();
    let dynamic = DynamicImage::ImageRgb8(rgb);
    let shrunk = shrink_to_fit(&dynamic, 2048);
    Ok(shrunk.to_rgb8())
}

/// Save an RGB image into UPLOADS as `<uuid hex>.png`; returns the filename.
pub fn save_image(image: &RgbImage) -> std::io::Result<String> {
    let filename = format!("{}.png", crate::util::uuid4_simple());
    let path = cfg().uploads.join(&filename);
    save_png(image, &path).map_err(|e| match e {
        image::ImageError::IoError(io) => io,
        other => std::io::Error::other(other.to_string()),
    })?;
    Ok(filename)
}

pub fn save_png(image: &RgbImage, path: &Path) -> Result<(), image::ImageError> {
    let file = std::io::BufWriter::new(std::fs::File::create(path)?);
    image::codecs::png::PngEncoder::new(file).write_image(
        image.as_raw(),
        image.width(),
        image.height(),
        image::ExtendedColorType::Rgb8,
    )
}

pub fn save_jpeg(image: &RgbImage, path: &Path, quality: u8) -> Result<(), image::ImageError> {
    let file = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(file, quality);
    encoder.encode(
        image.as_raw(),
        image.width(),
        image.height(),
        image::ExtendedColorType::Rgb8,
    )
}

pub fn save_dynamic_png(image: &DynamicImage, path: &Path) -> Result<(), image::ImageError> {
    let rgba = image.to_rgba8();
    let file = std::io::BufWriter::new(std::fs::File::create(path)?);
    image::codecs::png::PngEncoder::new(file).write_image(
        rgba.as_raw(),
        rgba.width(),
        rgba.height(),
        image::ExtendedColorType::Rgba8,
    )
}

/// Decode the first video frame with ffmpeg and return PNG bytes.
pub fn extract_video_frame(source: &Path) -> Option<Vec<u8>> {
    let output = Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(source)
        .args([
            "-map",
            "0:v:0",
            "-frames:v",
            "1",
            "-f",
            "image2pipe",
            "-vcodec",
            "png",
            "-",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !output.status.success() || output.stdout.is_empty() {
        return None;
    }
    Some(output.stdout)
}

/// Decode a video frame (PNG bytes) to an RGB image, apply orientation-free resize.
pub fn video_frame_image(source: &Path) -> Option<RgbImage> {
    let bytes = extract_video_frame(source)?;
    let image = image::load_from_memory(&bytes).ok()?;
    Some(image.to_rgb8())
}

#[derive(Debug, Clone)]
pub struct VideoInfo {
    pub width: u32,
    pub height: u32,
    /// Container-declared frame count (`nb_frames`), 0 when unknown (PyAV `stream.frames`).
    pub frames: u64,
    /// `avg_frame_rate`; None when unset/zero (PyAV `stream.average_rate`).
    pub fps: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct AudioInfo {
    pub codec: String,
    pub rate: u32,
    pub channels: u32,
}

#[derive(Debug, Clone)]
pub struct Probe {
    pub video: Option<VideoInfo>,
    pub audio: Option<AudioInfo>,
    /// Format duration in seconds (PyAV `container.duration / 1_000_000`).
    pub duration: Option<f64>,
}

impl Probe {
    pub fn duration_us(&self) -> Option<f64> {
        self.duration.map(|d| d * 1_000_000.0)
    }
}

fn parse_rate(value: &str) -> Option<f64> {
    let (num, den) = value.split_once('/')?;
    let num: f64 = num.trim().parse().ok()?;
    let den: f64 = den.trim().parse().ok()?;
    if num == 0.0 || den == 0.0 {
        return None;
    }
    Some(num / den)
}

fn parse_num(value: &Value) -> Option<f64> {
    let value = Some(value);
    match value? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

/// Run ffprobe; Err mirrors PyAV raising on unreadable input.
pub fn probe(path: &Path) -> Result<Probe, ()> {
    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-print_format",
            "json",
            "-show_streams",
            "-show_format",
        ])
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|_| ())?;
    if !output.status.success() {
        return Err(());
    }
    let data: Value = serde_json::from_slice(&output.stdout).map_err(|_| ())?;
    let mut video = None;
    let mut audio = None;
    if let Some(streams) = data.get("streams").and_then(|s| s.as_array()) {
        for stream in streams {
            let kind = stream
                .get("codec_type")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if kind == "video" && video.is_none() {
                let width = stream.get("width").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                let height = stream.get("height").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                let frames = stream
                    .get("nb_frames")
                    .and_then(|v| v.as_str())
                    .and_then(|s| s.trim().parse::<u64>().ok())
                    .unwrap_or(0);
                let fps = stream
                    .get("avg_frame_rate")
                    .and_then(|v| v.as_str())
                    .and_then(parse_rate);
                video = Some(VideoInfo {
                    width,
                    height,
                    frames,
                    fps,
                });
            } else if kind == "audio" && audio.is_none() {
                let rate = stream
                    .get("sample_rate")
                    .and_then(|v| v.as_str())
                    .and_then(|s| s.trim().parse::<u32>().ok())
                    .unwrap_or(0);
                let channels = stream.get("channels").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                let codec = stream
                    .get("codec_name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                audio = Some(AudioInfo {
                    codec,
                    rate,
                    channels,
                });
            }
        }
    }
    let duration = data
        .get("format")
        .and_then(|f| f.get("duration"))
        .and_then(parse_num)
        .filter(|d| *d > 0.0);
    Ok(Probe {
        video,
        audio,
        duration,
    })
}

pub fn probe_command_available() -> bool {
    which("ffmpeg").is_some() && which("ffprobe").is_some()
}

pub fn tela_cache_dir(executable: &Path) -> String {
    let parent = executable.parent().and_then(|p| p.parent());
    match parent {
        Some(dir) => as_posix(&dir.join("cache")),
        None => as_posix(&cfg().windows_runtime.join("cache")),
    }
}
