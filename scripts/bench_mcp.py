"""Latency of each MCP tool over HTTP: Freefall's own time, apart from the waits.

    .venv/bin/python scripts/bench_mcp.py                       # macOS, Linux
    .\\.venv\\Scripts\\python.exe scripts\\bench_mcp.py            # Windows
    .venv/bin/python scripts/bench_mcp.py --runs 20 --tool observe --tool act

No model, no network, no screen and no real input. Three processes run, as in
real use: the brain (`freefall.server.serve`), the MCP server
(`freefall mcp --http`), and this one, which is both the MCP client that times
each POST to /mcp and a simulated app connected to the brain. On Windows the
MCP server reaches the brain over its token-protected loopback port, elsewhere
over a unix socket: the code each platform really runs.

The planner, the safety decider and the Dexter pointer server are stand-ins
that only sleep, so the model and decider columns are the simulated times you
passed in, not a measurement of any model. What is measured is the rest.

Every wait is recorded as a span (time.perf_counter, one clock for every
process of a machine) and each moment of a call is counted once, in this order:

  model    a planner reply, a Dexter step, or a decider answer outside the gate
           (freefall_decide, "is the task done?")
  decider  the decider call of the safety gate, which scores a command's risk
  gate     the rest of the safety gate: Freefall's local rules
  app      the simulated app (running a command, redrawing, reading elements),
           only while the brain is blocked on it
  own      everything else: HTTP, MCP, the control socket, the brain. Split in
           `brain` (the session, inside the brain) and `mcp` (all that is outside it).

A wait counts only for the tools that block on it (WAITS): a planner thinking
in the background does not make freefall_stop or freefall_tasks any slower, so
all of their time is `own`. Work Freefall does while the caller is waiting for
a model anyway is not in `own`.
"""

from __future__ import annotations

import argparse
import asyncio
import contextvars
import functools
import json
import os
import random
import secrets
import socket
import subprocess
import sys
import tempfile
import time
import uuid
from collections.abc import Awaitable, Callable
from io import BytesIO
from pathlib import Path
from typing import TextIO

from PIL import Image, ImageDraw

sys.path.insert(0, str(Path(__file__).resolve().parent))
from bench_speed import HEADER, machine, pct  # noqa: E402

