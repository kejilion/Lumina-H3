//! Generation records: archiving, cached listing/filtering, and thumbnails.
use crate::config::*;
use crate::media;
use crate::util::{now_secs, truthy};
use regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::UNIX_EPOCH;

pub static JOB_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-f0-9-]{36}$").unwrap());
pub static MP4_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^lumina_[a-f0-9]{12}_\d+_?\.mp4$").unwrap());
pub static PNG_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^lumina_image_[a-f0-9]{12}_\d+_?\.png$").unwrap());
pub static IMAGE_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-f0-9]{32}\.png$").unwrap());
pub static UPLOAD_VIDEO_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^[a-f0-9]{32}\.(?:mp4|mov|mkv|webm|avi|m4v)$").unwrap());
pub static UPLOAD_AUDIO_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^[a-f0-9]{32}\.(?:wav|mp3|flac|m4a|ogg|aac)$").unwrap());

pub const IMAGE_MODES: [&str; 2] = ["text_image", "edit_image"];

static RECORD_LOCK: Mutex<()> = Mutex::new(());

struct RecordsCache {
    map: BTreeMap<String, (i128, Option<Value>)>,
    sorted: Vec<Value>,
    revision: u64,
}

static RECORDS_STATE: OnceLock<Mutex<RecordsCache>> = OnceLock::new();
static THUMB_LOCKS: OnceLock<Mutex<HashMap<String, Arc<Mutex<()>>>>> = OnceLock::new();

fn records_state() -> &'static Mutex<RecordsCache> {
    RECORDS_STATE.get_or_init(|| {
        Mutex::new(RecordsCache {
            map: BTreeMap::new(),
            sorted: Vec::new(),
            revision: 0,
        })
    })
}

pub fn media_type(filename: Option<&str>) -> Option<&'static str> {
    let filename = filename?;
    if MP4_NAME.is_match(filename) {
        Some("video")
    } else if PNG_NAME.is_match(filename) {
        Some("output_image")
    } else {
        None
    }
}

pub fn generation_mode(
    first: Option<&str>,
    last: Option<&str>,
    references: &[Value],
    ref_videos: &[Value],
    ref_audios: &[Value],
) -> &'static str {
    if !references.is_empty() || !ref_videos.is_empty() || !ref_audios.is_empty() {
        return "reference";
    }
    let first = first.map(|s| !s.is_empty()).unwrap_or(false);
    let last = last.map(|s| !s.is_empty()).unwrap_or(false);
    if first {
        return if last { "first_last" } else { "first" };
    }
    if last { "last" } else { "text" }
}

pub struct RecordInput<'a> {
    pub job: &'a str,
    pub output_name: Option<&'a str>,
    pub image: Option<&'a str>,
    pub last_image: Option<&'a str>,
    pub prompt: &'a str,
    pub settings: Option<&'a Value>,
    pub reference_images: &'a [Value],
    pub reference_videos: &'a [Value],
    pub reference_audios: &'a [Value],
    pub error: Option<&'a str>,
    pub created_at: Option<f64>,
    pub prompt_versions: Option<&'a Value>,
}

fn valid_image_name(name: Option<&str>) -> bool {
    match name {
        None => true,
        Some(name) => IMAGE_NAME.is_match(name) && cfg().uploads.join(name).is_file(),
    }
}

fn valid_upload(name: &Value, pattern: &Regex) -> bool {
    match name.as_str() {
        Some(name) => pattern.is_match(name) && cfg().uploads.join(name).is_file(),
        None => false,
    }
}

