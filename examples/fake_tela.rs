//! Test-only stand-in for tela.exe used by the smoke suite: prints progress
//! lines the parser understands and writes a deterministic output file.
use std::io::Write;
use std::path::Path;
use std::process::Command;
use std::thread::sleep;
use std::time::Duration;

fn progress(line: &str) {
    println!("{line}");
    let _ = std::io::stdout().flush();
    let delay = std::env::var("FAKE_TELA_DELAY_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(120);
    sleep(Duration::from_millis(delay));
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let value = |flag: &str| -> Option<String> {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    assert!(args.iter().any(|arg| arg == "--offline"));
    assert_eq!(std::env::var("TELA_OFFLINE").unwrap(), "1");
    assert_ne!(
        std::env::var("COMFYUI_MODELS"),
        std::env::var("TELA_MODELS")
    );
    let output = value("-o").unwrap_or_default();
    let size = value("--size").unwrap_or_else(|| "64x64".into());
    let (width, height): (u32, u32) = match size.split_once('x') {
        Some((w, h)) => (w.parse().unwrap_or(64), h.parse().unwrap_or(64)),
        None => (64, 64),
    };
    let frames: u32 = value("--frames").and_then(|f| f.parse().ok()).unwrap_or(24);
    let audio = value("--audio").unwrap_or_else(|| "none".into());

    progress("loading ████ 1/3 blocks");
    progress("loading ████████ 2/3 blocks");
    progress("loading ████████████ 3/3 blocks");
    progress("step 1/2 ████░░░░░░░░");
    progress("step 2/2 ████████████");
    progress("decoding frame");

    if let Some(input) = value("--dub") {
        let status = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-i",
                &input,
                "-f",
                "lavfi",
                "-i",
                "anullsrc=r=32000:cl=stereo",
                "-map",
                "0:v:0",
                "-map",
                "1:a:0",
                "-c:v",
                "copy",
                "-c:a",
                "aac",
                "-shortest",
                &output,
            ])
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    if let Some(upscaler) = value("--upscaler") {
        let scale: u32 = if upscaler.contains(":x2:") { 2 } else { 4 };
        let input = value("-i").unwrap_or_default();
        let result: Result<(), String> = if output.to_ascii_lowercase().ends_with(".png") {
            (|| -> Result<(), String> {
                let img = image::open(&input).map_err(|e| e.to_string())?;
                let resized = img.resize_exact(
                    img.width() * scale,
                    img.height() * scale,
                    image::imageops::FilterType::Lanczos3,
                );
                resized.save(&output).map_err(|e| e.to_string())
            })()
        } else {
            // The app must keep audio out of RelayVSR and restore it on export.
            let audio = Command::new("ffprobe")
                .args([
                    "-v",
                    "error",
                    "-select_streams",
                    "a",
                    "-show_entries",
                    "stream=index",
                    "-of",
                    "csv=p=0",
                    &input,
                ])
                .output()
                .unwrap();
            assert!(audio.status.success() && audio.stdout.is_empty());
            let vf = format!("scale=iw*{scale}:ih*{scale}:flags=lanczos");
            match Command::new("ffmpeg")
                .args([
                    "-y",
                    "-v",
                    "error",
                    "-i",
                    &input,
                    "-vf",
                    &vf,
                    "-c:v",
                    "libx264",
                    "-crf",
                    "18",
                    "-pix_fmt",
                    "yuv420p",
                    "-map",
                    "0:v:0",
                    "-movflags",
                    "+faststart",
                    &output,
                ])
                .status()
            {
                Ok(status) if status.success() => Ok(()),
                _ => Err("ffmpeg failed".to_string()),
            }
        };
        if result.is_err() {
            eprintln!("fake tela: upscale failed");
            std::process::exit(1);
        }
        progress("saved");
        return;
    }

    if output.to_ascii_lowercase().ends_with(".png") {
        let img = image::RgbImage::from_fn(width.clamp(1, 16), height.clamp(1, 16), |x, y| {
            image::Rgb([(x * 16) as u8, (y * 16) as u8, 128])
        });
        let img = image::DynamicImage::ImageRgb8(img).resize_exact(
            width,
            height,
            image::imageops::FilterType::Triangle,
        );
        if img.save(&output).is_err() {
            eprintln!("fake tela: save image failed");
            std::process::exit(1);
        }
        progress("saved");
        return;
    }

    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-y", "-v", "error", "-f", "lavfi", "-i"])
        .arg(format!("testsrc2=size={width}x{height}:rate=24"));
    let with_audio = audio == "generate" || audio == "forced";
    if with_audio {
        let seconds = (frames as f64 / 24.0).max(0.1);
        cmd.args(["-f", "lavfi", "-i"]).arg(format!(
            "sine=frequency=440:sample_rate=32000:duration={seconds:.4}"
        ));
    }
    cmd.args([
        "-map",
        "0:v:0",
        "-t",
        &format!("{:.8}", frames as f64 / 24.0),
    ]);
    if with_audio {
        cmd.args(["-map", "1:a:0", "-ac", "2", "-c:a", "aac", "-b:a", "128k"]);
    } else {
        cmd.arg("-an");
    }
    cmd.args([
        "-c:v",
        "libx264",
        "-crf",
        "23",
        "-pix_fmt",
        "yuv420p",
        "-movflags",
        "+faststart",
    ]);
    cmd.arg(&output);
    if !cmd.status().map(|s| s.success()).unwrap_or(false) || !Path::new(&output).is_file() {
        eprintln!("fake tela: ffmpeg failed");
        std::process::exit(1);
    }
    progress("saved");
}
