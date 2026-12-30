"""Fake Ollama and LM Studio on loopback, for Bench.cs. The model time is zero.

Prints the port it listens on. The first piece of text leaves as soon as the request
arrives, so whatever Bench.cs measures until then is the application's own time.
"""

import json
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

WORDS = ["marcador "] + [f"palavra{i} " for i in range(1, 20)]


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    disable_nagle_algorithm = True

    def log_message(self, *args):
        pass

    def chunk(self, data: bytes) -> None:
        self.wfile.write(b"%x\r\n%s\r\n" % (len(data), data))
        self.wfile.flush()

    def do_POST(self):
        self.rfile.read(int(self.headers["Content-Length"]))
        self.send_response(200)
        if self.path == "/api/show":
            body = b'{"capabilities": ["completion"]}'
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        ollama = self.path == "/api/chat"
        self.send_header("Transfer-Encoding", "chunked")
        self.end_headers()
        for word in WORDS:
            if ollama:
                self.chunk(json.dumps({"message": {"content": word}, "done": False}).encode() + b"\n")
            else:
                part = json.dumps({"choices": [{"delta": {"content": word}}]})
                self.chunk(f"data: {part}\n\n".encode())
            time.sleep(0.005)
        if ollama:
            self.chunk(b'{"message": {"content": ""}, "done": true, "eval_count": 20}\n')
        else:
            self.chunk(b'data: {"choices": [], "usage": {"total_tokens": 20}}\n\ndata: [DONE]\n\n')
        self.chunk(b"")


if __name__ == "__main__":
    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    print(server.server_port, flush=True)
    server.serve_forever()