pub fn save_record(input: RecordInput) -> std::io::Result<()> {
    let c = cfg();
    let media = media_type(input.output_name);
    if !JOB_ID.is_match(input.job) || (input.output_name.is_some() && media.is_none()) {
        return Ok(());
    }
    let output = if media.is_some() {
        Some(c.outputs.join(input.output_name.unwrap_or_default()))
    } else {
        None
    };
    if let Some(output) = &output
        && !output.is_file()
    {
        return Ok(());
    }
    if !valid_image_name(input.image)
        || !valid_image_name(input.last_image)
        || !input
            .reference_images
            .iter()
            .all(|name| match name.as_str() {
                Some(name) => IMAGE_NAME.is_match(name) && c.uploads.join(name).is_file(),
                None => true,
            })
    {
        return Ok(());
    }
    if !input
        .reference_videos
        .iter()
        .all(|name| valid_upload(name, &UPLOAD_VIDEO_NAME))
    {
        return Ok(());
    }
    if !input
        .reference_audios
        .iter()
        .all(|name| valid_upload(name, &UPLOAD_AUDIO_NAME))
    {
        return Ok(());
    }

    let _guard = RECORD_LOCK.lock().unwrap();
    let _ = std::fs::create_dir_all(&c.records);
    let target = c.records.join(format!("{}.json", input.job));

    let record: Map<String, Value> = if target.is_file() {
        let elapsed = input
            .settings
            .and_then(|s| s.get("elapsed_ms"))
            .filter(|v| !v.is_null())
            .cloned();
        let Some(elapsed) = elapsed else {
            return Ok(());
        };
        let Ok(text) = std::fs::read_to_string(&target) else {
            return Ok(());
        };
        let Ok(Value::Object(mut existing)) = serde_json::from_str::<Value>(&text) else {
            return Ok(());
        };
        let original = existing
            .get("settings")
            .and_then(|s| s.as_object())
            .cloned()
            .unwrap_or_default();
        if original.contains_key("elapsed_ms") {
            return Ok(());
        }
        let mut merged = original;
        merged.insert("elapsed_ms".into(), elapsed);
        existing.insert("settings".into(), Value::Object(merged));
        existing
    } else {
        let mut map = Map::new();
        map.insert("id".into(), json!(input.job));
        let created_at = if let Some(output) = &output {
            output
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs_f64())
                .or(input.created_at)
                .unwrap_or_else(now_secs)
        } else {
            input.created_at.unwrap_or_else(now_secs)
        };
        map.insert("created_at".into(), json!(created_at));
        map.insert("video".into(), Value::Null);
        map.insert(
            "image".into(),
            input.image.map(|s| json!(s)).unwrap_or(Value::Null),
        );
        map.insert(
            "last_image".into(),
            input.last_image.map(|s| json!(s)).unwrap_or(Value::Null),
        );
        map.insert(
            "reference_images".into(),
            Value::Array(input.reference_images.to_vec()),
        );
        map.insert(
            "reference_videos".into(),
            Value::Array(input.reference_videos.to_vec()),
        );
        map.insert(
            "reference_audios".into(),
            Value::Array(input.reference_audios.to_vec()),
        );
        map.insert("prompt".into(), json!(input.prompt));
        map.insert(
            "settings".into(),
            input.settings.cloned().unwrap_or(Value::Null),
        );
        let settings_obj = input.settings.and_then(|s| s.as_object());
        let mode = settings_obj
            .and_then(|s| s.get("mode"))
            .and_then(|m| m.as_str())
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| {
                generation_mode(
                    input.image,
                    input.last_image,
                    input.reference_images,
                    input.reference_videos,
                    input.reference_audios,
                )
            })
            .to_string();
        map.insert("mode".into(), json!(mode));
        let state = if output.is_some() {
            "done"
        } else if input.error.is_some() {
            "error"
        } else {
            "cancelled"
        };
        map.insert("state".into(), json!(state));
        if let Some(versions) = input.prompt_versions
            && !versions.is_null()
        {
            map.insert("prompt_versions".into(), versions.clone());
        }
        if let Some(media) = media
            && let Some(name) = input.output_name
        {
            map.insert(media.into(), json!(name));
        }
        if let Some(error) = input.error {
            map.insert("message".into(), json!(error));
        }
        map
    };
    let temporary = target.with_extension("tmp");
    let body = serde_json::to_string(&record).map_err(std::io::Error::other)?;
    std::fs::write(&temporary, body)?;
    std::fs::rename(&temporary, &target)?;
    Ok(())
}

