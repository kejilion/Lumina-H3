//! Small helpers that mirror Python standard-library behaviour used by the
//! original server (rounding, query parsing, truthiness, PATH lookup).
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Mirrors a Python `ValueError` raised by request validation (mapped to HTTP 400).
#[derive(Debug)]
pub struct BadRequest(pub String);

impl BadRequest {
    pub fn new(message: impl Into<String>) -> Self {
        BadRequest(message.into())
    }
}

impl std::fmt::Display for BadRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

pub fn round1(x: f64) -> f64 {
    (x * 10.0).round_ties_even() / 10.0
}

pub fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

pub fn now_ms() -> i64 {
    (now_secs() * 1000.0).round_ties_even() as i64
}

/// Python truthiness for decoded JSON values.
pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|v| v != 0.0).unwrap_or(true),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// Python `type(value) is int` for decoded JSON values.
pub fn strict_int(value: &Value) -> Option<i64> {
    match value {
        Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_u64().and_then(|u| i64::try_from(u).ok())),
        _ => None,
    }
}

/// Locate an executable on PATH the way `shutil.which` does on Windows.
pub fn which(name: &str) -> Option<PathBuf> {
    if name.contains('\\') || name.contains('/') {
        let path = PathBuf::from(name);
        return path.is_file().then_some(path);
    }
    let path_var = std::env::var_os("PATH")?;
    let pathext = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string());
    let exts: Vec<String> = pathext
        .split(';')
        .filter(|e| !e.is_empty())
        .map(|e| e.to_ascii_lowercase())
        .collect();
    for dir in std::env::split_paths(&path_var) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let plain = dir.join(name);
        if plain.is_file() {
            return Some(plain);
        }
        for ext in &exts {
            let candidate = dir.join(format!("{name}{ext}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn percent_decode(input: &str, plus_as_space: bool) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if plus_as_space && b == b'+' {
            out.push(b' ');
            i += 1;
        } else if b == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
            out.push(b);
            i += 1;
        } else {
            out.push(b);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// `urllib.parse.unquote`
pub fn py_unquote(input: &str) -> String {
    percent_decode(input, false)
}

/// `urllib.parse.unquote_plus`
pub fn py_unquote_plus(input: &str) -> String {
    percent_decode(input, true)
}

/// `urllib.parse.parse_qs` with `keep_blank_values=False` (first value wins via helper).
pub fn parse_qs(query: &str) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    if query.is_empty() {
        return pairs;
    }
    for part in query.split('&') {
        if part.is_empty() {
            continue;
        }
        let (raw_key, raw_value) = match part.split_once('=') {
            Some((k, v)) => (k, v),
            None => (part, ""),
        };
        if raw_value.is_empty() {
            continue;
        }
        pairs.push((py_unquote_plus(raw_key), py_unquote_plus(raw_value)));
    }
    pairs
}

pub fn qs_first<'a>(pairs: &'a [(String, String)], key: &str) -> Option<&'a str> {
    pairs
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

/// Media type of a Content-Type header (`email.message.get_content_type`).
pub fn content_type(header: Option<&str>) -> String {
    match header {
        None => "text/plain".to_string(),
        Some(value) => value
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase(),
    }
}

/// `pathlib.Path.as_posix()`
pub fn as_posix(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// `pathlib.Path(value).name` on Windows (handles both separators).
pub fn path_name(value: &str) -> String {
    let trimmed = value.trim_end_matches(['/', '\\']);
    let name = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed);
    name.to_string()
}

/// `pathlib.Path(value).suffix` (e.g. ".mp4", "" when none). Not lowercased.
pub fn path_suffix(name: &str) -> String {
    let base = path_name(name);
    match base.rfind('.') {
        Some(idx) if idx > 0 && idx < base.len() - 1 => base[idx..].to_string(),
        _ => String::new(),
    }
}

