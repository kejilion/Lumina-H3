//! H3 long takes. Frame counts include the 39-frame locked context.
//! Port of long_shot.py.
use regex::Regex;
use std::sync::LazyLock;

use crate::render::{LONG_WINDOW_FRAMES, LONG_WINDOW_HD_FRAMES, LONG_WINDOW_OVERLAP};

pub fn window_plan(frames: i64, width: i64, height: i64) -> (i64, Vec<i64>) {
    let overlap = LONG_WINDOW_OVERLAP;
    // Keep the window count and VRAM ceiling. A stride must span whole H3 blocks.
    let cap = if width * height <= 864 * 480 {
        LONG_WINDOW_FRAMES
    } else {
        LONG_WINDOW_HD_FRAMES
    };
    let blocks = (frames - overlap) / 17;
    let limit = (cap - overlap) / 17;
    let count = (blocks + limit - 1) / limit;
    let tail = blocks - (count - 1) * limit;
    let stride = if tail * 2 < limit {
        (blocks + count - 1) / count
    } else {
        limit
    };
    let window = stride * 17 + overlap;
    let mut ends: Vec<i64> = (0..count - 1).map(|i| window + i * stride * 17).collect();
    ends.push(frames);
    (window, ends)
}

// Dialogue, quotes, reference tags and decimal timestamps are indivisible.
// (The Python dot-run alternative has a trailing lookahead `(?=\s|$)`; the regex
// crate has no lookahead, so the check is done on the matched token instead.)
static BEAT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?s)<d>.*?</d>|“[^”]*”|"[^"]*"|<[^>]+>|[。！？!?；;]+|[.]+|\n+"#).unwrap()
});

pub fn beats(body: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut start = 0usize;
    for token in BEAT.find_iter(body) {
        let value = token.as_str();
        if value.starts_with(['"', '“', '<']) && !value.starts_with("<d>") {
            continue;
        }
        if value.chars().all(|c| c == '.') {
            // Python lookahead: only a boundary when followed by whitespace or end.
            let ok = match body[token.end()..].chars().next() {
                None => true,
                Some(c) => c.is_whitespace(),
            };
            if !ok {
                continue;
            }
        }
        let end = token.end();
        let part = body[start..end].trim();
        if !part.is_empty() {
            result.push(part.to_string());
        }
        start = end;
    }
    let tail = body[start..].trim();
    if !tail.is_empty() {
        result.push(tail.to_string());
    }
    result
}

static SPEAKER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\(S\d+(?:\s*,\s*S\d+)*\)").unwrap());
static DIALOGUE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<d>(.*?)</d>").unwrap());
static VISUAL_STRIP: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<[^>]+>|\(S[\d,S ]+\)").unwrap());
static BRACKET_STRIP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[[^\]]+\]").unwrap());
static SPOKEN_WORD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\u{4e00}-\u{9fff}]|[a-zA-Z0-9]+").unwrap());

pub fn action_units(body: &str) -> Vec<String> {
    // Keep an introduction such as "(S1) whispers.\n<d>..." with its line.
    let mut parts: Vec<String> = Vec::new();
    for part in beats(body) {
        let merge = !parts.is_empty()
            && part.contains("<d>")
            && !SPEAKER.is_match(&part)
            && SPEAKER.is_match(parts.last().unwrap())
            && !parts.last().unwrap().contains("<d>");
        if merge {
            let last = parts.last_mut().unwrap();
            last.push(' ');
            last.push_str(&part);
        } else {
            parts.push(part);
        }
    }
    parts
}