pub fn active_records() -> Map<String, Value> {
    let mut out = Map::new();
    let jobs = crate::state::active_jobs();
    let Some(jobs) = jobs else {
        return out;
    };
    for (entry, status) in jobs.active() {
        let id = entry
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let metadata = entry.get("metadata").cloned().unwrap_or(json!({}));
        let mode = metadata
            .get("settings")
            .and_then(|s| s.get("mode"))
            .cloned()
            .unwrap_or(Value::Null);
        let mut item = Map::new();
        item.insert("id".into(), json!(id));
        item.insert(
            "created_at".into(),
            entry.get("created_at").cloned().unwrap_or(Value::Null),
        );
        item.insert("video".into(), Value::Null);
        item.insert("mode".into(), mode);
        if let Some(meta) = metadata.as_object() {
            for (k, v) in meta {
                item.insert(k.clone(), v.clone());
            }
        }
        if let Some(status) = status.as_object() {
            for (k, v) in status {
                item.insert(k.clone(), v.clone());
            }
        }
        out.insert(id, Value::Object(item));
    }
    out
}

pub fn scan_dir_names(directory: &std::path::Path) -> HashSet<String> {
    let mut names = HashSet::new();
    if let Ok(entries) = std::fs::read_dir(directory) {
        for entry in entries.flatten() {
            if entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
                names.insert(entry.file_name().to_string_lossy().into_owned());
            }
        }
    }
    names
}

fn array_or_empty(value: Option<&Value>) -> Vec<Value> {
    match value {
        Some(Value::Array(items)) if !items.is_empty() => items.clone(),
        _ => Vec::new(),
    }
}

pub fn normalize_record_urls(record: &Map<String, Value>, upload_names: &HashSet<String>) -> Value {
    let mut out = record.clone();
    let references = array_or_empty(out.get("reference_images"));
    let ref_videos = array_or_empty(out.get("reference_videos"));
    let ref_audios = array_or_empty(out.get("reference_audios"));
    let mode_ok = out
        .get("mode")
        .and_then(|m| m.as_str())
        .map(|m| IMAGE_MODES.contains(&m) || m == "extend" || m == "dub")
        .unwrap_or(false);
    if !mode_ok {
        let raw_img = out.get("image").and_then(|v| v.as_str());
        let raw_last = out.get("last_image").and_then(|v| v.as_str());
        let mode = generation_mode(raw_img, raw_last, &references, &ref_videos, &ref_audios);
        out.insert("mode".into(), json!(mode));
    }
    let raw_img = out
        .get("image")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let raw_last = out
        .get("last_image")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let img_ok = raw_img
        .as_deref()
        .map(|name| IMAGE_NAME.is_match(name) && upload_names.contains(name))
        .unwrap_or(false);
    let last_ok = raw_last
        .as_deref()
        .map(|name| IMAGE_NAME.is_match(name) && upload_names.contains(name))
        .unwrap_or(false);
    out.insert(
        "image".into(),
        if img_ok {
            json!(format!("/images/{}", raw_img.as_deref().unwrap_or("")))
        } else {
            Value::Null
        },
    );
    out.insert(
        "last_image".into(),
        if last_ok {
            json!(format!("/images/{}", raw_last.as_deref().unwrap_or("")))
        } else {
            Value::Null
        },
    );
    let mut first_ref_name: Option<String> = None;
    let mut norm_refs = Vec::new();
    for filename in &references {
        let ok = filename
            .as_str()
            .map(|name| IMAGE_NAME.is_match(name) && upload_names.contains(name))
            .unwrap_or(false);
        if ok && first_ref_name.is_none() {
            first_ref_name = filename.as_str().map(str::to_string);
        }
        norm_refs.push(if ok {
            json!(format!("/images/{}", filename.as_str().unwrap_or("")))
        } else {
            Value::Null
        });
    }
    out.insert("reference_images".into(), Value::Array(norm_refs));
    let norm_videos: Vec<Value> = ref_videos
        .iter()
        .filter_map(|filename| {
            let name = filename.as_str()?;
            (UPLOAD_VIDEO_NAME.is_match(name) && upload_names.contains(name))
                .then(|| json!({"id": name, "url": format!("/uploads/{name}")}))
        })
        .collect();
    out.insert("reference_videos".into(), Value::Array(norm_videos));
    let norm_audios: Vec<Value> = ref_audios
        .iter()
        .filter_map(|filename| {
            let name = filename.as_str()?;
            (UPLOAD_AUDIO_NAME.is_match(name) && upload_names.contains(name))
                .then(|| json!({"id": name, "url": format!("/uploads/{name}")}))
        })
        .collect();
    out.insert("reference_audios".into(), Value::Array(norm_audios));

    // Lightweight 480px cached JPEG thumbnail for instant gallery browsing
    let out_img_url = out
        .get("output_image")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let out_vid_url = out.get("video").and_then(|v| v.as_str()).unwrap_or("");
    let thumb = if let Some(rest) = out_img_url.strip_prefix("/media/") {
        Some(format!("/thumbs/media/{rest}"))
    } else if let Some(rest) = out_vid_url.strip_prefix("/media/") {
        Some(format!("/thumbs/media/{rest}"))
    } else if img_ok {
        Some(format!(
            "/thumbs/images/{}",
            raw_img.as_deref().unwrap_or("")
        ))
    } else if last_ok {
        Some(format!(
            "/thumbs/images/{}",
            raw_last.as_deref().unwrap_or("")
        ))
    } else {
        first_ref_name.map(|name| format!("/thumbs/images/{name}"))
    };
    out.insert(
        "thumb".into(),
        thumb.map(|t| json!(t)).unwrap_or(Value::Null),
    );
    Value::Object(out)
}

