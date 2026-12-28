use crate::common::{ROOT, Server, TempDir, fake_engine, ffmpeg_available};
use serde_json::json;
use std::{fs, path::Path};

#[test]
fn empty_install() {
    let root = TempDir::new("Lumina test ");
    fs::copy(Path::new(ROOT).join("index.html"), root.join("index.html")).unwrap();
    let client = Server::new(&root, &[("LUMINA_VRAM_BUDGET", "12GiB")]);
    let (status, info) = client.get("/api/status");
    assert_eq!(status, 200);
    assert_eq!(info["state"], "unconfigured");
    assert_eq!(info["hardware"]["vram_budget"], "12gb");
    assert_eq!(info["hardware"]["budget_source"], "manual");
    assert!(info["app_version"].as_str().unwrap().contains("rust"));
    let (status, html) = client.raw("/", None, &[]);
    assert_eq!(status, 200);
    assert!(String::from_utf8(html).unwrap().contains("director-open"));
    assert_eq!(client.get("/api/records"), (200, json!([])));
    assert_eq!(
        client
            .raw("/api/status", None, &[("Host", "invalid.test")])
            .0,
        403
    );
    assert_eq!(
        client
            .raw(
                "/api/generate",
                Some(b"{}"),
                &[("Origin", "https://invalid.test")]
            )
            .0,
        403
    );
    assert_eq!(client.post("/api/generate", json!({})).0, 503);
    assert_eq!(
        client.post("/api/engine/stop", json!({})).1["state"],
        "stopped"
    );
    assert_eq!(
        client.post("/api/engine/start", json!({})).1["state"],
        "unconfigured"
    );
}

#[test]
fn imported_models_and_library() {
    let root = TempDir::new("Lumina test ");
    fake_engine(&root);
    let weights = root.join("外部模型");
    fs::rename(root.join("engine/tela/models"), &weights).unwrap();
    let data = root.join("data");
    fs::create_dir_all(data.join("records")).unwrap();
    fs::write(
        data.join("models-path.txt"),
        format!("\u{feff}{}", weights.display()),
    )
    .unwrap();
    let video = "lumina_001122334455_00001_.mp4";
    fs::create_dir(root.join("outputs")).unwrap();
    fs::write(root.join("outputs").join(video), []).unwrap();
    let job = "a1234567-b123-4123-a123-000000000000";
    let record = json!({"id":job,"video":video,"state":"done","created_at":1,"mode":"text","prompt":"old","settings":{}});
    fs::write(data.join(format!("records/{job}.json")), record.to_string()).unwrap();
    {
        let client = Server::new(&root, &[]);
        assert_eq!(client.get("/api/status").1["tela_image_available"], true);
        assert_eq!(
            client.get("/api/records").1[0]["video"],
            format!("/media/{video}")
        );
    }
    let missing = root.join("missing");
    let client = Server::new(&root, &[("LUMINA_MODELS", missing.to_str().unwrap())]);
    assert_eq!(client.get("/api/status").1["tela_image_available"], false);
}

#[test]
fn queued_cancellation_and_routing() {
    if !ffmpeg_available() {
        return;
    }
    let root = TempDir::new("Lumina test ");
    fake_engine(&root);
    let client = Server::new(&root, &[("FAKE_TELA_DELAY_MS", "1000")]);
    let submit = |seconds: i32| {
        client.post(
            "/api/generate",
            json!({"mode":"text","prompt":"Blue","seconds":seconds}),
        )
    };
    let cancel = |job: &str| client.post(&format!("/api/jobs/{job}/cancel"), json!({}));
    for seconds in [1, 121] {
        assert_eq!(submit(seconds).0, 400);
    }
    let (status, first) = submit(2);
    assert_eq!(status, 202, "{first}");
    for seconds in [15, 16, 120] {
        let (status, job) = submit(seconds);
        assert_eq!(status, 202, "{job}");
        assert_eq!(job["frames"], 24 * seconds);
        assert_eq!(
            job["profile"],
            if seconds <= 15 {
                "tela_dwd"
            } else {
                "tela_ref2va"
            }
        );
        assert_eq!(client.post("/api/engine/restart", json!({})).0, 409);
        assert_eq!(cancel(job["job"].as_str().unwrap()).1["state"], "cancelled");
    }
    let first = first["job"].as_str().unwrap();
    cancel(first);
    assert_eq!(client.finish(first)["state"], "cancelled");
}