pub fn beat_weight(part: &str) -> i64 {
    // Long camera descriptions need less screen time per character than spoken lines.
    let no_dialogue = DIALOGUE.replace_all(part, "");
    let visual = VISUAL_STRIP.replace_all(&no_dialogue, "");
    let joined = DIALOGUE
        .captures_iter(part)
        .map(|c| c.get(1).unwrap().as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let speech = BRACKET_STRIP.replace_all(&joined, "");
    // Approximate Mandarin syllables and space-delimited words separately.
    let spoken = SPOKEN_WORD.find_iter(&speech).count() as i64;
    (visual.chars().count() as i64 + 10 * spoken).clamp(1, 160)
}

pub fn action_windows(ends: &[i64]) -> usize {
    // Very short final HD windows finish motion without introducing a fresh line.
    let n = ends.len();
    if n > 1 && ends[n - 1] - ends[n - 2] < 51 {
        n - 1
    } else {
        n
    }
}

pub fn distribute(body: &str, ends: &[i64]) -> Vec<String> {
    let active = action_windows(ends);
    let splitter = Regex::new(r"\n\s*\n").unwrap();
    let paragraphs: Vec<String> = splitter
        .split(body)
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .map(|p| p.to_string())
        .collect();
    let balanced = paragraphs.len() == active
        && paragraphs
            .iter()
            .all(|p| p.matches("<d>").count() == p.matches("</d>").count())
        && !paragraphs.windows(2).any(|pair| {
            let prev = &pair[0];
            let p = &pair[1];
            let prev_after_dialogue = prev.rsplit_once("</d>").map(|(_, tail)| tail).unwrap_or("");
            p.starts_with("<d>") && SPEAKER.is_match(prev_after_dialogue)
        });
    if balanced {
        let mut out = paragraphs;
        out.resize(out.len().max(ends.len()), String::new());
        out.truncate(ends.len());
        return out;
    }
    let parts = action_units(body);
    if parts.is_empty() {
        return Vec::new();
    }
    let mut chunks = vec![String::new(); ends.len()];
    let mut weights: Vec<i64> = Vec::with_capacity(parts.len());
    let mut acc = 0i64;
    for part in &parts {
        acc += beat_weight(part);
        weights.push(acc);
    }
    if parts.len() < active {
        // Spread sparse action in order. Keep the conclusion for the last usable window.
        let denom = (parts.len() - 1).max(1) as f64;
        for (i, part) in parts.iter().enumerate() {
            let index = ((i as f64 * (active as f64 - 1.0)) / denom).round_ties_even() as usize;
            chunks[index] = part.clone();
        }
        return chunks;
    }
    let mut start = 0usize;
    for (i, end) in ends.iter().take(active).enumerate() {
        let target = weights[weights.len() - 1] as f64 * (*end as f64) / (ends[active - 1] as f64);
        let last = parts.len() - (active - i - 1);
        let mut stop = start + 1;
        let mut best = (weights[start] as f64 - target).abs();
        for n in (start + 2)..=last {
            let d = (weights[n - 1] as f64 - target).abs();
            if d < best {
                best = d;
                stop = n;
            }
        }
        chunks[i] = parts[start..stop].join(" ");
        start = stop;
    }
    chunks
}

static FIELD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?im)^(?:detailed_description|integrated_multimodal_description)\s*:\s*").unwrap()
});
static SOUND_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?im)^overall_soundscape\s*:").unwrap());
static MULTICAM_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[Shot (?:[2-9]|\d{2,})\]").unwrap());
static SUMMARY_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?im)^summary:\s*\[[^\]]+\]").unwrap());
static RETENTION_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?im)^retention_analysis:").unwrap());

const CONTINUATION_REPL: &str = " Continue the ongoing action in one uninterrupted take.\n\n";

fn strip_summary_continuation(head: &str) -> String {
    let mut out = String::new();
    let mut rest = head;
    loop {
        let Some(m) = SUMMARY_RE.find(rest) else {
            out.push_str(rest);
            break;
        };
        let after = &rest[m.end()..];
        let Some(r) = RETENTION_RE.find(after) else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..m.end()]);
        out.push_str(CONTINUATION_REPL);
        rest = &after[r.start()..];
    }
    out
}

