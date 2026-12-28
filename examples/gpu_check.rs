//! Seven real, opt-in GPU jobs in an isolated Lumina workspace.
#[path = "../tests/common/mod.rs"]
mod common;

use base64::Engine;
use common::Server;
use serde_json::{Value, json};
use std::env;
use std::fs;
use std::io;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
static CANCEL: AtomicBool = AtomicBool::new(false);

#[link(name = "kernel32")]
unsafe extern "system" {
    fn SetConsoleCtrlHandler(handler: extern "system" fn(u32) -> i32, add: i32) -> i32;
}

extern "system" fn on_signal(event: u32) -> i32 {
    if event <= 1 {
        // CTRL_C_EVENT or CTRL_BREAK_EVENT
        CANCEL.store(true, Ordering::Relaxed);
        return 1;
    }
    0
}

fn save(dir: &Path, report: &mut Value, state: &str) -> Result<()> {
    report["state"] = json!(state);
    let tmp = dir.join("results.tmp");
    fs::write(&tmp, serde_json::to_vec_pretty(report)?)?;
    fs::rename(tmp, dir.join("results.json"))?;
    Ok(())
}

fn video_info(probe: &Value, size: (u32, u32), seconds: u32, audio: bool) -> Result<Value> {
    let streams = probe["streams"].as_array().ok_or("Missing media streams")?;
    let mut videos = streams.iter().filter(|s| s["codec_type"] == "video");
    let v = videos.next().ok_or("Missing video stream")?;
    let frames = seconds * 24;
    if videos.next().is_some()
        || v["width"] != size.0
        || v["height"] != size.1
        || v["avg_frame_rate"] != "24/1"
        || v["nb_frames"].as_str().and_then(|n| n.parse::<u32>().ok()) != Some(frames)
    {
        return Err(format!("Unexpected video format: {v}").into());
    }
    let mut info = json!({"size":size, "frames":frames, "fps":24});
    let mut tracks = streams.iter().filter(|s| s["codec_type"] == "audio");
    let track = tracks.next();
    if track.is_some() != audio || tracks.next().is_some() {
        return Err("Unexpected audio stream count".into());
    }
    if let Some(a) = track {
        let duration: f64 = a["duration"]
            .as_str()
            .ok_or("Missing audio duration")?
            .parse()?;
        if a["channels"] != 2
            || a["sample_rate"] != "32000"
            || !duration.is_finite()
            || (duration - f64::from(seconds)).abs() > 0.08
        {
            return Err(format!("Unexpected audio format: {a}").into());
        }
        info["channels"] = json!(2);
        info["rate"] = json!(32000);
        info["audio_seconds"] = json!((duration * 1000.0).round() / 1000.0);
    }
    Ok(info)
}

fn inspect(
    path: &Path,
    tools: &Path,
    size: (u32, u32),
    seconds: u32,
    audio: bool,
) -> Result<Value> {
    if seconds == 0 {
        let image = image::open(path)?;
        if (image.width(), image.height()) != size {
            return Err("Unexpected image dimensions".into());
        }
        return Ok(json!({"size":size}));
    }
    let probe = Command::new(tools.join("ffprobe.exe"))
        .args(["-v", "error", "-show_streams", "-of", "json"])
        .arg(path)
        .output()?;
    if !probe.status.success() {
        return Err(format!("ffprobe failed: {}", String::from_utf8_lossy(&probe.stderr)).into());
    }
    let info = video_info(
        &serde_json::from_slice(&probe.stdout)?,
        size,
        seconds,
        audio,
    )?;
    let status = Command::new(tools.join("ffmpeg.exe"))
        .args(["-nostdin", "-v", "error", "-xerror", "-i"])
        .arg(path)
        .args(["-map", "0:v", "-map", "0:a?", "-f", "null", "-"])
        .status()?;
    if !status.success() {
        return Err(format!("Decode failed for {}", path.display()).into());
    }
    Ok(info)
}

