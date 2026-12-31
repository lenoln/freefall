"""The dictation process of Freefall PT, with a fake microphone and a fake model."""

import array
import asyncio
import json
import math
import subprocess
import sys
from pathlib import Path

import pytest

from freefall.audio import dictation, local_speech, sources

RATE = 16_000
CHUNK = RATE * 30 // 1000
GUI = Path(__file__).resolve().parents[1] / "clients/windows/gui"


def tone(seconds, level=8000):
    wave = (int(level * math.sin(i * 0.2)) for i in range(int(seconds * RATE)))
    return array.array("h", wave).tobytes()


def silence(seconds):
    """A quiet room, not digital silence."""
    return array.array("h", [3, -3] * int(seconds * RATE / 2)).tobytes()


class Microphone:
    def __init__(self, pcm, stay_open=False):
        self.pcm, self.stay_open, self.closed = pcm, stay_open, False

    async def __call__(self):
        try:
            for i in range(0, len(self.pcm), CHUNK * 2):
                await asyncio.sleep(0)
                yield self.pcm[i : i + CHUNK * 2], RATE
            while self.stay_open:
                await asyncio.sleep(0.01)
        finally:
            self.closed = True


def answers(*texts):
    left = list(texts)

    async def transcribe(pcm, rate):
        return left.pop(0)

    return transcribe


def one_turn(mic, transcribe):
    events = []
    asyncio.run(dictation.turn(lambda **e: events.append(e), transcribe, mic))
    return events


def test_an_utterance_becomes_text_and_closes_the_microphone():
    mic = Microphone(silence(0.5) + tone(1) + silence(1.5), stay_open=True)
    events = one_turn(mic, answers("Onde fica o baú?"))
    assert events == [{"event": "listening"}, {"event": "heard"}, {"event": "text", "text": "Onde fica o baú?"}]
    assert mic.closed


def test_a_noise_without_words_keeps_listening():
    mic = Microphone(tone(0.3) + silence(1.5) + tone(1) + silence(1.5))
    events = one_turn(mic, answers("[BLANK_AUDIO]", "Abra o mapa"))
    assert events[-1] == {"event": "text", "text": "Abra o mapa"}
    assert [e["event"] for e in events].count("heard") == 2


def test_nobody_speaking_ends_with_no_text():
    assert one_turn(Microphone(silence(9), stay_open=True), answers())[-1] == {"event": "text", "text": ""}


def test_a_kept_microphone_waits_through_silence_for_the_next_words():
    events = []
    mic = Microphone(silence(30) + tone(1) + silence(1.5), stay_open=True)
    asyncio.run(dictation.turn(lambda **e: events.append(e), answers("Abra o mapa"), mic, keep=True))
    assert events[0] == {"event": "listening"} and events[-1] == {"event": "text", "text": "Abra o mapa"}
    # Digital silence is still a blocked microphone, never an endless wait.
    events.clear()
    blocked = Microphone(bytes(9 * RATE * 2), stay_open=True)
    asyncio.run(dictation.turn(lambda **e: events.append(e), answers(), blocked, keep=True))
    assert events[-1] == {"event": "error", "code": "muted"}


def test_start_keep_reaches_the_turn():
    async def run():
        async def commands():
            yield "start 7 keep\n"
            await asyncio.sleep(1)

        seen = []
        mic = Microphone(silence(12) + tone(1) + silence(1.5))
        await dictation.serve(commands(), seen.append, answers("Abra o mapa"), mic)
        return seen

    assert asyncio.run(run())[-1] == {"turn": 7, "event": "text", "text": "Abra o mapa"}


def test_a_blocked_microphone_is_named():
    assert one_turn(Microphone(bytes(9 * RATE * 2), stay_open=True), answers())[-1] == {
        "event": "error",
        "code": "muted",
    }


@pytest.mark.parametrize(
    "error, code",
    [
        (local_speech.LocalSpeechError("not downloaded"), "model"),
        (RuntimeError("damaged file"), "model"),
        (ImportError("DLL load failed"), "runtime"),
    ],
)
def test_engine_failures_are_not_blamed_on_the_microphone(error, code):
    async def broken(pcm, rate):
        raise error

    assert one_turn(Microphone(tone(1) + silence(1.5)), broken)[-1] == {"event": "error", "code": code}