pub fn progressive_prompt(prompt: &str, ends: &[i64]) -> String {
    if ends.len() == 1 || prompt.contains("||") {
        return prompt.to_string();
    }
    let mut head = String::new();
    let mut body = prompt.to_string();
    let mut tail = String::new();
    if let Some(field) = FIELD_RE.find(&body) {
        head = body[..field.end()].to_string();
        body = body[field.end()..].to_string();
    }
    if let Some(sound) = SOUND_RE.find(&body) {
        tail = format!("\n\n{}", &body[sound.start()..]);
        body = body[..sound.start()].to_string();
    }
    if let Some(shot) = body.find("[Shot 1]")
        && !body[..shot].contains("<d>")
    {
        head.push_str(&body[..shot + "[Shot 1]".len()]);
        head.push(' ');
        body = body[shot + "[Shot 1]".len()..].to_string();
    }
    // A complete story in the summary can make later windows play the opening again.
    let continuation = strip_summary_continuation(&head);
    // Keep any already-timed multicamera script intact. Its timestamps are absolute.
    if MULTICAM_RE.is_match(&body) {
        return prompt.to_string();
    }
    let chunks = distribute(&body, ends);
    if chunks.is_empty() {
        return prompt.to_string();
    }
    let mut result = Vec::new();
    for (i, chunk) in chunks.iter().enumerate() {
        let mut lead = String::new();
        if i > 0 {
            lead.push_str(
                "Continue from the current pose and camera movement. Preserve faces, clothing, \
                 occupied hands, object positions and direction of travel. ",
            );
            if body.contains("<d>") {
                lead.push_str("Keep each speaker’s established voice, distance and level over continuous room tone. ");
            }
        }
        let action = if chunk.is_empty() {
            "Follow through on the ongoing movement as the framing evolves naturally."
        } else {
            chunk.as_str()
        };
        let prefix = if i > 0 { &continuation } else { &head };
        result.push(format!("{prefix}{lead}{action}{tail}"));
    }
    result.join(" || ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supported_durations_use_complete_blocks() {
        for seconds in 2..=120 {
            let needed = seconds * crate::config::OUTPUT_FPS;
            let frames = crate::config::h3_frame_counts()
                .into_iter()
                .find(|n| *n >= needed)
                .unwrap();
            assert!((0..17).contains(&(frames - needed)));
            assert_eq!(frames > crate::config::SHORT_MAX_FRAMES, seconds > 15);
            if seconds <= 15 {
                continue;
            }
            for (width, height, limit) in [(800, 448, 328), (1344, 768, 141)] {
                let (window, ends) = window_plan(frames, width, height);
                assert!(window <= limit);
                assert_eq!((window - 39) % 17, 0);
                assert_eq!(ends.last(), Some(&frames));
                assert_eq!(
                    progressive_prompt("One shot. The door opens.", &ends)
                        .split(" || ")
                        .count(),
                    ends.len()
                );
            }
        }
    }

    #[test]
    fn window_plan_matches_python_reference() {
        assert_eq!(window_plan(362, 800, 448), (209, vec![209, 362]));
        assert_eq!(
            window_plan(560, 1344, 768),
            (141, vec![141, 243, 345, 447, 560])
        );
        assert_eq!(
            window_plan(2880, 864, 480),
            (
                328,
                vec![328, 617, 906, 1195, 1484, 1773, 2062, 2351, 2640, 2880]
            )
        );
        let (window, ends) = window_plan(2895, 1344, 768);
        assert_eq!(window, 141);
        assert_eq!(ends.len(), 28);
        assert_eq!(*ends.last().unwrap(), 2895);
    }

    #[test]
    fn beats_units_and_weights_match_python_reference() {
        let body = "她停下手。(S1) 轻声说：<d>[Chinese] 进来吧。</d>\n\nThe door opens slowly. Wait...\n\n她转身离开。";
        let expected = vec![
            "她停下手。",
            "(S1) 轻声说：<d>[Chinese] 进来吧。</d>",
            "The door opens slowly.",
            "Wait...",
            "她转身离开。",
        ];
        assert_eq!(beats(body), expected);
        let units = action_units(body);
        assert_eq!(units, expected);
        let weights: Vec<i64> = units.iter().map(|p| beat_weight(p)).collect();
        assert_eq!(weights, vec![5, 35, 22, 7, 6]);
        assert_eq!(beat_weight("她停下手。"), 5);
        assert_eq!(beat_weight("Hello world, 你好！[Chinese]"), 25);
        assert_eq!(beat_weight(""), 1);
        assert_eq!(
            beats("A. B.. C... \n\n(S1) says \"hi. there\" <Picture 1> done."),
            vec![
                "A.",
                "B..",
                "C...",
                "(S1) says \"hi. there\" <Picture 1> done."
            ]
        );
    }

    #[test]
    fn distribute_matches_python_reference() {
        let body = "她停下手。(S1) 轻声说：<d>[Chinese] 进来吧。</d>\n\nThe door opens slowly. Wait...\n\n她转身离开。";
        assert_eq!(
            distribute(body, &[141, 300, 420, 560]),
            vec![
                "她停下手。",
                "(S1) 轻声说：<d>[Chinese] 进来吧。</d>",
                "The door opens slowly.",
                "Wait... 她转身离开。"
            ]
        );
        assert_eq!(action_windows(&[141, 170]), 1);
        assert_eq!(action_windows(&[328, 362]), 1);
        assert_eq!(action_windows(&[328, 380]), 2);
        assert_eq!(action_windows(&[141]), 1);
    }

    #[test]
    fn progressive_prompt_matches_python_reference() {
        let prompt = "integrated_multimodal_description:\n[Shot 1] A shop at night. She stacks a chair. A knock. She opens the door.\n\noverall_soundscape:\nRain outside.";
        assert_eq!(
            progressive_prompt(prompt, &[328, 362]),
            "integrated_multimodal_description:\n[Shot 1] A shop at night. She stacks a chair. A knock. She opens the door.\n\noverall_soundscape:\nRain outside. || integrated_multimodal_description:\n[Shot 1] Continue from the current pose and camera movement. Preserve faces, clothing, occupied hands, object positions and direction of travel. Follow through on the ongoing movement as the framing evolves naturally.\n\noverall_soundscape:\nRain outside."
        );
        assert_eq!(progressive_prompt(prompt, &[328]), prompt);
        let p3 = "summary: [A woman closes up shop]\n\nretention_analysis:\nkeep\n\nintegrated_multimodal_description:\n[Shot 1] She stops. She goes.\n\noverall_soundscape:\nRain";
        assert_eq!(
            progressive_prompt(p3, &[141, 300]),
            "summary: [A woman closes up shop]\n\nretention_analysis:\nkeep\n\nintegrated_multimodal_description:\n[Shot 1] She stops.\n\noverall_soundscape:\nRain || summary: [A woman closes up shop] Continue the ongoing action in one uninterrupted take.\n\nretention_analysis:\nkeep\n\nintegrated_multimodal_description:\n[Shot 1] Continue from the current pose and camera movement. Preserve faces, clothing, occupied hands, object positions and direction of travel. She goes.\n\noverall_soundscape:\nRain"
        );
        let p4 = "[Shot 1] One. [Shot 2] Two.\nMore text here for part two";
        assert_eq!(progressive_prompt(p4, &[141, 300]), p4);
    }
}