fn mtime_ns(meta: &std::fs::Metadata) -> i128 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as i128)
        .unwrap_or(0)
}

fn output_of(record: &Map<String, Value>) -> Option<String> {
    for key in ["output_image", "video"] {
        if let Some(value) = record.get(key)
            && truthy(value)
            && let Some(text) = value.as_str()
        {
            return Some(text.to_string());
        }
    }
    None
}

pub fn completed_records_cached() -> (Vec<Value>, u64) {
    let c = cfg();
    let mut cache = records_state().lock().unwrap();
    let mut current_files: HashMap<String, i128> = HashMap::new();
    match std::fs::read_dir(&c.records) {
        Ok(entries) => {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.ends_with(".json")
                    && entry.file_type().map(|t| t.is_file()).unwrap_or(false)
                    && let Ok(meta) = entry.metadata()
                {
                    current_files.insert(name, mtime_ns(&meta));
                }
            }
        }
        Err(_) => return (Vec::new(), cache.revision),
    }
    let removed: Vec<String> = cache
        .map
        .keys()
        .filter(|name| !current_files.contains_key(*name))
        .cloned()
        .collect();
    let dirty: Vec<(String, i128)> = current_files
        .iter()
        .filter(|(name, mtime)| {
            cache
                .map
                .get(*name)
                .map(|(old, _)| old != *mtime)
                .unwrap_or(true)
        })
        .map(|(name, mtime)| (name.clone(), *mtime))
        .collect();
    if !removed.is_empty()
        || !dirty.is_empty()
        || (cache.sorted.is_empty() && !current_files.is_empty())
    {
        for name in &removed {
            cache.map.remove(name);
        }
        if !dirty.is_empty() {
            let output_names = scan_dir_names(&c.outputs);
            let upload_names = scan_dir_names(&c.uploads);
            for (name, mtime) in dirty {
                let cached = (|| -> Option<Value> {
                    let text = std::fs::read_to_string(c.records.join(&name)).ok()?;
                    let Value::Object(mut record) = serde_json::from_str::<Value>(&text).ok()?
                    else {
                        return None;
                    };
                    let output = output_of(&record);
                    let state = record.get("state").and_then(|v| v.as_str()).unwrap_or("");
                    if !(state == "cancelled" || state == "error") || output.is_some() {
                        let output = output.clone().unwrap_or_default();
                        let media = media_type(Some(&output));
                        if media.is_none() || !output_names.contains(&output) {
                            return None;
                        }
                        record.insert(media.unwrap().into(), json!(format!("/media/{output}")));
                        record.insert("state".into(), json!("done"));
                    }
                    Some(normalize_record_urls(&record, &upload_names))
                })();
                cache.map.insert(name, (mtime, cached));
            }
        }
        let mut valid: Vec<Value> = cache.map.values().filter_map(|(_, v)| v.clone()).collect();
        valid.sort_by(|a, b| {
            let ca = a.get("created_at").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let cb = b.get("created_at").and_then(|v| v.as_f64()).unwrap_or(0.0);
            cb.partial_cmp(&ca).unwrap_or(std::cmp::Ordering::Equal)
        });
        cache.sorted = valid;
        cache.revision += 1;
    }
    (cache.sorted.clone(), cache.revision)
}