fn run_checks(dir: &Path, client: &Server, tools: &Path, report: &mut Value) -> Result<()> {
    let (_, info) = client.request("/api/status", None)?;
    report["version"] = info["app_version"].clone();
    report["tela"] = info["tela_version"].clone();
    report["hardware"] = info["hardware"].clone();
    let mut finish =
        |name: &str, route: &str, body: Value, size, seconds, audio| -> Result<(String, PathBuf)> {
            if CANCEL.load(Ordering::Relaxed) {
                return Err("Check interrupted".into());
            }
            println!("{name}");
            save(dir, report, name)?;
            let start = Instant::now();
            let (code, submission) = client.request(route, Some(body))?;
            if code != 202 {
                return Err(format!("Submission failed ({code}): {submission}").into());
            }
            let job = submission["job"].as_str().ok_or("Missing job ID")?;
            let result = client.wait_for(job, Duration::from_secs(86400), || {
                CANCEL.load(Ordering::Relaxed)
            });
            if result.is_err() {
                let _ = client.request(&format!("/api/jobs/{job}/cancel"), Some(json!({})));
                let _ = client.wait_for(job, Duration::from_secs(30), || false);
            }
            let logs = dir.join("data");
            let job_log = logs.join("logs").join(format!("{job}.log"));
            let latest = logs.join(if name == "upscale" {
                "upscale.log"
            } else {
                "tela.log"
            });
            let log = if job_log.is_file() { job_log } else { latest };
            if log.is_file() {
                fs::copy(log, dir.join(format!("{name}-engine.log")))?;
            }
            let status = result?;
            if status["state"] != "done" {
                return Err(format!("{name}: {}", status["message"]).into());
            }
            let url = status[if seconds == 0 {
                "output_image"
            } else {
                "video"
            }]
            .as_str()
            .ok_or("Missing output URL")?;
            let file = Path::new(url).file_name().ok_or("Invalid output URL")?;
            let path = dir.join("outputs").join(file);
            let mut check = inspect(&path, tools, size, seconds, audio)?;
            check["name"] = json!(name);
            check["output"] = json!(file.to_string_lossy());
            check["elapsed_seconds"] =
                json!((start.elapsed().as_secs_f64() * 100.0).round() / 100.0);
            report["checks"].as_array_mut().unwrap().push(check);
            save(dir, report, name)?;
            Ok((job.to_string(), path))
        };
    let seed = "202612";
    let prompt =
        "A red hot air balloon drifts above a blue lake at dawn. Soft wind and distant birds.";
    let generate = "/api/generate";
    let (_, image) = finish(
        "image",
        generate,
        json!({
            "mode":"text_image", "image_resolution":512, "model":"minimax-h3-image-tela",
            "seed":seed, "prompt":prompt
        }),
        (512, 512),
        0,
        false,
    )?;
    let (job, _) = finish(
        "short",
        generate,
        json!({
            "mode":"text", "seconds":8, "resolution":"compact", "audio":true,
            "seed":seed, "prompt":prompt
        }),
        (608, 352),
        8,
        true,
    )?;
    let reference = base64::engine::general_purpose::STANDARD.encode(fs::read(image)?);
    finish(
        "reference",
        generate,
        json!({
            "mode":"reference", "seconds":2, "resolution":"compact", "reference_images":[reference],
            "seed":seed, "prompt":format!("<Picture 1> {prompt}")
        }),
        (448, 448),
        2,
        false,
    )?;
    finish(
        "extend",
        &format!("/api/records/{job}/extend"),
        json!({
            "seconds":3,"audio":true,"seed":seed,
            "prompt":"The balloon climbs slowly. Wind rustles in the reeds."
        }),
        (608, 352),
        3,
        true,
    )?;
    finish(
        "dub",
        &format!("/api/records/{job}/dub"),
        json!({
            "seed":seed,"prompt":"Quiet lake ambience, light wind and distant birds."
        }),
        (608, 352),
        8,
        true,
    )?;
    finish(
        "upscale",
        &format!("/api/records/{job}/upscale"),
        json!({
            "method":"relayvsr_x2"
        }),
        (1216, 704),
        8,
        true,
    )?;
    finish(
        "long",
        generate,
        json!({
            "mode":"text", "seconds":16, "resolution":"dialogue", "audio":true,
            "dialogue_balance":true, "seed":seed,
            "prompt":format!("{prompt}\n\nThe balloon recedes into the clouds.")
        }),
        (800, 448),
        16,
        true,
    )?;
    Ok(())
}

