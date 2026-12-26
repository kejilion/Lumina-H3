"""Offline checks for planning, without a model provider or a render worker."""
import tempfile
from pathlib import Path
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import threading
import unittest

from qa_server import running


REQUEST = dict(base_url="https://example.invalid/v1", model="test-model", api_key="test-key-only",
               brief="店主留下一盏灯。", seconds=30, one_take=True, aspect="16:9", audio=True)
SHOT = dict(seconds=30, action="店主收店后听见敲门声。", camera="中景跟拍", sound="门响，店主招呼来客。",
            integrated_multimodal_description="A shop at night. [Shot 1] She stacks a chair.\n\n"
            "A knock. She (S1) says <d>[Chinese] 进来吧。</d>\n\nShe pulls out the chair.",
            overall_soundscape="Rain outside.", non_diegetic_music="N/A")


def reply(*shots):
    return json.dumps(dict(title="留灯", script="店主收店，又给来客留了座。",
                           continuity="灯亮着。", review="检查椅子的位置。", shots=shots))


class Provider(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.calls.append((self.path, self.headers.get("Authorization"), request))
        status, body = self.server.reply
        self.send_response(status)
        if 300 <= status < 400:
            self.send_header("Location", "/other")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        try:
            self.wfile.write(body)
        except ConnectionError:
            pass


class DirectorPlanning(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        root = Path(cls.enterClassContext(tempfile.TemporaryDirectory(prefix="Director ")))
        cls.client = cls.enterClassContext(running(root))
        cls.provider = ThreadingHTTPServer(("127.0.0.1", 0), Provider)
        cls.addClassCleanup(cls.provider.server_close)
        cls.addClassCleanup(cls.provider.shutdown)
        threading.Thread(target=cls.provider.serve_forever, daemon=True).start()
        cls.base = f"http://127.0.0.1:{cls.provider.server_port}/v1"

    def setUp(self):
        self.provider.calls = []
        self.respond(reply(SHOT))

    def respond(self, content):
        self.provider.reply = 200, json.dumps({"choices": [{"message": {"content": content}}]}).encode()

    def plan(self, expect=200, **changes):
        status, data = self.client.request("/api/director", {**REQUEST, "base_url": self.base, **changes})
        self.assertEqual(status, expect, data)
        self.assertNotIn(REQUEST["api_key"], json.dumps(data))
        return data

    def test_local_endpoint_without_engine(self):
        origin = self.client.url
        for expected, body, mime, base in [
            (403, {}, "application/json", None),
            (403, {}, "application/json", "https://example.invalid"),
            (415, {}, "text/plain", origin),
            (400, b"{", "application/json", origin),
            (413, b"", "application/json", origin),
            (413, b" " * 131073, "application/json", origin),
        ]:
            headers = {"Content-Type": mime}
            if base:
                headers["Origin"] = base
            self.assertEqual(self.client.request("/api/director", body, headers)[0], expected)
        self.assertFalse(self.provider.calls)
        result = self.plan()
        self.assertEqual(result["actual_seconds"], 30)
        path, auth, body = self.provider.calls[0]
        self.assertEqual((path, auth, body["model"]), ("/v1/chat/completions", "Bearer test-key-only", "test-model"))
        self.assertFalse(body["stream"])
        messages = body["messages"]
        self.assertNotIn(REQUEST["api_key"], json.dumps(messages))
        self.assertIn("你是短片导演", messages[0]["content"])
        self.assertEqual(json.loads(messages[1]["content"])["动作正文建议段数"], 3)
        shot, = result["shots"]
        self.assertEqual(shot["paragraphs"], 3)
        self.assertEqual(shot["prompt"], "integrated_multimodal_description:\n"
                         + SHOT["integrated_multimodal_description"]
                         + "\n\noverall_soundscape:\nRain outside.\n\nnon_diegetic_music:\nN/A")
        self.plan(base_url=self.base + "/chat/completions/", api_key="")
        self.assertEqual(self.provider.calls[-1][:2], ("/v1/chat/completions", None))

    def test_reject_before_provider_call(self):
        for change in (dict(brief="  "), dict(brief="字"*12001), dict(seconds=True), dict(seconds=1),
                       dict(seconds=121), dict(one_take=False, seconds=601), dict(audio=0), dict(aspect="4:3"),
                       dict(model=""), dict(api_key="bad\nkey"), dict(base_url="http://remote.example")):
            with self.subTest(field=list(change)):
                self.plan(400, **change)
        self.assertFalse(self.provider.calls)

    def test_http_failure_and_secret_handling(self):
        for status in (301, 302, 307, 308, 400, 401, 402, 403, 404, 429, 500, 504):
            self.provider.calls.clear()
            self.provider.reply = status, REQUEST["api_key"].encode()
            self.plan(504 if status == 504 else 502)
            self.assertEqual(len(self.provider.calls), 1)
        for bad in [b"bad", b"{}", b'{"choices":[]}', b'{"choices":[{"finish_reason":"length"}]}', b"x"*2100000]:
            self.provider.reply = 200, bad
            self.plan(502)
        self.respond(reply(dict(SHOT, action=REQUEST["api_key"])))
        self.plan(502)

    def test_silent_shots(self):
        silent = dict(SHOT, seconds=15, integrated_multimodal_description="She turns.", non_diegetic_music="Piano.")
        self.respond(reply(silent, silent))
        plan = self.plan(one_take=False, audio=False)
        self.assertEqual(len(plan["shots"]), 2)
        for shot in plan["shots"]:
            self.assertEqual((shot["paragraphs"], shot["sound"]), (1, "静音"))
            self.assertIn("[Shot 1] She turns.", shot["prompt"])
            self.assertTrue(shot["prompt"].endswith("overall_soundscape:\nN/A\n\nnon_diegetic_music:\nN/A"))
        self.respond(reply(SHOT))
        self.plan(502, audio=False)

    def test_fenced_plan_preserves_real_duration_and_omits_unused_fields(self):
        result = json.loads(reply(SHOT))
        result["debug"] = "do not return"
        fence = '```'
        self.respond(fence + "json\n" + json.dumps(result) + "\n" + fence)
        plan = self.plan(one_take=False, seconds=40)
        self.assertEqual((plan["actual_seconds"], plan["seconds"]), (30, 40))
        self.assertNotIn("debug", plan)

    def test_reject_malformed_or_unusable_output(self):
        invalid = ["not JSON", reply(), reply(SHOT, SHOT), reply(dict(SHOT, seconds=121))]
        for text in ("<Picture 1>", "A || B", "[Shot 2] Cut.", "<d>unfinished"):
            invalid.append(reply(dict(SHOT, integrated_multimodal_description=text)))
        for index, response in enumerate(invalid):
            self.respond(response)
            with self.subTest(case=index):
                self.plan(502)
