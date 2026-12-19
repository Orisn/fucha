#!/usr/bin/env python3
r"""Acceptance test for a real Fucha standalone download on Windows.

This script drives the production fucha-owned-runtime.exe over its private
newline-delimited JSON stdio protocol (wire version 2). It never uses a mock.

The runtime's Profile::open uses dirs::data_local_dir(), which on Windows is
SHGetKnownFolderPath(FOLDERID_LocalAppData) and does not honour LOCALAPPDATA or
USERPROFILE environment overrides. Its only profile is therefore
%LOCALAPPDATA%\Fucha\owned-core-dev-v1. This script must only run on a fresh
GitHub-hosted Windows runner: it refuses unless GITHUB_ACTIONS=true and
RUNNER_ENVIRONMENT=github-hosted, and refuses if that Fucha directory already
exists. The fresh runner account is the isolated profile. It is created only by
the runtime, and the Fucha directory this script caused is removed on exit.

The download itself is served by an in-memory loopback HTTP server. No real URL
is contacted, no firewall rule is touched, and no existing profile is read.

Usage on a fresh GitHub-hosted Windows runner:
    python native-gpui/tools/test-standalone-download.py <fucha-owned-runtime.exe> [SOURCE_SHA]

SOURCE_SHA is the 40-hex-char FUCHA_STANDALONE_SOURCE build identity. When it
is omitted the sibling fucha-standalone-pair.json is used if present. The
runtime's hello reply always has to contain a valid build identity.
"""

from __future__ import annotations

import argparse
import hashlib
import http.server
import json
import os
import queue
import re
import shutil
import subprocess
import sys
import threading
import time
from pathlib import Path


WIRE_VERSION = 2
REQUEST_LIMIT = 8192
FIXTURE_PATH = "/fucha-download-acceptance.bin"
TEST_NAME = "fucha-download-acceptance.bin"
FIXTURE_BYTES = 4 * 1024 * 1024
SLOW_KIB_PER_SECOND = 256
HEX40 = re.compile(r"[0-9a-f]{40}")


class AcceptanceError(RuntimeError):
    """The acceptance contract was not met."""


class TimeoutFailure(AcceptanceError):
    """A bounded step or the overall deadline expired."""


class Deadline:
    def __init__(self, seconds: float):
        self._end = time.monotonic() + seconds

    def left(self) -> float:
        return self._end - time.monotonic()

    def remaining(self, cap: float) -> float:
        left = self.left()
        if left <= 0:
            raise TimeoutFailure("overall timeout expired")
        return max(0.05, min(cap, left))


def wait_until(deadline: Deadline, description: str, timeout: float, probe):
    """Poll probe until it returns a truthy value, within the deadline."""
    limit = time.monotonic() + timeout
    while True:
        if deadline.left() <= 0:
            raise TimeoutFailure(f"overall timeout while waiting for {description}")
        value = probe()
        if value:
            return value
        now = time.monotonic()
        if now >= limit:
            raise TimeoutFailure(f"timed out after {timeout:.0f}s waiting for {description}")
        time.sleep(min(0.05, max(0.0, limit - now)))


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        while True:
            block = stream.read(1024 * 1024)
            if not block:
                break
            digest.update(block)
    return digest.hexdigest()


def path_key(value) -> str:
    r"""Comparable path for Rust canonicalize results (\\?\ and \??\ prefixes)."""
    text = os.fspath(value)
    verbatim = "\\\\?\\"
    nt_prefix = "\\??\\"
    if text.startswith(verbatim) or text.startswith(nt_prefix):
        rest = text[len(verbatim):]
        text = ("\\\\" + rest[4:]) if rest.lower().startswith("unc\\") else rest
    return os.path.normcase(os.path.normpath(text))


def build_fixture(size: int) -> bytes:
    """Deterministic known content; its SHA-256 is the oracle for the download."""
    out = bytearray()
    counter = 0
    seed = b"fucha-standalone-download-acceptance-v1\x00"
    while len(out) < size:
        out.extend(hashlib.sha256(seed + counter.to_bytes(4, "little")).digest())
        counter += 1
    return bytes(out[:size])


