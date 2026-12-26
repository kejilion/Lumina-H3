//! Local HTTP routes, origin checks and media responses.
use crate::config::*;
use crate::records::{
    self, IMAGE_NAME, JOB_ID, MP4_NAME, PNG_NAME, UPLOAD_AUDIO_NAME, UPLOAD_VIDEO_NAME,
};
use crate::state::{active_jobs, app, control_engine, engine_status};
use crate::submit;
use crate::util::{BadRequest, content_type, parse_qs, path_suffix, py_unquote, qs_first};
use regex::Regex;
use serde_json::{Value, json};
use std::fs::File;
use std::io::{Cursor, Read, Seek, SeekFrom, Write};
use std::net::{IpAddr, Ipv4Addr};
use std::path::Path;
use std::sync::LazyLock;
use std::sync::atomic::Ordering;
use std::time::UNIX_EPOCH;
use tiny_http::{Header, Method, Request, Response, StatusCode};

static ENGINE_ACTION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^/api/engine/(start|stop|restart|exit)$").unwrap());
static CANCEL_PATH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^/api/jobs/([a-f0-9-]{36})/cancel$").unwrap());
static EXTEND_DUB_PATH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^/api/records/([a-f0-9-]{36})/(extend|dub)$").unwrap());
static UPSCALE_PATH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^/api/records/([a-f0-9-]{36})/upscale$").unwrap());
static RANGE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^bytes=(\d+)-(\d*)$").unwrap());

fn hdr(name: &str, value: &str) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("valid header")
}

fn header_value(req: &Request, name: &'static str) -> Option<String> {
    req.headers()
        .iter()
        .find(|h| h.field.equiv(name))
        .map(|h| h.value.as_str().to_string())
}

fn normalize_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(v6),
        },
        other => other,
    }
}

fn peer_ip(req: &Request) -> Option<IpAddr> {
    req.remote_addr().map(|addr| normalize_ip(addr.ip()))
}

fn allowed(req: &Request) -> bool {
    let host = header_value(req, "Host").unwrap_or_default();
    let loopback = match peer_ip(req) {
        Some(IpAddr::V4(v4)) => v4 == Ipv4Addr::LOCALHOST,
        Some(IpAddr::V6(v6)) => v6.is_loopback(),
        None => false,
    };
    cfg().hosts.contains(&host) && loopback
}

fn reply(req: Request, status: u16, body: Vec<u8>, ct: &str, cache: &str, etag: Option<&str>) {
    let mut headers = vec![
        hdr("Content-Type", ct),
        hdr("X-Content-Type-Options", "nosniff"),
        hdr("Cache-Control", cache),
    ];
    if let Some(etag) = etag {
        headers.push(hdr("ETag", etag));
    }
    let len = body.len();
    let response = Response::new(
        StatusCode(status),
        headers,
        Cursor::new(body),
        Some(len),
        None,
    )
    .with_chunked_threshold(usize::MAX);
    let _ = req.respond(response);
}

fn json_reply(req: Request, status: u16, value: &Value) {
    let body = serde_json::to_vec(value).unwrap_or_else(|_| b"{\"message\":\"error\"}".to_vec());
    reply(
        req,
        status,
        body,
        "application/json; charset=utf-8",
        "no-store",
        None,
    );
}

/// Returns Some(req) when the file is missing so the caller can still answer.
fn reply_file(req: Request, path: &Path, ct: &str, cache: &str) -> Option<Request> {
    let Ok(meta) = std::fs::metadata(path) else {
        return Some(req);
    };
    if !meta.is_file() {
        return Some(req);
    }
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let etag = format!("\"{:x}-{:x}\"", mtime_ns, meta.len());
    if header_value(&req, "If-None-Match").as_deref() == Some(etag.as_str()) {
        let headers = vec![hdr("ETag", &etag), hdr("Cache-Control", cache)];
        let response = Response::new(StatusCode(304), headers, std::io::empty(), Some(0), None)
            .with_chunked_threshold(usize::MAX);
        let _ = req.respond(response);
        return None;
    }
    match File::open(path) {
        Ok(file) => {
            let headers = vec![
                hdr("Content-Type", ct),
                hdr("X-Content-Type-Options", "nosniff"),
                hdr("Cache-Control", cache),
                hdr("ETag", &etag),
            ];
            let response = Response::new(
                StatusCode(200),
                headers,
                file,
                Some(meta.len() as usize),
                None,
            )
            .with_chunked_threshold(usize::MAX);
            let _ = req.respond(response);
            None
        }
        Err(_) => Some(req),
    }
}

