//! Tiny offline fixtures. The transport supplies raw HTTP responses, never a real URL.
use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

const DATA: &[u8] = b"mock-weight";
const REL: &str = "vae/test.safetensors";

struct Fixture {
    project: Project,
    path: PathBuf,
    part: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = env::temp_dir().join(format!(
            "Lumina 模型测试 {}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        let data = serde_json::json!([{
            "path": REL, "size": DATA.len(), "groups":["audio"],
            "url": format!("https://huggingface.co/example/test/resolve/{:040}/test.safetensors", 0)
        }]);
        fs::write(root.join("models.json"), data.to_string()).unwrap();
        fs::write(
            root.join("models.sha256"),
            format!("{:x}  {REL}\n", Sha256::digest(DATA)),
        )
        .unwrap();
        let project = Project {
            root,
            override_dir: None,
        };
        let path = project.model_root().unwrap().join(REL);
        Self {
            project,
            part: path.with_extension("part"),
            path,
        }
    }

    fn cli(&self, args: &[&str], input: &str) -> u8 {
        let args = parse(args.iter().map(|s| s.to_string())).unwrap();
        run(&self.project, args, &mut input.as_bytes()).unwrap()
    }

    fn get(&self, free: u64, reply: Option<&[u8]>) -> Result<()> {
        let models = manifest(&self.project.root)?;
        self.project
            .download(&[&models[0]], free, |model, file, offset| {
                receive(
                    reply.expect("unexpected network request"),
                    file,
                    offset,
                    model.size,
                )
            })
    }

    fn partial(&self, bytes: &[u8]) {
        fs::create_dir_all(self.part.parent().unwrap()).unwrap();
        fs::write(&self.part, bytes).unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.project.root).unwrap();
    }
}

#[test]
fn manifest_sizes_and_shared_files() {
    let files = manifest(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
    assert_eq!(files.len(), 13);
    assert_eq!(files.iter().map(|m| m.size).sum::<u64>(), 78_570_607_114);
    for ((name, _), count) in GROUPS.iter().zip([4, 4, 1, 3, 2, 2, 13]) {
        assert_eq!(selected(&files, &[name.to_string()]).len(), count);
    }
    assert_eq!(
        selected(&files, &["long".into(), "short".into(), "audio".into()]).len(),
        7
    );
}

#[test]
fn read_only_external_and_reset() {
    let mut f = Fixture::new();
    let external = f.project.root.join("已有 模型");
    let path = external.join(REL);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, DATA).unwrap();
    assert_eq!(
        f.cli(
            &["--use", external.to_str().unwrap(), "--accept-licenses"],
            ""
        ),
        0
    );
    assert_eq!(f.project.model_root().unwrap(), external);
    assert_eq!(f.cli(&["--verify", "--groups", "audio"], ""), 0);
    assert!(
        f.get(100, None)
            .unwrap_err()
            .to_string()
            .contains("外部目录只读")
    );
    f.project.override_dir = Some(f.project.root.to_string_lossy().into());
    assert_eq!(f.project.model_root().unwrap(), f.project.root);
    f.project.override_dir = None;
    assert_eq!(f.cli(&["--local"], ""), 0);
    assert_eq!(f.cli(&["--check"], ""), 1);
    assert_eq!(fs::read(path).unwrap(), DATA);
}

#[test]
fn consent_and_disk_preflight() {
    let f = Fixture::new();
    assert_eq!(f.cli(&["--download", "audio"], "no\n"), 1);
    assert_eq!(f.cli(&["--use", "."], "no\n"), 1);
    assert!(
        f.get(DATA.len() as u64 - 1, None)
            .unwrap_err()
            .to_string()
            .contains("磁盘空间不足")
    );
    assert!(!f.project.root.join("engine").exists());
    assert!(!f.project.root.join("data").exists());
}

