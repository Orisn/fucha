"""Disposable Windows WFP policy driver. Never shipped; only fixture processes."""
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import shutil
import socket
import stat
import subprocess
import sys
import tempfile
import uuid

DENIED = "winsock=10013"
OPEN = "winsock=0"
PROGRAM_NAMES = {"fucha-wfp-probe.exe", "fucha-gpui.exe", "fucha-owned-runtime.exe"}
CLEAN = """
$ErrorActionPreference = 'Stop'
if (Get-Process -Name 'fucha-gpui','fucha-owned-runtime','fucha-wfp-probe' -ErrorAction SilentlyContinue) {
    exit 1
}
exit 0
"""


def runner_temp():
    if (os.name != "nt" or os.environ.get("GITHUB_ACTIONS") != "true"
            or os.environ.get("RUNNER_ENVIRONMENT") != "github-hosted"):
        raise RuntimeError("WFP fixture requires GitHub-hosted disposable Windows")
    path = Path(os.environ["RUNNER_TEMP"])
    if path.resolve(strict=True) != path or not path.is_dir():
        raise RuntimeError("runner temp must be a normal base directory")
    return path


def ordinary_in_temp(value):
    base = runner_temp()
    p = Path(value)
    if p.resolve(strict=True) != p or not p.is_relative_to(base) or not p.is_file():
        raise RuntimeError("expected a fixed ordinary runner test executable")
    relative = p.relative_to(base)
    if len(relative.parts) < 2 or not relative.parts[0].startswith("fucha-"):
        raise RuntimeError("not a disposable Fucha-owned runner subdirectory")
    for part in [p, *p.parents]:
        if part == base:
            break
        if getattr(part.lstat(), "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT:
            raise RuntimeError("reparse point in fixture path")
    if p.stat().st_nlink != 1:
        raise RuntimeError("fixture path must not be hardlinked")
    return p


def digest(p):
    with p.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def invoke(exe, *args):
    done = subprocess.run([str(exe), *map(str, args)], check=True, timeout=12,
                          capture_output=True, text=True)
    return done.stdout.strip()


def no_fixture_processes():
    subprocess.run(["pwsh", "-NoProfile", "-NonInteractive", "-Command", CLEAN],
                   check=True, timeout=15)


@contextmanager
def rules(helper, programs, port):
    helper = ordinary_in_temp(helper)
    if helper.name != "fucha-wfp-fence.exe" or not 1024 <= port <= 65535:
        raise RuntimeError("expected the WFP test helper and fixed ephemeral fixture port")
    targets = [ordinary_in_temp(p) for p in programs]
    if len(set(targets)) != len(targets) or any(p.name not in PROGRAM_NAMES for p in targets):
        raise RuntimeError("unexpected repeated or out-of-scope test image")
    no_fixture_processes()
    expected = {p: digest(p) for p in targets}
    rule_keys = {}
    try:
        for p in targets:
            g = "{" + str(uuid.uuid4()) + "}"
            invoke(helper, "install", p, g, port)
            rule_keys[p] = g
        for p, g in rule_keys.items():
            if p != ordinary_in_temp(p) or digest(p) != expected[p]:
                raise RuntimeError("fixture bytes changed since WFP identity validation")
            invoke(helper, "check", p, g, port)
        yield
    finally:
        if rule_keys:
            # Never lift the fence from a still-running GUI/Core; a timeout retains these
            # app-path-specific block rules until the disposable Windows VM is destroyed.
            no_fixture_processes()
            for p, g in reversed(rule_keys.items()):
                invoke(helper, "remove", p, g, port)


@contextmanager
def listener(family, host):
    with socket.socket(family, socket.SOCK_STREAM) as s:
        s.setsockopt(socket.SOL_SOCKET, socket.SO_EXCLUSIVEADDRUSE, 1)
        s.bind((host, 0))
        s.listen(8)
        yield s.getsockname()[1]


def preflight(helper):
    base = runner_temp()
    helper = ordinary_in_temp(helper)
    if helper.name != "fucha-wfp-fence.exe":
        raise RuntimeError("wrong preflight helper identity")
    with tempfile.TemporaryDirectory(dir=base, prefix="fucha-wfp-probe-") as tmp:
        exe = Path(tmp) / "fucha-wfp-probe.exe"
        shutil.copyfile(helper, exe)
        if digest(exe) != digest(helper):
            raise RuntimeError("substituted preflight executable")
        with (listener(socket.AF_INET, "127.0.0.1") as good,
              listener(socket.AF_INET, "127.0.0.1") as wrong,
              listener(socket.AF_INET6, "::1") as six):
            positive = [(OPEN, "v4", good), (OPEN, "v4", wrong), (OPEN, "v6", six), (OPEN, "listen", good)]
            for expected, mode, port in positive:
                if invoke(exe, "probe", mode, port) != expected:
                    raise RuntimeError("untreated probe did not establish the local control")
            with rules(helper, [exe], good):
                treated = [(OPEN, "v4", good), (DENIED, "v4", wrong),
                           (DENIED, "other-v4", good), (DENIED, "v6", six), (DENIED, "listen", good)]
                for expected, mode, port in treated:
                    if invoke(exe, "probe", mode, port) != expected:
                        raise RuntimeError(f"kernel classification disagrees for {mode}; no real transfer")
            for expected, mode, port in positive:
                if invoke(exe, "probe", mode, port) != expected:
                    raise RuntimeError("post-cleanup control failed")
    return {"format": 1, "helper_sha256": digest(helper),
            "checked": ["before", "exact v4", "wrong port", "other v4", "all v6 test",
                        "listen denied", "active readback", "after cleanup"]}


def load_preflight(helper, marker):
    helper = ordinary_in_temp(helper)
    marker = Path(marker)
    if marker != helper.with_name("preflight.json") or not marker.is_file() or marker.is_symlink():
        raise RuntimeError("need a successful same-helper Windows preflight on this runner")
    if marker.stat().st_size > 4096:
        raise RuntimeError("unexpected preflight record")
    document = json.loads(marker.read_text(encoding="utf-8"))
    if (document.get("format") != 1 or len(document.get("checked", ())) != 8
            or document.get("helper_sha256") != digest(helper)):
        raise RuntimeError("preflight helper bytes or evidence changed")
    return helper


def main():
    if len(sys.argv) != 4 or sys.argv[1] not in {"preflight", "validate"}:
        raise SystemExit("usage: owned_wfp.py preflight|validate <host helper> <preflight JSON>")
    helper, marker = Path(sys.argv[2]), Path(sys.argv[3])
    if sys.argv[1] == "validate":
        load_preflight(helper, marker)
    else:
        if marker != helper.with_name("preflight.json") or marker.exists() or marker.is_symlink():
            raise RuntimeError("preflight marker must be new and next to fresh helper")
        result = preflight(helper)
        with marker.open("x", encoding="utf-8") as out:
            json.dump(result, out, ensure_ascii=True)
        print("WFP preflight completed: exact IPv4 TCP fixture and independent negative controls")


if __name__ == "__main__":
    main()
