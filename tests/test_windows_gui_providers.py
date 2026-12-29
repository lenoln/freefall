"""Exercise the embedded Windows chat client without opening network connections."""

import contextlib
import io
import json
import sys
from pathlib import Path
from types import SimpleNamespace

import httpx
import pytest

SOURCE = Path(__file__).resolve().parents[1] / "clients/windows/gui/Freefall.cs"
SCRIPT = SOURCE.read_text(encoding="utf8").split('const string ChatScript = @"')[1].split('\n";')[0]


@pytest.mark.parametrize(
    ("server", "info", "error"),
    [
        ("OpenRouter", {}, None),
        ("LM Studio", {}, None),
        ("Ollama", {"capabilities": ["vision"]}, None),
        ("Ollama", {"capabilities": ["vision", "thinking"]}, None),
        ("Ollama", {"capabilities": ["completion"]}, 19),
        ("Ollama", {"remote_host": "example.org"}, 18),
        ("unknown", {}, 17),
    ],
)
def test_photo_provider(monkeypatch, server, info, error):
    cloud = server == "OpenRouter"
    root = "https://openrouter.ai/api" if cloud else "http://127.0.0.1:1234"
    calls = []

    def stream(self, method, url, *, json, headers):
        assert method == "POST" and json["stream"] is True
        return contextlib.nullcontext(post(self, url, json=json, headers=headers))

    def post(self, url, *, json, headers=None):
        calls.append(url)
        if url == root + "/api/show":
            assert server == "Ollama"
            return httpx.Response(200, json=info)
        if server == "Ollama":
            assert url == root + "/api/chat"
            assert "Authorization" not in headers
            assert json["messages"][-1]["images"] == ["AAAA"]
            assert json["options"]["num_ctx"] == 8192 and json["keep_alive"] == "7m"
            assert json.get("think") is (False if "thinking" in info["capabilities"] else None)
            return httpx.Response(
                200,
                content=(
                    b'{"message":{"thinking":"private"}}\n'
                    b'{"message":{"content":"o"}}\n'
                    b'{"message":{"content":"k"},"eval_count":2,"done":true}\n'
                ),
            )
        assert url == root + "/v1/chat/completions"
        assert set(json) == {"model", "messages"}
        assert headers.get("Authorization") == ("Bearer test-key" if cloud else None)
        assert json["messages"][1]["content"][1]["type"] == "image_url"
        return httpx.Response(200, content=b"ok")

    data = dict(server=server, port=1234, model="test", question="?", image="AAAA", context=8192, minutes=7)
    output = io.BytesIO()
    with monkeypatch.context() as m:
        m.setenv("OPENROUTER_API_KEY", "test-key")
        m.setattr(httpx.Client, "post", post)
        m.setattr(httpx.Client, "stream", stream)
        m.setattr(sys, "stdin", SimpleNamespace(buffer=io.BytesIO(json.dumps(data).encode())))
        m.setattr(sys, "stdout", SimpleNamespace(buffer=output))
        if error:
            with pytest.raises(SystemExit) as exc:
                exec(SCRIPT, {})
            assert exc.value.code == error
            assert calls == ([root + "/api/show"] if server == "Ollama" else [])
        elif server == "Ollama":
            exec(SCRIPT, {})
            chunks = output.getvalue().splitlines()
            assert chunks[:-1] == [b"+bw==", b"+aw=="]
            answer = json.loads(chunks[-1])
            assert answer["usage"]["total_tokens"] == 2
            assert answer["choices"][0]["message"]["content"] == "ok"
        else:
            exec(SCRIPT, {})
            assert output.getvalue() == b"ok"
