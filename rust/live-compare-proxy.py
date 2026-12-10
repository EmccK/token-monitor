#!/usr/bin/env python3
"""Recording pass-through proxy for rust/compare-real-data-live.sh.

Sits between an agent and a throwaway hub and appends one JSON line per
exchange to a log: method, path, status, header names, body sizes and, when the
body is plain or gzip JSON, its top-level keys. It never alters a request or a
response.

usage: live-compare-proxy.py LISTEN_PORT UPSTREAM_PORT LOG_FILE
"""
import gzip
import http.client
import json
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

LISTEN, UPSTREAM, LOG = int(sys.argv[1]), int(sys.argv[2]), sys.argv[3]
HOP = {"connection", "keep-alive", "transfer-encoding", "proxy-connection", "te", "upgrade"}
lock = threading.Lock()
started = time.time()


def body_keys(raw, headers):
    encoding = (headers.get("content-encoding") or "").lower()
    try:
        data = gzip.decompress(raw) if encoding == "gzip" else raw
        if encoding not in ("", "gzip", "identity"):
            return None
        value = json.loads(data)
    except Exception:
        return None
    return sorted(value.keys()) if isinstance(value, dict) else type(value).__name__


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def read_body(self):
        if self.headers.get("transfer-encoding", "").lower() == "chunked":
            chunks = []
            while True:
                size = int(self.rfile.readline().split(b";")[0].strip() or b"0", 16)
                if size == 0:
                    self.rfile.readline()
                    break
                chunks.append(self.rfile.read(size))
                self.rfile.readline()
            return b"".join(chunks)
        length = int(self.headers.get("content-length") or 0)
        return self.rfile.read(length) if length else b""

    def handle_any(self):
        body = self.read_body()
        headers = {k: v for k, v in self.headers.items() if k.lower() not in HOP and k.lower() != "host"}
        connection = http.client.HTTPConnection("127.0.0.1", UPSTREAM, timeout=120)
        connection.request(self.command, self.path, body=body or None, headers=headers)
        response = connection.getresponse()
        payload = response.read()
        self.send_response(response.status)
        for key, value in response.getheaders():
            if key.lower() not in HOP and key.lower() != "content-length":
                self.send_header(key, value)
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)
        entry = {
            "t": round(time.time() - started, 3),
            "method": self.command,
            "path": self.path,
            "status": response.status,
            "reqHeaders": sorted(k.lower() for k in self.headers.keys()),
            "contentEncoding": self.headers.get("content-encoding", ""),
            "reqBytes": len(body),
            "respBytes": len(payload),
            "reqKeys": body_keys(body, self.headers) if body else None,
        }
        with lock, open(LOG, "a") as handle:
            handle.write(json.dumps(entry) + "\n")

    do_GET = do_POST = do_PUT = do_DELETE = do_PATCH = do_HEAD = handle_any


ThreadingHTTPServer.daemon_threads = True
ThreadingHTTPServer(("127.0.0.1", LISTEN), Handler).serve_forever()
