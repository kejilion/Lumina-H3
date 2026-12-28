//! Exercise the director with a local, instrumented Chat Completions provider.
use crate::common::{Server, TempDir};
use serde_json::{Value, json};
use std::{thread, time::Duration};
use tiny_http::{Header, Response};

const TEST_KEY: &str = "test-key-only";
const DIRECTOR: &str = "/api/director";
const DESC: &str = "A shop at night. [Shot 1] She stacks a chair.\n\nA knock. She (S1) says <d>[Chinese] 进来吧。</d>\n\nShe pulls out the chair.";

fn shot() -> Value {
    json!({"seconds":30,"action":"店主收店后听见敲门声。","camera":"中景跟拍","sound":"门响，店主招呼来客。",
    "integrated_multimodal_description":DESC, "overall_soundscape":"Rain outside.","non_diegetic_music":"N/A"})
}
fn reply(shots: Vec<Value>) -> Value {
    json!({"title":"留灯","script":"店主收店，又给来客留了座。","continuity":"灯亮着。","review":"检查椅子的位置。","shots":shots})
}

struct Director {
    app: Server,
    _root: TempDir,
    provider: tiny_http::Server,
    base: String,
    response: (u16, String),
    call: Value,
}

impl Director {
    fn new() -> Self {
        let root = TempDir::new("Director ");
        let provider = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}/v1", provider.server_addr());
        let mut test = Self {
            app: Server::new(&root, &[]),
            _root: root,
            provider,
            base,
            response: (200, String::new()),
            call: Value::Null,
        };
        test.respond(reply(vec![shot()]));
        test
    }

    fn respond(&mut self, content: impl ToString) {
        self.response = (
            200,
            json!({"choices":[{"message":{"content":content.to_string()}}]}).to_string(),
        );
    }

    fn plan(&mut self, expected: u16, changes: Value) -> Value {
        let mut input = json!({"base_url":self.base,"model":"test-model","api_key":TEST_KEY,
            "brief":"店主留下一盏灯。","seconds":30,"one_take":true,"aspect":"16:9","audio":true});
        input
            .as_object_mut()
            .unwrap()
            .extend(changes.as_object().unwrap().clone());
        let mut calls = Vec::new();
        let (status, body) = thread::scope(|scope| {
            let pending = scope.spawn(|| self.app.post(DIRECTOR, input));
            while !pending.is_finished() {
                let Some(mut request) = self
                    .provider
                    .recv_timeout(Duration::from_millis(10))
                    .unwrap()
                else {
                    continue;
                };
                let auth = request
                    .headers()
                    .iter()
                    .find(|h| h.field.equiv("Authorization"))
                    .map(|h| h.value.as_str().to_string());
                let data: Value = serde_json::from_reader(request.as_reader()).unwrap();
                calls.push(json!({"path":request.url(),"auth":auth,"body":data}));
                let (code, raw) = &self.response;
                let mut response = Response::from_data(raw.as_bytes()).with_status_code(*code);
                if (300..400).contains(code) {
                    response.add_header(Header::from_bytes("Location", "/other").unwrap());
                }
                // Curl can close the connection early on oversized responses.
                let _ = request.respond(response);
            }
            pending.join().unwrap()
        });
        assert_eq!(status, expected, "{body}");
        assert!(!body.to_string().contains(TEST_KEY));
        assert_eq!(
            calls.len(),
            usize::from(expected != 400),
            "Invalid input cannot reach the provider, valid calls must not follow redirects"
        );
        self.call = calls.pop().unwrap_or_default();
        body
    }
}

#[test]
fn local_endpoint_without_engine() {
    let mut d = Director::new();
    let origin = d.app.url.as_str();
    let json_mime = "application/json";
    let big = " ".repeat(131073);
    for (expected, body, mime, base) in [
        (403, "{}", json_mime, None),
        (403, "{}", json_mime, Some("https://example.invalid")),
        (415, "{}", "text/plain", Some(origin)),
        (400, "{", json_mime, Some(origin)),
        (413, "", json_mime, Some(origin)),
        (413, big.as_str(), json_mime, Some(origin)),
    ] {
        let mut headers = vec![("Content-Type", mime)];
        if let Some(base) = base {
            headers.push(("Origin", base));
        }
        assert_eq!(
            d.app.raw(DIRECTOR, Some(body.as_bytes()), &headers).0,
            expected
        );
    }
    assert!(d.provider.try_recv().unwrap().is_none());
    let result = d.plan(200, json!({}));
    assert_eq!(result["actual_seconds"], 30);
    assert_eq!(d.call["path"], "/v1/chat/completions");
    assert_eq!(d.call["auth"], format!("Bearer {TEST_KEY}"));
    let body = &d.call["body"];
    assert_eq!(body["model"], "test-model");
    assert_eq!(body["stream"], false);
    let messages = &body["messages"];
    assert!(!messages.to_string().contains(TEST_KEY));
    assert!(
        messages[0]["content"]
            .as_str()
            .unwrap()
            .contains("你是短片导演")
    );
    let settings: Value = serde_json::from_str(messages[1]["content"].as_str().unwrap()).unwrap();
    assert_eq!(settings["动作正文建议段数"], 3);
    let shots = result["shots"].as_array().unwrap();
    assert_eq!(shots.len(), 1);
    assert_eq!(shots[0]["paragraphs"], 3);
    assert_eq!(
        shots[0]["prompt"],
        format!(
            "integrated_multimodal_description:\n{DESC}\n\noverall_soundscape:\nRain outside.\n\nnon_diegetic_music:\nN/A"
        )
    );
    d.plan(
        200,
        json!({"base_url":format!("{}/chat/completions/",d.base),"api_key":""}),
    );
    assert_eq!(d.call["path"], "/v1/chat/completions");
    assert!(d.call["auth"].is_null());
}

