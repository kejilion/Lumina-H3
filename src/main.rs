//! Lumina H3 · 流光工坊 — local Windows server.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod director;
mod hardware;
mod http;
mod long_shot;
mod media;
mod queue;
mod records;
mod render;
mod state;
mod submit;
mod upscale;
mod util;

use std::io::{Read, Write};
use std::net::TcpStream;
use std::os::windows::process::CommandExt;
use std::process::Command;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

fn log_line(message: &str) {
    let path = config::cfg().data.join("app.log");
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = writeln!(file, "{message}");
    }
}

fn install_panic_hook() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log_line(&format!("panic: {info}"));
        default_hook(info);
    }));
}

/// GET /api/status straight from the loopback port (bypasses proxies like Python's LOCAL_HTTP).
fn probe_existing_instance(port: u16) -> Option<bool> {
    let mut stream = TcpStream::connect_timeout(
        &format!("127.0.0.1:{port}").parse().ok()?,
        Duration::from_secs(3),
    )
    .ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let request =
        format!("GET /api/status HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).ok()?;
    let mut response = String::new();
    let _ = stream.read_to_string(&mut response);
    let body = response.split("\r\n\r\n").nth(1).unwrap_or("");
    if body.trim().is_empty() {
        return None;
    }
    match serde_json::from_str::<serde_json::Value>(body) {
        Ok(value) => Some(value.get("state").is_some()),
        Err(_) => Some(false),
    }
}

fn io_kind_is_busy(error: &(dyn std::error::Error + 'static)) -> bool {
    if let Some(io) = error.downcast_ref::<std::io::Error>() {
        if let Some(code) = io.raw_os_error() {
            // WSAEADDRINUSE / WSAEACCES (Windows) and EADDRINUSE (POSIX).
            return matches!(code, 10048 | 10013 | 98 | 48);
        }
        return io.kind() == std::io::ErrorKind::AddrInUse
            || io.kind() == std::io::ErrorKind::PermissionDenied;
    }
    let text = error.to_string().to_ascii_lowercase();
    text.contains("address already in use")
        || text.contains("os error 10048")
        || text.contains("os error 10013")
}

fn bind_local_server(restart: bool) -> Result<Option<tiny_http::Server>, String> {
    let c = config::cfg();
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        match tiny_http::Server::http(("127.0.0.1", c.app_port)) {
            Ok(server) => return Ok(Some(server)),
            Err(error) => {
                if !io_kind_is_busy(error.as_ref()) {
                    return Err(error.to_string());
                }
                match probe_existing_instance(c.app_port) {
                    Some(true) => return Ok(None),
                    Some(false) => {
                        return Err(
                            "Local application port is used by another program.".to_string()
                        );
                    }
                    None => {
                        if !restart || Instant::now() >= deadline {
                            return Err(error.to_string());
                        }
                        std::thread::sleep(Duration::from_millis(250));
                    }
                }
            }
        }
    }
}

fn main() {
    config::init();
    let args: Vec<String> = std::env::args().collect();
    let open = args.iter().any(|a| a == "--open");
    let restart = args.iter().any(|a| a == "--restart");
    let c = config::cfg();
    let _ = std::fs::create_dir_all(&c.data);
    let _ = std::fs::create_dir_all(&c.uploads);
    let _ = std::fs::create_dir_all(&c.records);
    let _ = std::fs::create_dir_all(&c.outputs);
    install_panic_hook();

    let server = match bind_local_server(restart) {
        Ok(Some(server)) => server,
        Ok(None) => {
            if open {
                util::open_url(&c.app_url);
            }
            return;
        }
        Err(error) => {
            log_line(&format!("Could not start the local server: {error}"));
            std::process::exit(1);
        }
    };

    let queue = queue::JobQueue::new(c.data.join("queue.json"));
    *state::app().jobs.lock().unwrap() = Some(queue);

    if open {
        let url = c.app_url.clone();
        std::thread::spawn(move || util::open_url(&url));
    }

    loop {
        match server.recv_timeout(Duration::from_millis(200)) {
            Ok(Some(request)) => {
                std::thread::spawn(move || http::handle(request));
            }
            Ok(None) => {}
            Err(_) => break,
        }
        if state::app().stop_server.load(Ordering::SeqCst) {
            break;
        }
    }

    if state::shutdown_action() == Some("restart")
        && let Ok(exe) = std::env::current_exe()
    {
        let forwarded: Vec<String> = std::env::args()
            .skip(1)
            .filter(|a| a != "--open" && a != "--restart")
            .collect();
        let mut command = Command::new(exe);
        command.args(forwarded);
        command.arg("--restart");
        command.creation_flags(media::CREATE_NO_WINDOW);
        if let Err(error) = command.spawn() {
            log_line(&format!("Could not relaunch: {error}"));
        }
    }
    std::process::exit(0);
}
