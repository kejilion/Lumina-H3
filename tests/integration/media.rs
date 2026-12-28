//! Real FFmpeg exports through the Rust queue with deterministic Tela test frames.
use crate::common::{Server, TempDir, fake_engine, ffmpeg_available};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn gray_frames(input: &[&str], count: usize) -> Vec<u8> {
    let out = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error"])
        .args(input)
        .args([
            "-vf",
            "scale=64:36:flags=area",
            "-frames:v",
            &count.to_string(),
            "-f",
            "rawvideo",
            "-pix_fmt",
            "gray",
            "-",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stdout.len(), count * 64 * 36);
    out.stdout
}

fn check_video(file: &Path, seconds: u32, audio: bool) {
    let info = Command::new("ffprobe")
        .args(["-v", "error", "-show_streams", "-of", "json"])
        .arg(file)
        .output()
        .unwrap();
    assert!(
        info.status.success(),
        "{}",
        String::from_utf8_lossy(&info.stderr)
    );
    let data: Value = serde_json::from_slice(&info.stdout).unwrap();
    let streams = data["streams"].as_array().unwrap();
    assert_eq!(streams.len(), if audio { 2 } else { 1 });
    assert_eq!(streams[0]["codec_type"], "video");
    assert_eq!(streams[0]["nb_frames"], (seconds * 24).to_string());
    assert_eq!(streams[0]["avg_frame_rate"], "24/1");
    if audio {
        assert_eq!(streams[1]["codec_type"], "audio");
    }
    for stream in streams {
        let duration: f64 = stream["duration"].as_str().unwrap().parse().unwrap();
        assert!(
            (duration - f64::from(seconds)).abs() <= 0.08,
            "{duration} vs {seconds} for {file:?}"
        );
    }
}

struct Media {
    client: Server,
    root: TempDir,
}

impl Media {
    fn new() -> Option<Self> {
        if !ffmpeg_available() {
            return None;
        }
        let root = TempDir::new("Lumina media ");
        fake_engine(&root);
        Some(Self {
            client: Server::new(&root, &[]),
            root,
        })
    }

    fn finish(&self, route: &str, payload: Value, seconds: u32, audio: bool) -> (Value, PathBuf) {
        let (code, job) = self.client.post(route, payload);
        assert_eq!(code, 202, "{job}");
        let result = self.client.finish(job["job"].as_str().unwrap());
        assert_eq!(result["state"], "done", "{result}");
        let key = if seconds == 0 {
            "output_image"
        } else {
            "video"
        };
        let filename = result[key]
            .as_str()
            .unwrap()
            .strip_prefix("/media/")
            .unwrap();
        let path = self.root.join("outputs").join(filename);
        assert!(path.is_file(), "{path:?}");
        if seconds != 0 {
            check_video(&path, seconds, audio);
        }
        (job, path)
    }
}

#[test]
fn short_and_derivatives() {
    let Some(media) = Media::new() else {
        return;
    };
    let (job, original) = media.finish(
        "/api/generate",
        json!({"mode":"text","prompt":"Blue","seconds":2,"audio":true}),
        2,
        true,
    );
    let route = format!("/api/records/{}", job["job"].as_str().unwrap());
    let (extended, clip) = media.finish(
        &format!("{route}/extend"),
        json!({"prompt":"Continue","seconds":3,"audio":true}),
        3,
        true,
    );
    assert_eq!(extended["anchor_frames"], 39);
    assert_eq!(extended["generation_frames"], 124);
    assert!(original.is_file());

    // The first exported frame must match chart frame 39 after removing the anchor.
    let chart = gray_frames(&["-f", "lavfi", "-i", "testsrc2=size=608x352:rate=24"], 41);
    let first = gray_frames(&["-i", clip.to_str().unwrap()], 1);
    let closest = chart
        .chunks_exact(first.len())
        .enumerate()
        .min_by_key(|(_, frame)| {
            first
                .iter()
                .zip(frame.iter())
                .map(|(&a, &b)| u32::from(a.abs_diff(b)).pow(2))
                .sum::<u32>()
        })
        .unwrap()
        .0;
    assert_eq!(closest, 39);

    let path = format!("/api/records/{}/extend", extended["job"].as_str().unwrap());
    let (repeat, _) = media.finish(
        &path,
        json!({"prompt":"Continue","seconds":15,"audio":false}),
        15,
        false,
    );
    assert_eq!(repeat["generation_frames"], 413);
    let (_, upscaled) = media.finish(
        &format!("{route}/upscale"),
        json!({"method":"relayvsr_x2"}),
        2,
        true,
    );
    // RelayVSR only receives video. The original AAC packets must survive remuxing.
    let audio = |path: &Path| {
        let result = Command::new("ffmpeg")
            .args(["-nostdin", "-v", "error", "-i"])
            .arg(path)
            .args(["-map", "0:a:0", "-c:a", "copy", "-f", "data", "-"])
            .output()
            .unwrap();
        assert!(result.status.success() && !result.stdout.is_empty());
        result.stdout
    };
    assert!(audio(&original) == audio(&upscaled));
    media.finish(
        &format!("{route}/dub"),
        json!({"prompt":"Ambient sound"}),
        2,
        true,
    );
}

#[test]
fn long_dialogue_export() {
    let Some(media) = Media::new() else {
        return;
    };
    media.finish(
        "/api/generate",
        json!({"mode":"text","seconds":16,"resolution":"dialogue","audio":true,
        "dialogue_balance":true,"prompt":"(S1) <d>[Chinese] 起风了。</d>"}),
        16,
        true,
    );
    let log = fs::read_to_string(media.root.join("data/tela.log")).unwrap();
    assert!(log.contains("Dialogue balance:"));
}

#[test]
fn image_to_silent_reference_video() {
    let Some(media) = Media::new() else {
        return;
    };
    let (_, image) = media.finish(
        "/api/generate",
        json!({"mode":"text_image","model":"minimax-h3-image-tela",
        "prompt":"Blue","image_resolution":512}),
        0,
        false,
    );
    let encoded = STANDARD.encode(fs::read(image).unwrap());
    let (job, _) = media.finish(
        "/api/generate",
        json!({"mode":"reference","prompt":"<Picture 1> blue",
        "reference_images":[encoded],"seconds":2}),
        2,
        false,
    );
    let (_, records) = media.client.get("/api/records");
    let record = records
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == job["job"])
        .unwrap();
    assert!(
        record["reference_images"][0]
            .as_str()
            .unwrap()
            .starts_with("/images/")
    );
}