def parse_range_header(value: str, size: int):
    """Return (start, end_inclusive) for one valid bytes range, else None."""
    value = value.strip()
    if not value.lower().startswith("bytes="):
        return None
    spec = value[6:].strip()
    if "," in spec:
        return None
    first, dash, last = spec.partition("-")
    if not dash:
        return None
    try:
        if first == "":
            suffix = int(last)
            if suffix <= 0:
                return None
            start, end = max(0, size - suffix), size - 1
        else:
            start = int(first)
            end = size - 1 if last == "" else int(last)
    except ValueError:
        return None
    if start < 0 or end < start or start >= size:
        return None
    return start, min(end, size - 1)


class FixtureState:
    def __init__(self, payload: bytes):
        self.payload = payload
        self.size = len(payload)
        self.etag = '"fucha-acceptance-' + hashlib.sha256(payload).hexdigest()[:16] + '"'
        self._lock = threading.Lock()
        self._requests = []
        self._fast = threading.Event()
        self.stop = threading.Event()
        # A fallback throttle independent of the runtime's own speed limiter.
        self.slow_chunk = 32 * 1024
        self.slow_delay = 0.05

    def record(self, entry: dict) -> None:
        with self._lock:
            entry["n"] = len(self._requests) + 1
            self._requests.append(entry)

    def snapshot(self) -> list:
        with self._lock:
            return [dict(item) for item in self._requests]

    def begin_fast_phase(self) -> None:
        self._fast.set()

    def is_fast(self) -> bool:
        return self._fast.is_set()

    @property
    def phase(self) -> str:
        return "fast" if self._fast.is_set() else "slow"


class FixtureHandler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    server_version = "FuchaAcceptanceFixture/1"

    def log_message(self, fmt, *args):  # keep the runner log readable
        pass

    def do_GET(self):
        self._serve(True)

    def do_HEAD(self):
        self._serve(False)

    def _serve(self, send_body: bool) -> None:
        state: FixtureState = self.server.state
        if self.path.partition("?")[0] != FIXTURE_PATH:
            self.send_error(404, "download acceptance fixture path only")
            return

        range_header = self.headers.get("Range")
        if_range = self.headers.get("If-Range")
        if if_range is not None and if_range.strip() != state.etag:
            range_header = None  # a stale validator asks for the full file

        code = 200
        start, end = 0, state.size - 1
        if range_header is not None:
            parsed = parse_range_header(range_header, state.size)
            if parsed is None:
                state.record({"phase": state.phase, "method": self.command,
                              "range": range_header, "start": None, "code": 416})
                self.send_response(416)
                self.send_header("Content-Range", f"bytes */{state.size}")
                self.send_header("Content-Length", "0")
                self.send_header("Connection", "close")
                self.end_headers()
                self.close_connection = True
                return
            start, end = parsed
            code = 206

        state.record({"phase": state.phase, "method": self.command,
                      "range": range_header, "start": start if code == 206 else None,
                      "end": end if code == 206 else None, "code": code})
        length = end - start + 1 if code == 206 else state.size
        try:
            self.send_response(code)
            self.send_header("Content-Type", "application/octet-stream")
            self.send_header("Accept-Ranges", "bytes")
            self.send_header("ETag", state.etag)
            self.send_header("Content-Length", str(length))
            if code == 206:
                self.send_header("Content-Range", f"bytes {start}-{end}/{state.size}")
            self.send_header("Connection", "close")
            self.end_headers()
            self.close_connection = True
            if not send_body:
                return
            pos = start
            while pos <= end:
                if state.stop.is_set():
                    return
                count = min(state.slow_chunk, end + 1 - pos)
                self.wfile.write(state.payload[pos:pos + count])
                self.wfile.flush()
                pos += count
                if not state.is_fast():
                    time.sleep(state.slow_delay)
        except (BrokenPipeError, ConnectionResetError, ConnectionAbortedError, OSError):
            return


class FixtureServer(http.server.ThreadingHTTPServer):
    daemon_threads = True
    allow_reuse_address = True

    def __init__(self, state: FixtureState):
        self.state = state
        super().__init__(("127.0.0.1", 0), FixtureHandler)


