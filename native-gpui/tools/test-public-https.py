"""Fetch the public license pinned to the exact source commit on a disposable runner."""
import hashlib
import os
from pathlib import Path
import runpy
import subprocess
import sys

api = runpy.run_path("native-gpui/tools/test-standalone-download.py")
root = Path(os.environ["LOCALAPPDATA"]) / "Fucha"
if os.environ.get("RUNNER_ENVIRONMENT") != "github-hosted" or root.exists():
    raise RuntimeError("only run on a clean hosted runner")
exe = Path(sys.argv[1]).resolve()
source = api["manifest_source"](exe, api["sha256_file"](exe))
expected = subprocess.check_output(["git", "show", "HEAD:LICENSE"])
url = f"https://raw.githubusercontent.com/Orisn/fucha/{source}/LICENSE"
deadline = api["Deadline"](100)
client = api["RuntimeClient"](exe, deadline)
try:
    api["validate_hello"](client.call({"op": "hello"}), source)
    name = "fucha-license.txt"
    reply = client.call({"op": "add", "args": {"url": url, "name": name, "category": None, "later": False}})
    if reply != "ok":
        raise RuntimeError(reply)
    def complete():
        row = api["row_by_name"](api["snapshot"](client), name)
        if row and row["status"] == "Error":
            raise RuntimeError(row.get("error"))
        return row and row["status"] == "Complete"
    api["wait_until"](deadline, "HTTPS download", 80, complete)
    actual = (root / "owned-core-dev-v1" / "downloads" / name).read_bytes()
    if actual != expected:
        raise RuntimeError("HTTPS payload differs from source")
    client.exit_and_wait(15)
    print("PASS HTTPS", url, len(actual), hashlib.sha256(actual).hexdigest())
finally:
    client.abort()