def test_a_microphone_that_does_not_open_is_an_error():
    def missing():
        raise RuntimeError("no default device")

    assert one_turn(missing, answers()) == [{"event": "error", "code": "microphone"}]


def test_cancel_closes_the_microphone_and_the_next_turn_has_its_number():
    first, second = Microphone(silence(0.1), stay_open=True), Microphone(tone(1) + silence(1.5))
    mics, events = [first, second], []

    async def commands():
        yield "start 1\n"
        await asyncio.sleep(0.05)
        yield "cancel\n"
        assert first.closed
        yield "\ufeff\n"  # .NET opens the pipe with a byte order mark
        yield "start 2\n"
        for _ in range(500):
            if events[-1]["event"] == "text":
                return
            await asyncio.sleep(0.01)

    asyncio.run(dictation.serve(commands(), events.append, answers("Oi"), lambda: mics.pop(0)()))
    assert [e for e in events if e["turn"] == 1] == [{"turn": 1, "event": "listening"}]
    assert events[-1] == {"turn": 2, "event": "text", "text": "Oi"}


def test_the_process_answers_over_pipes_and_ends_with_stdin(tmp_path):
    """The real process, with no sounddevice: every start gets an answer."""
    (tmp_path / "sounddevice.py").write_text("raise ImportError('no PortAudio')")
    code = (
        f"import sys; sys.path.insert(0, {str(tmp_path)!r}); from freefall.audio import dictation; dictation.main([])"
    )
    pipes = {"stdin": subprocess.PIPE, "stdout": subprocess.PIPE, "text": True}
    with subprocess.Popen([sys.executable, "-c", code], **pipes) as process:
        process.stdin.write("start 7\n")
        process.stdin.flush()
        assert json.loads(process.stdout.readline()) == {"turn": 7, "event": "error", "code": "microphone"}
        process.stdin.close()
        assert process.wait(timeout=60) == 0


def test_the_window_looks_for_the_files_the_download_writes():
    source = (GUI / "LocalVoice.cs").read_text(encoding="utf-8")
    model = local_speech.MODELS[local_speech.DEFAULT]
    size = sum(size for _, size, _ in model.files.values())
    assert f'VoiceModel = "{local_speech.DEFAULT}"' in source
    assert f'VoiceFolder = "{model.folder}"' in source
    # The last file downloaded: once it is there, all of them are.
    assert f'VoiceLastFile = "{list(model.files)[-1]}"' in source
    assert f'VoiceSize = "{round(size / 1e6)} MB"' in source


class FakeSoundDevice:
    """Two Windows host APIs that list the same microphones, as PortAudio does."""

    apis = [{"name": "MME"}, {"name": "Windows WASAPI"}]

    def __init__(self, *names):
        self.devices = [
            *({"name": name[:31], "hostapi": 0, "max_input_channels": 1} for name in names),
            {"name": names[0], "hostapi": 1, "max_input_channels": 0},  # a speaker with the same name
            *({"name": self.cut(name), "hostapi": 1, "max_input_channels": 1} for name in names),
        ]

    @staticmethod
    def cut(name):
        return name.encode()[:63].decode(errors="ignore")

    def query_devices(self):
        return self.devices

    def query_hostapis(self, index):
        return self.apis[index]

    def WasapiSettings(self, auto_convert):
        return auto_convert


def test_the_chosen_microphone_is_found_by_its_windows_name():
    long = "Microfone (Dispositivo de áudio com um nome realmente muito comprido 2)"
    sd = FakeSoundDevice("Microfone (HyperX)", "Microfone (2- HyperX)", long)
    for offset, name in enumerate(["Microfone (HyperX)", "Microfone (2- HyperX)", long]):
        assert sources.windows_microphone(sd, name) == {"device": 4 + offset, "extra_settings": True}
    with pytest.raises(sources.MicrophoneMissing):
        sources.windows_microphone(sd, "Microfone")


def test_an_unplugged_microphone_is_reported_and_no_other_one_opens(monkeypatch):
    sd = FakeSoundDevice("Webcam")
    monkeypatch.setitem(sys.modules, "sounddevice", sd)
    monkeypatch.setattr(dictation, "refresh_devices", lambda: None)
    assert one_turn(lambda: dictation.microphone("Headset"), answers()) == [{"event": "error", "code": "missing"}]
