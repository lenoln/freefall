"""Windows Drive: the client names what has the keyboard, so a text with a
space in it is not asked about when it lands in a text field, also right after
the `open` that brought the field. Anything else still asks.

No TCP, model or OS input: real WebSocket frames against a fake planner.
"""

import asyncio
import json

import pytest

from freefall.providers.fake import FakeProvider
from freefall.safety.gate import FOCUS_UNKNOWN
from freefall.server import dispatch
from brain_host import as_brain_host
from test_server import client, frame, send

SCRIPT = ['open "Notepad"\ntype "milk and eggs"\ndone "written"\n']
EDITOR = {"role": "document", "title": "Text editor"}
BEFORE = {"role": "button", "title": "Start"}


async def replay(monkeypatch, after_open, *, script=SCRIPT, mode="drive", first=BEFORE):
    """`after_open`: the focus the client reports once `open` ran; None: a
    report that names no element."""
    monkeypatch.setenv("OPENROUTER_API_KEY", "test-key")
    monkeypatch.setenv("FREEFALL_FAKE_ANSWERS", json.dumps({"risk": 0.1, "step_done": 1.0}))
    monkeypatch.setattr("freefall.server.session.get_provider", lambda *_: FakeProvider(script=script))
    monkeypatch.setattr(dispatch, "FOCUS_REPORT_LAG_S", 0.1)
    monkeypatch.setattr(dispatch, "FOCUS_WAIT_S", 0.6)
    as_brain_host(monkeypatch, "windows")
    ran, asked = [], []
    focus, last = first, None

    async def report(ws):
        while True:  # as the client does, several times a second
            state = dict(held=[], pointer={"x": 1, "y": 1})
            if focus is not None:
                state["ax_focus"] = dict(focus, **({"after_cmd": last} if last else {}))
            await send(ws, "client.state", **state)
            await asyncio.sleep(0.03)

    async with client(mode=mode, platform="windows", capabilities=["open"], drive_consent=True) as (ws, s):
        s.cfg.provider = "openrouter:test/planner"  # the scripted one never acts in Drive
        reports = asyncio.ensure_future(report(ws))
        await asyncio.sleep(0.05)
        await send(ws, "input.text.append", text="Write milk and eggs in Notepad")
        try:
            async with asyncio.timeout(10):
                while True:
                    event = json.loads(await ws.recv())
                    kind, data = event["type"], event["data"]
                    if kind == "computer.commands":
                        for c in data["cmds"]:
                            ran.append(c["line"])
                            last = c["cmd_id"]
                            if c["line"].startswith("open"):
                                focus = after_open
                            result = dict(cmd_id=last, at=1, ok=True)
                            await send(ws, "computer.command.results", results=[result])
                            await ws.send(frame(seq=17 + len(ran)))
                            await send(ws, "media.frame.meta", seq=17 + len(ran), display=7)
                    elif kind == "confirm.request":
                        asked.append(data["summary"])
                        await send(ws, "confirm.reply", confirm_id=data["confirm_id"], approved=False)
                    elif kind == "task.updated" and data.get("state") in ("done", "failed", "stopped", "cancelled"):
                        return ran, asked
        finally:
            reports.cancel()


def run(monkeypatch, *a, **kw):
    return asyncio.run(replay(monkeypatch, *a, **kw))


def test_text_after_open_waits_for_the_field_and_does_not_ask(monkeypatch):
    ran, asked = run(monkeypatch, EDITOR)
    assert asked == []
    assert ran[:2] == ['open "Notepad"', 'type "milk and eggs"']


def test_text_asks_when_the_client_names_nothing(monkeypatch):
    ran, asked = run(monkeypatch, None)
    assert len(asked) == 1 and FOCUS_UNKNOWN in asked[0]
    assert ran == ['open "Notepad"']


@pytest.mark.parametrize("focus", [{"role": "button", "title": "Delete all"}, {"role": "button", "title": "Pay now"}])
def test_a_space_that_would_press_a_risky_button_still_asks(monkeypatch, focus):
    ran, asked = run(monkeypatch, focus)
    assert len(asked) == 1 and ran == ['open "Notepad"']


def test_return_in_the_text_still_asks(monkeypatch):
    ran, asked = run(monkeypatch, EDITOR, script=['open "Notepad"\npress return\ndone "x"\n'])
    assert len(asked) == 1 and "where Return may send" in asked[0]
    assert ran == ['open "Notepad"']


def test_an_address_bar_in_portuguese_loads_without_asking(monkeypatch):
    bar = {"role": "field", "title": "Barra de endereço e de pesquisa"}
    ran, asked = run(monkeypatch, bar, script=['open "Chrome"\ntype "clima hoje"\npress return\ndone "x"\n'])
    assert asked == [] and "press return" in ran
