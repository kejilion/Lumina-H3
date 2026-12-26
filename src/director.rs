//! One-shot text planning, independent of the local render queue.
use regex::Regex;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::{LazyLock, Mutex};

type Error = (u16, &'static str);
type Result<T> = std::result::Result<T, Error>;
const BAD: Error = (
    502,
    "模型没有返回完整的剧本和分镜 JSON。请缩短构想或切换擅长结构化输出的模型。",
);
const NETWORK: Error = (502, "无法连接大模型服务，请检查地址、网络和证书。");
const TOO_LONG: Error = (502, "大模型回复过长，请缩短内容后重试。");
const LIMIT: usize = 2 * 1024 * 1024;
static IN_FLIGHT: Mutex<()> = Mutex::new(());

fn endpoint(base: &str, key: &str) -> Result<String> {
    static ADDRESS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i-u)^(https?)://([a-z0-9][a-z0-9.-]*|\[[a-f0-9:]+\])(?::([0-9]{1,5}))?(/[\w.~/-]*)?$"
        ).unwrap()
    });
    let invalid = (
        400,
        "请填写有效的 API 地址，不含账号、密码、查询参数或片段。",
    );
    if base.len() > 2048 {
        return Err(invalid);
    }
    let parts = ADDRESS.captures(base).ok_or(invalid)?;
    let host = parts[2].to_ascii_lowercase();
    if parts
        .get(3)
        .is_some_and(|m| m.as_str().parse::<u16>().unwrap_or(0) == 0)
        || base.split('/').any(|p| matches!(p, "." | ".."))
        || (host.starts_with('[')
            && host[1..host.len() - 1]
                .parse::<std::net::Ipv6Addr>()
                .is_err())
    {
        return Err(invalid);
    }
    let local = matches!(host.as_str(), "localhost" | "127.0.0.1" | "[::1]");
    if !local && !parts[1].eq_ignore_ascii_case("https") {
        return Err((400, "远程 API 必须使用 HTTPS。"));
    }
    if (!local && key.is_empty()) || key.len() > 4096 || !key.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err((400, "请检查 API Key。仅本机服务可以留空。"));
    }
    let mut url = base.trim_end_matches('/').to_owned();
    if !url.ends_with("/chat/completions") {
        url.push_str("/chat/completions");
    }
    Ok(url)
}