pub fn record_is_image(record: &Value) -> bool {
    if record.get("output_image").map(truthy).unwrap_or(false) {
        return true;
    }
    record
        .get("mode")
        .and_then(|m| m.as_str())
        .map(|m| IMAGE_MODES.contains(&m))
        .unwrap_or(false)
}

pub fn record_matches_filter(record: &Value, filter_name: &str) -> bool {
    match filter_name {
        "" | "all" => true,
        "video" => !record_is_image(record),
        "image" => record_is_image(record),
        "upscaled" => record
            .get("settings")
            .and_then(|s| s.as_object())
            .map(|s| {
                s.get("upscale_source").map(truthy).unwrap_or(false)
                    || s.get("frame_refine").map(truthy).unwrap_or(false)
            })
            .unwrap_or(false),
        "active" => matches!(
            record.get("state").and_then(|s| s.as_str()),
            Some("running") | Some("queued")
        ),
        "failed" => matches!(
            record.get("state").and_then(|s| s.as_str()),
            Some("error") | Some("cancelled")
        ),
        _ => true,
    }
}

fn py_str(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Bool(b) => if *b { "True" } else { "False" }.to_string(),
        Value::Null => "None".to_string(),
        other => other.to_string(),
    }
}

pub fn record_matches_search(record: &Value, query_lower: &str) -> bool {
    if query_lower.is_empty() {
        return true;
    }
    let settings = record.get("settings").and_then(|s| s.as_object());
    let pv = record.get("prompt_versions").and_then(|s| s.as_object());
    let mut parts: Vec<String> = Vec::new();
    if let Some(prompt) = record.get("prompt")
        && truthy(prompt)
    {
        parts.push(py_str(prompt));
    }
    if let Some(pv) = pv {
        for key in ["original", "translated"] {
            if let Some(v) = pv.get(key)
                && truthy(v)
            {
                parts.push(py_str(v));
            }
        }
    }
    if let Some(settings) = settings {
        for key in ["model", "seed"] {
            if let Some(v) = settings.get(key)
                && truthy(v)
            {
                parts.push(py_str(v));
            }
        }
        let w = settings.get("width").filter(|v| truthy(v)).map(py_str);
        let h = settings.get("height").filter(|v| truthy(v)).map(py_str);
        if let (Some(w), Some(h)) = (w, h) {
            parts.push(format!("{w}x{h} {w}×{h}"));
        }
    }
    let hay = parts.join(" ").to_lowercase();
    hay.contains(query_lower)
}

pub fn generation_records() -> Vec<Value> {
    let active = active_records();
    let (completed, _) = completed_records_cached();
    if active.is_empty() {
        return completed;
    }
    let upload_names = scan_dir_names(&cfg().uploads);
    let active_ids: HashSet<String> = active.keys().cloned().collect();
    let mut records: Vec<Value> = active
        .values()
        .filter_map(|rec| {
            rec.as_object()
                .map(|obj| normalize_record_urls(obj, &upload_names))
        })
        .collect();
    records.extend(completed.into_iter().filter(|rec| {
        rec.get("id")
            .and_then(|id| id.as_str())
            .map(|id| !active_ids.contains(id))
            .unwrap_or(true)
    }));
    records
}

