"""Contract tests with an isolated loopback provider and no real credentials."""
import json
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from unittest.mock import patch

from director_api import DirectorAPIError, chat_completion


KEY = "test-director-secret"
MESSAGES = [{"role": "user", "content": "请写一场戏"}]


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
        self.wfile.write(body)


class DirectorTransport(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.provider = ThreadingHTTPServer(("127.0.0.1", 0), Provider)
        cls.base = f"http://127.0.0.1:{cls.provider.server_port}/v1"
        cls.addClassCleanup(cls.provider.server_close)
        cls.addClassCleanup(cls.provider.shutdown)
        threading.Thread(target=cls.provider.serve_forever, daemon=True).start()

    def setUp(self):
        self.provider.calls = []
        self.provider.reply = 200, json.dumps({"choices": [{"message": {"content": "剧本"}}]}).encode()

    def test_compatible_endpoint_and_key(self):
        for address in (self.base + "/", self.base + "/chat/completions/"):
            self.assertEqual(chat_completion(address, "studio", KEY, MESSAGES), "剧本")
            self.assertEqual(self.provider.calls[-1], (
                "/v1/chat/completions", "Bearer " + KEY, {"model": "studio", "messages": MESSAGES, "stream": False}))
        chat_completion(self.base[:-3], "studio", "", MESSAGES)
        self.assertEqual(self.provider.calls[-1][:2], ("/chat/completions", None))

    def test_local_host_and_ipv6_allow_keyless_requests(self):
        with patch("director_api.http.client.HTTPConnection") as connect:
            conn = connect.return_value
            response = conn.getresponse.return_value.__enter__.return_value
            response.status, response.read.return_value = self.provider.reply
            for host in ("localhost", "[::1]"):
                chat_completion(f"http://{host}:9000/compat/v1/", "local", "", MESSAGES)
                self.assertEqual(connect.call_args.args, (host.strip("[]"), 9000))
                self.assertEqual(conn.request.call_args.args[1], "/compat/v1/chat/completions")
                self.assertNotIn("Authorization", conn.request.call_args.args[3])

    def test_rejected_config_never_connects(self):
        remote = "https://api.example.invalid/v1"
        with patch("director_api.http.client.HTTPConnection") as plain, \
                patch("director_api.http.client.HTTPSConnection") as tls:
            for address, key in [
                ("http://remote.example", KEY), ("https://name:password@localhost", KEY),
                ("https://[::1]other", KEY), ("https://[::2", KEY), ("http://localhost:99999", KEY),
                (remote + "?token=secret", KEY), (remote + "#fragment", KEY), (remote + "/../v2", KEY),
                ("https://api.example\\path", KEY), ("https://api.example\n", KEY),
                (remote, ""), (remote, KEY + "\r\n"), (remote, None), (None, KEY),
            ]:
                with self.subTest(address=address), self.assertRaises(DirectorAPIError) as err:
                    chat_completion(address, "studio", key, MESSAGES)
                self.assertEqual(err.exception.status, 400)
                self.assertNotIn(KEY, str(err.exception))
            plain.assert_not_called()
            tls.assert_not_called()

    def test_http_failure_and_redirect_do_not_retry_or_echo(self):
        for status in (301, 302, 307, 308, 400, 401, 403, 404, 429, 500, 504):
            self.provider.calls.clear()
            self.provider.reply = status, KEY.encode()
            with self.subTest(status=status), self.assertRaises(DirectorAPIError) as err:
                chat_completion(self.base, "studio", KEY, MESSAGES)
            self.assertEqual(err.exception.status, 504 if status == 504 else 502)
            self.assertNotIn(KEY, str(err.exception))
            self.assertEqual(len(self.provider.calls), 1)

    def test_bad_or_secret_response(self):
        for body in (b"not JSON", b"{}", b'{"choices":[]}', b'{"choices":[{"message":{"content":null}}]}',
                     b'{"choices":[{"finish_reason":"length"}]}',
                     json.dumps({"choices": [{"message": {"content": KEY}}]}).encode()):
            self.provider.reply = 200, body
            with self.assertRaises(DirectorAPIError) as err:
                chat_completion(self.base, "studio", KEY, MESSAGES)
            self.assertNotIn(KEY, str(err.exception))

    def test_size_bound(self):
        with patch("director_api.MAX_RESPONSE_BYTES", 12), self.assertRaisesRegex(DirectorAPIError, "过长"):
            chat_completion(self.base, "studio", "", MESSAGES)

    def test_tls_timeout_and_connection_failure(self):
        for failure, status in ((TimeoutError(KEY), 504), (OSError(KEY), 502)):
            with patch("director_api.http.client.HTTPSConnection", side_effect=failure), \
                    self.assertRaises(DirectorAPIError) as err:
                chat_completion("https://example.invalid/v1", "studio", KEY, MESSAGES)
            self.assertEqual(err.exception.status, status)
            self.assertNotIn(KEY, str(err.exception))