fn completion(request: &Value, instructions: Value) -> Result<String> {
    let key = match request.get("api_key") {
        None => "",
        Some(v) => v.as_str().ok_or((400, "请检查 API Key。"))?,
    };
    let url = endpoint(request["base_url"].as_str().unwrap_or(""), key)?;
    let model = request["model"]
        .as_str()
        .filter(|s| {
            !s.trim().is_empty() && s.chars().count() <= 256 && !s.chars().any(char::is_control)
        })
        .ok_or((400, "请填写有效的模型名。"))?;
    let body = json!({"model":model.trim(), "stream":false, "messages":[
        {"role":"system","content": include_str!("director_prompt.txt")},
        {"role":"user","content":instructions.to_string()}
    ]});
    // Pass secrets and the JSON body only over stdin, never via argv, logs or a temp file.
    let mut config = format!("data-binary = {}\n", json!(body.to_string()));
    if !key.is_empty() {
        config.push_str(&format!(
            "header = {}\n",
            json!(format!("Authorization: Bearer {key}"))
        ));
    }
    let windows = std::env::var_os("SystemRoot").ok_or(NETWORK)?;
    let curl = std::path::PathBuf::from(windows).join("System32/curl.exe");
    let mut child = Command::new(curl)
        .args([
            "--disable",
            "--silent",
            "--noproxy",
            "*",
            "--globoff",
            "--max-time",
            "150",
            "--max-filesize",
            &LIMIT.to_string(),
            "--header",
            "Content-Type: application/json",
            "--header",
            "Accept: application/json",
            "--write-out",
            "\n%{http_code}",
            "--config",
            "-",
            "--url",
            &url,
        ])
        .creation_flags(crate::media::CREATE_NO_WINDOW)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| NETWORK)?;
    let mut buf = Vec::new();
    let sent = child.stdin.take().unwrap().write_all(config.as_bytes());
    let received = child
        .stdout
        .take()
        .unwrap()
        .take((LIMIT + 5) as u64)
        .read_to_end(&mut buf);
    if buf.len() > LIMIT + 4 || sent.is_err() || received.is_err() {
        let _ = child.kill();
        let _ = child.wait();
        return Err(if buf.len() > LIMIT + 4 {
            TOO_LONG
        } else {
            NETWORK
        });
    }
    match child.wait().map_err(|_| NETWORK)?.code() {
        Some(0) => (),
        Some(28) => return Err((504, "连接大模型服务超时，请检查网络或缩短内容。")),
        Some(63) => return Err(TOO_LONG),
        _ => return Err(NETWORK),
    }
    let (raw, status) = std::str::from_utf8(&buf)
        .ok()
        .and_then(|s| s.rsplit_once('\n'))
        .ok_or(NETWORK)?;
    match status.parse::<u16>().map_err(|_| NETWORK)? {
        200..=299 => (),
        300..=399 => return Err((502, "API 地址返回重定向，已停止请求。请填写最终接口地址。")),
        408 | 504 => return Err((504, "大模型服务超时，请缩短内容后重试。")),
        400 => return Err((502, "大模型服务返回 HTTP 400。请检查模型名及输入长度。")),
        401 => return Err((502, "大模型服务返回 HTTP 401。请检查 API Key。")),
        402 => return Err((502, "大模型服务返回 HTTP 402。请检查账户余额。")),
        403 => return Err((502, "大模型服务返回 HTTP 403。请检查模型访问权限。")),
        404 => return Err((502, "大模型服务返回 HTTP 404。请检查 API 地址和模型名。")),
        429 => return Err((502, "大模型服务返回 HTTP 429。请检查额度或稍后重试。")),
        _ => return Err((502, "大模型请求失败，请检查服务状态。")),
    }
    let bad_reply = (
        502,
        "大模型未返回可用文本，请确认接口兼容 Chat Completions。",
    );
    let reply: Value =
        serde_json::from_str(raw.trim_start_matches('\u{feff}')).map_err(|_| bad_reply)?;
    let choice = &reply["choices"][0];
    if choice["finish_reason"] == "length" {
        return Err((502, "大模型输出被截断，请减少镜头或缩短故事。"));
    }
    let text = choice["message"]["content"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or(bad_reply)?;
    if !key.is_empty() && text.contains(key) {
        return Err(bad_reply);
    }
    Ok(text.to_string())
}

fn field(value: &Value, limit: usize) -> Result<&str> {
    value
        .as_str()
        .filter(|s| s.chars().count() <= limit)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or(BAD)
}

fn shot(raw: &Value, audio: bool, paragraphs: &Value) -> Result<Value> {
    static SHOTS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\[Shot \d+\]").unwrap());
    static REFS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)<(?:Picture|Video|Audio) \d+>").unwrap());
    let seconds = raw["seconds"]
        .as_u64()
        .filter(|s| (2..=120).contains(s))
        .ok_or((502, "每个分镜必须为 2–120 整秒。请调整时长或重新编排。"))?
        as usize;
    let desc = field(&raw["integrated_multimodal_description"], 12000)?;
    let marker = if desc.contains("[Shot 1]") {
        ""
    } else {
        "[Shot 1] "
    };
    let track = |name: &str| {
        if !audio || raw[name].is_null() || raw[name] == "" {
            Ok("N/A")
        } else {
            field(&raw[name], 12000)
        }
    };
    let ambient = track("overall_soundscape")?;
    let music = track("non_diegetic_music")?;
    let prompt = format!(
        "integrated_multimodal_description:\n{marker}{desc}\n\noverall_soundscape:\n{ambient}\n\nnon_diegetic_music:\n{music}"
    );
    if prompt.encode_utf16().count() > 12000
        || prompt.contains("||")
        || REFS.is_match(&prompt)
        || SHOTS.find_iter(&prompt).count() != 1
        || desc.matches("<d>").count() != desc.matches("</d>").count()
        || (!audio && desc.contains("<d>"))
    {
        return Err((
            502,
            "分镜含不适用的素材引用、镜号、对白或超长提示词。请简化后重新编排。",
        ));
    }
    Ok(
        json!({"seconds":seconds,"prompt":prompt,"action":field(&raw["action"],2000)?,
            "camera":field(&raw["camera"],1200)?,"sound":if audio {field(&raw["sound"],2000)?} else {"静音"},
            "paragraphs": if seconds>15 {paragraphs[seconds-16].clone()} else {json!(1)}
        }),
    )
}

