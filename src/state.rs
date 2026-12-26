//! Process-wide application state, engine status, and engine control.
use crate::config::*;
use crate::long_shot::{action_windows, window_plan};
use crate::queue::JobQueue;
use crate::render::tela_status;
use crate::upscale::upscale_available;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub struct App {
    pub instance: String,
    pub shutdown: Mutex<Option<&'static str>>,
    pub engine_paused: AtomicBool,
    pub jobs: Mutex<Option<Arc<JobQueue>>>,
    pub submit_lock: Mutex<()>,
    pub stop_server: AtomicBool,
}

static APP: OnceLock<Arc<App>> = OnceLock::new();

pub fn app() -> &'static Arc<App> {
    APP.get_or_init(|| {
        Arc::new(App {
            instance: crate::util::uuid4_simple(),
            shutdown: Mutex::new(None),
            engine_paused: AtomicBool::new(false),
            jobs: Mutex::new(None),
            submit_lock: Mutex::new(()),
            stop_server: AtomicBool::new(false),
        })
    })
}

pub fn active_jobs() -> Option<Arc<JobQueue>> {
    app().jobs.lock().unwrap().clone()
}

pub fn shutdown_action() -> Option<&'static str> {
    *app().shutdown.lock().unwrap()
}

static LONG_PARAGRAPHS: OnceLock<Value> = OnceLock::new();

/// Suggest one paragraph per usable window, from the actual render planner.
pub fn long_paragraphs() -> &'static Value {
    LONG_PARAGRAPHS.get_or_init(|| {
        let counts = h3_frame_counts();
        let mut result = serde_json::Map::new();
        for preset in ["draft", "native"] {
            let (wide_w, wide_h) = resolution_preset(preset, "wide").unwrap_or((864, 480));
            let mut values = Vec::new();
            for sec in 16..=MAX_OUTPUT_SECONDS {
                let needed = sec * OUTPUT_FPS;
                let frames = counts
                    .iter()
                    .copied()
                    .find(|n| *n >= needed)
                    .unwrap_or(needed);
                let (_, ends) = window_plan(frames, wide_w as i64, wide_h as i64);
                values.push(json!(action_windows(&ends)));
            }
            result.insert(preset.into(), Value::Array(values));
        }
        Value::Object(result)
    })
}

pub fn engine_status() -> Value {
    let a = app();
    if let Some(action) = *a.shutdown.lock().unwrap() {
        return if action == "restart" {
            json!({"state": "restarting", "message": "流光工坊重启中…"})
        } else {
            json!({"state": "exited", "message": "流光工坊已退出，请从桌面重新打开。"})
        };
    }
    if a.engine_paused.load(Ordering::SeqCst) {
        return json!({"state": "stopped", "message": "本地引擎已关闭", "queue_remaining": 0});
    }
    let Some(jobs) = active_jobs() else {
        return json!({"state": "starting", "message": "正在启动本地引擎…"});
    };
    let queue_remaining = jobs.active().len();
    let tela = tela_status();
    let relayvsr_x2_ready = upscale_available("relayvsr_x2");
    let relayvsr_x4_ready = upscale_available("relayvsr_x4");
    let any_upscale = relayvsr_x2_ready || relayvsr_x4_ready;
    let flag = |key: &str| tela.get(key).and_then(|v| v.as_bool()).unwrap_or(false);
    let ready = any_upscale || flag("image") || flag("dwd") || flag("ref2va");
    json!({
        "state": if ready { "ready" } else { "unconfigured" },
        "message": if ready { "本地引擎就绪" } else { "待配置引擎与模型" },
        "audio_available": cfg().weights.join("vae").join(AUDIO_VAE).is_file(),
        "h3_image_available": false,
        "tela_image_available": flag("image"),
        "image_hd_models": [TELA_IMAGE_MODEL],
        "tela_version": TELA_VERSION,
        "tela_video_available": flag("dwd"),
        "tela_dwd_available": flag("dwd"),
        "tela_ref2va_available": flag("ref2va"),
        "tela_extend_available": flag("extend"),
        "tela_dub_available": flag("dub"),
        "image_upscale_available": any_upscale,
        "relayvsr_available": relayvsr_x2_ready,
        "relayvsr_x2_available": relayvsr_x2_ready,
        "relayvsr_x4_available": relayvsr_x4_ready,
        "relayvsr_1080p_available": relayvsr_x4_ready,
        "relayvsr_2k_available": relayvsr_x4_ready,
        "video_upscale_available": any_upscale,
        "queue_remaining": queue_remaining,
        "reference_images_max": MAX_REFERENCE_IMAGES,
        "reference_videos_max": MAX_REFERENCE_VIDEOS,
        "reference_audios_max": MAX_REFERENCE_AUDIOS,
        "image_reference_images_max": MAX_REFERENCE_IMAGES,
        "max_video_seconds": MAX_OUTPUT_SECONDS,
        "long_paragraphs": long_paragraphs(),
        "job_cancellation": true,
    })
}

pub fn control_engine(action: &str) -> (u16, Value) {
    let a = app();
    let _guard = a.submit_lock.lock().unwrap();
    if a.shutdown.lock().unwrap().is_some() {
        return (409, json!({"message": "流光工坊正在关闭。"}));
    }
    let jobs = active_jobs();
    let busy = jobs
        .as_ref()
        .map(|queue| !queue.active().is_empty())
        .unwrap_or(false);
    if action != "start" && busy {
        return (
            409,
            json!({"message": "队列还有任务，请等待生成完成后再关闭或重启。"}),
        );
    }
    let paused = action != "start";
    a.engine_paused.store(paused, Ordering::SeqCst);
    if let Some(queue) = &jobs {
        queue.pause(paused);
    }
    if action == "restart" || action == "exit" {
        *a.shutdown.lock().unwrap() = Some(if action == "restart" {
            "restart"
        } else {
            "exit"
        });
        return (202, engine_status());
    }
    (200, engine_status())
}
