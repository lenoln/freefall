"""Risk checks reuse one connection: a new TLS handshake per call, or after a
few idle seconds, was time every checked command waited for."""

import asyncio
import json

import pytest

from freefall.decide.base import Question
from freefall.decide.jev import JevDecider
from freefall.providers import _http

RISK = Question("risk", "predicate", "Is it risky?")


async def serve(connections: list, *, drop_after: int | None = None):
    """A System One stand-in on loopback; drop_after: close after N replies."""

    async def handle(reader, writer):
        connections.append(1)
        served = 0
        try:
            while head := await reader.readuntil(b"\r\n\r\n"):
                size = next(
                    int(h.split(b":")[1]) for h in head.lower().split(b"\r\n") if h.startswith(b"content-length")
                )
                await reader.readexactly(size)
                body = json.dumps({"answers": {"risk": {"type": "noul", "noul": 0.1, "confidence": 0.9}}}).encode()
                writer.write(b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n")
                writer.write(b"content-length: %d\r\n\r\n" % len(body) + body)
                await writer.drain()
                served += 1
                if served == drop_after:
                    return
        except asyncio.IncompleteReadError:
            pass  # the client closed its connection: nothing more to serve
        finally:
            writer.close()

    return await asyncio.start_server(handle, "127.0.0.1", 0)


@pytest.mark.parametrize("drop_after, expected", [(None, 1), (1, 3)])
def test_jev_reuses_its_connection_and_survives_a_closed_one(drop_after, expected):
    async def run():
        connections: list = []
        server = await serve(connections, drop_after=drop_after)
        decider = JevDecider(api_key="k", base_url=f"http://127.0.0.1:{server.sockets[0].getsockname()[1]}/v1")
        try:
            for _ in range(3):
                [answer] = await decider.decide([RISK], text="click 1 1")
                assert answer.probability == 0.1
                await asyncio.sleep(0.05)
        finally:
            await _http.aclose_all()
            server.close()
        assert len(connections) == expected

    asyncio.run(run())


def test_an_idle_connection_is_kept_between_tool_calls():
    async def run():
        try:
            assert _http.client("https://api.example.com")._transport._pool._keepalive_expiry == 60
        finally:
            await _http.aclose_all()

    asyncio.run(run())
