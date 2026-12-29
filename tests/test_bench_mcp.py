"""scripts/bench_mcp.py (make bench-mcp): each moment of a call has one owner,
and every tool runs offline through the real brain and MCP server."""

from __future__ import annotations

import asyncio
import importlib.util
import sys
from pathlib import Path
from types import SimpleNamespace

import pytest

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts" / "bench_mcp.py"
pytestmark = pytest.mark.skipif(not SCRIPT.exists(), reason="needs scripts/bench_mcp.py")


@pytest.fixture(scope="module")
def bench():
    saved = list(sys.path)
    spec = importlib.util.spec_from_file_location("bench_mcp", SCRIPT)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    yield mod
    sys.modules.pop("bench_speed", None)
    sys.path[:] = saved


def test_each_moment_has_one_owner(bench):
    spans = [
        ("brain", 1.0, 9.0),
        ("gate", 2.0, 5.0),
        ("decider", 3.0, 4.5),
        ("model", 4.0, 6.0),  # wins over the decider and the gate under it
        ("app", 6.0, 8.0),
        ("blocked", 7.0, 8.0),  # the app was busy for 2 s, the brain waited for 1
        ("model", 20.0, 30.0),  # another call
    ]
    got = bench.split(0.0, 10.0, spans)
    assert got == dict(
        model=2000, decider=1000, gate=1000, app=1000, brain=3000, mcp=2000, own=5000, freefall=6000, total=10000
    )


def test_a_tool_is_not_excused_by_a_wait_it_does_not_have(bench):
    """A planner thinking in the background does not slow freefall_stop."""
    got = bench.split(0.0, 1.0, [("model", 0.0, 1.0)], bench.WAITS.get("stop", ()))
    assert got["own"] == got["total"] == 1000 and got["model"] == 0


def test_the_table_leaves_out_warmups_and_failures(bench):
    def run(ms, **kw):
        keys = ("total", "own", "mcp", "brain", "gate", "decider", "model", "app", "freefall")
        return {**{f"{k}_ms": ms for k in keys}, "ok": True, **kw}

    out = bench.table({"tasks": [run(900, warmup=True), run(10), run(10), run(1, ok=False)], "act": [run(300)]})
    tasks, act = out.splitlines()[-2:]
    assert tasks.startswith("| freefall_tasks | 10.0 / 10.0 |") and tasks.endswith("| yes | 2/3 |")
    assert act.endswith("| NO | 1/1 |")


def test_every_tool_runs_offline(bench):
    """One stack, three processes: every tool answers, and the time given to
    each simulated wait is about what was asked for, never missing."""
    args = SimpleNamespace(
        runs=1, task_runs=1, tool=None, seed=1, ttft_ms=200, decide_ms=60, dexter_ms=40, jitter=0,
        exec_ms=5, render_ms=20, ax_ms=10, platform="windows",
    )  # fmt: skip
    results = asyncio.run(bench.bench(args))
    assert set(results) == {*bench.TOOLS, bench.TASK_DONE}
    for row, runs in results.items():
        for r in runs:
            assert r["ok"], (row, r)
            parts = sum(r[f"{k}_ms"] for k in ("model", "decider", "gate", "app", "own"))
            assert parts == pytest.approx(r["total_ms"], abs=0.1), row
            assert r["own_ms"] > 0, row
    # The Windows timer can end a sleep up to one 15.6 ms tick early.
    assert all(r["decider_ms"] >= 40 for r in results["act"])
    assert all(r["model_ms"] >= 40 for r in results["decide"])
    assert all(r["model_ms"] >= 180 and r["decider_ms"] >= 40 for r in results[bench.TASK_DONE])
    assert all(r["model_ms"] == r["decider_ms"] == 0 for r in results["stop"] + results["run_task"])
