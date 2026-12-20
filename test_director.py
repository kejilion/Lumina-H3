"""Offline checks for planning, without a model provider or a render worker."""
import http.client
import json
import threading
import unittest
from unittest.mock import Mock, patch

import director
import server


REQUEST = dict(base_url="https://example.invalid/v1", model="test-model", api_key="test-key-only",
               brief="店主留下一盏灯。", seconds=30, one_take=True, aspect="16:9", audio=True)
SHOT = dict(seconds=30, action="店主收店后听见敲门声。", camera="中景跟拍", sound="门响，店主招呼来客。",
            integrated_multimodal_description="A shop at night. [Shot 1] She stacks a chair.\n\n"
            "A knock. She (S1) says <d>[Chinese] 进来吧。</d>\n\nShe pulls out the chair.",
            overall_soundscape="Rain outside.", non_diegetic_music="N/A")


def reply(*shots):
    return json.dumps(dict(title="留灯", script="店主收店，又给来客留了座。",
                           continuity="灯亮着。", review="检查椅子的位置。", shots=shots))


class DirectorPlanning(unittest.TestCase):
    def setUp(self):
        self.chat = self.enterContext(patch.object(director, "chat_completion", return_value=reply(SHOT)))

    def plan(self, **changes):
        return director.create_plan({**REQUEST, **changes}, server.LONG_PARAGRAPHS["draft"])

    def test_local_endpoint_without_engine(self):
        httpd = self.enterContext(server.AppHTTPServer(("127.0.0.1", 0), server.LocalHandler))
        host = f"127.0.0.1:{httpd.server_port}"
        queue = Mock()
        self.enterContext(patch.multiple(server, HOSTS={host}, JOBS=queue, tela_status=lambda: {}))
        worker = threading.Thread(target=httpd.serve_forever, args=(0.05,), daemon=True)
        worker.start()
        self.addCleanup(worker.join, 2)
        self.addCleanup(httpd.shutdown)

        def post(status, origin=f"http://{host}", body=json.dumps(REQUEST), mime="application/json"):
            headers = {"Content-Type": mime}
            if origin:
                headers["Origin"] = origin
            conn = http.client.HTTPConnection(host, timeout=3)
            try:
                conn.request("POST", "/api/director", body, headers)
                response = conn.getresponse()
                data = response.read()
                self.assertEqual(response.status, status)
                self.assertNotIn(REQUEST["api_key"].encode(), data)
                return json.loads(data)
            finally:
                conn.close()

        post(403, origin=None)
        post(403, origin="https://example.invalid")
        post(415, mime="text/plain")
        post(400, body="{")
        post(413, body="")
        self.chat.assert_not_called()
        self.chat.side_effect = [director.DirectorAPIError("模型超时", 504), reply(SHOT)]
        self.assertEqual(post(504)["message"], "模型超时")
        result = post(200)
        queue.submit.assert_not_called()
        self.assertEqual(result["actual_seconds"], 30)
        base, model, key, messages = self.chat.call_args.args
        self.assertEqual((base, model, key), (REQUEST["base_url"], REQUEST["model"], REQUEST["api_key"]))
        self.assertNotIn(key, json.dumps(messages))
        self.assertIn(director.DIRECTOR_RULES, messages[0]["content"])
        self.assertEqual(json.loads(messages[1]["content"])["动作正文建议段数"], 3)
        shot, = result["shots"]
        self.assertEqual(shot["paragraphs"], 3)
        self.assertEqual(shot["prompt"], "integrated_multimodal_description:\n"
                         + SHOT["integrated_multimodal_description"]
                         + "\n\noverall_soundscape:\nRain outside.\n\nnon_diegetic_music:\nN/A")

    def test_reject_invalid_request_before_provider_call(self):
        for change in (dict(brief="  "), dict(brief="字" * 12001), dict(seconds=True), dict(seconds=1),
                       dict(seconds=121), dict(one_take=False, seconds=601), dict(audio=0), dict(aspect="4:3")):
            with self.subTest(field=list(change)), self.assertRaises(director.DirectorAPIError) as err:
                self.plan(**change)
            self.assertEqual(err.exception.status, 400)
        self.chat.assert_not_called()

    def test_silent_shots(self):
        silent = dict(SHOT, seconds=15, integrated_multimodal_description="She turns.", non_diegetic_music="Piano.")
        self.chat.return_value = reply(silent, silent)
        plan = self.plan(one_take=False, audio=False)
        self.assertEqual(len(plan["shots"]), 2)
        for shot in plan["shots"]:
            self.assertEqual((shot["paragraphs"], shot["sound"]), (1, "静音"))
            self.assertIn("[Shot 1] She turns.", shot["prompt"])
            self.assertTrue(shot["prompt"].endswith("overall_soundscape:\nN/A\n\nnon_diegetic_music:\nN/A"))
        self.chat.return_value = reply(SHOT)
        with self.assertRaises(director.DirectorAPIError):
            self.plan(audio=False)

    def test_fenced_plan_preserves_real_duration_and_omits_unused_fields(self):
        result = json.loads(reply(SHOT))
        result["debug"] = "do not return"
        fence = '```'
        self.chat.return_value = fence + "json\n" + json.dumps(result) + "\n" + fence
        plan = self.plan(one_take=False, seconds=40)
        self.assertEqual((plan["actual_seconds"], plan["seconds"]), (30, 40))
        self.assertNotIn("debug", plan)

    def test_reject_malformed_or_unusable_output(self):
        invalid = ["not JSON", reply(), reply(SHOT, SHOT), reply(dict(SHOT, seconds=121))]
        for text in ("<Picture 1>", "A || B", "[Shot 2] Cut.", "<d>unfinished"):
            invalid.append(reply(dict(SHOT, integrated_multimodal_description=text)))
        for index, response in enumerate(invalid):
            self.chat.return_value = response
            with self.subTest(case=index), self.assertRaises(director.DirectorAPIError):
                self.plan()
