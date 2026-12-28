//! Local HTTP fixture shared by the integration tests and opt-in GPU checks.
#![allow(dead_code)] // Each test binary uses a different subset of the fixture.

use serde_json::{Value, json};
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const ROOT: &str = env!("CARGO_MANIFEST_DIR");

pub fn unique_dir(parent: &Path, prefix: &str) -> io::Result<PathBuf> {
    let pid = std::process::id();
    loop {
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = parent.join(format!("{prefix}{pid}-{time}"));
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
}

pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(prefix: &str) -> Self {
        Self(unique_dir(&std::env::temp_dir(), prefix).unwrap())
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl std::ops::Deref for TempDir {
    type Target = Path;
    fn deref(&self) -> &Path {
        self.path()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        if let Err(e) = fs::remove_dir_all(&self.0) {
            eprintln!("Cannot clean {}: {e}", self.0.display());
        }
    }
}

pub fn ffmpeg_available() -> bool {
    ["ffmpeg", "ffprobe"].iter().all(|tool| {
        Command::new(tool)
            .arg("-version")
            .output()
            .is_ok_and(|p| p.status.success())
    })
}

pub fn fake_engine(root: &Path) {
    let bin = root.join("engine/tela-v0.5.26/bin");
    fs::create_dir_all(&bin).unwrap();
    let example = option_env!("CARGO_BIN_EXE_lumina")
        .and_then(|exe| Path::new(exe).parent())
        .map(|profile| profile.join("examples/fake_tela.exe"))
        .filter(|path| path.is_file())
        .unwrap_or_else(|| Path::new(ROOT).join("target/release/examples/fake_tela.exe"));
    fs::copy(example, bin.join("tela.exe"))
        .expect("Build fake_tela with cargo build --release --locked --examples");
    let entries: Vec<Value> = serde_json::from_str(include_str!("../../models.json")).unwrap();
    for item in entries {
        let path = root
            .join("engine/tela/models")
            .join(item["path"].as_str().unwrap());
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::File::create_new(path).unwrap();
    }
}

pub struct Server {
    pub url: String,
    addr: SocketAddr,
    child: Child,
    ready: bool,
}

impl Server {
    pub fn new(root: &Path, extra: &[(&str, &str)]) -> Self {
        let exe = option_env!("CARGO_BIN_EXE_lumina").unwrap_or(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/target/release/lumina.exe"
        ));
        let mut command = Command::new(exe);
        command
            .env("LUMINA_ENGINE", root.join("engine"))
            .env_remove("LUMINA_MODELS")
            .env_remove("LUMINA_VRAM_BUDGET")
            .env("FAKE_TELA_DELAY_MS", "80")
            .envs(extra.iter().copied());
        Self::launch(root, &mut command).expect("Start isolated Lumina test server")
    }

    pub fn launch(root: &Path, command: &mut Command) -> io::Result<Self> {
        let addr = TcpListener::bind(("127.0.0.1", 0))?.local_addr()?;
        let child = command
            .current_dir(root)
            .env("LUMINA_ROOT", root)
            .env("LUMINA_PORT", addr.port().to_string())
            .stdin(Stdio::null())
            .spawn()?;
        let mut server = Self {
            url: format!("http://{addr}"),
            addr,
            child,
            ready: false,
        };
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            sleep(Duration::from_millis(100));
            if let Some(exit) = server.child.try_wait()? {
                return Err(io::Error::other(format!(
                    "Lumina exited at startup: {exit}"
                )));
            }
            if let Ok((200, info)) = server.request("/api/status", None)
                && info["app_version"].is_string()
                && server.child.try_wait()?.is_none()
            {
                server.ready = true;
                return Ok(server);
            }
        }
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "Lumina startup timed out",
        ))
    }

    // Lumina replies with Content-Length, including for files. Never use a system proxy.
    fn exchange(
        &self,
        path: &str,
        payload: Option<&[u8]>,
        headers: &[(&str, &str)],
    ) -> io::Result<(u16, Vec<u8>)> {
        let mut stream = TcpStream::connect_timeout(&self.addr, Duration::from_secs(1))?;
        stream.set_read_timeout(Some(Duration::from_secs(30)))?;
        stream.set_write_timeout(Some(Duration::from_secs(30)))?;
        let method = if payload.is_some() { "POST" } else { "GET" };
        let mut request = format!("{method} {path} HTTP/1.0\r\nConnection: close\r\n");
        if !headers
            .iter()
            .any(|(key, _)| key.eq_ignore_ascii_case("Host"))
        {
            request.push_str(&format!("Host: {}\r\n", self.addr));
        }
        for (name, value) in headers {
            request.push_str(&format!("{name}: {value}\r\n"));
        }
        let body = payload.unwrap_or_default();
        write!(stream, "{request}Content-Length: {}\r\n\r\n", body.len())?;
        stream.write_all(body)?;
        let mut response = BufReader::new(stream);
        let mut lines = (&mut response).lines();
        let status = lines
            .next()
            .transpose()?
            .and_then(|line| line.split_whitespace().nth(1)?.parse().ok())
            .ok_or_else(|| io::Error::other("Invalid HTTP status"))?;
        let mut length = None;
        for line in lines {
            let line = line?;
            if line.is_empty() {
                break;
            }
            if let Some((key, value)) = line.split_once(':')
                && key.eq_ignore_ascii_case("Content-Length")
            {
                length = value.trim().parse().ok();
            }
        }
        let mut body = vec![0; length.ok_or_else(|| io::Error::other("Missing Content-Length"))?];
        response.read_exact(&mut body)?;
        Ok((status, body))
    }

    pub fn raw(
        &self,
        path: &str,
        payload: Option<&[u8]>,
        headers: &[(&str, &str)],
    ) -> (u16, Vec<u8>) {
        self.exchange(path, payload, headers).unwrap()
    }

    pub fn request(&self, path: &str, payload: Option<Value>) -> io::Result<(u16, Value)> {
        let body = payload.map(|v| serde_json::to_vec(&v)).transpose()?;
        let headers = [
            ("Origin", self.url.as_str()),
            ("Content-Type", "application/json"),
        ];
        let (code, bytes) = self.exchange(
            path,
            body.as_deref(),
            if body.is_some() { &headers } else { &[] },
        )?;
        Ok((code, serde_json::from_slice(&bytes)?))
    }

    pub fn get(&self, path: &str) -> (u16, Value) {
        self.request(path, None).unwrap()
    }

    pub fn post(&self, path: &str, payload: Value) -> (u16, Value) {
        self.request(path, Some(payload)).unwrap()
    }

    pub fn wait_for(
        &self,
        job: &str,
        timeout: Duration,
        interrupted: impl Fn() -> bool,
    ) -> io::Result<Value> {
        let path = format!("/api/jobs/{job}");
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if interrupted() {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "Check interrupted",
                ));
            }
            let (code, data) = self.request(&path, None)?;
            if code != 200 || !matches!(data["state"].as_str(), Some("queued" | "running")) {
                return Ok(data);
            }
            sleep(Duration::from_millis(100));
        }
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            format!("Job {job} timed out"),
        ))
    }

    pub fn finish(&self, job: &str) -> Value {
        self.wait_for(job, Duration::from_secs(120), || false)
            .unwrap()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(None)) {
            return;
        }
        if self.ready
            && matches!(
                self.request("/api/engine/exit", Some(json!({}))),
                Ok((202, _))
            )
        {
            for _ in 0..50 {
                if matches!(self.child.try_wait(), Ok(Some(_))) {
                    return;
                }
                sleep(Duration::from_millis(100));
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