#[test]
fn resume_and_skip() {
    let f = Fixture::new();
    assert!(
        f.get(
            100,
            Some(b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\n\r\nmock")
        )
        .unwrap_err()
        .to_string()
        .contains("不完整")
    );
    assert!(!f.path.exists());
    assert_eq!(fs::read(&f.part).unwrap(), &DATA[..4]);
    f.get(100, Some(b"HTTP/2 302\r\nLocation: https://example.invalid/a\r\n\r\nHTTP/2 206\r\nContent-Range: bytes 4-10/11\r\nContent-Length: 7\r\n\r\n-weight")).unwrap();
    assert_eq!(fs::read(&f.path).unwrap(), DATA);
    assert!(!f.part.exists());
    f.get(0, None).unwrap();
}

#[test]
fn reject_ignored_or_incorrect_ranges_and_lengths() {
    let f = Fixture::new();
    f.partial(&DATA[..2]);
    for response in [
        "HTTP/2 200\r\n\r\nmock-weight",
        "HTTP/2 206\r\nContent-Range: bytes 1-10/11\r\n\r\nock-weight",
        "HTTP/2 206\r\nContent-Range: bytes 2-10/11\r\nContent-Length: 10\r\n\r\nck-weight",
        "HTTP/2 206\r\nContent-Range: bytes 2-10/11\r\n\r\nck-weightx",
    ] {
        assert!(f.get(100, Some(response.as_bytes())).is_err());
        assert_eq!(fs::read(&f.part).unwrap(), &DATA[..2]);
        assert!(!f.path.exists());
    }
}

#[test]
fn bad_digest_and_no_overwrite() {
    let f = Fixture::new();
    assert!(
        f.get(100, Some(b"HTTP/1.1 200 OK\r\n\r\nxxxxxxxxxxx"))
            .unwrap_err()
            .to_string()
            .contains("SHA-256")
    );
    assert!(!f.path.exists());
    fs::write(&f.path, b"xxxxxxxxxxx").unwrap();
    assert_eq!(f.cli(&["--check"], ""), 0);
    assert_eq!(f.cli(&["--verify"], ""), 1);
    assert!(f.get(100, None).unwrap_err().to_string().contains("未覆盖"));
    assert!(windows::publish(&f.part, &f.path).is_err());
    assert_eq!(fs::read(&f.path).unwrap(), b"xxxxxxxxxxx");
}

#[test]
fn restart_empty_transfer() {
    let f = Fixture::new();
    f.partial(&[]);
    f.get(100, Some(b"HTTP/1.1 200 OK\r\n\r\nmock-weight"))
        .unwrap();
    assert_eq!(fs::read(&f.path).unwrap(), DATA);
}

#[test]
fn resume_completed_file_without_network() {
    let f = Fixture::new();
    f.partial(DATA);
    f.get(0, None).unwrap();
    assert_eq!(fs::read(&f.path).unwrap(), DATA);
    assert!(!f.part.exists());
}

#[test]
fn resume_counts_only_missing_bytes() {
    let f = Fixture::new();
    f.partial(&DATA[..4]);
    f.get(
        DATA.len() as u64 - 4,
        Some(b"HTTP/2 206\r\ncontent-range: bytes 4-10/11\r\n\r\n-weight"),
    )
    .unwrap();
    assert_eq!(fs::read(&f.path).unwrap(), DATA);
}

#[test]
fn reject_shared_partial_files() {
    let f = Fixture::new();
    f.partial(b"mock");
    let other = f.project.root.join("other");
    fs::hard_link(&f.part, &other).unwrap();
    assert!(
        f.get(100, None)
            .unwrap_err()
            .to_string()
            .contains("临时文件异常")
    );
    assert_eq!(fs::read(other).unwrap(), b"mock");
}

#[test]
fn cli_conflicts_and_interactive_actions() {
    for bad in [
        "--local --download short",
        "--groups short",
        "--verify --accept-licenses",
        "--download",
        "--use",
        "--check --groups bad",
    ] {
        assert!(parse(bad.split_whitespace().map(str::to_owned)).is_err());
    }
    let f = Fixture::new();
    assert_eq!(f.cli(&[], "\n"), 0);
    assert_eq!(f.cli(&[], "2\naudio\nno\n"), 1);
    assert_eq!(f.cli(&[], "3\n"), 1);
    assert_eq!(f.cli(&[], "4\n"), 1);
    assert_eq!(f.cli(&[], "5\n"), 0);
}
