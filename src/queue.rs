//! Serial generation queue with on-disk persistence. Port of job_queue.py.
use crate::render::RenderError;
use crate::util::now_ms;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

struct Inner {
    entries: Vec<Value>,
    started: Option<i64>,
    progress: Value,
    enabled: bool,
}

pub struct JobQueue {
    path: PathBuf,
    inner: Mutex<Inner>,
    changed: Condvar,
    stop: AtomicBool,
}

fn entry_id(item: &Value) -> &str {
    item.get("id").and_then(|v| v.as_str()).unwrap_or("")
}

impl JobQueue {
    pub fn new(path: PathBuf) -> Arc<Self> {
        let entries: Vec<Value> = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        let queue = Arc::new(JobQueue {
            path,
            inner: Mutex::new(Inner {
                entries,
                started: None,
                progress: json!({}),
                enabled: true,
            }),
            changed: Condvar::new(),
            stop: AtomicBool::new(false),
        });
        let worker = Arc::clone(&queue);
        std::thread::Builder::new()
            .name("lumina-gpu".into())
            .spawn(move || worker.work())
            .expect("spawn queue worker");
        queue
    }

    fn persist_unlocked(&self, inner: &mut Inner, entries: Vec<Value>) -> std::io::Result<()> {
        let temporary = self.path.with_extension("tmp");
        let body = serde_json::to_string(&entries).map_err(std::io::Error::other)?;
        std::fs::write(&temporary, body)?;
        std::fs::rename(&temporary, &self.path)?;
        inner.entries = entries;
        self.changed.notify_all();
        Ok(())
    }

    pub fn submit(&self, entries: Vec<Value>) -> std::io::Result<()> {
        let mut inner = self.inner.lock().unwrap();
        let mut combined = inner.entries.clone();
        combined.extend(entries);
        self.persist_unlocked(&mut inner, combined)
    }

    fn status_locked(&self, inner: &Inner, item: &Value) -> Value {
        let is_head = inner.started.is_some()
            && inner
                .entries
                .first()
                .map(|first| entry_id(first) == entry_id(item))
                .unwrap_or(false);
        if !is_head {
            return json!({"state": "queued", "message": "已提交，等待引擎开始。"});
        }
        let mut map = serde_json::Map::new();
        map.insert("state".into(), json!("running"));
        map.insert("message".into(), json!("正在生成，首次运行需要加载模型。"));
        map.insert(
            "started_at".into(),
            inner.started.map(|s| json!(s)).unwrap_or(Value::Null),
        );
        map.insert("stopping".into(), json!(self.stop.load(Ordering::SeqCst)));
        if let Value::Object(progress) = &inner.progress {
            for (key, value) in progress {
                map.insert(key.clone(), value.clone());
            }
        }
        Value::Object(map)
    }

    pub fn active(&self) -> Vec<(Value, Value)> {
        let inner = self.inner.lock().unwrap();
        inner
            .entries
            .iter()
            .map(|item| (item.clone(), self.status_locked(&inner, item)))
            .collect()
    }

    pub fn update(&self, payload: Value) {
        let mut inner = self.inner.lock().unwrap();
        inner.progress = payload;
    }

    pub fn pause(&self, paused: bool) {
        let mut inner = self.inner.lock().unwrap();
        inner.enabled = !paused;
        self.changed.notify_all();
    }

    pub fn cancel(&self, job: &str) -> std::io::Result<Option<&'static str>> {
        let mut inner = self.inner.lock().unwrap();
        let Some(item) = inner
            .entries
            .iter()
            .find(|item| entry_id(item) == job)
            .cloned()
        else {
            return Ok(None);
        };
        if crate::submit::output_exists(&item) {
            return Ok(None);
        }
        if self
            .status_locked(&inner, &item)
            .get("state")
            .and_then(|v| v.as_str())
            == Some("running")
        {
            self.stop.store(true, Ordering::SeqCst);
            return Ok(Some("stopping"));
        }
        crate::submit::archive_entry(&item, None, None)?;
        let remaining: Vec<Value> = inner
            .entries
            .iter()
            .filter(|entry| entry_id(entry) != job)
            .cloned()
            .collect();
        self.persist_unlocked(&mut inner, remaining)?;
        Ok(Some("cancelled"))
    }

    fn work(&self) {
        loop {
            let started;
            let item;
            {
                let mut inner = self.inner.lock().unwrap();
                while !(inner.enabled && !inner.entries.is_empty()) {
                    inner = self.changed.wait(inner).unwrap();
                }
                item = inner.entries[0].clone();
                started = now_ms();
                inner.started = Some(started);
                inner.progress = json!({});
                self.stop.store(false, Ordering::SeqCst);
            }
            let mut error: Option<String> = None;
            if !crate::submit::output_exists(&item) {
                let stop_ref = &self.stop;
                let cancelled = || stop_ref.load(Ordering::SeqCst);
                let updater = |payload: Value| self.update(payload);
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    crate::submit::execute_entry(&item, &updater, &cancelled)
                }));
                match outcome {
                    Ok(Ok(())) => {}
                    Ok(Err(RenderError::Cancelled)) => {}
                    Ok(Err(RenderError::Msg(message))) => {
                        eprintln!("Job {} failed: {message}", entry_id(&item));
                        error = Some(message);
                    }
                    Err(_) => {
                        eprintln!("Job {} panicked", entry_id(&item));
                        error = Some("internal error".into());
                    }
                }
            }
            let elapsed = (now_ms() - started).max(0);
            loop {
                let result = {
                    let mut inner = self.inner.lock().unwrap();
                    let effective_error = if self.stop.load(Ordering::SeqCst) {
                        None
                    } else {
                        error.clone()
                    };
                    let remaining: Vec<Value> = inner
                        .entries
                        .get(1..)
                        .map(|rest| rest.to_vec())
                        .unwrap_or_default();
                    crate::submit::archive_entry(&item, Some(elapsed), effective_error).and_then(
                        |_| {
                            self.persist_unlocked(&mut inner, remaining)?;
                            inner.started = None;
                            Ok(())
                        },
                    )
                };
                match result {
                    Ok(()) => break,
                    Err(failure) => {
                        eprintln!(
                            "Could not save job {}: {failure}. Retrying.",
                            entry_id(&item)
                        );
                        std::thread::sleep(Duration::from_secs(2));
                    }
                }
            }
        }
    }
}
