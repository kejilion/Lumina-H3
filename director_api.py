"""Single-request Chat Completions transport for the local director."""
from contextlib import closing
import http.client
import json
import re
from urllib.parse import urlsplit

TIMEOUT_SECONDS = 150
MAX_RESPONSE_BYTES = 2 * 1024 * 1024


class DirectorAPIError(Exception):
    def __init__(self, message, status=502):
        super().__init__(message)
        self.status = status


def _endpoint(base_url, api_key):
    if not isinstance(base_url, str) or len(base_url) > 2048 or not re.fullmatch(
            r"(?i)https?://(?:[a-z0-9][a-z0-9.-]*|\[[a-f0-9:]+\])(?::[0-9]{1,5})?(?:/[\w.~/-]*)?",
            base_url, re.ASCII):
        raise DirectorAPIError("请填写有效的 API 地址，不含账号、密码、查询参数或片段。", 400)
    try:
        url = urlsplit(base_url)
        if url.port == 0 or any(part in (".", "..") for part in url.path.split("/")):
            raise ValueError
    except ValueError:
        raise DirectorAPIError("请检查 API 地址和端口。", 400) from None
    local = url.hostname in ("localhost", "127.0.0.1", "::1")
    if not local and url.scheme != "https":
        raise DirectorAPIError("远程 API 必须使用 HTTPS。", 400)
    if not isinstance(api_key, str) or not re.fullmatch(r"[!-~]{0,4096}", api_key) or (not local and not api_key):
        raise DirectorAPIError("请检查 API Key。仅本机服务可以留空。", 400)
    path = url.path.rstrip("/")
    if not path.endswith("/chat/completions"):
        path += "/chat/completions"
    return url, path


def _check_status(status):
    if 200 <= status < 300:
        return
    if 300 <= status < 400:
        raise DirectorAPIError("API 地址返回重定向，已停止请求。请填写最终接口地址。")
    if status in (408, 504):
        raise DirectorAPIError("大模型服务超时，请缩短内容后重试。", 504)
    hints = {
        400: "请检查模型名及输入长度。",
        401: "请检查 API Key。",
        402: "请检查账户余额。",
        403: "请检查模型访问权限。",
        404: "请检查 API 地址和模型名。",
        429: "请检查额度或稍后重试。",
    }
    raise DirectorAPIError(f"大模型服务返回 HTTP {status}。{hints.get(status, '请检查服务状态。')}")


def chat_completion(base_url: str, model: str, api_key: str, messages: list[dict]) -> str:
    url, path = _endpoint(base_url, api_key)
    if not isinstance(model, str) or not model.strip() or len(model) > 256 or not model.isprintable():
        raise DirectorAPIError("请填写有效的模型名。", 400)
    headers = {"Content-Type": "application/json", "Accept": "application/json"}
    if api_key:
        headers["Authorization"] = f"Bearer {api_key}"
    try:
        body = json.dumps({"model": model.strip(), "messages": messages, "stream": False},
                          ensure_ascii=False, allow_nan=False).encode("utf-8")
    except (ValueError, TypeError, RecursionError):
        raise DirectorAPIError("导演输入格式无效。", 400) from None

    # A single direct request keeps the credentials on the chosen origin and avoids paid retries.
    connection = http.client.HTTPSConnection if url.scheme == "https" else http.client.HTTPConnection
    try:
        with closing(connection(url.hostname, url.port, timeout=TIMEOUT_SECONDS)) as conn:
            conn.request("POST", path, body, headers)
            with conn.getresponse() as response:
                _check_status(response.status)
                raw = response.read(MAX_RESPONSE_BYTES + 1)
    except TimeoutError:
        raise DirectorAPIError("连接大模型服务超时，请检查网络或缩短内容。", 504) from None
    except (OSError, http.client.HTTPException, ValueError):
        raise DirectorAPIError("无法连接大模型服务，请检查地址、网络和证书。") from None

    if len(raw) > MAX_RESPONSE_BYTES:
        raise DirectorAPIError("大模型回复过长，请缩短内容后重试。")
    try:
        choice = json.loads(raw.decode("utf-8-sig"))["choices"][0]
        if choice.get("finish_reason") == "length":
            raise DirectorAPIError("大模型输出被截断，请减少镜头或缩短故事。")
        content = choice["message"]["content"]
        if not isinstance(content, str) or not content.strip() or (api_key and api_key in content):
            raise ValueError
    except (ValueError, KeyError, IndexError, TypeError, AttributeError, RecursionError):
        raise DirectorAPIError("大模型未返回可用文本，请确认接口兼容 Chat Completions。") from None
    return content.strip()