pub fn query_records(filter_name: &str, query: &str, offset: i64, limit: i64) -> Value {
    let active = active_records();
    let (completed, revision) = completed_records_cached();
    let all_items: Vec<Value> = if active.is_empty() {
        completed
    } else {
        let upload_names = scan_dir_names(&cfg().uploads);
        let active_ids: HashSet<String> = active.keys().cloned().collect();
        let mut items: Vec<Value> = active
            .values()
            .filter_map(|rec| {
                rec.as_object()
                    .map(|obj| normalize_record_urls(obj, &upload_names))
            })
            .collect();
        items.extend(completed.into_iter().filter(|rec| {
            rec.get("id")
                .and_then(|id| id.as_str())
                .map(|id| !active_ids.contains(id))
                .unwrap_or(true)
        }));
        items
    };

    let mut counts = [
        ("all", all_items.len() as i64),
        ("video", 0),
        ("image", 0),
        ("upscaled", 0),
        ("active", 0),
        ("failed", 0),
    ];
    let mut running = 0i64;
    let mut queued = 0i64;
    let q_lower = query.trim().to_lowercase();
    let mut matched: Vec<Value> = Vec::new();
    for rec in &all_items {
        let is_img = record_is_image(rec);
        if is_img {
            counts[2].1 += 1;
        } else {
            counts[1].1 += 1;
        }
        if record_matches_filter(rec, "upscaled") {
            counts[3].1 += 1;
        }
        match rec.get("state").and_then(|s| s.as_str()) {
            Some("running") => {
                counts[4].1 += 1;
                running += 1;
            }
            Some("queued") => {
                counts[4].1 += 1;
                queued += 1;
            }
            Some("error") | Some("cancelled") => counts[5].1 += 1,
            _ => {}
        }
        if record_matches_filter(rec, filter_name) && record_matches_search(rec, &q_lower) {
            matched.push(rec.clone());
        }
    }
    let offset = offset.max(0) as usize;
    let limit = limit.clamp(1, 200) as usize;
    let page: Vec<Value> = matched.iter().skip(offset).take(limit).cloned().collect();
    let mut counts_obj = Map::new();
    for (key, value) in counts {
        counts_obj.insert(key.into(), json!(value));
    }
    json!({
        "items": page,
        "total": all_items.len(),
        "filtered": matched.len(),
        "offset": offset,
        "limit": limit,
        "has_more": offset + page.len() < matched.len(),
        "counts": Value::Object(counts_obj),
        "running": running,
        "queued": queued,
        "revision": format!("{revision}:{running}:{queued}"),
    })
}

fn thumb_lock(key: &str) -> Arc<Mutex<()>> {
    let locks = THUMB_LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = locks.lock().unwrap();
    guard
        .entry(key.to_string())
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

pub fn ensure_thumbnail(kind: &str, filename: &str) -> Option<std::path::PathBuf> {
    let c = cfg();
    let (src, is_video) = if kind == "media" {
        if MP4_NAME.is_match(filename) {
            (c.outputs.join(filename), true)
        } else if PNG_NAME.is_match(filename) {
            (c.outputs.join(filename), false)
        } else {
            return None;
        }
    } else if kind == "images" && IMAGE_NAME.is_match(filename) {
        (c.uploads.join(filename), false)
    } else {
        return None;
    };
    if !src.is_file() {
        return None;
    }
    let _ = std::fs::create_dir_all(&c.thumbs);
    let cache_key = format!("{kind}_{filename}");
    let thumb_path = c.thumbs.join(format!("{cache_key}.jpg"));
    if thumb_path.is_file() {
        return Some(thumb_path);
    }
    let lock = thumb_lock(&cache_key);
    let _guard = lock.lock().unwrap();
    if thumb_path.is_file() {
        return Some(thumb_path);
    }
    let nonce: String = crate::util::uuid4_simple().chars().take(8).collect();
    let tmp_path = c.thumbs.join(format!(".{cache_key}.{nonce}.tmp"));
    let built = (|| -> Option<()> {
        let rgb = if is_video {
            media::video_frame_image(&src)?
        } else {
            media::decode_image_file(&src).ok()?.to_rgb8()
        };
        let dynamic = image::DynamicImage::ImageRgb8(rgb);
        let shrunk = media::shrink_to_fit(&dynamic, THUMB_MAX_DIM).to_rgb8();
        media::save_jpeg(&shrunk, &tmp_path, 82).ok()?;
        std::fs::rename(&tmp_path, &thumb_path).ok()?;
        Some(())
    })();
    if built.is_none() {
        let _ = std::fs::remove_file(&tmp_path);
        return None;
    }
    Some(thumb_path)
}