/// File stem in lowercase (Python `Path(name).stem.lower()`).
pub fn stem_lower(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

/// Open a folder in Explorer (Python `os.startfile`).
pub fn open_folder(path: &Path) -> bool {
    use std::os::windows::process::CommandExt;
    std::process::Command::new("explorer")
        .arg(path)
        .creation_flags(crate::media::CREATE_NO_WINDOW)
        .spawn()
        .is_ok()
}

/// Open a URL in the default browser (Python `webbrowser.open`).
pub fn open_url(url: &str) {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("cmd")
        .args(["/C", "start", "", url])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(crate::media::CREATE_NO_WINDOW)
        .spawn();
}

// ── Windows OS bindings ─────────────────────────────────────────────────────
// Random bytes and anonymous pipes are called directly through kernel32/bcrypt
// so the GNU toolchain can link without dlltool/assembler support.

#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    use std::fs::File;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, RawHandle};

    type Handle = *mut c_void;

    #[link(name = "bcrypt")]
    unsafe extern "system" {
        fn BCryptGenRandom(algorithm: Handle, buffer: *mut u8, len: u32, flags: u32) -> i32;
    }

    #[repr(C)]
    struct SecurityAttributes {
        length: u32,
        descriptor: *mut c_void,
        inherit: i32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreatePipe(
            read: *mut Handle,
            write: *mut Handle,
            attrs: *mut SecurityAttributes,
            size: u32,
        ) -> i32;
        fn DuplicateHandle(
            src_process: Handle,
            src: Handle,
            dst_process: Handle,
            dst: *mut Handle,
            access: u32,
            inherit: i32,
            options: u32,
        ) -> i32;
        fn GetCurrentProcess() -> Handle;
    }

    pub fn fill_random(buffer: &mut [u8]) {
        const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 2;
        let status = unsafe {
            BCryptGenRandom(
                std::ptr::null_mut(),
                buffer.as_mut_ptr(),
                buffer.len() as u32,
                BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            )
        };
        if status < 0 {
            use std::hash::{BuildHasher, Hasher};
            let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
            hasher.write_u64(0x9e37_79b9_7f4a_7c15);
            let seed = hasher.finish().to_le_bytes();
            for (index, byte) in buffer.iter_mut().enumerate() {
                *byte = seed[index % 8];
            }
        }
    }

    /// Create a pipe; both writers are inheritable so the child can use them as stdout/stderr.
    pub fn pipe() -> std::io::Result<(File, File, File)> {
        let mut read: Handle = std::ptr::null_mut();
        let mut write: Handle = std::ptr::null_mut();
        let mut attrs = SecurityAttributes {
            length: std::mem::size_of::<SecurityAttributes>() as u32,
            descriptor: std::ptr::null_mut(),
            inherit: 1,
        };
        if unsafe { CreatePipe(&mut read, &mut write, &mut attrs, 0) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let reader = unsafe { File::from_raw_handle(read as RawHandle) };
        let writer = unsafe { File::from_raw_handle(write as RawHandle) };
        let mut duplicate: Handle = std::ptr::null_mut();
        let ok = unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                writer.as_raw_handle() as Handle,
                GetCurrentProcess(),
                &mut duplicate,
                0,
                1,
                0x2, // DUPLICATE_SAME_ACCESS
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let writer2 = unsafe { File::from_raw_handle(duplicate as RawHandle) };
        Ok((reader, writer, writer2))
    }
}

pub fn fill_random(buffer: &mut [u8]) {
    win::fill_random(buffer);
}

pub fn random_u64() -> u64 {
    let mut bytes = [0u8; 8];
    fill_random(&mut bytes);
    u64::from_le_bytes(bytes)
}

/// RFC 4122 version-4 UUID bytes (lowercase hex helpers below).
fn uuid4_bytes() -> [u8; 16] {
    let mut bytes = [0u8; 16];
    fill_random(&mut bytes);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    bytes
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// `uuid.uuid4().hex`
pub fn uuid4_simple() -> String {
    hex(&uuid4_bytes())
}

/// `str(uuid.uuid4())`
pub fn uuid4_hyphenated() -> String {
    let h = uuid4_simple();
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    )
}

/// Anonymous pipe: (reader, writer, second inheritable writer).
pub fn pipe() -> std::io::Result<(std::fs::File, std::fs::File, std::fs::File)> {
    win::pipe()
}