class RuntimeClient:
    """One fucha-owned-runtime.exe process and its private stdio wire."""

    def __init__(self, exe: Path, deadline: Deadline):
        self.exe = exe
        self.deadline = deadline
        flags = getattr(subprocess, "CREATE_NO_WINDOW", 0)
        try:
            self.proc = subprocess.Popen(
                [str(exe), "--fucha-owned-stdio-dev"],
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                cwd=str(exe.parent),
                bufsize=0,
                creationflags=flags,
            )
        except OSError as exc:
            raise AcceptanceError(f"could not start {exe}: {exc}") from exc
        self._lines = queue.Queue()
        self._stderr = bytearray()
        threading.Thread(target=self._read_stdout, daemon=True).start()
        threading.Thread(target=self._read_stderr, daemon=True).start()

    def _read_stdout(self) -> None:
        stream = self.proc.stdout
        try:
            while True:
                line = stream.readline()
                if not line:
                    break
                self._lines.put(line)
        finally:
            self._lines.put(None)

    def _read_stderr(self) -> None:
        stream = self.proc.stderr
        try:
            while True:
                block = stream.read(4096)
                if not block:
                    break
                self._stderr.extend(block)
        except (OSError, ValueError):
            pass

    def stderr_tail(self) -> str:
        return bytes(self._stderr[-3000:]).decode("utf-8", "replace").strip()

    @staticmethod
    def _frame(command: dict) -> bytes:
        data = json.dumps({"version": WIRE_VERSION, "command": command},
                          ensure_ascii=False, separators=(",", ":")).encode("utf-8") + b"\n"
        if len(data) > REQUEST_LIMIT:
            raise AcceptanceError("request frame exceeds the owned wire limit")
        return data

    def call(self, command: dict):
        op = command.get("op", "?")
        if self.proc.poll() is not None:
            raise AcceptanceError(
                f"runtime exited ({self.proc.returncode}) before answering {op}: {self.stderr_tail()}")
        frame = self._frame(command)
        timeout = self.deadline.remaining(20.0)
        try:
            self.proc.stdin.write(frame)
            self.proc.stdin.flush()
        except (BrokenPipeError, OSError) as exc:
            raise AcceptanceError(f"could not write {op} to runtime: {exc}; {self.stderr_tail()}") from exc
        try:
            line = self._lines.get(timeout=timeout)
        except queue.Empty as exc:
            raise TimeoutFailure(f"no reply to {op} within {timeout:.1f}s") from exc
        if line is None:
            raise AcceptanceError(
                f"runtime closed stdout before answering {op} (code {self.proc.poll()}): {self.stderr_tail()}")
        try:
            reply = json.loads(line)
        except (UnicodeDecodeError, json.JSONDecodeError) as exc:
            raise AcceptanceError(f"non-JSON reply to {op}: {line[:200]!r}") from exc
        if (not isinstance(reply, dict) or reply.get("version") != WIRE_VERSION
                or "body" not in reply):
            raise AcceptanceError(f"invalid reply frame to {op}: {reply!r}")
        body = reply["body"]
        if isinstance(body, dict) and "error" in body:
            raise AcceptanceError(
                f"runtime refused {op}: {body.get('error')} [{body.get('code')}]")
        return body

    def exit_and_wait(self, timeout: float = 20.0) -> int:
        if self.proc.poll() is not None:
            raise AcceptanceError(
                f"runtime had already exited ({self.proc.returncode}): {self.stderr_tail()}")
        try:
            self.proc.stdin.write(self._frame({"op": "exit"}))
            self.proc.stdin.flush()
            self.proc.stdin.close()
        except (BrokenPipeError, OSError) as exc:
            raise AcceptanceError(f"could not ask runtime to exit: {exc}") from exc
        try:
            code = self.proc.wait(timeout=self.deadline.remaining(timeout))
        except subprocess.TimeoutExpired as exc:
            raise TimeoutFailure(f"runtime did not exit within {timeout:.0f}s") from exc
        if code != 0:
            raise AcceptanceError(f"runtime exit code {code}: {self.stderr_tail()}")
        return code

    def abort(self) -> None:
        """Best-effort cleanup after a failure or timeout; never raises."""
        proc = self.proc
        if proc.poll() is not None:
            return
        try:
            proc.stdin.write(self._frame({"op": "exit"}))
            proc.stdin.flush()
            proc.stdin.close()
        except Exception:
            pass
        try:
            proc.wait(timeout=5)
            return
        except Exception:
            pass
        try:
            proc.terminate()
            proc.wait(timeout=3)
            return
        except Exception:
            pass
        try:
            proc.kill()
            proc.wait(timeout=5)
        except Exception:
            pass


