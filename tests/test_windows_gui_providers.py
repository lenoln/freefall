"""Exercise the embedded Windows chat client without opening network connections."""

import io
import json
import sys
from pathlib import Path
from types import SimpleNamespace

import httpx
import pytest

SOURCE = Path(__file__).resolve().parents[1] / "clients/windows/gui/Freefall.cs"
SCRIPT = SOURCE.read_text(encoding="utf8").split('const string ChatScript = @"')[1].split('\n";')[0]


def ollama(*parts, **last):
    lines = [{"message": {"content": text}, "done": False} for text in parts]
    return "".join(json.dumps(line, ensure_ascii=False) + "\n" for line in [*lines, {"done": True, **last}]).encode()


def sse(*parts):
    lines = [p if isinstance(p, str) else json.dumps(p, ensure_ascii=False) for p in parts]
    return (": comment\r\n\r\n" + "".join(f"data: {line}\r\n\r\n" for line in lines)).encode()


def delta(text):
    return {"choices": [{"delta": {"content": text}}]}


@pytest.fixture
def ask(monkeypatch):
    """Send every question to one worker and return its events."""

    def run(questions, respond, key="test-key"):
        output = io.BytesIO()

        def send(self, request, **kwargs):
            response = respond(request)
            response.request = request
            return response

        with monkeypatch.context() as m:
            if key:
                m.setenv("OPENROUTER_API_KEY", key)
            else:
                m.delenv("OPENROUTER_API_KEY", raising=False)
            m.setattr(httpx.Client, "send", send)
            sent = "".join(json.dumps(q) + "\n" for q in questions).encode()
            m.setattr(sys, "stdin", SimpleNamespace(buffer=io.BytesIO(sent)))
            m.setattr(sys, "stdout", SimpleNamespace(buffer=output))
            exec(SCRIPT, {})
        return [json.loads(line) for line in output.getvalue().splitlines()]

    return run


def chat(server="LM Studio", **more):
    return {"server": server, "port": 1234, "model": "test", "messages": [{"role": "user", "content": "?"}], **more}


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
def test_photo_provider(ask, server, info, error):
    cloud = server == "OpenRouter"
    root = "https://openrouter.ai/api" if cloud else "http://127.0.0.1:1234"
    calls = []

    def respond(request):
        calls.append(str(request.url))
        body = json.loads(request.content)
        if request.url.path == "/api/show":
            assert server == "Ollama"
            return httpx.Response(200, json=info)
        assert body["stream"] is True
        if server == "Ollama":
            assert calls[-1] == root + "/api/chat"
            assert "Authorization" not in request.headers
            assert body["messages"][-1]["images"] == ["AAAA"]
            assert body["options"]["num_ctx"] == 8192 and body["keep_alive"] == "7m"
            assert body.get("think") is (False if "thinking" in info["capabilities"] else None)
            thinking = b'{"message": {"thinking": "private"}}\n'
            return httpx.Response(200, content=thinking + ollama("ok", eval_count=2))
        assert calls[-1] == root + "/v1/chat/completions"
        assert set(body) == {"model", "messages", "stream", "stream_options"}
        assert request.headers.get("Authorization") == ("Bearer test-key" if cloud else None)
        assert body["messages"][1]["content"][1]["type"] == "image_url"
        return httpx.Response(200, content=sse(delta("ok"), {"choices": [], "usage": {"total_tokens": 2}}, "[DONE]"))

    data = dict(server=server, port=1234, model="test", question="?", image="AAAA", context=8192, minutes=7)
    events = ask([data], respond)
    if error:
        assert events == [{"code": error, "status": 0}]
        assert calls == ([root + "/api/show"] if server == "Ollama" else [])
    else:
        assert events == [{"text": "ok"}, {"done": True, "usage": {"total_tokens": 2}}]


def test_one_process_answers_every_question(ask):
    replies = iter(
        [
            httpx.Response(200, content=sse(delta("um"), "[DONE]")),
            httpx.Response(429, content=b"private"),
            httpx.Response(200, content=b"data: not json\n"),
            httpx.Response(200, content=sse(delta("dois"), "[DONE]")),
        ]
    )
    events = ask([chat()] * 4, lambda request: next(replies))
    assert events == [
        {"text": "um"},
        {"done": True, "usage": {}},
        {"code": 16, "status": 429},
        {"code": 20},
        {"text": "dois"},
        {"done": True, "usage": {}},
    ]


def test_each_piece_is_sent_as_it_arrives(ask):
    seen = []

    def body():
        for text in ("um", "dois"):
            yield sse(delta(text))
            seen.append(sys.stdout.buffer.getvalue().count(b"\n"))
        yield sse("[DONE]")

    ask([chat()], lambda request: httpx.Response(200, content=body()))
    assert seen == [1, 2]


def test_text_may_hold_unicode_line_separators(ask):
    text = "a\u2028b\x85c"
    events = ask([chat()], lambda request: httpx.Response(200, content=sse(delta(text), "[DONE]")))
    assert events[0] == {"text": text}


@pytest.mark.parametrize(
    ("content", "last"),
    [
        (sse(delta("meia")), {"code": 15, "status": 0}),
        (sse(delta("meia"), {"error": {"code": 502, "message": "private"}}), {"code": 16, "status": 502}),
    ],
)
def test_an_answer_cut_short_is_an_error(ask, content, last):
    assert ask([chat()], lambda request: httpx.Response(200, content=content)) == [{"text": "meia"}, last]


@pytest.mark.parametrize(
    ("error", "code"),
    [(httpx.ReadTimeout("x"), 11), (httpx.ProxyError("x"), 12), (httpx.ConnectError("CERTIFICATE_VERIFY_FAILED"), 13)],
)
def test_network_errors(ask, error, code):
    def respond(request):
        raise error

    assert ask([chat("OpenRouter")], respond) == [{"code": code}]


def test_missing_key(ask):
    assert ask([chat("OpenRouter")], None, key=None) == [{"code": 10, "status": 0}]