struct RangeReader {
    file: File,
    remaining: u64,
}

impl Read for RangeReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.remaining == 0 {
            return Ok(0);
        }
        let limit = (buf.len() as u64).min(self.remaining) as usize;
        let n = self.file.read(&mut buf[..limit])?;
        self.remaining -= n as u64;
        Ok(n)
    }
}

fn serve_video(req: Request, path: &Path, ct: &str) {
    let Ok(meta) = std::fs::metadata(path) else {
        json_reply(req, 404, &json!({"message": "媒体文件不存在。"}));
        return;
    };
    if !meta.is_file() {
        json_reply(req, 404, &json!({"message": "媒体文件不存在。"}));
        return;
    }
    let size = meta.len();
    if size == 0 {
        let headers = vec![
            hdr("Content-Type", ct),
            hdr("Accept-Ranges", "bytes"),
            hdr("Cache-Control", IMMUTABLE_CACHE),
        ];
        let response = Response::new(StatusCode(200), headers, std::io::empty(), Some(0), None)
            .with_chunked_threshold(usize::MAX);
        let _ = req.respond(response);
        return;
    }
    let requested = header_value(&req, "Range");
    let (mut start, mut end) = (0u64, size - 1);
    if let Some(range) = &requested {
        let parsed = RANGE_RE.captures(range).and_then(|c| {
            let start: u64 = c[1].parse().ok()?;
            let end_value = c.get(2).map(|m| m.as_str()).unwrap_or("");
            let end = if end_value.is_empty() {
                None
            } else {
                Some(end_value.parse::<u64>().ok()?)
            };
            Some((start, end))
        });
        let valid = match parsed {
            Some((s, e)) => s < size && e.map(|e| e >= s).unwrap_or(true),
            None => false,
        };
        if !valid {
            let headers = vec![hdr("Content-Range", &format!("bytes */{size}"))];
            let response = Response::new(StatusCode(416), headers, std::io::empty(), Some(0), None)
                .with_chunked_threshold(usize::MAX);
            let _ = req.respond(response);
            return;
        }
        let (s, e) = parsed.unwrap();
        start = s;
        end = e.map(|e| e.min(size - 1)).unwrap_or(size - 1);
    }
    let length = end - start + 1;
    match File::open(path) {
        Ok(mut file) => {
            if requested.is_some() && file.seek(SeekFrom::Start(start)).is_err() {
                json_reply(req, 500, &json!({"message": "媒体文件读取失败。"}));
                return;
            }
            let mut headers = vec![
                hdr("Content-Type", ct),
                hdr("Accept-Ranges", "bytes"),
                hdr("Cache-Control", IMMUTABLE_CACHE),
            ];
            let status = if requested.is_some() { 206 } else { 200 };
            if requested.is_some() {
                headers.push(hdr("Content-Range", &format!("bytes {start}-{end}/{size}")));
            }
            let reader = RangeReader {
                file,
                remaining: length,
            };
            let response = Response::new(
                StatusCode(status),
                headers,
                reader,
                Some(length as usize),
                None,
            )
            .with_chunked_threshold(usize::MAX);
            let _ = req.respond(response);
        }
        Err(_) => json_reply(req, 404, &json!({"message": "媒体文件不存在。"})),
    }
}

fn content_length(req: &Request) -> Result<i64, ()> {
    match header_value(req, "Content-Length") {
        None => Ok(0),
        Some(value) => value.trim().parse::<i64>().map_err(|_| ()),
    }
}

