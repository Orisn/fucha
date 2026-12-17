"""Test-only fixture. Launch only in a disposable, independently egress-blocked runner.

No explicit local data override: its companion uses a separate fixture-only Fucha profile,
not the current user profile. Refuses a pre-existing fixture directory before changing it.
This script is not used by the published installer. Never accept an internet URL.
"""
import hashlib
import os
from pathlib import Path
import re
import subprocess
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

PATH = "/fucha-managed-fixture.bin"
PAYLOAD = bytes((i * 17) % 251 for i in range(1024 * 1024))
ETAG = '"' + hashlib.sha256(PAYLOAD).hexdigest() + '"'
RANGE = re.compile(r"bytes=(\d+)-(\d*)")
REQUESTS = []
LOCK = threading.Lock()


class Fixture(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def do_GET(self):
        if self.path != PATH:
            self.send_error(404)
            return
        spec = self.headers.get("Range")
        matched = RANGE.fullmatch(spec) if spec else None
        if spec and not matched:
            self.send_error(416)
            return
        start = int(matched[1]) if matched else 0
        end = min(int(matched[2]), len(PAYLOAD) - 1) if matched and matched[2] else len(PAYLOAD) - 1
        if start > end:
            self.send_error(416)
            return
        with LOCK:
            REQUESTS.append((start, self.headers.get("If-Range")))
        self.send_response(206 if matched else 200)
        self.send_header("Content-Type", "application/octet-stream")
        self.send_header("Connection", "close")
        self.send_header("Accept-Ranges", "bytes")
        self.send_header("Content-Length", str(end - start + 1))
        self.send_header("ETag", ETAG)
        if matched:
            self.send_header("Content-Range", f"bytes {start}-{end}/{len(PAYLOAD)}")
        self.end_headers()
        try:
            for offset in range(start, end + 1, 8192):
                self.wfile.write(PAYLOAD[offset:min(offset + 8192, end + 1)])
                self.wfile.flush()
                time.sleep(0.065)
        except (BrokenPipeError, ConnectionResetError):
            pass


def main():
    if len(sys.argv) != 3 or sys.argv[1] != "--isolated-runner":
        raise SystemExit("Requires a disposable runner and independent egress-denial preflight")
    # Windows job must be the only process to use the fresh fixture-only profile.
    base = os.environ.get("LOCALAPPDATA") if os.name == "nt" else os.environ.get("XDG_DATA_HOME")
    if not base:
        raise SystemExit("Expected a disposable known local data directory")
    profile = Path(base) / "Fucha" / "owned-core-fixture-v1"
    if profile.exists() or profile.is_symlink():
        raise SystemExit("Refusing to reuse an earlier fixture")
    gui = Path(sys.argv[2]).resolve(strict=True)
    with ThreadingHTTPServer(("127.0.0.1", 0), Fixture) as server:
        worker = threading.Thread(target=server.serve_forever, daemon=True)
        worker.start()
        try:
            subprocess.run([str(gui), "--fucha-owned-acceptance", str(server.server_port)], timeout=180, check=True)
        finally:
            server.shutdown()
    if not any(offset > 0 and validator == ETAG for offset, validator in REQUESTS):
        raise SystemExit("No nonzero resumed range with exact If-Range validator")
    if not (profile / "acceptance-ok.txt").is_file():
        raise SystemExit("The native app did not mark the digest verified")
    print("Real vendored Core: paused, reopened owned queue, requested matching range, SHA-256 matched")


if __name__ == "__main__":
    main()