ROOT = Path(__file__).resolve().parents[1]
TARGET_MS = 200  # the project's p95 goal, for the whole call: model and decider included
W, H = 1280, 800  # the brain's default max_edge
BUTTON = (560, 360, 720, 400)
FIELD = (560, 300, 720, 340)
CENTER = ((BUTTON[0] + BUTTON[2]) // 2, (BUTTON[1] + BUTTON[3]) // 2)
SEED_TASKS = 5  # finished tasks in the list while observe, tasks and task_status are timed
WARMUP = 3  # calls per tool that are recorded apart: imports and first connections
PRIORITY = ("model", "decider", "gate", "app")  # who a moment belongs to when several wait at once
TASK_DONE = "run_task_done"  # run_task until its task ends: not a tool, what the user waits for
# What each row can block on. The other tools answer from the brain's memory.
WAITS = {
    "observe": ("app",),
    "decide": ("model", "app"),
    "act": ("decider", "gate", "app"),
    "act_type": ("decider", "gate", "app"),
    "act_scroll": ("decider", "gate", "app"),
    "point": PRIORITY,
    TASK_DONE: PRIORITY,
}

now = time.perf_counter


# ------------------------------------------------------------------ the split


def split(
    start: float, end: float, spans: list[tuple[str, float, float]], waits: tuple[str, ...] = PRIORITY
) -> dict[str, float]:
    """Milliseconds of [start, end] by owner. Each moment counts once, for the
    first of `waits` with a span over it, else for `brain` or `mcp`. The app
    needs two spans: it was busy, and the brain was `blocked` on it."""
    clipped = [(k, max(a, start), min(b, end)) for k, a, b in spans if b > start and a < end]
    cuts = sorted({start, end, *(a for _, a, _ in clipped), *(b for _, _, b in clipped)})
    out = dict.fromkeys((*PRIORITY, "brain", "mcp"), 0.0)
    for a, b in zip(cuts, cuts[1:]):
        busy = {k for k, x, y in clipped if x <= a and y >= b}
        if "blocked" not in busy:
            busy.discard("app")
        owner = next((k for k in PRIORITY if k in busy and k in waits), "brain" if "brain" in busy else "mcp")
        out[owner] += (b - a) * 1000
    out["own"] = out["brain"] + out["mcp"]
    out["total"] = (end - start) * 1000
    return out


# ------------------------------------------------------------------ the brain process


def run_brain(args, log: TextIO) -> None:
    """The real brain with sleeping stand-ins, writing its spans as JSON lines."""
    from freefall.brain import Brain
    from freefall.capture.ring import FrameRing
    from freefall.config import load_config
    from freefall.decide.fake import FakeDecider
    from freefall.elements import ElementStore
    from freefall.providers.fake import FakeProvider
    from freefall.safety.gate import SafetyGate
    from freefall.server import dispatch, serve
    from freefall.server.session import Session

    rng = random.Random(args.seed)
    in_gate = contextvars.ContextVar("in_gate", default=False)
    watching = contextvars.ContextVar("watching", default=False)

    def span(kind: str, start: float) -> None:
        log.write(json.dumps([kind, start, now()]) + "\n")
        log.flush()

    def seconds(ms: float) -> float:
        return ms / 1000 * rng.uniform(1 - args.jitter, 1 + args.jitter)

    def timed(kind: str, fn):
        @functools.wraps(fn)
        async def wrapper(*a, **kw):
            start = now()
            token = in_gate.set(in_gate.get() or kind == "gate")
            try:
                return await fn(*a, **kw)
            finally:
                in_gate.reset(token)
                if not (kind == "blocked" and watching.get()):
                    span(kind, start)

        return wrapper

    def watcher(fn):
        """A background watcher waits for frames while the turn goes on."""

        @functools.wraps(fn)
        async def wrapper(*a, **kw):
            watching.set(True)  # in the watcher's own asyncio task
            return await fn(*a, **kw)

        return wrapper

    stream, decide = FakeProvider.stream, FakeDecider.decide

    async def timed_stream(self, *a, **kw):
        self.first_token_s = seconds(args.ttft_ms)
        pieces = stream(self, *a, **kw)
        while True:
            start = now()
            try:
                piece = await anext(pieces)
            except StopAsyncIteration:
                return
            finally:
                span("model", start)
            yield piece

    async def timed_decide(self, *a, **kw):
        self.delay_s = seconds(args.decide_ms)
        start = now()
        try:
            return await decide(self, *a, **kw)
        finally:
            span("decider" if in_gate.get() else "model", start)

    FakeProvider.stream = timed_stream
    FakeDecider.decide = timed_decide
    SafetyGate.assess = timed("gate", SafetyGate.assess)
    dispatch.WireGate.finalize = timed("gate", dispatch.WireGate.finalize)
    Session.call = timed("brain", Session.call)
    Session.plan = timed("brain", Session.plan)  # a task, after run_task has answered
    Session.request = timed("blocked", Session.request)
    FrameRing.wait_for = timed("blocked", FrameRing.wait_for)
    ElementStore.wait_for = timed("blocked", ElementStore.wait_for)
    Brain._watch_app_response = watcher(Brain._watch_app_response)
    Brain._replan_watch = watcher(Brain._replan_watch)
    dispatch.SCRIPTED_VENDORS.clear()  # this brain drives only the simulated app
    cfg = load_config(None, dict(provider="fake:scripted", decider="fake", stt="fake:", pointer=args.pointer))
    asyncio.run(serve("127.0.0.1", args.port, cfg))


# ------------------------------------------------------------------ the simulated app and Dexter


def picture(variant: int) -> bytes:
    """A window full of text with one button: about the size of a real frame."""
    im = Image.new("RGB", (W, H), (236, 236, 236))
    d = ImageDraw.Draw(im)
    rng = random.Random(variant)
    for y in range(20, H - 20, 18):
        if not FIELD[1] - 20 < y < BUTTON[3] + 5:
            d.text((40, y), " ".join(uuid.UUID(int=rng.getrandbits(128)).hex[:9] for _ in range(18)), fill=(30, 30, 30))
    d.rectangle(FIELD, fill=(255, 255, 255), outline=(180, 180, 180))
    d.rectangle(BUTTON, fill=(60, 120, 255))
    d.text((BUTTON[0] + 50, BUTTON[1] + 14), "Refresh", fill=(255, 255, 255))
    buf = BytesIO()
    im.save(buf, "JPEG", quality=70)
    return buf.getvalue()


class App:
    """The client side of /v1/session: frames, element tables, acknowledgements."""

    def __init__(self, ws, args, spans: list):
        self.ws, self.args, self.spans = ws, args, spans
        self.t0 = time.monotonic()
        self.pictures = [picture(0), picture(1)]
        self.shown = 0
        self.seq = 0
        self.table: str | None = None
        self.label = ""
        self.finished: dict[int, tuple[float, str]] = {}  # task id -> (when, state)
        self.changed = asyncio.Condition()
        self.jobs: set[asyncio.Task] = set()

    async def event(self, kind: str, **data) -> None:
        ts = time.monotonic() - self.t0
        await self.ws.send(json.dumps(dict(type=kind, id=uuid.uuid4().hex, session="", ts=ts, data=data)))

    def spawn(self, coro) -> None:
        task = asyncio.create_task(coro)
        self.jobs.add(task)
        task.add_done_callback(self.jobs.discard)

    async def frame(self) -> None:
        self.seq += 1
        seq = self.seq
        await self.ws.send(HEADER.pack(1, time.monotonic() - self.t0, seq) + self.pictures[self.shown])
        await self.event("media.frame.meta", seq=seq, width=W, height=H, display=1, scale=1.0, changed_rect=[])
        self.spawn(self.read_elements(seq))

    async def read_elements(self, seq: int) -> None:
        start = now()
        await asyncio.sleep(self.args.ax_ms / 1000)

        def box(r):
            return dict(x=r[0], y=r[1], w=r[2] - r[0], h=r[3] - r[1])

        button = dict(n=1, role="AXButton", title="Refresh", id="refresh", **box(BUTTON))
        field = dict(n=2, role="AXTextField", title="Search", id="search", **box(FIELD))
        same = dict(unchanged=True) if self.table else dict(elements=[button, field])
        self.table = self.table or f"e{seq}"
        await self.event("ax.elements", table=self.table, frame_seq=seq, frame=[W, H], **same)
        self.spans.append(("app", start, now()))

    async def redraw(self) -> None:
        start = now()
        await asyncio.sleep(self.args.render_ms / 1000)
        self.shown = 1 - self.shown
        await self.frame()
        self.spans.append(("app", start, now()))

    async def heartbeat(self) -> None:
        while True:
            await asyncio.sleep(1.0)
            await self.frame()

    async def run(self, ready: asyncio.Event) -> None:
        await self.event(
            "session.create",
            client="bench-mcp",
            platform=self.args.platform,
            displays=[],
            modes=["dry-run", "background"],
            mode="background",
            input_backend="sim",
            target_app="FixtureSim",
            capture="app",
        )
        await self.frame()
        self.spawn(self.heartbeat())
        async for raw in self.ws:
            if isinstance(raw, bytes):
                continue
            msg = json.loads(raw)
            kind, data = msg["type"], msg["data"]
            if kind == "session.created":
                ready.set()
            elif kind == "computer.label.updated":
                self.label = data.get("label", "")
                if self.label == "Paused":  # after a stop the brain waits for a new frame
                    await self.frame()
            elif kind == "computer.commands":
                start = now()
                for c in data["cmds"]:
                    await asyncio.sleep(self.args.exec_ms / 1000)
                    result = dict(cmd_id=c["cmd_id"], ok=True, at=time.monotonic() - self.t0)
                    await self.event("computer.command.results", results=[result])
                self.spans.append(("app", start, now()))
                self.spawn(self.redraw())
            elif kind == "confirm.request":
                await self.event("confirm.reply", confirm_id=data["confirm_id"], approved=False)
            elif kind == "task.updated" and data.get("state") in ("done", "stopped"):
                self.finished.setdefault(data["task_id"], (now(), data["state"]))
            async with self.changed:
                self.changed.notify_all()

    async def until(self, ready: Callable[[], bool], timeout: float = 30) -> None:
        async with asyncio.timeout(timeout), self.changed:
            await self.changed.wait_for(ready)


def dexter(args, spans: list, rng: random.Random):
    """A dexter-server stand-in: one click on the button, then "complete"."""
    import msgpack

    def pack(kind, **fields):
        return msgpack.packb({"type": kind, **fields}, use_bin_type=True)

    async def handler(ws):
        steps = 0
        jobs = set()

        async def step(sid, frame_id, number):
            start = now()
            await asyncio.sleep(args.dexter_ms / 1000 * rng.uniform(1 - args.jitter, 1 + args.jitter))
            x, y = CENTER[0] / W, CENTER[1] / H
            rows = [[x, y, float(number == 1 and i == 0), 0.0, 0.0] for i in range(4)]
            done = {} if number == 1 else {"step_status": "complete"}
            await ws.send(
                pack(
                    "actions",
                    session_id=sid,
                    rows=rows,
                    first_frame_id=frame_id + 2,
                    read_frame_id=frame_id,
                    inference_ms=args.dexter_ms,
                    **done,
                )
            )
            spans.append(("model", start, now()))

        async for data in ws:
            raw = msgpack.unpackb(data, raw=False)
            kind = raw["type"]
            if kind == "config":
                schedule = dict(request_stride=4, images_per_request=1, image_stride=1, image_on_every_capture=True)
                play = dict(button_threshold=0.5, cursor_deadzone=0.0, scroll_threshold=0.5, scroll_gain=1.0)
                reply = dict(protocol_version=106, control_hz=30, image_schedule=schedule, play=play)
                combine = dict(name="play_steps", numbers={})
                await ws.send(pack("server_config", **reply, combine=combine, model="stand-in", allowed_features=[]))
            elif kind == "view":
                await ws.send(pack("view_set", capture=dict(x=0, y=0, w=W, h=H)))
            elif kind == "warmup":
                await ws.send(pack("warmup_done"))
            elif kind == "session_begin":
                await ws.send(pack("session_ready", session_id=raw["session_id"]))
            elif kind == "session_end":
                await ws.send(pack("session_ended", session_id=raw["session_id"]))
            elif kind == "obs":
                await ws.send(pack("obs_ack", session_id=raw["session_id"], frame_id=raw["frame_id"]))
                if raw["request"]:
                    steps += 1
                    task = asyncio.create_task(step(raw["session_id"], raw["frame_id"], steps))
                    jobs.add(task)
                    task.add_done_callback(jobs.discard)

    return handler


# ------------------------------------------------------------------ the MCP client


class Tools:
    """POST /mcp the way an MCP client does, over one kept-alive connection."""

    def __init__(self, http, url: str, token: str):
        self.http, self.url = http, url
        self.headers = {"Authorization": f"Bearer {token}", "Accept": "application/json, text/event-stream"}

    async def call(self, tool: str, **arguments) -> tuple[float, float, dict]:
        """(sent, answered, result); result is the JSON-RPC result, or an error."""
        params = dict(name=f"freefall_{tool}", arguments=arguments)
        body = dict(jsonrpc="2.0", id=1, method="tools/call", params=params)
        start = now()
        response = await self.http.post(self.url, headers=self.headers, json=body)
        end = now()
        response.raise_for_status()
        text = response.text
        if response.headers["content-type"].startswith("text/event-stream"):
            text = next(line[5:] for line in text.splitlines() if line.startswith("data:"))
        reply = json.loads(text)
        return start, end, reply.get("result") or dict(isError=True, content=[dict(text=json.dumps(reply))])


def said(result: dict) -> str:
    return " ".join(c.get("text", "") for c in result.get("content", []))


# act is a click, which waits for the decider. These two do not: the gate's
# local rules are enough to type a plain line into an ordinary field, or scroll.
ACTS = {
    "act_type": ("type into a field", 'type #2 "hello"'),
    "act_scroll": ("scroll", "scroll {} {} 0 -200".format(*CENTER)),
}
TOOLS = ("observe", "tasks", "task_status", "set_mode", "decide", "act", *ACTS, "point", "run_task", "stop")


async def measure(args, tools: Tools, app: App, rng: random.Random) -> dict[str, list[dict]]:
    """{row: [{start, end, ok, error}]}, WARMUP calls first in each row."""
    out: dict[str, list[dict]] = {}
    wanted = args.tool or [*TOOLS, TASK_DONE]

    def keep(row: str, start: float, end: float, ok: bool, result: dict) -> None:
        out.setdefault(row, []).append(dict(start=start, end=end, ok=ok, error="" if ok else said(result)[:200]))

    async def pause() -> None:
        # Not in step with the app's one-second heartbeat.
        await asyncio.sleep(rng.uniform(0.005, 0.04))

    async def start_task(text: str) -> tuple[float, float, dict, int | None]:
        start, end, result = await tools.call("run_task", text=text)
        return start, end, result, None if result.get("isError") else json.loads(said(result))["task_id"]

    async def settled() -> None:
        await app.until(lambda: app.label == "Listening")
        await pause()

    last = None
    for i in range(SEED_TASKS):
        _, _, result, last = await start_task(f"Press the refresh button, seed {i}")
        if last is None:
            raise RuntimeError(f"run_task failed: {said(result)}")
        await app.until(lambda key=last: key in app.finished)
        await settled()

    question = dict(name="ready", kind="predicate", instructions="Is the window ready?")
    modes = ("dry-run", "background")  # ends in background: the count of calls is even
    simple: dict[str, tuple[Callable[[int], Awaitable], Callable[[dict], bool]]] = {
        "observe": (lambda i: tools.call("observe"), lambda r: r["content"][1]["mimeType"] == "image/jpeg"),
        "tasks": (lambda i: tools.call("tasks"), lambda r: "completed" in said(r)),
        "task_status": (lambda i: tools.call("task_status", id=last), lambda r: "completed" in said(r)),
        "set_mode": (lambda i: tools.call("set_mode", mode=modes[i % 2]), lambda r: "mode" in said(r)),
        "decide": (lambda i: tools.call("decide", questions=[question]), lambda r: "probability" in said(r)),
        "act": (lambda i: tools.call("act", lines=["click {} {}".format(*CENTER)]), lambda r: "(ok)" in said(r)),
        **{
            row: (lambda i, line=line: tools.call("act", lines=[line]), lambda r: "(ok)" in said(r))
            for row, (_, line) in ACTS.items()
        },
        "point": (
            lambda i: tools.call("point", instruction='Click the "Refresh" button'),
            lambda r: "pointer done" in said(r),
        ),
    }
    for name, (call, good) in simple.items():
        if name not in wanted:
            continue
        for i in range(args.runs + WARMUP + (args.runs + WARMUP) % 2):
            start, end, result = await call(i)
            keep(name, start, end, not result.get("isError") and good(result), result)
            await pause()
            if name in ("act", "point", *ACTS):  # let the redraw and its element table arrive
                await asyncio.sleep((args.render_ms + args.ax_ms) / 1000)
        print(f"{name}: {len(out[name])} calls", flush=True)

    if {"run_task", "stop"} & set(wanted):
        # Each task is stopped while its planner is thinking.
        for i in range(args.runs + WARMUP):
            start, end, result, key = await start_task(f"Press the refresh button, stopped {i}")
            keep("run_task", start, end, key is not None, result)
            await asyncio.sleep(rng.uniform(0.05, 0.1))
            start, end, result = await tools.call("stop")
            keep("stop", start, end, '"stopped": true' in said(result).lower(), result)
            await app.until(lambda: app.label == "Paused")
            await pause()
        print(f"run_task, stop: {len(out['stop'])} calls", flush=True)

    if TASK_DONE in wanted:
        for i in range(args.task_runs + WARMUP):
            start, _, result, key = await start_task(f"Press the refresh button, whole {i}")
            if key is None:
                keep(TASK_DONE, start, now(), False, result)
                continue
            await app.until(lambda key=key: key in app.finished)
            end, state = app.finished[key]
            keep(TASK_DONE, start, end, state == "done", dict(content=[dict(text=state)]))
            await settled()
        print(f"{TASK_DONE}: {len(out[TASK_DONE])} tasks", flush=True)
    return {row: runs for row, runs in out.items() if row in wanted}


# ------------------------------------------------------------------ running it


def free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


async def wait_port(port: int, process: subprocess.Popen, log: Path) -> None:
    for _ in range(300):
        if process.poll() is not None:
            break
        try:
            _, writer = await asyncio.open_connection("127.0.0.1", port)
        except OSError:
            await asyncio.sleep(0.1)
            continue
        writer.close()
        return
    raise RuntimeError(f"nothing listens on port {port}:\n{log.read_text(encoding='utf-8', errors='replace')[-2000:]}")


async def bench(args) -> dict[str, list[dict]]:
    import httpx
    from websockets.asyncio.client import connect
    from websockets.asyncio.server import serve

    rng = random.Random(args.seed)
    spans: list[tuple[str, float, float]] = []
    brain_port, mcp_port = free_port(), free_port()
    token = secrets.token_hex(32)
    # A short path: a unix socket's is limited to about 100 characters.
    with tempfile.TemporaryDirectory(prefix="ffmcp", ignore_cleanup_errors=True) as tmp:
        home = Path(tmp)
        # Nothing of the user's: no key, no Freefall setting, no config file,
        # and a control socket of its own next to a running Freefall.
        env = {k: v for k, v in os.environ.items() if not k.endswith("_API_KEY") and not k.startswith("FREEFALL_")}
        env.update(
            HOME=tmp,
            USERPROFILE=tmp,
            APPDATA=tmp,
            LOCALAPPDATA=tmp,
            XDG_CONFIG_HOME=tmp,
            PYTHONPATH=os.pathsep.join(p for p in sys.path if p),
            FREEFALL_PORT=str(brain_port),
            FREEFALL_MCP_TOKEN=token,
            FREEFALL_FAKE_SCRIPT_FILE=str(home / "script.txt"),
            FREEFALL_FAKE_CHUNK_MS="10",
            FREEFALL_FAKE_ANSWERS=json.dumps({"step_done": 0.95, "risk": 0, "needs_replan": 0.05, "ready": 0.9}),
        )
        (home / "script.txt").write_text('click {} {}\n---\ndone "pressed refresh"\n'.format(*CENTER), encoding="utf-8")
        spans_file = home / "spans.jsonl"
        spans_file.touch()
        processes: list[subprocess.Popen] = []

        def launch(name: str, *command: str) -> tuple[subprocess.Popen, Path]:
            log = home / f"{name}.log"
            with log.open("wb") as fh:
                p = subprocess.Popen([sys.executable, *command], env=env, cwd=tmp, stdout=fh, stderr=fh)
            processes.append(p)
            return p, log

        try:
            async with serve(dexter(args, spans, rng), "127.0.0.1", 0) as pointer:
                pointer_port = pointer.sockets[0].getsockname()[1]
                brain = [str(Path(__file__).resolve()), "--role", "brain", "--port", str(brain_port)]
                brain += ["--spans", str(spans_file), "--pointer", f"dexter:ws://127.0.0.1:{pointer_port}/ws"]
                for flag in ("seed", "ttft_ms", "decide_ms", "jitter"):
                    brain += [f"--{flag.replace('_', '-')}", str(getattr(args, flag))]
                await wait_port(brain_port, *launch("brain", *brain))
                mcp = ["-m", "freefall", "mcp", "--http", f"127.0.0.1:{mcp_port}"]
                await wait_port(mcp_port, *launch("mcp", *mcp))
                async with (
                    connect(f"ws://127.0.0.1:{brain_port}/v1/session", max_size=8 << 20, proxy=None) as ws,
                    httpx.AsyncClient(timeout=60, trust_env=False) as http,
                ):
                    app = App(ws, args, spans)
                    ready = asyncio.Event()
                    client = asyncio.create_task(app.run(ready))
                    try:
                        async with asyncio.timeout(15):
                            await ready.wait()
                        rows = await measure(args, Tools(http, f"http://127.0.0.1:{mcp_port}/mcp", token), app, rng)
                    finally:
                        jobs = [client, *app.jobs]
                        for task in jobs:
                            task.cancel()
                        await asyncio.gather(*jobs, return_exceptions=True)
        except Exception:
            for log in sorted(home.glob("*.log")):
                print(f"--- {log.name}\n{log.read_text(encoding='utf-8', errors='replace')[-2000:]}", file=sys.stderr)
            raise
        finally:
            for p in reversed(processes):
                p.terminate()
            for p in processes:
                p.wait(10)
        lines = spans_file.read_text(encoding="utf-8").splitlines()
        # The last line can be cut short by the brain being stopped.
        spans += [tuple(json.loads(line)) for line in lines if line.endswith("]")]
    results = {}
    for row, runs in rows.items():
        results[row] = [
            dict(
                {f"{k}_ms": round(v, 2) for k, v in split(r["start"], r["end"], spans, WAITS.get(row, ())).items()},
                ok=r["ok"],
                **({"error": r["error"]} if r["error"] else {}),
                **({"warmup": True} if i < WARMUP else {}),
            )
            for i, r in enumerate(runs)
        ]
    return results


COLUMNS = ("total", "own", "mcp", "brain", "gate", "decider", "model", "app")


def table(results: dict[str, list[dict]]) -> str:
    """p95 in ms (p50 too for total and own), and total p95 against the goal."""
    heads = {
        "total": "total p50 / p95",
        "own": "**own p50 / p95**",
        "mcp": "own: mcp",
        "brain": "own: brain",
        "gate": "safety: gate rules",
        "decider": "safety: decider (simulated)",
        "model": "model (simulated)",
        "app": "app (simulated)",
    }
    head = ["tool", *(heads[c] for c in COLUMNS), f"total p95 < {TARGET_MS}", "ok"]
    lines = ["| " + " | ".join(head) + " |", "|---|" + "---:|" * (len(head) - 1)]
    for row, runs in results.items():
        runs = [r for r in runs if not r.get("warmup")]
        good = [r for r in runs if r["ok"]]  # a failed call can answer early: never in a percentile
        cells = []
        for c in COLUMNS:
            p50, p95 = (pct([r[f"{c}_ms"] for r in good], q) for q in (0.5, 0.95))
            if p95 is None:
                cells.append("-")
            else:
                cells.append(f"{p50:.1f} / {p95:.1f}" if c in ("total", "own") else f"{p95:.1f}")
        total = pct([r["total_ms"] for r in good], 0.95)
        verdict = "-" if total is None else "yes" if total < TARGET_MS else "NO"
        name = "run_task until the task ends" if row == TASK_DONE else f"freefall_{row}"
        if row in ("act", *ACTS):
            name = f"freefall_act: {ACTS[row][0] if row in ACTS else 'click'}"
        lines.append(f"| {name} | " + " | ".join(cells) + f" | {verdict} | {len(good)}/{len(runs)} |")
    return "\n".join(lines)


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--runs", type=int, default=100, help="timed calls per tool")
    ap.add_argument("--task-runs", type=int, default=30, help="tasks timed until they end")
    ap.add_argument("--tool", action="append", choices=[*TOOLS, TASK_DONE], help="only this row (repeatable)")
    ap.add_argument("--label", default="mcp")
    ap.add_argument("--seed", type=int, default=1)
    ap.add_argument("--ttft-ms", type=float, default=1200, help="simulated planner time to first token")
    ap.add_argument("--decide-ms", type=float, default=400, help="simulated decider latency")
    ap.add_argument("--dexter-ms", type=float, default=130, help="simulated pointer model step")
    ap.add_argument("--jitter", type=float, default=0.15, help="+/- fraction applied to the simulated times")
    ap.add_argument("--exec-ms", type=float, default=20, help="simulated app: running one command")
    ap.add_argument("--render-ms", type=float, default=150, help="simulated app: a new frame after a command")
    ap.add_argument("--ax-ms", type=float, default=100, help="simulated app: element table after each frame")
    here = {"win32": "windows", "darwin": "macos"}.get(sys.platform, "linux")
    ap.add_argument(
        "--platform", choices=["windows", "macos", "linux"], default=here, help="the OS the simulated app reports"
    )
    ap.add_argument("--scratch", default=str(ROOT / ".scratch" / "perf"))
    ap.add_argument("--role", choices=["brain"], help=argparse.SUPPRESS)  # the brain process, started by this script
    for name in ("--port", "--spans", "--pointer"):
        ap.add_argument(name, type=int if name == "--port" else str, help=argparse.SUPPRESS)
    args = ap.parse_args()
    if args.role == "brain":
        with open(args.spans, "a", encoding="utf-8") as log:
            run_brain(args, log)
        return 0
    results = asyncio.run(bench(args))
    hidden = ("scratch", "role", "port", "spans", "pointer")  # no local paths in shared results
    saved = {k: v for k, v in vars(args).items() if k not in hidden}
    date = time.strftime("%Y-%m-%d")
    out = Path(args.scratch) / f"mcp-result-{args.label}.json"
    out.parent.mkdir(parents=True, exist_ok=True)
    data = dict(args=saved, machine=machine(), cpus=os.cpu_count(), date=date, results=results)
    out.write_text(json.dumps(data), encoding="utf-8")
    print(
        f"\n{args.label}: MCP over HTTP, {args.runs} calls per tool, {args.task_runs} whole tasks, seed {args.seed}\n"
        f"machine: {machine()}, {os.cpu_count()} CPUs; app reports {args.platform}\ndate: {date}\n"
        f"simulated: planner {args.ttft_ms:.0f} ms, decider {args.decide_ms:.0f} ms, pointer step "
        f"{args.dexter_ms:.0f} ms, jitter {args.jitter:.2f}\nms, p95 unless a cell says p50 / p95\n"
    )
    print(table(results))
    failed = [r["error"] for runs in results.values() for r in runs if not r["ok"]]
    if failed:
        print(f"\n{len(failed)} calls failed, the first with: {failed[0]}")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
