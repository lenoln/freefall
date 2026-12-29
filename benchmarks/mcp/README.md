# MCP tools: p95 per tool

How long each tool of the MCP server takes over HTTP (`POST /mcp`), with
Freefall's own time apart from the simulated waits. Measured by
[`scripts/bench_mcp.py`](../../scripts/bench_mcp.py), offline: the brain, the
MCP server and the client are real processes; the model, the safety decider,
the Dexter pointer and the app are stand-ins that sleep for a set time.

## Run it

Windows, in PowerShell from the checkout (after the setup in
[CONTRIBUTING.md](../../CONTRIBUTING.md)); it needs no key, screen or running Freefall:

```powershell
.\.venv\Scripts\python.exe scripts\bench_mcp.py --label windows
```

macOS and Linux: `make bench-mcp`. A full run takes about five minutes, because
p95 needs its hundred calls per tool; add `--runs 10 --task-runs 5` for a quick
look. The raw calls go to `.scratch/perf/mcp-result-<label>.json`. The `Bench Windows`
workflow runs the same command on a GitHub Windows runner.

## What the columns mean

- **own**: Freefall's time. `mcp` is HTTP, the MCP server and its connection to
  the brain; `brain` is the work inside the brain.
- **safety**: `gate rules` is Freefall's local check; `decider` is the call that
  scores the risk of a command, simulated here.
- **model** and **app**: simulated. They say what was passed in, not how fast
  any model or app is.
- Percentiles are per column, so a row's p95 values do not add up to its total.

## Not measured

- Real models, a real decider and a real Dexter server.
- Screen capture, input and element reading of the real Windows client. The app
  here is simulated and only reports `windows`, so the Windows gate rules run.
- The first call after start. Three warm-up calls per tool are kept in the raw
  file, marked `warmup`, and left out of the table.

## Linux container

**Not Windows numbers.** They show the split and the order of magnitude, on a
4-CPU cloud container (x86_64, Linux 6.18.44-fc-v5796, Python 3.12.3, 2026-12-29). Milliseconds, p95 unless a cell says
p50 / p95; planner 1200 ms, decider 400 ms, pointer step 130 ms, jitter 15%.
Raw: [`linux-container.json`](linux-container.json).

| tool | total p50 / p95 | **own p50 / p95** | own: mcp | own: brain | safety: gate rules | safety: decider (simulated) | model (simulated) | app (simulated) | own + gate p95 < 200 | ok |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| freefall_observe | 9.7 / 12.0 | 9.7 / 12.0 | 11.2 | 0.9 | 0.0 | 0.0 | 0.0 | 0.0 | yes | 101/101 |
| freefall_tasks | 6.6 / 8.8 | 6.6 / 8.8 | 8.7 | 0.1 | 0.0 | 0.0 | 0.0 | 0.0 | yes | 101/101 |
| freefall_task_status | 5.1 / 6.7 | 5.1 / 6.7 | 6.5 | 0.1 | 0.0 | 0.0 | 0.0 | 0.0 | yes | 101/101 |
| freefall_set_mode | 5.0 / 6.7 | 5.0 / 6.7 | 6.7 | 0.0 | 0.0 | 0.0 | 0.0 | 0.0 | yes | 101/101 |
| freefall_decide | 410.9 / 461.6 | 7.7 / 9.9 | 9.3 | 0.6 | 0.0 | 0.0 | 453.7 | 0.0 | yes | 101/101 |
| freefall_act | 433.4 / 491.3 | 8.9 / 12.5 | 9.8 | 2.3 | 0.6 | 456.6 | 0.0 | 57.5 | yes | 101/101 |
| freefall_point | 583.3 / 659.1 | 32.1 / 48.2 | 9.7 | 39.8 | 0.6 | 328.3 | 291.9 | 68.6 | yes | 101/101 |
| freefall_run_task | 5.9 / 8.3 | 5.9 / 8.3 | 6.0 | 2.3 | 0.0 | 0.0 | 0.0 | 0.0 | yes | 100/100 |
| freefall_stop | 15.9 / 24.3 | 15.9 / 24.3 | 15.5 | 6.9 | 0.0 | 0.0 | 0.0 | 0.0 | yes | 100/100 |
| run_task until the task ends | 2223.5 / 2395.0 | 8.0 / 13.3 | 7.0 | 4.8 | 0.5 | 454.6 | 1778.9 | 219.3 | yes | 30/30 |
