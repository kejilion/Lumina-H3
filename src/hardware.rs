//! Per-process GPU budgets and local hardware information.
use crate::media::CREATE_NO_WINDOW;
use regex::Regex;
use serde_json::{Value, json};
use std::os::windows::{ffi::OsStrExt, process::CommandExt};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

struct Card {
    name: String,
    driver: String,
    mib: u64,
}

pub struct Profile {
    card: Option<Card>,
    source: &'static str,
    pub render: String,
    pub upscale: String,
}

fn smallest_card(output: &str) -> Option<Card> {
    output
        .lines()
        .filter_map(|line| {
            let mut fields = line.rsplitn(3, ',').map(str::trim);
            let mib = fields.next()?.parse().ok()?;
            let driver = fields.next()?.to_owned();
            let name = fields.next()?.to_owned();
            (mib > 0 && !name.is_empty()).then_some(Card { name, driver, mib })
        })
        .min_by_key(|card| card.mib)
}

fn detect() -> Option<Card> {
    let mut child = Command::new("nvidia-smi.exe")
        .args([
            "--query-gpu=name,driver_version,memory.total",
            "--format=csv,noheader,nounits",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .ok()?;
    let until = Instant::now() + Duration::from_secs(2);
    while child.try_wait().ok()?.is_none() {
        if Instant::now() >= until {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    let output = child.wait_with_output().ok()?;
    if !output.status.success() {
        return None;
    }
    smallest_card(&String::from_utf8_lossy(&output.stdout))
}

fn budgets(mib: Option<u64>) -> (String, String) {
    let Some(mib) = mib else {
        return ("5gb".into(), "3gb".into());
    };
    let gib = (mib + 256) / 1024;
    if gib < 6 {
        return ("auto".into(), "auto".into());
    }
    let render = gib - if gib <= 8 { 3 } else { 4 };
    (format!("{render}gb"), format!("{}gb", (render - 2).max(3)))
}

pub fn profile() -> &'static Profile {
    static PROFILE: OnceLock<Profile> = OnceLock::new();
    PROFILE.get_or_init(|| {
        let card = detect();
        let (mut render, upscale) = budgets(card.as_ref().map(|c| c.mib));
        let mut source = if card.is_some() {
            "detected"
        } else {
            "fallback"
        };
        if let Ok(s) = std::env::var("LUMINA_VRAM_BUDGET") {
            assert!(
                Regex::new(r"(?i)^(auto|[1-9][0-9]*[gm]i?b)$")
                    .unwrap()
                    .is_match(&s),
                "LUMINA_VRAM_BUDGET must be auto or a positive size such as 5gb."
            );
            render = s.to_ascii_lowercase().replace("ib", "b");
            source = "manual";
        }
        Profile {
            card,
            source,
            render,
            upscale,
        }
    })
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetPhysicallyInstalledSystemMemory(kib: *mut u64) -> i32;
    fn GetDiskFreeSpaceExW(
        dir: *const u16,
        free: *mut u64,
        total: *mut u64,
        actual: *mut u64,
    ) -> i32;
}

pub fn info(root: &Path) -> Value {
    let p = profile();
    let card = p.card.as_ref();
    let path: Vec<u16> = root.as_os_str().encode_wide().chain([0]).collect();
    let (mut kib, mut bytes) = (0, 0);
    let null = std::ptr::null_mut();
    // SAFETY: the path is NUL-terminated and the output counters live through both calls.
    let ram = unsafe { GetPhysicallyInstalledSystemMemory(&mut kib) };
    let disk = unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &mut bytes, null, null) };
    json!({
        "gpu_name": card.map(|c| &c.name), "driver_version": card.map(|c| &c.driver),
        "vram_total_mib": card.map(|c| c.mib), "vram_budget":p.render,
        "upscale_vram_budget":p.upscale, "budget_source":p.source,
        "ram_total_mib":(ram != 0).then_some(kib/1024),
        "disk_free_mib":(disk != 0).then_some(bytes/1024/1024)
    })
}

#[test]
fn gpu_budgets() {
    let card = smallest_card("RTX 4090, 600, 24564\nRTX 4060, 600, 8188").unwrap();
    assert_eq!(card.name, "RTX 4060");
    for (mib, render, upscale) in [
        (Some(card.mib), "5gb", "3gb"),
        (Some(24564), "20gb", "18gb"),
        (Some(32640), "28gb", "26gb"),
        (Some(4096), "auto", "auto"),
        (None, "5gb", "3gb"),
    ] {
        assert_eq!(budgets(mib), (render.to_string(), upscale.to_string()));
    }
}