fn read_body(req: &mut Request, size: usize) -> Option<Vec<u8>> {
    let mut body = vec![0u8; size];
    let reader = req.as_reader();
    let mut filled = 0usize;
    while filled < size {
        match reader.read(&mut body[filled..]) {
            Ok(0) => return None,
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        }
    }
    Some(body)
}

fn stream_body_to_file(req: &mut Request, path: &Path, size: u64) -> std::io::Result<bool> {
    let mut out = File::create(path)?;
    let reader = req.as_reader();
    let mut remaining = size;
    let mut buf = [0u8; 1024 * 1024];
    while remaining > 0 {
        let want = remaining.min(buf.len() as u64) as usize;
        match reader.read(&mut buf[..want]) {
            Ok(0) => return Ok(false),
            Ok(n) => {
                out.write_all(&buf[..n])?;
                remaining -= n as u64;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

pub fn handle(request: Request) {
    match request.method() {
        Method::Get => handle_get(request),
        Method::Post => handle_post(request),
        _ => json_reply(request, 405, &json!({"message": "方法不支持。"})),
    }
}

fn handle_get(req: Request) {
    if !allowed(&req) {
        json_reply(req, 403, &json!({"message": "请从本机访问 Lumina。"}));
        return;
    }
    let url = req.url().to_string();
    let path = url.split('?').next().unwrap_or("").to_string();
    let c = cfg();

    if path == "/" || path == "/records" {
        match std::fs::read(c.root.join("index.html")) {
            Ok(bytes) => reply(
                req,
                200,
                bytes,
                "text/html; charset=utf-8",
                "no-store",
                None,
            ),
            Err(_) => json_reply(req, 404, &json!({"message": "页面不存在。"})),
        }
    } else if path == "/favicon.ico" && c.root.join("lumina.ico").is_file() {
        if let Some(req) = reply_file(
            req,
            &c.root.join("lumina.ico"),
            "image/x-icon",
            "public, max-age=86400",
        ) {
            json_reply(req, 404, &json!({"message": "页面不存在。"}));
        }
    } else if path == "/lumina-logo.png" && c.root.join("lumina-logo.png").is_file() {
        if let Some(req) = reply_file(
            req,
            &c.root.join("lumina-logo.png"),
            "image/png",
            "public, max-age=86400",
        ) {
            json_reply(req, 404, &json!({"message": "页面不存在。"}));
        }
    } else if path == "/api/status" {
        let mut status = engine_status();
        if let Value::Object(map) = &mut status {
            map.insert("engine_control".into(), json!(true));
            map.insert(
                "engine_running".into(),
                json!(active_jobs().is_some() && !app().engine_paused.load(Ordering::SeqCst)),
            );
            map.insert("app_version".into(), json!(env!("CARGO_PKG_VERSION")));
            map.insert("hardware".into(), crate::hardware::info(&c.root));
            map.insert("app_instance".into(), json!(app().instance));
        }
        json_reply(req, 200, &status);
    } else if path == "/api/records" {
        let query = url.split_once('?').map(|(_, q)| q).unwrap_or("");
        let qs = parse_qs(query);
        let paged = qs
            .iter()
            .any(|(k, _)| matches!(k.as_str(), "limit" | "offset" | "filter" | "q"));
        if paged {
            let parsed = (|| -> Option<(i64, i64)> {
                let limit = qs_first(&qs, "limit").unwrap_or("36").parse::<i64>().ok()?;
                let offset = qs_first(&qs, "offset").unwrap_or("0").parse::<i64>().ok()?;
                Some((limit, offset))
            })();
            let (limit, offset) = parsed.unwrap_or((36, 0));
            let filter_name = qs_first(&qs, "filter").unwrap_or("all");
            let query_text = qs_first(&qs, "q").unwrap_or("");
            let result = records::query_records(filter_name, query_text, offset, limit);
            json_reply(req, 200, &result);
        } else {
            json_reply(req, 200, &Value::Array(records::generation_records()));
        }
    } else if let Some(rest) = path.strip_prefix("/thumbs/") {
        let parts: Vec<&str> = rest.splitn(2, '/').collect();
        let thumb = if parts.len() == 2 {
            records::ensure_thumbnail(parts[0], parts[1])
        } else {
            None
        };
        if let Some(thumb_path) = thumb {
            if let Some(req) = reply_file(req, &thumb_path, "image/jpeg", IMMUTABLE_CACHE) {
                json_reply(req, 404, &json!({"message": "缩略图不存在。"}));
            }
        } else {
            json_reply(req, 404, &json!({"message": "缩略图不存在。"}));
        }
    } else if let Some(rest) = path.strip_prefix("/api/jobs/") {
        if JOB_ID.is_match(rest) && rest.len() == 36 {
            json_reply(req, 200, &submit::job_status(rest));
        } else {
            json_reply(req, 404, &json!({"message": "页面不存在。"}));
        }
    } else if let Some(rest) = path.strip_prefix("/media/")
        && MP4_NAME.is_match(rest)
    {
        serve_video(req, &c.outputs.join(rest), "video/mp4");
    } else if let Some(rest) = path.strip_prefix("/media/")
        && PNG_NAME.is_match(rest)
    {
        if let Some(req) = reply_file(req, &c.outputs.join(rest), "image/png", IMMUTABLE_CACHE) {
            json_reply(req, 404, &json!({"message": "生成的图片文件不存在。"}));
        }
    } else if let Some(rest) = path.strip_prefix("/images/")
        && IMAGE_NAME.is_match(rest)
    {
        if let Some(req) = reply_file(req, &c.uploads.join(rest), "image/png", IMMUTABLE_CACHE) {
            json_reply(req, 404, &json!({"message": "源图文件不存在。"}));
        }
    } else if let Some(rest) = path.strip_prefix("/uploads/")
        && IMAGE_NAME.is_match(rest)
    {
        if let Some(req) = reply_file(req, &c.uploads.join(rest), "image/png", IMMUTABLE_CACHE) {
            json_reply(req, 404, &json!({"message": "原图文件不存在。"}));
        }
    } else if let Some(rest) = path.strip_prefix("/uploads/")
        && UPLOAD_VIDEO_NAME.is_match(rest)
    {
        serve_video(req, &c.uploads.join(rest), "video/mp4");
    } else if let Some(rest) = path.strip_prefix("/uploads/")
        && UPLOAD_AUDIO_NAME.is_match(rest)
    {
        let ct = audio_content_type(&path_suffix(rest).to_lowercase());
        serve_video(req, &c.uploads.join(rest), ct);
    } else {
        json_reply(req, 404, &json!({"message": "页面不存在。"}));
    }
}

fn handle_post(mut req: Request) {
    if !allowed(&req) {
        json_reply(req, 403, &json!({"message": "请从本机访问 Lumina。"}));
        return;
    }
    let host = header_value(&req, "Host").unwrap_or_default();
    let origin = header_value(&req, "Origin");
    let expected_origin = format!("http://{host}");
    let full_path = req.url().to_string();

    if full_path == "/api/director" {
        if origin.as_deref() != Some(expected_origin.as_str()) {
            json_reply(
                req,
                403,
                &json!({"message":"请在本机流光工坊内使用 AI 导演。"}),
            );
            return;
        }
        if content_type(header_value(&req, "Content-Type").as_deref()) != "application/json" {
            json_reply(req, 415, &json!({"message":"请使用 JSON 请求。"}));
            return;
        }
        let Ok(size @ 1..=131072) = content_length(&req) else {
            json_reply(
                req,
                413,
                &json!({"message":"导演请求体积不合适，请缩短故事。"}),
            );
            return;
        };
        let Some(payload) = read_body(&mut req, size as usize)
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        else {
            json_reply(req, 400, &json!({"message":"导演请求格式无效。"}));
            return;
        };
        match crate::director::plan(&payload) {
            Ok(plan) => json_reply(req, 200, &plan),
            Err((status, message)) => json_reply(req, status, &json!({"message":message})),
        }
        return;
    }

    // /api/engine/(start|stop|restart|exit)
    if let Some(caps) = ENGINE_ACTION.captures(&full_path) {
        let action = caps[1].to_string();
        if origin.as_deref() != Some(expected_origin.as_str()) {
            json_reply(
                req,
                403,
                &json!({"message": "请从这台电脑上的 Lumina 页面操作引擎。"}),
            );
            return;
        }
        let (status, result) = control_engine(&action);
        json_reply(req, status, &result);
        if status == 202 {
            app().stop_server.store(true, Ordering::SeqCst);
        }
        return;
    }

    if full_path == "/api/records/open-folder" {
        if !cfg().hosts.contains(&host) || origin.as_deref() != Some(expected_origin.as_str()) {
            json_reply(
                req,
                403,
                &json!({"message": "请在运行 Lumina 的电脑上打开生成目录。"}),
            );
            return;
        }
        let _ = std::fs::create_dir_all(&cfg().outputs);
        let opened = crate::util::open_folder(&cfg().outputs);
        if opened {
            json_reply(req, 200, &json!({"message": "已打开生成目录。"}));
        } else {
            json_reply(req, 500, &json!({"message": "无法打开生成目录。"}));
        }
        return;
    }

    if let Some(caps) = CANCEL_PATH.captures(&full_path) {
        let job = caps[1].to_string();
        if origin.as_deref() != Some(expected_origin.as_str()) {
            json_reply(req, 403, &json!({"message": "请从 Lumina 页面操作。"}));
            return;
        }
        match submit::cancel_job(&job) {
            Ok((status, value)) => json_reply(req, status, &value),
            Err(_) => json_reply(
                req,
                503,
                &json!({"message": "暂时无法取消任务，请查看当前进度后再试。"}),
            ),
        }
        return;
    }

    if let Some(caps) = EXTEND_DUB_PATH.captures(&full_path) {
        let job = caps[1].to_string();
        let kind = caps[2].to_string();
        if origin
            .as_ref()
            .is_some_and(|value| value != &expected_origin)
        {
            json_reply(req, 403, &json!({"message": "请从 Lumina 页面操作。"}));
            return;
        }
        if content_type(header_value(&req, "Content-Type").as_deref()) != "application/json" {
            json_reply(req, 415, &json!({"message": "上传格式无效。"}));
            return;
        }
        if engine_status().get("state").and_then(|v| v.as_str()) != Some("ready") {
            json_reply(req, 503, &json!({"message": "本地引擎还没准备好。"}));
            return;
        }
        let size = match content_length(&req) {
            Ok(size) => size,
            Err(()) => {
                json_reply(req, 400, &json!({"message": "请求格式无效。"}));
                return;
            }
        };
        if !(size > 0 && size <= 1024 * 1024) {
            json_reply(req, 413, &json!({"message": "请求体积过大。"}));
            return;
        }
        let Some(body) = read_body(&mut req, size as usize) else {
            json_reply(req, 400, &json!({"message": "请求格式无效。"}));
            return;
        };
        let payload: Value = match serde_json::from_slice(&body) {
            Ok(value) => value,
            Err(_) => {
                json_reply(req, 400, &json!({"message": "请求格式无效。"}));
                return;
            }
        };
        let reply_result = if kind == "extend" {
            submit::submit_extend(&job, &payload)
        } else {
            submit::submit_dub(&job, &payload)
        };
        match reply_result {
            Ok((status, value)) => json_reply(req, status, &value),
            Err(BadRequest(text)) => json_reply(req, 400, &json!({"message": text})),
        }
        return;
    }

    if let Some(caps) = UPSCALE_PATH.captures(&full_path) {
        let job = caps[1].to_string();
        if origin.as_deref() != Some(expected_origin.as_str()) {
            json_reply(req, 403, &json!({"message": "请从 Lumina 页面操作。"}));
            return;
        }
        if engine_status().get("state").and_then(|v| v.as_str()) != Some("ready") {
            json_reply(req, 503, &json!({"message": "高清放大引擎还没准备好。"}));
            return;
        }
        let size = match content_length(&req) {
            Ok(size) => size,
            Err(()) => {
                json_reply(req, 400, &json!({"message": "放大参数格式无效。"}));
                return;
            }
        };
        let mut method: Option<String> = None;
        if size > 0 && size <= 4096 {
            let Some(body) = read_body(&mut req, size as usize) else {
                json_reply(req, 400, &json!({"message": "放大参数格式无效。"}));
                return;
            };
            match serde_json::from_slice::<Value>(&body) {
                Ok(Value::Object(map)) => {
                    if let Some(Value::String(value)) = map.get("method") {
                        method = Some(value.clone());
                    }
                }
                Ok(_) => {}
                Err(_) => {
                    json_reply(req, 400, &json!({"message": "放大参数格式无效。"}));
                    return;
                }
            }
        }
        match submit::submit_upscale(&job, method.as_deref()) {
            Ok((status, value)) => json_reply(req, status, &value),
            Err(BadRequest(text)) => json_reply(req, 400, &json!({"message": text})),
        }
        return;
    }

    let (route_path, route_query) = match full_path.split_once('?') {
        Some((p, q)) => (p, q),
        None => (full_path.as_str(), ""),
    };

    if route_path == "/api/reference-media" {
        if origin
            .as_ref()
            .is_some_and(|value| value != &expected_origin)
        {
            json_reply(req, 403, &json!({"message": "请从 Lumina 页面上传。"}));
            return;
        }
        if engine_status().get("state").and_then(|v| v.as_str()) != Some("ready") {
            json_reply(req, 503, &json!({"message": "本地引擎还没准备好。"}));
            return;
        }
        let qs = parse_qs(route_query);
        let raw_name = py_unquote(qs_first(&qs, "filename").unwrap_or("参考素材"));
        let size = match content_length(&req) {
            Ok(size) => size,
            Err(()) => {
                json_reply(req, 400, &json!({"message": "上传大小无效。"}));
                return;
            }
        };
        if !(size > 0 && size <= MAX_REFERENCE_VIDEO_BYTES as i64) {
            json_reply(
                req,
                413,
                &json!({"message": "文件不能为空，且单个参考视频最大 200 MB（音频最大 50 MB）。"}),
            );
            return;
        }
        let uploads = &cfg().uploads;
        let _ = std::fs::create_dir_all(uploads);
        let temp_path = uploads.join(format!(".refmedia_{}.tmp", crate::util::uuid4_simple()));
        match stream_body_to_file(&mut req, &temp_path, size as u64) {
            Ok(true) => {
                let (status, value) = submit::upload_reference_media(&temp_path, &raw_name);
                json_reply(req, status, &value);
            }
            Ok(false) => {
                let _ = std::fs::remove_file(&temp_path);
                json_reply(
                    req,
                    400,
                    &json!({"message": "文件上传未完整接收，请重试。"}),
                );
            }
            Err(_) => {
                let _ = std::fs::remove_file(&temp_path);
                json_reply(
                    req,
                    500,
                    &json!({"message": "保存上传文件失败，请检查磁盘空间。"}),
                );
            }
        }
        return;
    }

    if route_path == "/api/upscale-upload" {
        if origin.as_deref() != Some(expected_origin.as_str()) {
            json_reply(req, 403, &json!({"message": "请从 Lumina 页面上传。"}));
            return;
        }
        if engine_status().get("state").and_then(|v| v.as_str()) != Some("ready") {
            json_reply(req, 503, &json!({"message": "高清放大引擎还没准备好。"}));
            return;
        }
        let qs = parse_qs(route_query);
        let method = qs_first(&qs, "method").map(str::to_string);
        let raw_name = py_unquote(qs_first(&qs, "filename").unwrap_or("本地文件"));
        let size = match content_length(&req) {
            Ok(size) => size,
            Err(()) => {
                json_reply(req, 400, &json!({"message": "上传大小无效。"}));
                return;
            }
        };
        if !(size > 0 && size <= MAX_UPSCALE_UPLOAD_BYTES as i64) {
            json_reply(
                req,
                413,
                &json!({"message": "文件不能为空，且单个文件最大支持 2 GB。"}),
            );
            return;
        }
        let uploads = &cfg().uploads;
        let _ = std::fs::create_dir_all(uploads);
        let temp_path = uploads.join(format!(".upload_{}.tmp", crate::util::uuid4_simple()));
        match stream_body_to_file(&mut req, &temp_path, size as u64) {
            Ok(true) => {
                match submit::submit_upscale_upload(&temp_path, &raw_name, method.as_deref()) {
                    Ok((status, value)) => json_reply(req, status, &value),
                    Err(BadRequest(text)) => json_reply(req, 400, &json!({"message": text})),
                }
            }
            Ok(false) => {
                let _ = std::fs::remove_file(&temp_path);
                json_reply(
                    req,
                    400,
                    &json!({"message": "文件上传未完整接收，请重试。"}),
                );
            }
            Err(_) => {
                let _ = std::fs::remove_file(&temp_path);
                json_reply(
                    req,
                    500,
                    &json!({"message": "保存上传文件失败，请检查磁盘空间。"}),
                );
            }
        }
        return;
    }

    if full_path == "/api/frames/refine" {
        if origin.as_deref() != Some(expected_origin.as_str()) {
            json_reply(req, 403, &json!({"message": "请从 Lumina 页面操作。"}));
            return;
        }
        if content_type(header_value(&req, "Content-Type").as_deref()) != "application/json" {
            json_reply(req, 415, &json!({"message": "上传格式无效。"}));
            return;
        }
        if engine_status().get("state").and_then(|v| v.as_str()) != Some("ready") {
            json_reply(req, 503, &json!({"message": "高清精修引擎还没准备好。"}));
            return;
        }
        let size = match content_length(&req) {
            Ok(size) => size,
            Err(()) => {
                json_reply(req, 400, &json!({"message": "请求格式无效。"}));
                return;
            }
        };
        if !(size > 0 && size <= MAX_REQUEST_BYTES as i64) {
            json_reply(req, 413, &json!({"message": "截取画面体积过大。"}));
            return;
        }
        let Some(body) = read_body(&mut req, size as usize) else {
            json_reply(req, 400, &json!({"message": "请求格式无效。"}));
            return;
        };
        let payload: Value = match serde_json::from_slice(&body) {
            Ok(value) => value,
            Err(_) => {
                json_reply(req, 400, &json!({"message": "请求格式无效。"}));
                return;
            }
        };
        match submit::submit_frame_refine(&payload) {
            Ok((status, value)) => json_reply(req, status, &value),
            Err(BadRequest(text)) => json_reply(req, 400, &json!({"message": text})),
        }
        return;
    }

    if full_path != "/api/generate" {
        json_reply(req, 404, &json!({"message": "地址不存在。"}));
        return;
    }
    if origin
        .as_ref()
        .is_some_and(|value| value != &expected_origin)
    {
        json_reply(req, 403, &json!({"message": "请从 Lumina 页面提交。"}));
        return;
    }
    if content_type(header_value(&req, "Content-Type").as_deref()) != "application/json" {
        json_reply(req, 415, &json!({"message": "上传格式无效。"}));
        return;
    }
    if engine_status().get("state").and_then(|v| v.as_str()) != Some("ready") {
        json_reply(req, 503, &json!({"message": "生成引擎还没准备好。"}));
        return;
    }
    let size = match content_length(&req) {
        Ok(size) => size,
        Err(()) => {
            json_reply(req, 400, &json!({"message": "请求格式无效。"}));
            return;
        }
    };
    if !(size > 0 && size <= MAX_REQUEST_BYTES as i64) {
        json_reply(
            req,
            413,
            &json!({"message": "图片太大，请使用小于 15 MB 的图片。"}),
        );
        return;
    }
    let Some(body) = read_body(&mut req, size as usize) else {
        json_reply(req, 400, &json!({"message": "请求格式无效。"}));
        return;
    };
    let payload: Value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(_) => {
            json_reply(req, 400, &json!({"message": "请求格式无效。"}));
            return;
        }
    };
    match submit::submit(&payload) {
        Ok((status, value)) => json_reply(req, status, &value),
        Err(BadRequest(text)) => json_reply(req, 400, &json!({"message": text})),
    }
}