def validate_hello(body, expected_source):
    if not isinstance(body, dict):
        raise AcceptanceError(f"hello body is not an object: {body!r}")
    if body.get("owned") is not True or body.get("profile") != "dev":
        raise AcceptanceError(f"not the owned dev runtime hello: {body!r}")
    build = body.get("build")
    if not isinstance(build, str) or not HEX40.fullmatch(build):
        raise AcceptanceError("hello has no valid 40-hex build identity; is this the packaged owned-distribution EXE?")
    if expected_source is not None and build != expected_source:
        raise AcceptanceError(f"hello build {build} != expected source {expected_source}")
    return build


def manifest_source(exe: Path, exe_sha256: str):
    """Read the packaged pair manifest beside the EXE when it exists."""
    path = exe.with_name("fucha-standalone-pair.json")
    if not path.is_file():
        return None
    try:
        data = json.loads(path.read_text("utf-8"))
    except (OSError, UnicodeDecodeError, json.JSONDecodeError) as exc:
        raise AcceptanceError(f"could not read {path.name}: {exc}") from exc
    if (not isinstance(data, dict) or data.get("schema") != 1 or data.get("track") != "release"
            or data.get("profile_schema") != 1 or data.get("wire") != WIRE_VERSION):
        raise AcceptanceError("sibling fucha-standalone-pair.json is not a standalone wire-2 release manifest")
    if str(data.get("core_sha256", "")).lower() != exe_sha256:
        raise AcceptanceError("the EXE is not the core named by its sibling fucha-standalone-pair.json")
    source = data.get("source")
    if not isinstance(source, str) or not HEX40.fullmatch(source):
        raise AcceptanceError("sibling pair manifest has no valid source SHA")
    return source


def snapshot(runtime: RuntimeClient) -> dict:
    body = runtime.call({"op": "snapshot"})
    if not isinstance(body, dict) or not isinstance(body.get("downloads"), list):
        raise AcceptanceError(f"unexpected snapshot answer: {body!r}")
    return body


def row_by_id(snap: dict, task_id: int):
    for row in snap.get("downloads", []):
        if row.get("id") == task_id:
            return row
    return None


def row_by_name(snap: dict, name: str):
    for row in snap.get("downloads", []):
        if row.get("file") == name:
            return row
    return None


def remove_created_tree(root: Path, local: Path):
    """Remove only the known fresh-runner Fucha directory; return an error string or None."""
    if not root.exists():
        return None
    try:
        resolved = root.resolve()
        if path_key(resolved) != path_key(local / "Fucha") or path_key(resolved.parent) != path_key(local):
            return f"refusing to remove unexpected directory {resolved}"
        last = None
        for _ in range(20):
            try:
                shutil.rmtree(resolved)
                return None
            except OSError as exc:
                last = exc
                time.sleep(0.25)
        return f"could not remove {resolved}: {last}"
    except OSError as exc:
        return f"could not resolve {root}: {exc}"