#[test]
fn reject_before_provider_call() {
    let mut d = Director::new();
    for change in [
        json!({"brief":"  "}),
        json!({"brief":"字".repeat(12001)}),
        json!({"seconds":true}),
        json!({"seconds":1}),
        json!({"seconds":121}),
        json!({"one_take":false,"seconds":601}),
        json!({"audio":0}),
        json!({"aspect":"4:3"}),
        json!({"model":""}),
        json!({"api_key":"bad\nkey"}),
        json!({"base_url":"http://remote.example"}),
    ] {
        d.plan(400, change);
    }
}

#[test]
fn http_failure_and_secret_handling() {
    let mut d = Director::new();
    for status in [301, 302, 307, 308, 400, 401, 402, 403, 404, 429, 500, 504] {
        d.response = (status, TEST_KEY.into());
        d.plan(if status == 504 { 504 } else { 502 }, json!({}));
    }
    for bad in [
        "bad".to_owned(),
        "{}".into(),
        r#"{"choices":[]}"#.into(),
        r#"{"choices":[{"finish_reason":"length"}]}"#.into(),
        "x".repeat(2_100_000),
    ] {
        d.response = (200, bad);
        d.plan(502, json!({}));
    }
    let mut leaked = shot();
    leaked["action"] = json!(TEST_KEY);
    d.respond(reply(vec![leaked]));
    d.plan(502, json!({}));
}

#[test]
fn silent_shots() {
    let mut d = Director::new();
    let mut silent = shot();
    silent["seconds"] = json!(15);
    silent["integrated_multimodal_description"] = json!("She turns.");
    silent["non_diegetic_music"] = json!("Piano.");
    d.respond(reply(vec![silent.clone(), silent]));
    let plan = d.plan(200, json!({"one_take":false,"audio":false}));
    let shots = plan["shots"].as_array().unwrap();
    assert_eq!(shots.len(), 2);
    for shot in shots {
        assert_eq!(shot["paragraphs"], 1);
        assert_eq!(shot["sound"], "静音");
        let prompt = shot["prompt"].as_str().unwrap();
        assert!(prompt.contains("[Shot 1] She turns."));
        assert!(prompt.ends_with("overall_soundscape:\nN/A\n\nnon_diegetic_music:\nN/A"));
    }
    d.respond(reply(vec![shot()]));
    d.plan(502, json!({"audio":false}));
}

#[test]
fn fenced_plan_preserves_real_duration_and_omits_unused_fields() {
    let mut d = Director::new();
    let mut result = reply(vec![shot()]);
    result["debug"] = json!("do not return");
    d.respond(format!("```json\n{result}\n```"));
    let plan = d.plan(200, json!({"one_take":false,"seconds":40}));
    assert_eq!(plan["actual_seconds"], 30);
    assert_eq!(plan["seconds"], 40);
    assert!(plan.get("debug").is_none());
}

#[test]
fn reject_malformed_or_unusable_output() {
    let mut d = Director::new();
    let mut long = shot();
    long["seconds"] = json!(121);
    for invalid in [
        "not JSON".to_string(),
        reply(vec![]).to_string(),
        reply(vec![shot(), shot()]).to_string(),
        reply(vec![long]).to_string(),
    ] {
        d.respond(invalid);
        d.plan(502, json!({}));
    }
    for text in ["<Picture 1>", "A || B", "[Shot 2] Cut.", "<d>unfinished"] {
        let mut invalid = shot();
        invalid["integrated_multimodal_description"] = json!(text);
        d.respond(reply(vec![invalid]));
        d.plan(502, json!({}));
    }
}
