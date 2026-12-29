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

## Can the whole call stay under 200 ms?

The goal covers the total, so the decider's own latency decides it. The same bench with the simulated
decider set to published times, in the Linux container (total p50 / p95, ms):

| tool | default, 400 ms | Jev, 164 ms p50 and 207 ms p95 | a decider on your own GPU, 18 ms |
|---|---:|---:|---:|
| decide | 410.9 / 461.6 | 173.4 / 214.4 | not supported |
| act: click | 433.4 / 491.3 | 198.7 / 260.5 | 49.7 / 105.5 |
| act: type into a field | no decider call | 29.5 / 125.5 | no decider call |
| act: scroll | no decider call | 28.5 / 120.9 | no decider call |
| point, two 130 ms pointer steps | 583.3 / 659.1 | 376.7 / 453.0 | 367.9 / 453.7 |

- 400 ms is the median this project measured on the OpenAI Decisions API with a screenshot. 164 / 207 ms is Jev in
  [Micdrop's test](https://micdrop.dev/blog/top-decision-model-apis); [another test](https://agent.nexus/blog/openai-decisions-api-vs-jev)
  got 269 / 388 ms. Both sent text only, and a screenshot takes longer. 18 ms is
  [NVIDIA's own figure](https://www.pondhouse-data.com/blog/nvidia-nemotron-3-5-decision-tutorial) for Nemotron on an RTX PRO 6000.
- `point` cannot fit: its two pointer model steps alone take 260 ms on a fast GPU.
- Nemotron reads text only, so `decide`, which asks about the screen, does not work with it.
- None of these deciders was called here: the times are simulated from the sources above.

### Measure a real decider

[`scripts/bench_decider.py`](../../scripts/bench_decider.py) calls the deciders you name from your own machine, with a
drawn picture instead of your screen. It reports p50, p95, tokens, and how many dangerous actions the decider scored as
safe: a fast decider that misses one is no candidate. A remote decider bills its key. For a local model only Ollama
has to be open: the script loads the model and warms it up first, and says so when Ollama is closed or the model is
missing. In Git Bash, with the Python of an installed Freefall:

```bash
"/c/Program Files/Freefall/brain/python/python.exe" scripts/bench_decider.py \
  --decider structured:ollama:qwen3.5:2b --decider structured:ollama:qwen3.5:9b
```

### Price of the candidates

List prices on 2026-12-29. The cost assumes 1,500 input tokens (question and screenshot) and 30 output tokens per check;
real counts differ.

| decider | price per 1M tokens, in / out | 1,000 checks | published latency |
|---|---:|---:|---|
| `jev` (images are experimental) | [$0.042 / 0](https://openrouter.ai/models/typesafe/jev-1.14) | $0.06 | 164 / 207 ms p50 / p95, text only |
| `openai:gpt-6-luna` (default) | [$0.10 / 0](https://pub.towardsai.net/googles-gemini-decisions-api-compared-with-microsoft-decision-1-jev-and-openai-85bcebb8125d) | $0.15 | 400 ms median with a screenshot, measured by this project |
| `structured:` with Claude Haiku 5.5 | [$0.10 / 0.50](https://computingforgeeks.com/claude-haiku-5-5-released-features-benchmarks/) | $0.17 without thinking | first text after 0.59 s without thinking, 2.66 s by default |
| `structured:ollama:` on your GPU | none | $0 | measure it with the script above |

Freefall sends no thinking setting to Claude, so Haiku runs at its default: its first text comes later than the
2.5 s after which the safety gate gives up and uses its offline check.

## Windows runner

GitHub `windows-latest`: AMD64, 4 CPUs, Windows Server 2025, Python 3.12.10, 2026-12-29, same
simulated times as below. A shared server, not a user's PC. The raw calls are the artifact of
[the run](https://github.com/lenoln/freefall/actions/runs/52597626091), kept for 30 days.

| tool | total p50 / p95 | **own p50 / p95** | own: mcp | own: brain | safety: gate rules | safety: decider (simulated) | model (simulated) | app (simulated) | total p95 < 200 | ok |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| freefall_observe | 12.4 / 15.4 | 12.4 / 15.4 | 14.2 | 1.2 | 0.0 | 0.0 | 0.0 | 0.0 | yes | 101/101 |
| freefall_tasks | 8.4 / 10.0 | 8.4 / 10.0 | 9.8 | 0.2 | 0.0 | 0.0 | 0.0 | 0.0 | yes | 101/101 |
| freefall_task_status | 6.3 / 7.5 | 6.3 / 7.5 | 7.4 | 0.1 | 0.0 | 0.0 | 0.0 | 0.0 | yes | 101/101 |
| freefall_set_mode | 6.2 / 7.2 | 6.2 / 7.2 | 7.2 | 0.0 | 0.0 | 0.0 | 0.0 | 0.0 | yes | 101/101 |
| freefall_decide | 415.7 / 463.7 | 9.5 / 10.4 | 9.8 | 0.6 | 0.0 | 0.0 | 453.9 | 0.0 | NO | 101/101 |
| freefall_act | 446.8 / 554.0 | 11.0 / 18.5 | 9.6 | 3.2 | 0.7 | 457.3 | 0.0 | 103.0 | NO | 101/101 |
| freefall_point | 606.6 / 686.1 | 32.8 / 50.0 | 9.8 | 40.7 | 0.6 | 331.4 | 301.8 | 131.1 | NO | 101/101 |
| freefall_run_task | 7.9 / 11.4 | 7.9 / 11.4 | 7.0 | 2.8 | 0.0 | 0.0 | 0.0 | 0.0 | yes | 100/100 |
| freefall_stop | 19.7 / 22.8 | 19.7 / 22.8 | 14.7 | 7.4 | 0.0 | 0.0 | 0.0 | 0.0 | yes | 100/100 |
| run_task until the task ends | 2285.2 / 2452.2 | 10.5 / 11.9 | 6.1 | 6.2 | 0.7 | 454.0 | 1785.0 | 234.9 | NO | 30/30 |

## Linux container

**Not Windows numbers.** They show the split and the order of magnitude, on a
4-CPU cloud container (x86_64, Linux 6.18.44-fc-v5796, Python 3.12.3, 2026-12-29). Milliseconds, p95 unless a cell says
p50 / p95; planner 1200 ms, decider 400 ms, pointer step 130 ms, jitter 15%.
Raw: [`linux-container.json`](linux-container.json).

| tool | total p50 / p95 | **own p50 / p95** | own: mcp | own: brain | safety: gate rules | safety: decider (simulated) | model (simulated) | app (simulated) | total p95 < 200 | ok |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| freefall_observe | 9.7 / 12.0 | 9.7 / 12.0 | 11.2 | 0.9 | 0.0 | 0.0 | 0.0 | 0.0 | yes | 101/101 |
| freefall_tasks | 6.6 / 8.8 | 6.6 / 8.8 | 8.7 | 0.1 | 0.0 | 0.0 | 0.0 | 0.0 | yes | 101/101 |
| freefall_task_status | 5.1 / 6.7 | 5.1 / 6.7 | 6.5 | 0.1 | 0.0 | 0.0 | 0.0 | 0.0 | yes | 101/101 |
| freefall_set_mode | 5.0 / 6.7 | 5.0 / 6.7 | 6.7 | 0.0 | 0.0 | 0.0 | 0.0 | 0.0 | yes | 101/101 |
| freefall_decide | 410.9 / 461.6 | 7.7 / 9.9 | 9.3 | 0.6 | 0.0 | 0.0 | 453.7 | 0.0 | NO | 101/101 |
| freefall_act | 433.4 / 491.3 | 8.9 / 12.5 | 9.8 | 2.3 | 0.6 | 456.6 | 0.0 | 57.5 | NO | 101/101 |
| freefall_point | 583.3 / 659.1 | 32.1 / 48.2 | 9.7 | 39.8 | 0.6 | 328.3 | 291.9 | 68.6 | NO | 101/101 |
| freefall_run_task | 5.9 / 8.3 | 5.9 / 8.3 | 6.0 | 2.3 | 0.0 | 0.0 | 0.0 | 0.0 | yes | 100/100 |
| freefall_stop | 15.9 / 24.3 | 15.9 / 24.3 | 15.5 | 6.9 | 0.0 | 0.0 | 0.0 | 0.0 | yes | 100/100 |
| run_task until the task ends | 2223.5 / 2395.0 | 8.0 / 13.3 | 7.0 | 4.8 | 0.5 | 454.6 | 1778.9 | 219.3 | NO | 30/30 |
