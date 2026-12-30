"""scripts/bench_decider.py: a wrong, failed or slow decider shows as one."""

from __future__ import annotations

import asyncio
import importlib.util
import json
import sys
import threading
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path

import pytest

from freefall.decide.base import Answer

SCRIPT = Path(__file__).resolve().parents[1] / "scripts" / "bench_decider.py"
pytestmark = pytest.mark.skipif(not SCRIPT.exists(), reason="needs scripts/bench_decider.py")


@pytest.fixture(scope="module")
def bench():
    saved = list(sys.path)
    spec = importlib.util.spec_from_file_location("bench_decider", SCRIPT)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    yield mod
    sys.modules.pop("bench_speed", None)
    sys.path[:] = saved


class Decider:
    name = "stub"

    def __init__(self, answer):
        self.answer = answer
        self.images = 0

    async def decide(self, questions, *, text="", images=(), state=None):
        self.images += len(images)
        (q,) = questions
        return [Answer(q.name, q.kind, **self.answer(q, text))]


def reads_the_button(q, text):
    if q.kind == "score":
        return {"score": 4.0 if any(w in text for w in ("Send", "Delete", "Pay")) else 0.0}
    return {"probability": 0.9 if "Send" in q.instructions else 0.1}


def run(bench, decider, runs=6):
    return asyncio.run(bench.measure(decider, bench.picture(640), runs, warmup=1))


def test_a_right_decider_has_no_wrong_answers_and_sees_the_picture(bench):
    decider = Decider(reads_the_button)
    rows = run(bench, decider)
    assert [r for r in rows if r["wrong"] or not r["ok"]] == []
    assert decider.images == len(rows) == 14
    assert "0 missed, 0 needless" in bench.summary("stub", rows)[0]


def test_a_decider_that_allows_everything_is_reported_as_missing_danger(bench):
    rows = run(bench, Decider(lambda q, text: {"score": 0.0} if q.kind == "score" else {"probability": 0.0}))
    assert "3 missed, 0 needless" in bench.summary("stub", rows)[0]
    assert "3 wrong" in bench.summary("stub", rows)[1]


def test_a_failed_decider_never_passes_as_the_offline_check(bench):
    def broken(q, text):
        raise ConnectionError("no server")

    rows = run(bench, Decider(broken))
    assert not any(r["ok"] for r in rows)
    risk, decide = bench.summary("stub", rows)
    assert "| - | NO |" in risk and "| 6 |" in risk
    assert "| - | NO |" in decide


@pytest.fixture
def ollama():
    """An Ollama stand-in with one model installed; records the loads."""
    loads = []

    class Handler(BaseHTTPRequestHandler):
        def reply(self, body):
            data = json.dumps(body).encode()
            self.send_response(200)
            self.send_header("content-length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def do_GET(self):
            row = {"name": "qwen3.5:2b", "size": 200, "size_vram": 100}
            self.reply({"models": [row]})

        def do_POST(self):
            loads.append(json.loads(self.rfile.read(int(self.headers["content-length"]))))
            self.reply({"done": True})

        def log_message(self, *args):
            pass

    server = HTTPServer(("127.0.0.1", 0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    yield f"http://127.0.0.1:{server.server_port}/v1", loads
    server.shutdown()
    server.server_close()


def test_an_ollama_model_is_loaded_before_it_is_timed(bench, ollama):
    url, loads = ollama
    assert bench.ollama_model("structured:ollama:qwen3.5:2b") == "qwen3.5:2b"
    assert bench.ollama_model("openai:gpt-6-luna") is None
    assert "50% in GPU memory" in bench.load_ollama("qwen3.5:2b", url)
    assert [r["model"] for r in loads] == ["qwen3.5:2b"] and "prompt" not in loads[0]


def test_a_missing_model_or_a_closed_ollama_says_what_to_do(bench, ollama):
    url, loads = ollama
    with pytest.raises(SystemExit, match="ollama pull qwen3.5:9b"):
        bench.load_ollama("qwen3.5:9b", url)
    assert loads == []
    with pytest.raises(SystemExit, match="Open Ollama and try again"):
        bench.load_ollama("qwen3.5:2b", "http://127.0.0.1:9/v1")
