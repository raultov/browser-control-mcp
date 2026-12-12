import os, sys, threading, json
from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "tests", "compare"))
from mcp_client import Server

PAGES = {
    "/first.html": b"<title>first</title>first",
    "/bu.html": b"<script>addEventListener('beforeunload', e => { e.preventDefault(); e.returnValue = ''; });</script>"
                b"<button id=b onclick=\"document.title='c'\">b</button>",
}

class H(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, *a): pass
    def do_GET(self):
        body = PAGES.get(self.path.split("?")[0], b"")
        self.send_response(200 if body else 404)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

httpd = ThreadingHTTPServer(("127.0.0.1", 0), H)
threading.Thread(target=httpd.serve_forever, daemon=True).start()
base = f"http://127.0.0.1:{httpd.server_address[1]}"
s = Server(["target/release/browser-control-mcp", "--headless", "--browser", "firefox"], timeout=60)
try:
    s.call("navigate", {"url": base + "/first.html"})
    s.call("navigate", {"url": base + "/bu.html"})
    print("click:", s.call("click_element", {"selector": "#b"}).short())  # sticky activation for beforeunload
    print("back:", s.call("navigate", {"history": "back"}).short(200))
    r = s.call("handle_dialog", {"accept": True})
    print("handle_dialog:", r.ms, "ms", r.short(300))
    path = json.loads(s.call("evaluate_js", {"expression": "location.pathname"}).text)["value"]
    print("location.pathname:", path)
    ok = path == "/first.html" and (base + "/first.html") in r.text
    if not ok:
        print("BUG: handle_dialog did not name the URL reached" if path == "/first.html" else "tab did not move")
finally:
    s.close()
sys.exit(0 if ok else 1)