def run_acceptance(args) -> dict:
    if os.name != "nt":
        raise AcceptanceError("this acceptance test runs only on Windows")
    if (os.environ.get("GITHUB_ACTIONS") != "true"
            or os.environ.get("RUNNER_ENVIRONMENT") != "github-hosted"):
        raise AcceptanceError(
            "refusing: requires a fresh GitHub-hosted Windows runner "
            "(GITHUB_ACTIONS=true and RUNNER_ENVIRONMENT=github-hosted); "
            "dirs::data_local_dir() cannot be redirected by environment variables")
    if args.timeout_seconds < 30:
        raise AcceptanceError("--timeout-seconds must be at least 30")

    exe = Path(args.exe).expanduser().resolve()
    if not exe.is_file():
        raise AcceptanceError(f"EXE not found: {exe}")
    if exe.name.lower() != "fucha-owned-runtime.exe":
        raise AcceptanceError(f"EXE must be fucha-owned-runtime.exe, got {exe.name}")
    exe_sha = sha256_file(exe)

    source_arg = None
    if args.source_sha is not None:
        source_arg = args.source_sha.strip().lower()
        if not HEX40.fullmatch(source_arg):
            raise AcceptanceError("source SHA must be 40 lowercase hex characters")

    local_text = os.environ.get("LOCALAPPDATA")
    if not local_text:
        raise AcceptanceError("LOCALAPPDATA is not set on this Windows runner")
    local = Path(local_text).resolve()
    if not local.is_dir():
        raise AcceptanceError(f"LOCALAPPDATA is not a directory: {local}")
    fucha_root = local / "Fucha"
    if fucha_root.exists():
        raise AcceptanceError(
            f"refusing: {fucha_root} already exists; this test requires a fresh runner account "
            "and never reads or clears an existing Fucha profile")
    profile = fucha_root / "owned-core-dev-v1"
    data = profile / "data"
    downloads = profile / "downloads"
    target = downloads / TEST_NAME
    part_file = Path(str(target) + ".mdm.part")
    state_file = Path(str(target) + ".mdm.json")

    m_source = manifest_source(exe, exe_sha)
    expected_source = source_arg or m_source
    if source_arg is not None and m_source is not None and source_arg != m_source:
        raise AcceptanceError(f"source SHA {source_arg} != pair manifest source {m_source}")

    payload = build_fixture(FIXTURE_BYTES)
    fixture_sha = hashlib.sha256(payload).hexdigest()
    fixture_state = FixtureState(payload)
    server = None
    server_thread = None
    runtime = None
    success = False
    summary = None

    try:
        server = FixtureServer(fixture_state)
        server_thread = threading.Thread(
            target=server.serve_forever, kwargs={"poll_interval": 0.05}, daemon=True)
        server_thread.start()
        url = f"http://127.0.0.1:{server.server_address[1]}{FIXTURE_PATH}"
        deadline = Deadline(float(args.timeout_seconds))

        runtime = RuntimeClient(exe, deadline)
        hello = runtime.call({"op": "hello"})
        build = validate_hello(hello, expected_source)
        source_sha = build if expected_source is None else expected_source

        first = snapshot(runtime)
        if first.get("downloads"):
            raise AcceptanceError("a fresh profile already lists downloads")
        for item in first.get("queues", []):
            if item.get("ids"):
                raise AcceptanceError("a fresh profile queue is not empty")

        original = runtime.call({"op": "transfer_settings"})
        if not isinstance(original, dict):
            raise AcceptanceError(f"unexpected transfer settings: {original!r}")
        slow = json.loads(json.dumps(original))
        slow["connections"] = 1
        slow["queue_parallel"] = 1
        slow["total_kib"] = SLOW_KIB_PER_SECOND
        slow["proxy"] = {"mode": "direct"}
        slow["ftp_passive"] = True
        saved_settings = runtime.call({"op": "save_transfer_settings", "args": slow})
        if saved_settings != slow:
            raise AcceptanceError(f"transfer settings were not accepted as sent: {saved_settings!r}")

        added = runtime.call({"op": "add", "args": {
            "url": url, "name": TEST_NAME, "category": None, "later": False}})
        if added != "ok":
            raise AcceptanceError(f"add did not answer ok: {added!r}")

        norm_target = path_key(target)
        def added_row():
            snap = snapshot(runtime)
            row = row_by_name(snap, TEST_NAME)
            if row is None:
                return None
            if path_key(row.get("path", "")) != norm_target:
                raise AcceptanceError(f"download path is not the fresh profile path: {row.get('path')!r}")
            return row
        row = wait_until(deadline, "the added download row", 30, added_row)
        task_id = int(row["id"])

        pause_at = max(64 * 1024, FIXTURE_BYTES // 4)
        def pause_point():
            snap = snapshot(runtime)
            current = row_by_id(snap, task_id)
            if current is None:
                raise AcceptanceError("the download row disappeared while downloading")
            status = current.get("status")
            if status == "Error":
                raise AcceptanceError(f"download failed before pause: {current.get('error')}")
            if status == "Complete":
                raise AcceptanceError("download completed before it could be paused")
            if (status == "Downloading" and current.get("size") == FIXTURE_BYTES
                    and int(current.get("downloaded") or 0) >= pause_at):
                return current
            return None
        progress = wait_until(deadline, "download progress before pause", 120, pause_point)

        answer = runtime.call({"op": "act", "args": {"verb": "pause", "ids": [task_id]}})
        if not isinstance(answer, dict) or task_id not in answer.get("done", []):
            raise AcceptanceError(f"pause was not acknowledged for {task_id}: {answer!r}")

        def stopped_row():
            snap = snapshot(runtime)
            current = row_by_id(snap, task_id)
            if current is None:
                raise AcceptanceError("the download row disappeared while pausing")
            status = current.get("status")
            if status == "Error":
                raise AcceptanceError(f"download failed while pausing: {current.get('error')}")
            if status == "Complete":
                raise AcceptanceError("download completed while pausing")
            if status == "Stopped":
                return current
            return None
        paused = wait_until(deadline, "the paused download state", 30, stopped_row)
        paused_downloaded = int(paused.get("downloaded") or 0)
        if not (0 < paused_downloaded < FIXTURE_BYTES):
            raise AcceptanceError(f"pause happened at an unusable byte count: {paused_downloaded}")

        if not part_file.is_file():
            raise AcceptanceError(f"resume part file missing after pause: {part_file}")
        if not state_file.is_file():
            raise AcceptanceError(f"resume state file missing after pause: {state_file}")
        part_size = part_file.stat().st_size
        if part_size <= 0:
            raise AcceptanceError("resume part file is empty after pause")
        try:
            resume_state = json.loads(state_file.read_text("utf-8"))
        except (OSError, UnicodeDecodeError, json.JSONDecodeError) as exc:
            raise AcceptanceError(f"resume state is not readable JSON: {exc}") from exc
        segments = resume_state.get("segments")
        if not isinstance(segments, list) or not segments:
            raise AcceptanceError("resume state has no saved segments")
        if resume_state.get("version") != 1 or resume_state.get("size") != FIXTURE_BYTES:
            raise AcceptanceError("resume state has an unexpected version or size")
        try:
            state_downloaded = sum(int(seg["cursor"]) - int(seg["start"]) for seg in segments)
        except (KeyError, TypeError, ValueError) as exc:
            raise AcceptanceError(f"resume state segments are malformed: {exc}") from exc
        if state_downloaded <= 0:
            raise AcceptanceError("resume state claims no downloaded bytes")

        rc1 = runtime.exit_and_wait(20.0)
        runtime = None

        try:
            saved_queue = json.loads((data / "fucha-queue.json").read_text("utf-8"))
            stored = next((r for r in saved_queue.get("rows", []) if r.get("name") == TEST_NAME), None)
        except (OSError, UnicodeDecodeError, json.JSONDecodeError) as exc:
            raise AcceptanceError(f"could not read the saved queue after exit: {exc}") from exc
        if stored is None or stored.get("status") != "stopped":
            raise AcceptanceError(f"paused download was not durably saved as stopped: {stored!r}")

        # Restart. The fresh process reloads the slow settings; lift the
        # runtime's total limit (and the server's fallback throttle) for the resume.
        fixture_state.begin_fast_phase()
        mark = len(fixture_state.snapshot())
        runtime = RuntimeClient(exe, deadline)
        hello2 = runtime.call({"op": "hello"})
        if validate_hello(hello2, build) != build:
            raise AcceptanceError("restart hello build differs")
        snap = snapshot(runtime)
        restored = row_by_id(snap, task_id)
        if restored is None or restored.get("status") != "Stopped":
            raise AcceptanceError(f"restart did not restore the paused task: {restored!r}")
        if int(restored.get("downloaded") or 0) <= 0:
            raise AcceptanceError("restart restored no downloaded bytes")
        if restored.get("size") != FIXTURE_BYTES:
            raise AcceptanceError("restart restored an unexpected size")

        fast = dict(slow)
        fast["total_kib"] = None
        if runtime.call({"op": "save_transfer_settings", "args": fast}) != fast:
            raise AcceptanceError("could not lift the transfer speed limit for the resume")

        answer = runtime.call({"op": "act", "args": {"verb": "start", "ids": [task_id]}})
        if not isinstance(answer, dict) or task_id not in answer.get("done", []):
            raise AcceptanceError(f"resume start was not acknowledged for {task_id}: {answer!r}")

        def completed_row():
            snap2 = snapshot(runtime)
            current = row_by_id(snap2, task_id)
            if current is None:
                raise AcceptanceError("the download row disappeared while resuming")
            status = current.get("status")
            if status == "Error":
                raise AcceptanceError(f"resumed download failed: {current.get('error')}")
            if status == "Complete":
                return current
            return None
        final = wait_until(deadline, "the resumed download to complete", 60, completed_row)
        if int(final.get("downloaded") or 0) != FIXTURE_BYTES:
            raise AcceptanceError("completed row does not report the full size")

        records = fixture_state.snapshot()
        resume_records = records[mark:]
        nonzero = [r for r in resume_records
                   if r.get("code") == 206 and r.get("start") is not None and r["start"] > 0]
        if not nonzero:
            seen = [r.get("range") for r in resume_records]
            raise AcceptanceError(f"restart issued no non-zero Range request; saw {seen!r}")
        resume_range = nonzero[0].get("range")
        resume_start = int(nonzero[0]["start"])

        final_sha = sha256_file(target)
        if target.stat().st_size != FIXTURE_BYTES or final_sha != fixture_sha:
            raise AcceptanceError(
                f"final SHA-256 mismatch: got {final_sha} size {target.stat().st_size}, "
                f"expected {fixture_sha} size {FIXTURE_BYTES}")
        if part_file.exists() or state_file.exists():
            raise AcceptanceError("resume sidecar files remain after completion")

        answer = runtime.call({"op": "act", "args": {"verb": "remove", "ids": [task_id]}})
        if not isinstance(answer, dict) or task_id not in answer.get("done", []):
            raise AcceptanceError(f"cleanup remove was not acknowledged for {task_id}: {answer!r}")
        if snapshot(runtime).get("downloads"):
            raise AcceptanceError("cleanup remove left a download row")

        rc2 = runtime.exit_and_wait(20.0)
        runtime = None
        summary = {
            "exe": str(exe),
            "exe_sha256": exe_sha,
            "source_sha": source_sha,
            "fixture_bytes": FIXTURE_BYTES,
            "fixture_sha256": fixture_sha,
            "paused_downloaded": paused_downloaded,
            "resume_state_downloaded": state_downloaded,
            "resume_part_bytes": part_size,
            "resume_range": resume_range,
            "resume_range_start": resume_start,
            "final_sha256": final_sha,
            "runtime_exit_codes": [rc1, rc2],
        }
        success = True
    finally:
        cleanup_errors = []
        if runtime is not None:
            try:
                runtime.abort()
            except Exception as exc:  # cleanup must not hide the acceptance failure
                cleanup_errors.append(f"runtime abort: {exc}")
        if server is not None:
            fixture_state.stop.set()
            try:
                server.shutdown()
            except Exception as exc:
                cleanup_errors.append(f"server shutdown: {exc}")
            try:
                server.server_close()
            except Exception as exc:
                cleanup_errors.append(f"server close: {exc}")
            if server_thread is not None:
                server_thread.join(timeout=5)
        err = remove_created_tree(fucha_root, local)
        if err:
            cleanup_errors.append(err)
        if cleanup_errors:
            message = "; ".join(cleanup_errors)
            if success:
                raise AcceptanceError(f"cleanup failed: {message}")
            print(f"cleanup warning: {message}", file=sys.stderr)

    summary["profile_removed"] = not fucha_root.exists()
    return summary


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(
        description="Fucha standalone download acceptance (fresh GitHub-hosted Windows runner only)")
    parser.add_argument("exe", help="path to the packaged fucha-owned-runtime.exe")
    parser.add_argument("source_sha", nargs="?", default=None,
                        help="optional 40-hex FUCHA_STANDALONE_SOURCE build identity")
    parser.add_argument("--timeout-seconds", type=int, default=300,
                        help="overall deadline for the run (default: 300)")
    args = parser.parse_args(argv)
    try:
        summary = run_acceptance(args)
    except AcceptanceError as exc:
        print(f"FAIL: {exc}", file=sys.stderr)
        return 1
    except KeyboardInterrupt:
        print("FAIL: interrupted", file=sys.stderr)
        return 130
    print("PASS fucha standalone download acceptance")
    for key in ("exe", "exe_sha256", "source_sha", "fixture_bytes", "fixture_sha256",
                "paused_downloaded", "resume_state_downloaded", "resume_part_bytes",
                "resume_range", "resume_range_start", "final_sha256", "runtime_exit_codes",
                "profile_removed"):
        print(f"{key}={summary[key]}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
