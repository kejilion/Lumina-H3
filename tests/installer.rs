mod common;

use common::{ROOT, TempDir};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn run(root: &Path, script: &str, args: &[&str]) -> Output {
    Command::new("cmd.exe")
        .current_dir(root)
        .args(["/d", "/c", script])
        .args(args)
        .stdin(Stdio::null())
        .env("CARGO_NET_OFFLINE", "true")
        .env("LUMINA_NO_PAUSE", "1")
        .env_remove("LUMINA_ROOT")
        .env_remove("LUMINA_MODELS")
        .output()
        .unwrap()
}

fn check(output: &Output) {
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn local_import_and_repeat() {
    let root = TempDir::new("Lumina setup 中文 ");
    for file in ["setup.cmd", "models.cmd", "install.ps1"] {
        fs::copy(Path::new(ROOT).join(file), root.join(file)).unwrap();
    }
    let setup = |extra: &[&str]| {
        let mut args = vec!["-NonInteractive", "-NoShortcut"];
        args.extend_from_slice(extra);
        run(&root, "setup.cmd", &args)
    };
    assert!(!setup(&[]).status.success());
    assert!(!root.join("engine").exists());

    // Build tiny offline targets to exercise the real Windows entry points.
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname='lumina'\nversion='1.0.0'\nedition='2024'\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("src/bin")).unwrap();
    fs::write(root.join("src/main.rs"), "fn main() {}").unwrap();
    fs::write(
        root.join("src/bin/lumina-models.rs"),
        r#"fn main() {
            let args: Vec<_> = std::env::args().skip(1).collect();
            if args == ["--verify"] { std::process::exit(7); }
            assert_eq!(args, ["--use", "已有 模型"]);
        }"#,
    )
    .unwrap();
    check(
        &Command::new("cargo")
            .current_dir(root.path())
            .args(["generate-lockfile", "--offline"])
            .output()
            .unwrap(),
    );

    check(&setup(&["-UiOnly"]));
    assert!(root.join("lumina.exe").is_file());
    let tool = root.join("lumina-models.exe");
    assert!(!tool.exists());
    check(&run(&root, "models.cmd", &["--use", "已有 模型"]));
    assert!(tool.is_file());
    assert_eq!(
        run(&root, "models.cmd", &["--verify"]).status.code(),
        Some(7)
    );
    fs::remove_file(&tool).unwrap();
    for name in [
        "engine/ffmpeg/bin/ffmpeg.exe",
        "engine/ffmpeg/bin/ffprobe.exe",
        "Existing Tela/bin/tela.exe",
        "Existing Tela/assets/model",
        "Existing Tela/LICENSE",
        "Existing Tela/cache/private",
    ] {
        let file = root.join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, []).unwrap();
    }
    check(&setup(&["-TelaSource", "Existing Tela"]));
    assert!(tool.is_file());
    check(&setup(&[]));
    let installed = root.join("engine/tela-v0.5.26");
    assert!(installed.join("bin/tela.exe").is_file());
    assert!(installed.join("LICENSE").is_file());
    assert!(!installed.join("cache").exists());
    assert!(!root.join(".venv").exists());
    assert!(!root.join("engine/python").exists());
}

#[test]
fn model_menu_uses_installed_binary_and_resumes_complete_file_offline() {
    let root = TempDir::new("Lumina model CLI ");
    fs::copy(Path::new(ROOT).join("models.cmd"), root.join("models.cmd")).unwrap();
    fs::copy(
        env!("CARGO_BIN_EXE_lumina-models"),
        root.join("lumina-models.exe"),
    )
    .unwrap();
    let bytes = b"offline test";
    let rel = "vae/test.safetensors";
    let manifest = serde_json::json!([{
        "path": rel, "groups": ["audio"], "size": bytes.len(),
        "url": format!("https://huggingface.co/example/test/resolve/{:040}/test.safetensors", 0)
    }]);
    fs::write(root.join("models.json"), manifest.to_string()).unwrap();
    fs::write(
        root.join("models.sha256"),
        format!("{:x}  {rel}\n", Sha256::digest(bytes)),
    )
    .unwrap();
    let external = root.join("已有 模型").join(rel);
    fs::create_dir_all(external.parent().unwrap()).unwrap();
    fs::write(&external, bytes).unwrap();
    let installed = root.join("engine/tela/models").join(rel);
    fs::create_dir_all(installed.parent().unwrap()).unwrap();
    let part = installed.with_extension("part");
    fs::write(&part, bytes).unwrap();

    let models = |args: &[&str]| run(&root, "models.cmd", args);
    check(&models(&["--use", "已有 模型", "--accept-licenses"]));
    check(&models(&["--verify", "--groups", "audio"]));
    let download = ["--download", "audio", "--accept-licenses"];
    assert_eq!(models(&download).status.code(), Some(1));
    assert!(part.is_file());
    check(&models(&["--local"]));
    check(&models(&download));
    check(&models(&["--check"]));
    assert_eq!(fs::read(&installed).unwrap(), bytes);
    assert_eq!(fs::read(&external).unwrap(), bytes);
    assert!(!part.exists());
}
