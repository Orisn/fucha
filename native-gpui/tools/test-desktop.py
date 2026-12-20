"""Only for an ephemeral GitHub Windows runner, with the exact packaged pair."""
import ctypes as ct
from ctypes import wintypes as w
import http.server, json, os, subprocess, threading, time, winreg
from pathlib import Path
from playwright.sync_api import sync_playwright

if os.environ.get("RUNNER_ENVIRONMENT") != "github-hosted" or os.environ.get("GITHUB_ACTIONS") != "true":
    raise RuntimeError("isolated runner required")
app = Path("app").resolve()
gui = app / "fucha-gpui.exe"
root = Path(os.environ["LOCALAPPDATA"]) / "Fucha"
cfg = Path(os.environ["APPDATA"]) / "fucha-standalone-dev"
assert not root.exists() and not cfg.exists()
cfg.mkdir()
(cfg/"preferences.json").write_text(json.dumps(dict(directory="", dark=False, reduced_motion=False,
    auto_update=False, browser_takeover=True, background_keep_alive=True)))
box = root / "browser-handoff-v1"
for sub in ("requests", "responses"):
    (box/sub).mkdir(parents=True)
host = "com.fucha.download_link"
origin = "chrome-extension://mkldnecifpmjfpiojfiikdnelphmnfhf/"
(box/"permission.json").write_text(json.dumps(dict(version=2, origin=origin)))
manifest = box/"host-manifest.json"
manifest.write_text(json.dumps(dict(name=host,description="Fucha smoke",type="stdio",
    path=str(gui),allowed_origins=[origin])))
for browser in ("Chromium",r"Google\Chrome"):
    key = "Software\\" + browser + "\\NativeMessagingHosts\\" + host
    with winreg.CreateKey(winreg.HKEY_CURRENT_USER, key) as k:
        winreg.SetValueEx(k, "", 0, winreg.REG_SZ, str(manifest))

def wait(label, test, seconds=45):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        value = test()
        if value:
            print("PASS",label,flush=True)
            return value
        time.sleep(.2)
    raise RuntimeError(label)

user = ct.windll.user32
def window():
    found = []
    @ct.WINFUNCTYPE(w.BOOL,w.HWND,w.LPARAM)
    def visit(hwnd, _):
        pid = w.DWORD()
        user.GetWindowThreadProcessId(w.HWND(hwnd),ct.byref(pid))
        if pid.value == proc.pid and user.IsWindowVisible(w.HWND(hwnd)):
            title = ct.create_unicode_buffer(512)
            user.GetWindowTextW(w.HWND(hwnd),title,512)
            if "The Star Raft" in title.value:
                found.append(hwnd)
        return True
    user.EnumWindows(visit,0)
    return found and found[0]

payload = os.urandom(524288)
class Serve(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/":
            self.send_response(200)
            self.send_header("Content-Type","text/html")
            self.end_headers()
            self.wfile.write(b'<a href="/handoff.bin" download>Download</a>')
            return
        if self.path != "/handoff.bin":
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Disposition",'attachment; filename="handoff.bin"')
        self.send_header("Content-Type","application/octet-stream")
        self.send_header("Content-Length",str(len(payload)))
        self.end_headers()
        try:
            for i in range(0,len(payload),16384):
                self.wfile.write(payload[i:i+16384])
                time.sleep(.07)
        except OSError:
            pass
server = http.server.ThreadingHTTPServer(("127.0.0.1",0), Serve)
threading.Thread(target=server.serve_forever,daemon=True).start()
proc = subprocess.Popen([gui],cwd=app)
try:
    hwnd = wait("visible GPUI",window)
    wait("native mailbox ready",lambda: (box/"worker.heartbeat").exists())
    assert user.PostMessageW(w.HWND(hwnd),0x10,0,0)
    wait("hidden to tray",lambda: not window() and proc.poll() is None)
    ext = Path("native-gpui/edge-handoff").resolve()
    with sync_playwright() as pw:
        context = pw.chromium.launch_persistent_context(str(Path("smoke-profile").resolve()),
            channel="chromium",headless=True,args=[f"--load-extension={ext}",f"--disable-extensions-except={ext}"])
        try:
            worker = next(iter(context.service_workers),None) or context.wait_for_event("serviceworker")
            assert worker.url.startswith(origin), worker.url
            page = context.new_page()
            page.goto(f"http://127.0.0.1:{server.server_port}/")
            browser_session = context.new_cdp_session(page)
            browser_session.send("Browser.setDownloadBehavior", {"behavior":"default"})
            print("worker",worker.url,flush=True)
            page.locator("a").click()
            page.wait_for_timeout(6000)
            print("browser",worker.evaluate("async () => [await chrome.action.getBadgeText({}), await chrome.downloads.search({})]"),flush=True)
            print("paths",[str(p.relative_to(root)) for p in root.rglob("*")][:35],flush=True)
            print("heartbeat age",time.time()-(box/"worker.heartbeat").stat().st_mtime,flush=True)
            print("host check",worker.evaluate("""async () => {try {return await chrome.runtime.sendNativeMessage("com.fucha.download_link",{version:2,action:"invalid"})} catch(e){return e.message}}"""),flush=True)
            dest = root/"owned-core-dev-v1"/"downloads"/"handoff.bin"
            wait("Chromium to hidden GUI to Core, byte match",lambda: dest.exists() and dest.read_bytes()==payload)
            records = worker.evaluate("async () => (await chrome.downloads.search({})).map(d => d.state)")
            print("browser download states",records)
            assert "complete" not in records and "in_progress" not in records
        finally:
            context.close()
    subprocess.run([gui],cwd=app,timeout=20,check=True)
    wait("same window restored",lambda:window()==hwnd)
finally:
    if proc.poll() is None:
        proc.terminate()
        proc.wait(timeout=15)
    server.shutdown()
