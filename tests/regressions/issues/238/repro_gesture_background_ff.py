"""evaluate_js user_gesture on a background tab: README says a tab in the
background is refused clipboard.writeText() and requestFullscreen(). Chrome
refuses them; check Firefox."""
import json, sys, threading
from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler

sys.path.insert(0, "tests/compare")
from mcp_client import Server

CLIP = "await navigator.clipboard.writeText('qa').then(() => 'ok', e => e.name)"
FS = "await document.documentElement.requestFullscreen().then(() => 'ok', e => e.name)"
class Page(BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200); self.send_header("Content-Type", "text/html"); self.end_headers()
        self.wfile.write(b"<p>x</p>")

    def log_message(self, *a):
        pass


httpd = ThreadingHTTPServer(("127.0.0.1", 0), Page)
threading.Thread(target=httpd.serve_forever, daemon=True).start()
URL = f"http://127.0.0.1:{httpd.server_address[1]}/p.html"
results = {}


def val(r):
    try:
        return json.loads(r.text)["value"]
    except ValueError:
        return "tool error: " + r.text.strip()[:200]


for browser in ("chrome", "firefox"):
    s = Server(["target/release/browser-control-mcp", "--headless"] + (["--browser", "firefox"] if browser == "firefox" else []))
    try:
        s.call("navigate", {"url": URL})
        s.call("open_tab", {"url": URL})  # tab-2 is now active, tab-1 in the background
        vis = val(s.call("evaluate_js", {"tab_id": "tab-1", "expression": "document.visibilityState"}))
        clip = val(s.call("evaluate_js", {"tab_id": "tab-1", "user_gesture": True, "expression": CLIP}))
        fs = val(s.call("evaluate_js", {"tab_id": "tab-1", "user_gesture": True, "expression": FS}))
        results[browser] = (vis, clip, fs)
        print(f"{browser}: tab-1 {vis}; clipboard.writeText={clip!r}; requestFullscreen={fs!r}")
    finally:
        s.close()
granted = [b for b, (_, clip, fs) in results.items() if "ok" in (clip, fs)]
print("BACKGROUND TAB NOT REFUSED on " + ", ".join(granted) if granted else "REFUSED on both")
sys.exit(1 if granted else 0)