fn launch(project: &Path, exe: &Path, dir: &Path, report: &mut Value) -> Result<()> {
    let engine =
        env::var_os("LUMINA_ENGINE").map_or_else(|| project.join("engine"), |p| project.join(p));
    let models = env::var("LUMINA_MODELS")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            fs::read_to_string(project.join("data/models-path.txt"))
                .ok()
                .map(|p| p.trim_start_matches('\u{feff}').trim().to_owned())
                .filter(|s| !s.is_empty())
        })
        .map_or_else(|| engine.join("tela/models"), |p| project.join(p));
    let portable = engine.join("ffmpeg/bin");
    let tools = if portable.join("ffprobe.exe").is_file() && portable.join("ffmpeg.exe").is_file() {
        portable.as_path()
    } else {
        Path::new("")
    };
    let mut cmd = Command::new(exe);
    // Keep Ctrl+C in the check process so it can cancel the job through Lumina.
    cmd.creation_flags(0x00000200) // CREATE_NEW_PROCESS_GROUP
        .env("LUMINA_ENGINE", engine)
        .env("LUMINA_MODELS", models);
    let server = Server::launch(dir, &mut cmd)?;
    run_checks(dir, &server, tools, report)
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if args.len() != 1 || args[0] != "--run" {
        eprintln!(
            "Usage: gpu_check --run   (seven real jobs, requires an idle GPU and installed models)"
        );
        if args.len() == 1 && (args[0] == "--help" || args[0] == "-h") {
            return Ok(());
        }
        return Err("Explicit --run required".into());
    }
    // SAFETY: the handler only sets a process-lifetime atomic flag.
    if unsafe { SetConsoleCtrlHandler(on_signal, 1) } == 0 {
        return Err(io::Error::last_os_error().into());
    }
    let current = env::current_exe()?;
    let parent = current.parent().ok_or("No executable directory")?;
    let project = if let Some(root) = env::var_os("LUMINA_ROOT") {
        env::current_dir()?.join(root)
    } else if parent.join("lumina.exe").is_file() {
        parent.to_owned()
    } else {
        PathBuf::from(common::ROOT)
    };
    let exe = [project.join("lumina.exe"), parent.join("lumina.exe")]
        .into_iter()
        .chain(
            parent
                .parent()
                .filter(|_| parent.ends_with("examples"))
                .map(|p| p.join("lumina.exe")),
        )
        .chain([project.join("target/release/lumina.exe")])
        .find(|path| path.is_file())
        .ok_or("Install or build lumina.exe before GPU checks")?;
    let outputs = project.join("outputs");
    fs::create_dir_all(&outputs)?;
    let dir = common::unique_dir(&outputs, "gpu-check-")?;
    println!("{}", dir.display());
    let mut report = json!({"checks":[]});
    save(&dir, &mut report, "starting")?;
    if let Err(e) = launch(&project, &exe, &dir, &mut report) {
        report["error"] = json!(e.to_string());
        save(&dir, &mut report, "failed")?;
        return Err(e);
    }
    save(&dir, &mut report, "passed")?;
    println!("{}", dir.join("results.json").display());
    Ok(())
}

#[test]
fn check_audio_and_video_streams() {
    let mut probe = json!({"streams":[
        {"codec_type":"video","width":608,"height":352,"avg_frame_rate":"24/1","nb_frames":"192"},
        {"codec_type":"audio","channels":2,"sample_rate":"32000","duration":"8.015"}
    ]});
    let valid = |data: &Value| video_info(data, (608, 352), 8, true).is_ok();
    assert!(valid(&probe));
    assert!(video_info(&probe, (608, 352), 8, false).is_err());
    probe["streams"][1]["duration"] = json!("8.09");
    assert!(!valid(&probe));
    probe["streams"].as_array_mut().unwrap().pop();
    assert!(video_info(&probe, (608, 352), 8, false).is_ok());
    probe["streams"][0]["nb_frames"] = json!("191");
    assert!(video_info(&probe, (608, 352), 8, false).is_err());
}

#[test]
fn report_with_fake_tela() {
    if !common::ffmpeg_available() {
        return;
    }
    let dir = common::TempDir::new("Lumina offline GPU check ");
    common::fake_engine(&dir);
    let server = Server::new(&dir, &[("FAKE_TELA_DELAY_MS", "10")]);
    let mut report = json!({"checks":[]});
    run_checks(&dir, &server, Path::new(""), &mut report).unwrap();
    save(&dir, &mut report, "passed").unwrap();
    let result: Value =
        serde_json::from_slice(&fs::read(dir.join("results.json")).unwrap()).unwrap();
    assert_eq!(result["state"], "passed");
    let checks = result["checks"].as_array().unwrap();
    assert_eq!(checks.len(), 7);
    for check in checks {
        let name = check["name"].as_str().unwrap();
        assert!(dir.join(format!("{name}-engine.log")).is_file());
    }
}
