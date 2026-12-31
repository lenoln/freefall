"""Dictation for a desktop client: listen to the microphone, answer with text.

    python -m freefall.audio.dictation [--model parakeet:v3] [--microphone NAME]

The Windows client Freefall PT keeps one of these running while its voice
features are in use. The microphone is only open between `start` and the
answer, and the audio stays in this process: it is transcribed here by the
local speech model and never written to disk or sent anywhere.

stdin, one command per line (closing stdin ends the process):
    start <turn>    listen for one utterance
    start <turn> keep    the same, with the microphone open until someone speaks
    cancel          stop listening and drop the audio
stdout, one JSON object per line, each with the turn it belongs to:
    {"event": "listening"}            the microphone is open: speak now
    {"event": "heard"}                the utterance ended, transcribing
    {"event": "text", "text": "..."}  the words; "" when nobody spoke
    {"event": "error", "code": "..."} model, microphone, muted, missing
                                      (the chosen microphone is not connected)
                                      or runtime (Microsoft's Visual C++ files are missing)
"""

from __future__ import annotations

import argparse
import asyncio
import contextlib
import json
import sys
import threading
from typing import AsyncIterator, Callable

from . import local_speech
from .sources import MicrophoneMissing, mic_chunks
from .utterance import clean_transcript
from .vad import EnergyVAD, rms_dbfs

IDLE_S = 8.0  # without speech for this long, the turn ends with no text
HANGOVER_MS = 1000  # at 700 ms, 35 of 120 long read sentences were cut at a pause; at 1000, 13
MAX_UTTERANCE_S = 45.0
MUTED_DBFS = -100.0  # a muted or blocked microphone delivers digital silence

Emit = Callable[..., None]
Chunks = AsyncIterator[tuple[bytes, int]]


def refresh_devices() -> None:
    """PortAudio lists the devices once per process. List them again, so a
    headset plugged in after the first question is found."""
    import sounddevice as sd

    sd._terminate()
    sd._initialize()


def microphone(name: str = "") -> Chunks:
    refresh_devices()
    return mic_chunks(local_speech.RATE, microphone=name)


class Unusable(Exception):
    """The speech engine cannot run. `code` is the error the client shows."""

    def __init__(self, code: str, detail: str):
        super().__init__(detail)
        self.code = code


async def words(transcribe, pcm: bytes, rate: int) -> str:
    """The transcript, with the engine's own failures kept apart from the microphone's."""
    try:
        return clean_transcript(await transcribe(pcm, rate))
    except ImportError as exc:  # onnxruntime's DLL needs MSVCP140.dll, which a clean Windows does not have
        raise Unusable("runtime", str(exc)) from exc
    except local_speech.LocalSpeechError as exc:
        raise Unusable("model", exc.detail) from exc
    except Exception as exc:  # a damaged model file: onnxruntime raises its own types
        raise Unusable("model", f"{type(exc).__name__}: {exc}") from exc


async def listen(emit: Emit, transcribe, chunks: Chunks, keep: bool = False) -> None:
    """One turn: from an open microphone to the words of one utterance. `keep`:
    silence does not end it, only a microphone that delivers no sound at all."""
    vad = EnergyVAD(hangover_ms=HANGOVER_MS, max_utterance_s=MAX_UTTERANCE_S)
    idle = 0.0
    loudest = -120.0
    opened = False
    async with contextlib.aclosing(chunks):
        async for pcm, rate in chunks:
            if not opened:
                opened = True
                emit(event="listening")
            loudest = max(loudest, rms_dbfs(pcm))
            events = vad.feed(pcm, emit_speech=False)
            idle = 0.0 if vad.utterance() else idle + len(pcm) / 2 / rate
            for event in events:
                if event.kind != "end":
                    continue
                emit(event="heard")
                text = await words(transcribe, event.pcm, rate)
                if text:
                    emit(event="text", text=text)
                    return
                emit(event="listening")  # a click or a cough: keep listening
            if idle >= IDLE_S and (not keep or loudest <= MUTED_DBFS):
                break
    if loudest <= MUTED_DBFS:
        emit(event="error", code="muted")
    else:
        emit(event="text", text="")


async def turn(emit: Emit, transcribe, open_microphone: Callable[[], Chunks], keep: bool = False) -> None:
    try:
        await listen(emit, transcribe, open_microphone(), keep)
    except Unusable as exc:
        print(exc, file=sys.stderr, flush=True)
        emit(event="error", code=exc.code)
    except MicrophoneMissing:
        emit(event="error", code="missing")
    except Exception as exc:  # PortAudio raises its own types; the client needs an answer to every turn
        print(f"{type(exc).__name__}: {exc}", file=sys.stderr, flush=True)
        emit(event="error", code="microphone")


async def serve(commands: AsyncIterator[str], write: Callable[[dict], None], transcribe, open_microphone) -> None:
    current: asyncio.Task | None = None
    number = 0

    async def stop() -> None:
        if current is not None:
            current.cancel()
            with contextlib.suppress(asyncio.CancelledError):
                await current

    async for line in commands:
        word, _, rest = line.strip().partition(" ")
        if word not in ("start", "cancel"):
            continue
        await stop()
        current = None
        count, _, option = rest.partition(" ")
        if word == "start" and count.isdecimal():
            number = int(count)

            def emit(turn_number=number, **event) -> None:
                write({"turn": turn_number, **event})

            current = asyncio.create_task(turn(emit, transcribe, open_microphone, option == "keep"))
    await stop()


async def stdin_lines() -> AsyncIterator[str]:
    """A thread reads stdin: Windows pipes have no asyncio reader for it."""
    loop = asyncio.get_running_loop()
    queue: asyncio.Queue[str | None] = asyncio.Queue()

    def read() -> None:
        for line in sys.stdin:
            loop.call_soon_threadsafe(queue.put_nowait, line)
        loop.call_soon_threadsafe(queue.put_nowait, None)

    threading.Thread(target=read, name="commands", daemon=True).start()
    while (line := await queue.get()) is not None:
        yield line


def write(event: dict) -> None:
    print(json.dumps(event), flush=True)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="python -m freefall.audio.dictation")
    parser.add_argument("--model", default=local_speech.DEFAULT, choices=list(local_speech.MODELS))
    parser.add_argument("--microphone", default="", help="device name; empty: the system default")
    args = parser.parse_args(argv)
    # Loads while the user starts to speak, so the first answer does not wait for it.
    local_speech.preload(args.model)
    engine = local_speech.LocalTranscription(args.model)
    asyncio.run(serve(stdin_lines(), write, engine.transcribe, lambda: microphone(args.microphone)))
    return 0


if __name__ == "__main__":
    sys.exit(main())