pub fn plan(data: &Value) -> Result<Value> {
    let brief =
        field(&data["brief"], 12000).map_err(|_| (400, "请输入 1–12000 字的故事构想或剧本。"))?;
    let bad_settings = (400, "请检查画幅、声音和分镜选项。");
    let audio = data["audio"].as_bool().ok_or(bad_settings)?;
    let single = data["one_take"].as_bool().ok_or(bad_settings)?;
    let aspect = data["aspect"]
        .as_str()
        .filter(|&s| matches!(s, "16:9" | "9:16" | "1:1"))
        .ok_or(bad_settings)?;
    let max = if single { 120 } else { 600 };
    let seconds = data["seconds"]
        .as_u64()
        .filter(|n| (2..=max).contains(n))
        .ok_or((
            400,
            "请检查目标时长，单镜头限 2–120 秒，自动分镜限 2–600 秒。",
        ))? as usize;
    let paragraphs = &crate::state::long_paragraphs()["draft"];
    let mut instructions = json!({"故事":brief,"目标秒数":seconds,"画幅":aspect,"声音":if audio {"有声"} else {"静音"},
        "拍法":if single {"一镜到底"} else {"自动分镜"}});
    if seconds > 15 {
        instructions["动作正文建议段数"] = if single {
            paragraphs[seconds - 16].clone()
        } else {
            Value::Object(
                (16..=seconds.min(120))
                    .map(|s| (s.to_string(), paragraphs[s - 16].clone()))
                    .collect(),
            )
        };
    }
    let _guard = IN_FLIGHT
        .try_lock()
        .map_err(|_| (409, "已有导演请求正在处理，请稍后再试。"))?;
    let text = completion(data, instructions)?;
    let fence = "```";
    let cleaned = if let Some(s) = text.strip_prefix(fence).and_then(|s| s.strip_suffix(fence)) {
        if s.get(..4).is_some_and(|f| f.eq_ignore_ascii_case("json")) {
            s[4..].trim()
        } else {
            s.trim()
        }
    } else {
        text.as_str()
    };
    let plan: Value = serde_json::from_str(cleaned).map_err(|_| BAD)?;
    let raw = plan["shots"]
        .as_array()
        .filter(|a| (1..=12).contains(&a.len()))
        .ok_or(BAD)?;
    if single && raw.len() != 1 {
        return Err((502, "模型将一镜到底拆成了多个镜头，请精简故事后重试。"));
    }
    let shots = raw
        .iter()
        .map(|item| shot(item, audio, paragraphs))
        .collect::<Result<Vec<_>>>()?;
    let actual: u64 = shots.iter().map(|s| s["seconds"].as_u64().unwrap()).sum();
    Ok(
        json!({"seconds":seconds,"actual_seconds":actual,"aspect":aspect,"one_take":single,"audio":audio,
        "title":field(&plan["title"],160)?,"script":field(&plan["script"],20000)?,
        "continuity":field(&plan["continuity"],4000)?,"review":field(&plan["review"],4000)?,"shots":shots}),
    )
}

#[test]
fn local_and_remote_endpoint_rules() {
    for base in [
        "http://localhost:9000",
        "http://127.0.0.1:9000",
        "http://[::1]:9000",
    ] {
        assert_eq!(
            endpoint(base, "").unwrap(),
            format!("{base}/chat/completions")
        );
    }
    for base in [
        "http://example.com",
        "https://user@example.com",
        "https://localhost:65536",
        "https://host/../path",
        "https://[::1]other",
        "https://host?q=1",
        "https://host/#fragment",
    ] {
        assert!(endpoint(base, "key").is_err());
    }
    assert!(endpoint("https://example.com", "").is_err());
    assert!(endpoint("https://example.com", "key\r\n").is_err());
    assert_eq!(
        endpoint("https://example.com/v1/chat/completions/", "key").unwrap(),
        "https://example.com/v1/chat/completions"
    );
}
